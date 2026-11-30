//! Local file copy fast path.
//!
//! Order: `FICLONE` (reflink, btrfs), then a hole-aware copy driven by
//! `SEEK_DATA`/`SEEK_HOLE` (reflink is not available on tmpfs/ext4/f2fs and
//! `copy_file_range` alone densifies sparse files), then a dense
//! `copy_file_range` / `sendfile` / buffered fallback.  Cancellation is checked
//! between steps, the target is fsynced when asked, and the target is removed
//! if the copy fails or is cancelled.

use fs_backend::OpCtx;
use fs_types::{BPath, FileKind, FsError};
use rustix::fd::OwnedFd;
use rustix::fs::{self as rfs, AtFlags, Mode, OFlags, SeekFrom};
use rustix::io::{self as rio, Errno};

use crate::fsutil::{check_openable, errno_err, kind_from_mode, open_parent};

const CHUNK: usize = 16 * 1024 * 1024;
const BUF: usize = 1024 * 1024;

fn is_copy_fallback(e: Errno) -> bool {
    matches!(
        e.raw_os_error(),
        18 // EXDEV
            | 22 // EINVAL
            | 38 // ENOSYS
            | 95 // EOPNOTSUPP
            | 25 // ENOTTY (FICLONE on an unsupported FS)
            | 1 // EPERM (seccomp / FUSE)
    )
}

fn seek_unsupported(e: Errno) -> bool {
    matches!(e.raw_os_error(), 22 | 38 | 95 | 25)
}

