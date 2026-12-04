//! Small syscall helpers shared by the backend, the fast copy and the watcher.
//!
//! Every path operation is parent-directory-relative.  The parent is reached by
//! walking one component at a time with `openat`, so a path longer than
//! `PATH_MAX` works: each syscall only ever sees a single name.
//!
//! Intermediate components are opened `O_PATH`: the kernel's own path walk only
//! needs search (`x`) permission, and requiring read on every ancestor made
//! whole subtrees unreachable on Android (W2).  `O_RDONLY` is used only for a
//! directory that is actually read with `getdents`.

use std::ffi::CStr;
use std::os::fd::AsRawFd;

use fs_types::{BPath, FileKey, FileKind, FsError, Stat};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{self as rfs, AtFlags, Mode, OFlags, Stat as RStat, Statx, StatxFlags};
use rustix::io::Errno;

pub fn errno_err(e: Errno, p: &BPath) -> FsError {
    FsError::from_errno(e.raw_os_error(), Some(p.clone()))
}

pub fn io_err(e: std::io::Error, p: &BPath) -> FsError {
    FsError::from_io(&e, Some(p.clone()))
}

pub fn kind_from_mode(mode: u32) -> FileKind {
    match mode & 0o170000 {
        0o040000 => FileKind::Dir,
        0o100000 => FileKind::File,
        0o120000 => FileKind::Symlink,
        0o010000 => FileKind::Fifo,
        0o140000 => FileKind::Socket,
        0o020000 => FileKind::Chr,
        0o060000 => FileKind::Blk,
        _ => FileKind::Unknown,
    }
}

pub fn ns(sec: i64, nsec: u32) -> i64 {
    sec.saturating_mul(1_000_000_000)
        .saturating_add(nsec as i64)
}

/// The device number exactly as `stat(2)`'s `st_dev` (glibc/bionic
/// `makedev`), so a key from statx equals one from `stat`/std metadata.
/// (It used to be `major << 32 | minor`, which only matched while the major
/// was 0: on the phone `/data` is 254:53, and sorter undo refused every
/// restore as "changed since".)
pub fn dev_key(major: u32, minor: u32) -> u64 {
    let (ma, mi) = (major as u64, minor as u64);
    ((ma & 0xffff_f000) << 32) | ((ma & 0x0000_0fff) << 8) | ((mi & 0xffff_ff00) << 12) | (mi & 0x0000_00ff)
}

#[cfg(test)]
mod dev_key_tests {
    #[test]
    fn statx_keys_match_stat_keys() {
        use std::os::unix::fs::MetadataExt;
        // the phone's /data: 254:53 is st_dev 65077
        assert_eq!(super::dev_key(254, 53), 65077);
        assert_eq!(super::dev_key(0, 42), 42);
        assert_eq!(super::dev_key(0x12345, 0x6789a), libc_makedev(0x12345, 0x6789a));
        let m = std::fs::metadata("/").unwrap();
        let dev = m.dev();
        let (ma, mi) = (((dev >> 32) & 0xffff_f000) | ((dev >> 8) & 0xfff), ((dev >> 12) & 0xffff_ff00) | (dev & 0xff));
        assert_eq!(super::dev_key(ma as u32, mi as u32), dev);
    }

    fn libc_makedev(ma: u64, mi: u64) -> u64 {
        ((ma & 0xffff_f000) << 32) | ((ma & 0xfff) << 8) | ((mi & 0xffff_ff00) << 12) | (mi & 0xff)
    }
}

pub fn stat_from_statx(sx: &Statx) -> Stat {
    let mode = sx.stx_mode as u32;
    Stat {
        kind: kind_from_mode(mode),
        size: sx.stx_size,
        blocks: Some(sx.stx_blocks.saturating_mul(512)),
        mode: Some(mode),
        uid: Some(sx.stx_uid),
        gid: Some(sx.stx_gid),
        mtime_ns: Some(ns(sx.stx_mtime.tv_sec, sx.stx_mtime.tv_nsec)),
        atime_ns: Some(ns(sx.stx_atime.tv_sec, sx.stx_atime.tv_nsec)),
        btime_ns: if sx.stx_mask & StatxFlags::BTIME.bits() != 0 {
            Some(ns(sx.stx_btime.tv_sec, sx.stx_btime.tv_nsec))
        } else {
            None
        },
        ctime_ns: Some(ns(sx.stx_ctime.tv_sec, sx.stx_ctime.tv_nsec)),
        key: Some(FileKey::new(
            dev_key(sx.stx_dev_major, sx.stx_dev_minor),
            sx.stx_ino,
        )),
        nlink: Some(sx.stx_nlink),
        flags: fs_types::StatFlags::empty(),
        selinux: None,
        mime_hint: None,
    }
}

#[allow(clippy::unnecessary_cast)] // the field types differ on aarch64 vs x86_64
pub fn stat_from_stat(st: &RStat) -> Stat {
    let mode = st.st_mode as u32;
    Stat {
        kind: kind_from_mode(mode),
        size: st.st_size.max(0) as u64,
        blocks: Some((st.st_blocks as u64).saturating_mul(512)),
        mode: Some(mode),
        uid: Some(st.st_uid as u32),
        gid: Some(st.st_gid as u32),
        mtime_ns: Some(ns(st.st_mtime as i64, st.st_mtime_nsec as u32)),
        atime_ns: Some(ns(st.st_atime as i64, st.st_atime_nsec as u32)),
        btime_ns: None,
        ctime_ns: Some(ns(st.st_ctime as i64, st.st_ctime_nsec as u32)),
        key: Some(FileKey::new(st.st_dev, st.st_ino)),
        nlink: Some(st.st_nlink as u32),
        flags: fs_types::StatFlags::empty(),
        selinux: None,
        mime_hint: None,
    }
}

fn path_flags() -> OFlags {
    OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC
}

fn read_dir_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC
}

pub fn open_root_search() -> Result<OwnedFd, Errno> {
    rfs::openat(rfs::CWD, &b"/"[..], path_flags(), Mode::empty())
}

pub fn open_root_read() -> Result<OwnedFd, Errno> {
    rfs::openat(rfs::CWD, &b"/"[..], read_dir_flags(), Mode::empty())
}

/// Open a directory for `*at` use only (`O_PATH`): needs search permission on
/// the ancestors, not read.
pub fn open_dir_search(p: &BPath) -> Result<OwnedFd, FsError> {
    let mut fd = open_root_search().map_err(|e| errno_err(e, p))?;
    for seg in p.segments() {
        fd = rfs::openat(&fd, seg.as_slice(), path_flags(), Mode::empty())
            .map_err(|e| errno_err(e, p))?;
    }
    Ok(fd)
}

/// Open a directory for `getdents` (`O_RDONLY`) after an O_PATH walk of its
/// ancestors.
pub fn open_dir_read(p: &BPath) -> Result<OwnedFd, FsError> {
    if p.is_root() {
        return open_root_read().map_err(|e| errno_err(e, p));
    }
    let (parent, name) = open_parent(p)?;
    rfs::openat(&parent, name.as_slice(), read_dir_flags(), Mode::empty())
        .map_err(|e| errno_err(e, p))
}

/// Open a directory without following a final symlink (`O_NOFOLLOW`).
pub fn open_dir_nofollow(p: &BPath) -> Result<OwnedFd, FsError> {
    if p.is_root() {
        return open_root_read().map_err(|e| errno_err(e, p));
    }
    let (parent, name) = open_parent(p)?;
    rfs::openat(
        &parent,
        name.as_slice(),
        read_dir_flags() | OFlags::NOFOLLOW,
        Mode::empty(),
    )
    .map_err(|e| errno_err(e, p))
}

/// Parent directory fd plus the final component.  The parent is an `O_PATH` fd,
/// which every `*at` syscall accepts.
pub fn open_parent(p: &BPath) -> Result<(OwnedFd, Vec<u8>), FsError> {
    let name = p
        .file_name()
        .ok_or_else(|| FsError::invalid_name("the root has no parent"))?
        .to_vec();
    let parent = p
        .parent()
        .ok_or_else(|| FsError::invalid_name("the root has no parent"))?;
    Ok((open_dir_search(&parent)?, name))
}