/// Copy one regular file's bytes from `from` to `to`, which must not exist.
///
/// `to` is created exclusively.  On any error it is removed again, so a failed
/// or cancelled copy never leaves a partial target.
pub fn copy_file_fast(
    from: &BPath,
    to: &BPath,
    fsync: bool,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
) -> Result<u64, FsError> {
    cx.check()?;

    let (sfd, sname) = open_parent(from)?;
    check_openable(&sfd, &sname, from)?;
    let src = rfs::openat(
        &sfd,
        sname.as_slice(),
        OFlags::RDONLY | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|e| errno_err(e, from))?;
    let st = rfs::fstat(&src).map_err(|e| errno_err(e, from))?;
    if kind_from_mode(st.st_mode) != FileKind::File {
        return Err(FsError::at(
            fs_types::FsErrorKind::NotSupported,
            Some(from.clone()),
        )
        .message("fast copy only handles regular files"));
    }

    let (dfd, dname) = open_parent(to)?;
    let dst = rfs::openat(
        &dfd,
        dname.as_slice(),
        OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC,
        Mode::from_raw_mode(0o666),
    )
    .map_err(|e| errno_err(e, to))?;

    let result = copy_data(
        &src,
        &dst,
        st.st_size.max(0) as u64,
        from,
        to,
        fsync,
        cx,
        prog,
    );
    match result {
        Ok(n) => Ok(n),
        Err(e) => {
            drop(dst);
            let _ = rfs::unlinkat(&dfd, dname.as_slice(), AtFlags::empty());
            Err(e)
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn copy_data(
    src: &OwnedFd,
    dst: &OwnedFd,
    src_size: u64,
    src_path: &BPath,
    dst_path: &BPath,
    fsync: bool,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
) -> Result<u64, FsError> {
    // 1. Reflink.  Atomic with respect to the destination file: on failure the
    //    destination is still empty, so the next strategy starts at offset 0.
    if rfs::ioctl_ficlone(dst, src).is_ok() {
        prog(src_size);
        cx.check()?;
        if fsync {
            rfs::fsync(dst).map_err(|e| errno_err(e, dst_path))?;
        }
        return Ok(src_size);
    }

    // 2. Hole-aware copy.  Holes are skipped and the final size is restored
    //    with ftruncate, so a sparse source stays sparse on tmpfs/ext4/f2fs.
    match copy_sparse(src, dst, src_size, src_path, dst_path, cx, prog) {
        Ok(n) => {
            if fsync {
                rfs::fsync(dst).map_err(|e| errno_err(e, dst_path))?;
            }
            Ok(n)
        }
        Err(SparseFailure::Unsupported) => {
            // Restart from scratch with the dense strategies.
            rfs::ftruncate(dst, 0).map_err(|e| errno_err(e, dst_path))?;
            let n = copy_dense(src, dst, src_size, src_path, dst_path, cx, prog)?;
            if fsync {
                rfs::fsync(dst).map_err(|e| errno_err(e, dst_path))?;
            }
            Ok(n)
        }
        Err(SparseFailure::Failed(e)) => Err(e),
    }
}

enum SparseFailure {
    Unsupported,
    Failed(FsError),
}

impl From<FsError> for SparseFailure {
    fn from(e: FsError) -> Self {
        SparseFailure::Failed(e)
    }
}

fn copy_sparse(
    src: &OwnedFd,
    dst: &OwnedFd,
    size: u64,
    src_path: &BPath,
    dst_path: &BPath,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
) -> Result<u64, SparseFailure> {
    if size == 0 {
        return Ok(0);
    }
    let mut offset = 0u64;
    let mut data_bytes = 0u64;
    loop {
        cx.check()?;
        if offset >= size {
            break;
        }
        let data = match rfs::seek(src, SeekFrom::Data(offset)) {
            Ok(o) => o,
            Err(Errno::NXIO) => break, // only holes remain
            Err(e) if seek_unsupported(e) => return Err(SparseFailure::Unsupported),
            Err(e) => return Err(errno_err(e, src_path).into()),
        };
        if data >= size {
            break;
        }
        let hole = match rfs::seek(src, SeekFrom::Hole(data)) {
            Ok(o) => o.min(size),
            Err(Errno::NXIO) => size,
            Err(e) if seek_unsupported(e) => return Err(SparseFailure::Unsupported),
            Err(e) => return Err(errno_err(e, src_path).into()),
        };
        let end = hole.max(data);
        if end > data {
            let n = copy_range(src, dst, data, end - data, src_path, dst_path, cx, prog)?;
            data_bytes += n;
        }
        offset = if end > data { end } else { data + 1 };
    }
    rfs::ftruncate(dst, size).map_err(|e| errno_err(e, dst_path))?;
    // The hole bytes are logically copied too; make progress reach the
    // apparent size so the job's totals complete.
    if size > data_bytes {
        prog(size - data_bytes);
    }
    Ok(size)
}

/// Copy `len` bytes at `start` from `src` to the same offset in `dst`.
#[allow(clippy::too_many_arguments)]
fn copy_range(
    src: &OwnedFd,
    dst: &OwnedFd,
    start: u64,
    len: u64,
    src_path: &BPath,
    dst_path: &BPath,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
) -> Result<u64, SparseFailure> {
    rfs::seek(src, SeekFrom::Start(start)).map_err(|e| errno_err(e, src_path))?;
    rfs::seek(dst, SeekFrom::Start(start)).map_err(|e| errno_err(e, dst_path))?;
    let mut left = len;
    let mut done = 0u64;
    while left > 0 {
        cx.check()?;
        let chunk = left.min(CHUNK as u64) as usize;
        match rfs::copy_file_range(src, None, dst, None, chunk) {
            Ok(0) => {
                // Short source (it shrank): copy what is left is impossible.
                break;
            }
            Ok(n) => {
                done += n as u64;
                left -= n as u64;
                prog(n as u64);
            }
            Err(e) if e == Errno::INTR => continue,
            Err(e) if is_copy_fallback(e) => {
                let rest = left;
                let n = copy_range_sendfile(
                    src, dst, start + done, rest, src_path, dst_path, cx, prog,
                )?;
                done += n;
                break;
            }
            Err(e) => return Err(errno_err(e, dst_path).into()),
        }
    }
    Ok(done)
}

#[allow(clippy::too_many_arguments)]
fn copy_range_sendfile(
    src: &OwnedFd,
    dst: &OwnedFd,
    start: u64,
    len: u64,
    src_path: &BPath,
    dst_path: &BPath,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
) -> Result<u64, SparseFailure> {
    rfs::seek(src, SeekFrom::Start(start)).map_err(|e| errno_err(e, src_path))?;
    rfs::seek(dst, SeekFrom::Start(start)).map_err(|e| errno_err(e, dst_path))?;
    let mut left = len;
    let mut done = 0u64;
    while left > 0 {
        cx.check()?;
        let chunk = left.min(CHUNK as u64) as usize;
        match rfs::sendfile(dst, src, None, chunk) {
            Ok(0) => break,
            Ok(n) => {
                done += n as u64;
                left -= n as u64;
                prog(n as u64);
            }
            Err(e) if e == Errno::INTR => continue,
            Err(e) if is_copy_fallback(e) => {
                // Buffered fallback for the remaining range.
                let n = copy_range_buffered(
                    src, dst, start + done, left, src_path, dst_path, cx, prog,
                )?;
                done += n;
                break;
            }
            Err(e) => return Err(errno_err(e, dst_path).into()),
        }
    }
    Ok(done)
}

#[allow(clippy::too_many_arguments)]
fn copy_range_buffered(
    src: &OwnedFd,
    dst: &OwnedFd,
    start: u64,
    len: u64,
    src_path: &BPath,
    dst_path: &BPath,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
) -> Result<u64, SparseFailure> {
    rfs::seek(src, SeekFrom::Start(start)).map_err(|e| errno_err(e, src_path))?;
    rfs::seek(dst, SeekFrom::Start(start)).map_err(|e| errno_err(e, dst_path))?;
    let mut buf = vec![0u8; BUF];
    let mut left = len;
    let mut done = 0u64;
    while left > 0 {
        cx.check()?;
        let want = (left as usize).min(buf.len());
        let n = match rio::read(src, &mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e == Errno::INTR => continue,
            Err(e) => return Err(errno_err(e, src_path).into()),
        };
        let mut written = 0;
        while written < n {
            match rio::write(dst, &buf[written..n]) {
                Ok(0) => return Err(errno_err(Errno::NOSPC, dst_path).into()),
                Ok(w) => written += w,
                Err(e) if e == Errno::INTR => continue,
                Err(e) => return Err(errno_err(e, dst_path).into()),
            }
        }
        done += n as u64;
        left -= n as u64;
        prog(n as u64);
    }
    Ok(done)
}

/// Dense copy used when the filesystem cannot report data/hole extents.
fn copy_dense(
    src: &OwnedFd,
    dst: &OwnedFd,
    _size: u64,
    src_path: &BPath,
    dst_path: &BPath,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
) -> Result<u64, FsError> {
    rfs::seek(src, SeekFrom::Start(0)).map_err(|e| errno_err(e, src_path))?;
    rfs::seek(dst, SeekFrom::Start(0)).map_err(|e| errno_err(e, dst_path))?;

    let mut total = 0u64;
    let mut use_sendfile = false;
    loop {
        cx.check()?;
        match rfs::copy_file_range(src, None, dst, None, CHUNK) {
            Ok(0) => break,
            Ok(n) => {
                total += n as u64;
                prog(n as u64);
            }
            Err(e) if e == Errno::INTR => continue,
            Err(e) if total == 0 && is_copy_fallback(e) => {
                use_sendfile = true;
                break;
            }
            Err(e) => return Err(errno_err(e, dst_path)),
        }
    }
    if use_sendfile {
        loop {
            cx.check()?;
            match rfs::sendfile(dst, src, None, CHUNK) {
                Ok(0) => break,
                Ok(n) => {
                    total += n as u64;
                    prog(n as u64);
                }
                Err(e) if e == Errno::INTR => continue,
                Err(e) if total == 0 && is_copy_fallback(e) => break,
                Err(e) => return Err(errno_err(e, dst_path)),
            }
        }
        if total > 0 {
            return Ok(total);
        }
    }

    let mut buf = vec![0u8; BUF];
    loop {
        cx.check()?;
        let n = match rio::read(src, &mut buf[..]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e == Errno::INTR => continue,
            Err(e) => return Err(errno_err(e, src_path)),
        };
        let mut written = 0;
        while written < n {
            match rio::write(dst, &buf[written..n]) {
                Ok(0) => {
                    return Err(FsError::with_message(
                        fs_types::FsErrorKind::NoSpace,
                        "short write",
                    ))
                }
                Ok(w) => written += w,
                Err(e) if e == Errno::INTR => continue,
                Err(e) => return Err(errno_err(e, dst_path)),
            }
        }
        total += n as u64;
        prog(n as u64);
    }
    Ok(total)
}

/// fsync a directory.
pub fn sync_dir_impl(p: &BPath) -> Result<(), FsError> {
    let fd = crate::fsutil::open_dir_read(p)?;
    rfs::fsync(&fd).map_err(|e| errno_err(e, p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    use fs_backend::CancelToken;

    fn tmp() -> tempfile::TempDir {
        tempfile::Builder::new()
            .prefix("blazer-copy-")
            .tempdir_in(std::env::temp_dir())
            .unwrap()
    }

    fn bp(p: &std::path::Path) -> BPath {
        BPath::parse(p.to_str().unwrap().as_bytes()).unwrap()
    }

    #[test]
    fn pre_cancelled_copy_leaves_no_target() {
        let dir = tmp();
        let src = dir.path().join("src.bin");
        std::fs::write(&src, vec![1u8; 1024]).unwrap();
        let to_path = dir.path().join("dst.bin");
        let token = CancelToken::new();
        token.cancel();
        let cx = OpCtx::new(&token);
        let e = copy_file_fast(&bp(&src), &bp(&to_path), true, &cx, &mut |_| {}).unwrap_err();
        assert!(e.is_interrupted());
        assert!(!to_path.exists());
    }

    #[test]
    fn cancel_after_first_chunk_removes_target() {
        let dir = tmp();
        let src = dir.path().join("big.bin");
        let mut f = std::fs::File::create(&src).unwrap();
        f.write_all(&vec![0x5a; 40 * 1024 * 1024]).unwrap();
        drop(f);
        let to_path = dir.path().join("big-copy.bin");

        let token = CancelToken::new();
        let t2 = token.clone();
        let cx = OpCtx::new(&token);
        let mut cancelled = false;
        let e = copy_file_fast(&bp(&src), &bp(&to_path), true, &cx, &mut |d| {
            if d > 0 && !cancelled {
                cancelled = true;
                t2.cancel();
            }
        })
        .unwrap_err();
        assert!(e.is_interrupted());
        assert!(!to_path.exists(), "partial target must be removed");
    }

    #[test]
    fn copies_file_and_refuses_existing_target() {
        let dir = tmp();
        let src = dir.path().join("src.bin");
        let data: Vec<u8> = (0..4_000_000u32).map(|i| (i % 251) as u8).collect();
        std::fs::write(&src, &data).unwrap();
        let to_path = dir.path().join("dst.bin");

        let token = CancelToken::new();
        let cx = OpCtx::new(&token);
        let n = copy_file_fast(&bp(&src), &bp(&to_path), true, &cx, &mut |_| {}).unwrap();
        assert_eq!(n, data.len() as u64);
        assert_eq!(std::fs::read(&to_path).unwrap(), data);

        let e = copy_file_fast(&bp(&src), &bp(&to_path), false, &cx, &mut |_| {}).unwrap_err();
        assert!(e.is_exists());
    }
}