/// Directory fd + final component, using `/` for the root itself.
pub fn open_node(p: &BPath) -> Result<(OwnedFd, Vec<u8>), FsError> {
    if p.is_root() {
        Ok((open_root_search().map_err(|e| errno_err(e, p))?, b"/".to_vec()))
    } else {
        open_parent(p)
    }
}

/// An `O_PATH` fd for a node, following or not following a final symlink.
pub fn open_node_opath(p: &BPath, follow: bool) -> Result<OwnedFd, FsError> {
    let (dirfd, name) = open_node(p)?;
    let mut flags = OFlags::PATH | OFlags::CLOEXEC;
    if !follow {
        flags |= OFlags::NOFOLLOW;
    }
    rfs::openat(&dirfd, name.as_slice(), flags, Mode::empty()).map_err(|e| errno_err(e, p))
}

/// `/proc/self/fd/N`, the addressable form of an fd for path-only syscalls
/// (chown, xattr, linkat) without breaking the `*at` design or `PATH_MAX`.
pub fn fd_path(fd: &OwnedFd) -> Vec<u8> {
    format!("/proc/self/fd/{}", fd.as_fd().as_raw_fd()).into_bytes()
}

pub fn cstr_bytes(c: &CStr) -> Vec<u8> {
    c.to_bytes().to_vec()
}

/// The file kind of an already-open node.
pub fn kind_of_fd(fd: &OwnedFd) -> Result<FileKind, Errno> {
    let st = rfs::fstat(fd)?;
    Ok(kind_from_mode(st.st_mode))
}

/// The (dev, ino) of an already-open node.
pub fn key_of_fd(fd: &OwnedFd) -> Result<FileKey, Errno> {
    let st = rfs::fstat(fd)?;
    Ok(FileKey::new(st.st_dev as u64, st.st_ino as u64))
}

/// Refuse to open anything whose read or write would block or have side
/// effects: FIFOs block, devices are not files.
pub fn check_openable(fd_dir: &OwnedFd, name: &[u8], p: &BPath) -> Result<(), FsError> {
    let st = match rfs::statat(fd_dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        Err(e) if e == Errno::NOENT => return Ok(()),
        Err(e) => return Err(errno_err(e, p)),
    };
    let kind = kind_from_mode(st.st_mode);
    let kind = if kind == FileKind::Symlink {
        match rfs::statat(fd_dir, name, AtFlags::empty()) {
            Ok(t) => kind_from_mode(t.st_mode),
            Err(_) => return Ok(()), // dangling link: open will fail cleanly
        }
    } else {
        kind
    };
    match kind {
        FileKind::Dir => Err(FsError::at(fs_types::FsErrorKind::IsDir, Some(p.clone()))),
        FileKind::Fifo | FileKind::Socket | FileKind::Chr | FileKind::Blk => Err(FsError::at(
            fs_types::FsErrorKind::NotSupported,
            Some(p.clone()),
        )
        .message("refusing to open a special file")),
        _ => Ok(()),
    }
}

pub fn mode_from(raw: u32) -> Mode {
    Mode::from_raw_mode(raw & 0o7777)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_mapping() {
        assert_eq!(kind_from_mode(0o100644), FileKind::File);
        assert_eq!(kind_from_mode(0o040755), FileKind::Dir);
        assert_eq!(kind_from_mode(0o120777), FileKind::Symlink);
        assert_eq!(kind_from_mode(0o010600), FileKind::Fifo);
        assert_eq!(kind_from_mode(0o140600), FileKind::Socket);
        assert_eq!(kind_from_mode(0o020600), FileKind::Chr);
        assert_eq!(kind_from_mode(0o060600), FileKind::Blk);
        assert_eq!(kind_from_mode(0), FileKind::Unknown);
    }

    #[test]
    fn times_are_nanoseconds() {
        assert_eq!(ns(1, 2), 1_000_000_002);
        assert_eq!(ns(-1, 999_999_999), -1);
    }

    #[test]
    fn fd_path_is_procfs() {
        let fd = open_root_search().unwrap();
        let p = fd_path(&fd);
        assert!(p.starts_with(b"/proc/self/fd/"));
    }
}
