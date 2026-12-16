//! `LocalBackend`: POSIX local filesystem on rustix.
//!
//! - every operation is `*at` relative to a directory fd reached one path
//!   component at a time with `O_PATH` (search permission), so paths longer
//!   than `PATH_MAX` work and search-only ancestors are enough;
//! - listing is `getdents64` + `statx`/`fstatat` per entry, with per-entry
//!   errors instead of dropping entries;
//! - symlinks are never followed on delete; recursive removal walks directory
//!   fds opened with `O_NOFOLLOW` and verifies (dev, ino) at every step;
//! - the fast copy path is in [`crate::copy`];
//! - inotify watching with diff output is in [`crate::watcher`].

use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::fs::FileExt;
use std::ops::ControlFlow;
use std::sync::{Arc, Mutex};

use fs_backend::{
    Backend, CancelToken, DirEntry, OpCtx, ReadHandle, RenameFlags, SetAttrs, TreeErrorAction,
    WatchGuard, WatchSink, WriteHandle, WriteOpts,
};
use fs_types::FsErrorKind as FsErrorType;
use fs_types::{
    BPath, Caps, FsError, FsErrorKind, FsInfo, FileKey, FileKind, Stat, StatFlags, TimeSpec,
};
use rustix::fd::OwnedFd;
use rustix::fs::{
    self as rfs, AtFlags, Dir, Mode, OFlags, RenameFlags as RRenameFlags, StatxFlags,
};
use rustix::io::Errno;

use crate::fsutil::{
    check_openable, errno_err, fd_path, key_of_fd, kind_from_mode, open_dir_read,
    open_dir_search, open_node, open_node_opath, open_parent, stat_from_stat, stat_from_statx,
};
use crate::mounts::MountCache;

#[derive(Default)]
#[allow(clippy::type_complexity)]
struct Inner {
    mounts: Mutex<MountCache>,
    /// Test-only hook: called at the start of each `remove_tree` visit so a
    /// regression test can swap a component between the stat and the open.
    #[cfg(test)]
    remove_hook: Mutex<Option<Box<dyn Fn(&BPath) + Send + Sync>>>,
}

/// The local filesystem backend.  Cheap to clone (all state is in an `Arc`).
#[derive(Clone, Default)]
pub struct LocalBackend {
    inner: Arc<Inner>,
}

impl LocalBackend {
    pub fn new() -> Self {
        Self::default()
    }

    fn stat_any(
        &self,
        dirfd: &OwnedFd,
        name: &[u8],
        follow: bool,
        p: &BPath,
    ) -> Result<Stat, FsError> {
        let flags = if follow {
            AtFlags::empty()
        } else {
            AtFlags::SYMLINK_NOFOLLOW
        };
        match rfs::statx(
            dirfd,
            name,
            flags,
            StatxFlags::BASIC_STATS | StatxFlags::BTIME,
        ) {
            Ok(sx) => Ok(stat_from_statx(&sx)),
            Err(Errno::NOSYS) | Err(Errno::INVAL) | Err(Errno::PERM) => {
                let st = rfs::statat(dirfd, name, flags).map_err(|e| errno_err(e, p))?;
                Ok(stat_from_stat(&st))
            }
            Err(e) => Err(errno_err(e, p)),
        }
    }

    /// Read the entries of a directory into a `Vec`, without following links.
    pub fn list_entries(&self, dir: &BPath, cx: &OpCtx<'_>) -> Result<Vec<DirEntry>, FsError> {
        let mut out = Vec::new();
        self.list(dir, cx, &mut |e| {
            out.push(e);
            ControlFlow::Continue(())
        })?;
        Ok(out)
    }

    #[cfg(test)]
    pub(crate) fn set_remove_hook(&self, f: Box<dyn Fn(&BPath) + Send + Sync>) {
        *self.inner.remove_hook.lock().unwrap() = Some(f);
    }

    /// The value of the `security.selinux` xattr, if readable.
    pub fn selinux_label(&self, p: &BPath, follow: bool, cx: &OpCtx<'_>) -> Option<Vec<u8>> {
        self.get_xattr(p, b"security.selinux", follow, cx).ok()
    }

    /// The kernel's canonical path for an existing node (through all symlinks).
    /// Uses `O_PATH` + `/proc/self/fd`, so it needs only search permission.
    pub fn canonical_path(&self, p: &BPath) -> Option<Vec<u8>> {
        let (dirfd, name) = open_node(p).ok()?;
        let fd = rfs::openat(
            &dirfd,
            name.as_slice(),
            OFlags::PATH | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .ok()?;
        let link = fd_path(&fd);
        let c = rfs::readlink(link.as_slice(), Vec::new()).ok()?;
        Some(c.to_bytes().to_vec())
    }

    fn read_only_at(&self, at: &BPath) -> bool {
        let mut cache = self.inner.mounts.lock().unwrap();
        cache.refresh_if_stale();
        if let Some(canon) = self.canonical_path(at) {
            return cache.get().is_read_only_resolved(&canon);
        }
        // The node may not exist (yet): fall back to its device number.
        let token = CancelToken::new();
        let cx = OpCtx::new(&token);
        match self.stat(at, true, &cx) {
            Ok(st) => match st.key {
                Some(k) => cache.get().is_read_only_dev(k.a),
                None => false,
            },
            Err(_) => false,
        }
    }

    /// Remove one entry through an already-open parent fd, never following a
    /// final symlink.  Returns whether something was removed.
    fn unlink_entry(
        &self,
        dirfd: &OwnedFd,
        name: &[u8],
        path: &BPath,
        is_dir: bool,
    ) -> Result<bool, FsError> {
        let flags = if is_dir { AtFlags::REMOVEDIR } else { AtFlags::empty() };
        match rfs::unlinkat(dirfd, name, flags) {
            Ok(()) => Ok(true),
            Err(e) if e == Errno::NOENT => Ok(false),
            Err(e) => Err(errno_err(e, path)),
        }
    }

    fn same_key_at(&self, a: (&OwnedFd, &[u8]), b: (&OwnedFd, &[u8])) -> bool {
        let (afd, an) = a;
        let (bfd, bn) = b;
        let sa = rfs::statat(afd, an, AtFlags::SYMLINK_NOFOLLOW).ok();
        let sb = rfs::statat(bfd, bn, AtFlags::SYMLINK_NOFOLLOW).ok();
        match (sa, sb) {
            (Some(x), Some(y)) => x.st_dev == y.st_dev && x.st_ino == y.st_ino,
            _ => false,
        }
    }
}

/// Test switch for the no-replace rename tiers (see `rename`): 0 = normal,
/// 1 = behave as if renameat2 flags were unsupported (link + unlink next),
/// 2 = as if hard links were unsupported too (check + rename).
static NOREPLACE_FALLBACK: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// Tests only: force a no-replace fallback tier for every rename of this
/// process (0 restores the normal behaviour).
#[doc(hidden)]
pub fn force_noreplace_fallback(tier: u8) {
    NOREPLACE_FALLBACK.store(tier, std::sync::atomic::Ordering::SeqCst);
}

fn noreplace_fallback_forced() -> u8 {
    NOREPLACE_FALLBACK.load(std::sync::atomic::Ordering::Relaxed)
}

type LinkHook = Box<dyn Fn() + Send + Sync>;
static AFTER_LINK_HOOK: std::sync::Mutex<Option<LinkHook>> = std::sync::Mutex::new(None);

/// Tests only: runs right after the link step of a link + unlink rename
/// succeeded (to model a race between the two syscalls).  `None` removes it.
#[doc(hidden)]
pub fn set_after_link_hook(hook: Option<LinkHook>) {
    *AFTER_LINK_HOOK.lock().unwrap_or_else(|e| e.into_inner()) = hook;
}

/// Tier 2 of a no-replace rename: `link(from, to)` (fails EEXIST, atomically,
/// when `to` is taken), then `unlink(from)`.  Regular files only.  `None` when
/// this filesystem cannot do it (no hard links, or `to` taken: the caller's
/// next tier decides, which also knows the case-only and same-file cases).
fn link_then_unlink(
    from: (&OwnedFd, &[u8]),
    to: (&OwnedFd, &[u8]),
    from_path: &BPath,
) -> Option<Result<(), FsError>> {
    let st = rfs::statat(from.0, from.1, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    if kind_from_mode(st.st_mode) != FileKind::File {
        return None;
    }
    if rfs::linkat(from.0, from.1, to.0, to.1, AtFlags::empty()).is_err() {
        return None;
    }
    if let Some(hook) = AFTER_LINK_HOOK.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        hook();
    }
    match rfs::unlinkat(from.0, from.1, AtFlags::empty()) {
        Ok(()) => Some(Ok(())),
        Err(e) => {
            // Never leave the file under two names: take our new link away
            // again (only if it is still our file).
            if let Ok(t) = rfs::statat(to.0, to.1, AtFlags::SYMLINK_NOFOLLOW) {
                if t.st_dev == st.st_dev && t.st_ino == st.st_ino {
                    let _ = rfs::unlinkat(to.0, to.1, AtFlags::empty());
                }
            }
            Some(Err(errno_err(e, from_path)))
        }
    }
}

/// `caseren`'s operations inside one directory fd.
struct DirOps<'a> {
    dir: &'a OwnedFd,
}

impl fs_backend::caseren::CaseRenameOps for DirOps<'_> {
    type Error = Errno;

    fn rename(&mut self, from: &[u8], to: &[u8]) -> Result<(), Errno> {
        rfs::renameat(self.dir, from, self.dir, to)
    }

    fn rename_noreplace(&mut self, from: &[u8], to: &[u8]) -> Result<(), Errno> {
        match rfs::renameat_with(self.dir, from, self.dir, to, RRenameFlags::NOREPLACE) {
            Err(Errno::INVAL) | Err(Errno::NOSYS) => {
                // FUSE / old kernels: pre-check (the names here are a unique
                // temp and the old spelling, which nobody else creates).
                match rfs::statat(self.dir, to, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(_) => Err(Errno::EXIST),
                    Err(Errno::NOENT) => rfs::renameat(self.dir, from, self.dir, to),
                    Err(e) => Err(e),
                }
            }
            r => r,
        }
    }

    fn has_exact(&mut self, name: &[u8]) -> Result<bool, Errno> {
        // `dir` is an O_PATH fd, which cannot be read: open the folder itself.
        let readable = rfs::openat(
            self.dir,
            c".",
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        for e in Dir::read_from(&readable)? {
            if e?.file_name().to_bytes() == name {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// Round-3 item 2, review fix: put a case-rename temporary that a crash left
/// between the two steps (`.blazer-case-<pid>-<seq>-<original>`, see
/// `fs_backend::caseren`) back under its original name, when that name is
/// free and no case rename still uses it.  Only names of exactly our format
/// with the whole original name in them are touched.  Returns the original
/// name when the file was put back.  Best effort: any failure leaves the file
/// where it is.
fn recover_case_temp(dir: &OwnedFd, name: &[u8]) -> Option<Vec<u8>> {
    use fs_backend::caseren::{may_recover, parse_case_temp, CaseRenameOps};
    if !name.starts_with(fs_backend::caseren::CASE_TEMP_PREFIX) {
        return None;
    }
    let t = parse_case_temp(name)?;
    let original = t.original.clone()?;
    if !may_recover(name, &t) {
        return None;
    }
    match rfs::statat(dir, original.as_slice(), AtFlags::SYMLINK_NOFOLLOW) {
        Err(Errno::NOENT) => {}
        _ => return None,
    }
    DirOps { dir }.rename_noreplace(name, &original).ok()?;
    Some(original)
}

/// [`recover_case_temp`] for every entry of one folder (a case rename runs
/// it on its folder first).
fn recover_case_temps_in(dir: &OwnedFd) {
    let Ok(readable) = rfs::openat(dir, c".", OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC, Mode::empty())
    else {
        return;
    };
    let Ok(entries) = Dir::read_from(&readable) else {
        return;
    };
    let stranded: Vec<Vec<u8>> = entries
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_bytes().to_vec())
        .filter(|n| n.starts_with(fs_backend::caseren::CASE_TEMP_PREFIX))
        .collect();
    for n in stranded {
        recover_case_temp(dir, &n);
    }
}

impl Backend for LocalBackend {
    fn caps(&self, at: &BPath) -> Caps {
        let mut c = Caps::SYMLINKS
            | Caps::HARDLINKS
            | Caps::POSIX_MODE
            | Caps::OWNERSHIP
            | Caps::XATTR
            | Caps::SELINUX
            | Caps::SET_MTIME
            | Caps::SET_ATIME
            | Caps::RANDOM_READ
            | Caps::RANDOM_WRITE
            | Caps::TRUNCATE_NONZERO
            | Caps::RENAME_REPLACES
            | Caps::RENAME_NOREPLACE
            | Caps::SERVER_COPY
            | Caps::NATIVE_WATCH
            | Caps::SEEKABLE;
        if self.read_only_at(at) {
            c.insert(Caps::READ_ONLY);
        }
        c
    }

    fn stat(&self, p: &BPath, follow: bool, _cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        let (dirfd, name) = open_node(p)?;
        self.stat_any(&dirfd, &name, follow, p)
    }

    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> ControlFlow<()>,
    ) -> Result<(), FsError> {
        cx.check()?;
        let dirfd = open_dir_read(dir)?;
        let d = Dir::read_from(&dirfd).map_err(|e| errno_err(e, dir))?;
        let mut seen = 0usize;
        // Names a recovered case-rename temporary was put back under: the
        // rest of this readdir may show the new name again.
        let mut recovered: Vec<Vec<u8>> = Vec::new();
        for item in d {
            seen += 1;
            if seen % 256 == 0 {
                cx.check()?;
            }
            let ent = item.map_err(|e| errno_err(e, dir))?;
            let mut name = ent.file_name().to_bytes().to_vec();
            if name == b"." || name == b".." {
                continue;
            }
            if recovered.contains(&name) {
                continue;
            }
            if let Some(original) = recover_case_temp(&dirfd, &name) {
                recovered.push(original.clone());
                name = original;
            }
            let entry_path = dir.join(&name).unwrap_or_else(|_| dir.clone());

            let stat = match self.stat_any(&dirfd, &name, false, &entry_path) {
                Ok(s) => s,
                Err(e) => {
                    let mut de = DirEntry::errored(
                        name,
                        FsError {
                            kind: FsErrorKind::EntryUnreadable,
                            path: Some(entry_path),
                            other: None,
                            message: e.to_string(),
                            detail: fs_types::ErrorDetail::None,
                        },
                    );
                    de.stat.kind = FileKind::Unknown;
                    if sink(de).is_break() {
                        break;
                    }
                    continue;
                }
            };

            let mut de = DirEntry::new(name.clone(), stat);
            if de.stat.kind == FileKind::Symlink {
                if let Ok(c) = rfs::readlinkat(&dirfd, name.as_slice(), Vec::new()) {
                    de.link_target = Some(c.to_bytes().to_vec());
                }
                de.target_stat = self.stat_any(&dirfd, &name, true, &entry_path).ok();
            }
            if sink(de).is_break() {
                break;
            }
        }
        Ok(())
    }

    fn read_link(&self, p: &BPath, _cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        let (dirfd, name) = open_node(p)?;
        let c = rfs::readlinkat(&dirfd, name.as_slice(), Vec::new()).map_err(|e| errno_err(e, p))?;
        Ok(c.to_bytes().to_vec())
    }

    fn open_read(&self, p: &BPath, _cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        let (dirfd, name) = open_node(p)?;
        check_openable(&dirfd, &name, p)?;
        // O_NONBLOCK: a FIFO swapped in after the check must not block the
        // worker forever (R4).  O_NOCTTY: never acquire a controlling tty.
        let fd = rfs::openat(
            &dirfd,
            name.as_slice(),
            OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY,
            Mode::empty(),
        )
        .map_err(|e| errno_err(e, p))?;
        let st = rfs::fstat(&fd).map_err(|e| errno_err(e, p))?;
        match kind_from_mode(st.st_mode) {
            FileKind::File => {}
            FileKind::Dir => return Err(FsError::at(FsErrorKind::IsDir, Some(p.clone()))),
            _ => {
                return Err(FsError::at(FsErrorKind::NotSupported, Some(p.clone()))
                    .message("refusing to read a special file"))
            }
        }
        clear_nonblocking(&fd, p)?;
        Ok(Box::new(LocalRead { file: File::from(fd) }))
    }

    fn open_write(
        &self,
        p: &BPath,
        o: WriteOpts,
        _cx: &OpCtx<'_>,
    ) -> Result<Box<dyn WriteHandle>, FsError> {
        let (dirfd, name) = open_node(p)?;
        check_openable(&dirfd, &name, p)?;
        let mut flags =
            OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY;
        match o.create {
            fs_backend::Create::Never => {}
            fs_backend::Create::IfMissing => flags |= OFlags::CREATE,
            fs_backend::Create::Exclusive => flags |= OFlags::CREATE | OFlags::EXCL,
        }
        if o.truncate {
            flags |= OFlags::TRUNC;
        }
        if o.append {
            flags |= OFlags::APPEND;
        }
        let fd = rfs::openat(
            &dirfd,
            name.as_slice(),
            flags,
            crate::fsutil::mode_from(o.mode.unwrap_or(0o666)),
        )
        .map_err(|e| errno_err(e, p))?;
        let st = rfs::fstat(&fd).map_err(|e| errno_err(e, p))?;
        if !kind_from_mode(st.st_mode).is_regular() {
            return Err(FsError::at(FsErrorKind::NotSupported, Some(p.clone()))
                .message("refusing to write a non-regular file"));
        }
        clear_nonblocking(&fd, p)?;
        Ok(Box::new(LocalWrite { file: File::from(fd), append: o.append }))
    }

    fn mkdir(&self, p: &BPath, mode: Option<u32>, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        let (dirfd, name) = open_parent(p)?;
        rfs::mkdirat(&dirfd, name.as_slice(), crate::fsutil::mode_from(mode.unwrap_or(0o777)))
            .map_err(|e| errno_err(e, p))
    }

    fn remove(&self, p: &BPath, is_dir: bool, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        let (dirfd, name) = open_parent(p)?;
        self.unlink_entry(&dirfd, &name, p, is_dir).map(|_| ())
    }

    fn write_beneath(
        &self,
        root: &BPath,
        segments: &[Vec<u8>],
        kind: FileKind,
        mode: Option<u32>,
        link_target: Option<&[u8]>,
        replace: bool,
        reader: Option<&mut dyn std::io::Read>,
        cx: &OpCtx<'_>,
        prog: &mut dyn FnMut(u64),
    ) -> Result<(), FsError> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static TMP: AtomicU64 = AtomicU64::new(0);
        cx.check()?;
        if segments.is_empty() {
            return Err(FsError::invalid_name("empty extraction path"));
        }
        for s in segments {
            if s.is_empty() || s == b"." || s == b".." || s.contains(&b'/') || s.contains(&0) {
                return Err(FsError::invalid_name("unsafe extraction component"));
            }
        }
        let rootfd = open_dir_search(root)?;
        let mut fd = rfs::openat(
            &rootfd,
            &b"."[..],
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )
        .map_err(|e| errno_err(e, root))?;
        for seg in &segments[..segments.len() - 1] {
            let name = seg.as_slice();
            let opened = rfs::openat(
                &fd,
                name,
                OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                Mode::empty(),
            );
            fd = match opened {
                Ok(next) => next,
                Err(Errno::NOENT) => {
                    rfs::mkdirat(&fd, name, Mode::from_raw_mode(0o755))
                        .map_err(|e| errno_err(e, root))?;
                    rfs::openat(
                        &fd,
                        name,
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC,
                        Mode::empty(),
                    )
                    .map_err(|e| errno_err(e, root))?
                }
                Err(e) => return Err(errno_err(e, root)),
            };
        }
        let name = segments.last().expect("non-empty");
        let dir_mode = Mode::from_raw_mode((mode.unwrap_or(0o755) & 0o777) | 0o700);
        match kind {
            FileKind::Dir => match rfs::mkdirat(&fd, name.as_slice(), dir_mode) {
                Ok(()) => Ok(()),
                Err(Errno::EXIST) => {
                    let st = rfs::statat(&fd, name.as_slice(), AtFlags::SYMLINK_NOFOLLOW)
                        .map_err(|e| errno_err(e, root))?;
                    if kind_from_mode(st.st_mode) == FileKind::Dir {
                        Ok(())
                    } else {
                        Err(FsError::at(FsErrorType::NotDir, Some(root.clone())))
                    }
                }
                Err(e) => Err(errno_err(e, root)),
            },
            FileKind::Symlink => {
                let target = link_target.ok_or_else(|| {
                    FsError::at(FsErrorType::InvalidName, Some(root.clone()))
                        .message("missing symlink target")
                })?;
                if replace {
                    let seq = TMP.fetch_add(1, Ordering::Relaxed);
                    let tmp = format!(".blazer-tmp-{}-{}", std::process::id(), seq);
                    let tmp_b = tmp.as_bytes();
                    let _ = rfs::unlinkat(&fd, tmp_b, AtFlags::empty());
                    if let Err(e) = rfs::symlinkat(target, &fd, tmp_b) {
                        return Err(errno_err(e, root));
                    }
                    if let Err(e) = rfs::renameat(&fd, tmp_b, &fd, name.as_slice()) {
                        let _ = rfs::unlinkat(&fd, tmp_b, AtFlags::empty());
                        return Err(errno_err(e, root));
                    }
                } else {
                    rfs::symlinkat(target, &fd, name.as_slice()).map_err(|e| errno_err(e, root))?;
                }
                Ok(())
            }
            FileKind::File => {
                let seq = TMP.fetch_add(1, Ordering::Relaxed);
                let tmp = format!(".blazer-tmp-{}-{}", std::process::id(), seq);
                let tmp_b = tmp.as_bytes();
                let write_name = if replace { tmp_b } else { name.as_slice() };
                let file_mode = Mode::from_raw_mode((mode.unwrap_or(0o644) & 0o777) | 0o600);
                let out = match rfs::openat(
                    &fd,
                    write_name,
                    OFlags::WRONLY | OFlags::CREATE | OFlags::EXCL | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                    file_mode,
                ) {
                    Ok(fd) => fd,
                    Err(e) => return Err(errno_err(e, root)),
                };
                let result = (|| -> Result<(), FsError> {
                    let r = reader.ok_or_else(|| {
                        FsError::at(FsErrorType::InvalidName, Some(root.clone()))
                            .message("missing file data")
                    })?;
                    let mut buf = vec![0u8; 64 * 1024];
                    loop {
                        cx.check()?;
                        let n = r.read(&mut buf).map_err(|e| FsError::from_io(&e, Some(root.clone())))?;
                        if n == 0 {
                            break;
                        }
                        let mut off = 0;
                        while off < n {
                            match rustix::io::write(&out, &buf[off..n]) {
                                Ok(0) => {
                                    return Err(FsError::with_message(FsErrorType::NoSpace, "short write"))
                                }
                                Ok(w) => off += w,
                                Err(e) if e == Errno::INTR => continue,
                                Err(e) => return Err(errno_err(e, root)),
                            }
                        }
                        prog(n as u64);
                    }
                    rfs::fsync(&out).map_err(|e| errno_err(e, root))?;
                    Ok(())
                })();
                drop(out);
                match result {
                    Ok(()) => {}
                    Err(e) => {
                        let _ = rfs::unlinkat(&fd, write_name, AtFlags::empty());
                        return Err(e);
                    }
                }
                if replace {
                    if let Err(e) = rfs::renameat(&fd, write_name, &fd, name.as_slice()) {
                        let _ = rfs::unlinkat(&fd, write_name, AtFlags::empty());
                        return Err(errno_err(e, root));
                    }
                }
                Ok(())
            }
            _ => Err(FsError::at(FsErrorType::NotSupported, Some(root.clone()))),
        }
    }

    fn remove_dir_checked(
        &self,
        p: &BPath,
        expected: Option<FileKey>,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        cx.check()?;
        let (dirfd, name) = open_parent(p)?;
        let st = rfs::statat(&dirfd, name.as_slice(), AtFlags::SYMLINK_NOFOLLOW)
            .map_err(|e| errno_err(e, p))?;
        if kind_from_mode(st.st_mode) != FileKind::Dir {
            return Err(FsError::at(FsErrorKind::NotDir, Some(p.clone())));
        }
        if let Some(want) = expected {
            let got = FileKey::new(st.st_dev, st.st_ino);
            if got != want {
                return Err(FsError::at(
                    FsErrorKind::Protocol("directory changed before rmdir".into()),
                    Some(p.clone()),
                ));
            }
        }
        rfs::unlinkat(&dirfd, name.as_slice(), AtFlags::REMOVEDIR).map_err(|e| errno_err(e, p))
    }

    fn remove_tree(
        &self,
        p: &BPath,
        cx: &OpCtx<'_>,
        on_error: &mut dyn FnMut(&BPath, &FsError) -> TreeErrorAction,
        on_removed: &mut dyn FnMut(&BPath),
    ) -> Result<(), FsError> {
        if p.is_root() {
            return Err(FsError::invalid_name("refusing to remove the filesystem root"));
        }
        enum Step {
            Visit(BPath),
            Rmdir {
                parent: BPath,
                parent_key: Option<FileKey>,
                name: Vec<u8>,
                path: BPath,
            },
        }
        let mut stack = vec![Step::Visit(p.clone())];
        let mut steps = 0usize;
        while let Some(step) = stack.pop() {
            cx.check()?;
            steps += 1;
            if steps > 20_000_000 {
                return Err(FsError::with_message(
                    FsErrorKind::Internal,
                    "delete walk did not terminate",
                ));
            }
            match step {
                Step::Visit(path) => {
                    #[cfg(test)]
                    {
                        let hook = self.inner.remove_hook.lock().unwrap();
                        if let Some(h) = hook.as_ref() {
                            h(&path);
                        }
                    }
                    let (parent_fd, name) = match open_parent(&path) {
                        Ok(x) => x,
                        Err(e) => {
                            if on_error(&path, &e) == TreeErrorAction::Retry {
                                stack.push(Step::Visit(path));
                            }
                            continue;
                        }
                    };
                    let st = match rfs::statat(&parent_fd, name.as_slice(), AtFlags::SYMLINK_NOFOLLOW) {
                        Ok(st) => st,
                        Err(e) if e == Errno::NOENT => continue,
                        Err(e) => {
                            let fe = errno_err(e, &path);
                            if on_error(&path, &fe) == TreeErrorAction::Retry {
                                stack.push(Step::Visit(path));
                            }
                            continue;
                        }
                    };
                    let kind = kind_from_mode(st.st_mode);
                    if kind != FileKind::Dir {
                        match self.unlink_entry(&parent_fd, &name, &path, false) {
                            Ok(true) => on_removed(&path),
                            Ok(false) => {}
                            Err(e) => {
                                if on_error(&path, &e) == TreeErrorAction::Retry {
                                    stack.push(Step::Visit(path));
                                }
                            }
                        }
                        continue;
                    }

                    // Directory: open with O_NOFOLLOW and verify identity.
                    let fd = match rfs::openat(
                        &parent_fd,
                        name.as_slice(),
                        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW,
                        Mode::empty(),
                    ) {
                        Ok(fd) => fd,
                        Err(e) if e == Errno::LOOP || e == Errno::NOTDIR => {
                            // Swapped for a symlink or a file: never follow.
                            let fe = FsError::at(
                                FsErrorKind::Protocol("directory swapped during delete".into()),
                                Some(path.clone()),
                            );
                            if on_error(&path, &fe) == TreeErrorAction::Retry {
                                stack.push(Step::Visit(path));
                            }
                            continue;
                        }
                        Err(e) => {
                            let fe = errno_err(e, &path);
                            if on_error(&path, &fe) == TreeErrorAction::Retry {
                                stack.push(Step::Visit(path));
                            }
                            continue;
                        }
                    };
                    let want = FileKey::new(st.st_dev, st.st_ino);
                    match key_of_fd(&fd) {
                        Ok(got) if got == want => {}
                        _ => {
                            let fe = FsError::at(
                                FsErrorKind::Protocol("directory changed during delete".into()),
                                Some(path.clone()),
                            );
                            if on_error(&path, &fe) == TreeErrorAction::Retry {
                                stack.push(Step::Visit(path));
                            }
                            continue;
                        }
                    }
                    let parent_key = rfs::fstat(&parent_fd)
                        .ok()
                        .map(|s| FileKey::new(s.st_dev, s.st_ino));

                    let mut names = Vec::new();
                    let mut listing_error = None;
                    match Dir::read_from(&fd) {
                        Ok(d) => {
                            for item in d {
                                match item {
                                    Ok(e) => {
                                        let n = e.file_name().to_bytes().to_vec();
                                        if n != b"." && n != b".." {
                                            names.push(n);
                                        }
                                    }
                                    Err(e) => {
                                        listing_error = Some(errno_err(e, &path));
                                        break;
                                    }
                                }
                            }
                        }
                        Err(e) => listing_error = Some(errno_err(e, &path)),
                    }
                    drop(fd);
                    if let Some(e) = listing_error {
                        if on_error(&path, &e) == TreeErrorAction::Retry {
                            stack.push(Step::Visit(path));
                        }
                        continue;
                    }
                    let parent = path.parent().unwrap_or_else(BPath::root);
                    stack.push(Step::Rmdir { parent, parent_key, name, path: path.clone() });
                    for n in names.into_iter().rev() {
                        if let Ok(child) = path.join(&n) {
                            stack.push(Step::Visit(child));
                        }
                    }
                }
                Step::Rmdir { parent, parent_key, name, path } => {
                    let pfd = match open_dir_search(&parent) {
                        Ok(fd) => fd,
                        Err(e) => {
                            if on_error(&path, &e) == TreeErrorAction::Retry {
                                stack.push(Step::Rmdir { parent, parent_key, name, path });
                            }
                            continue;
                        }
                    };
                    if let Some(expected) = parent_key {
                        if key_of_fd(&pfd).ok() != Some(expected) {
                            let fe = FsError::at(
                                FsErrorKind::Protocol("parent changed during delete".into()),
                                Some(path.clone()),
                            );
                            if on_error(&path, &fe) == TreeErrorAction::Retry {
                                stack.push(Step::Rmdir { parent, parent_key, name, path });
                            }
                            continue;
                        }
                    }
                    match rfs::unlinkat(&pfd, name.as_slice(), AtFlags::REMOVEDIR) {
                        Ok(()) => on_removed(&path),
                        Err(e) if e == Errno::NOENT => {}
                        // Skipped children were left behind: this is expected,
                        // not an error to ask about.
                        Err(e) if e == Errno::NOTEMPTY => {}
                        Err(e) => {
                            let fe = errno_err(e, &path);
                            if on_error(&path, &fe) == TreeErrorAction::Retry {
                                stack.push(Step::Rmdir { parent, parent_key, name, path });
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn rename(
        &self,
        from: &BPath,
        to: &BPath,
        f: RenameFlags,
        _cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        if from == to {
            return Ok(());
        }
        let (ffd, fname) = open_parent(from)?;
        let (tfd, tname) = open_parent(to)?;
        // Case-only rename of one entry in one folder (`a` -> `A`): on
        // case-insensitive storage both names are the same entry.  Rename,
        // then check the folder really holds the new spelling (round-3
        // item 2); see `fs_backend::caseren`.  Both flags: replacing the entry with itself
        // replaces nothing.
        if fs_backend::caseren::is_case_variant(&fname, &tname)
            && key_of_fd(&ffd).ok().is_some_and(|k| key_of_fd(&tfd).ok() == Some(k))
            && self.same_key_at((&ffd, fname.as_slice()), (&tfd, tname.as_slice()))
        {
            // A temp an earlier crash left here goes back first; the new
            // temp carries the original name (see `caseren`).
            recover_case_temps_in(&ffd);
            let tmp = fs_backend::caseren::case_temp_name(&fname);
            let mut ops = DirOps { dir: &ffd };
            return fs_backend::caseren::case_only_rename(&mut ops, &fname, &tname, &tmp).map_err(|e| {
                use fs_backend::caseren::CaseRenameError as E;
                match e {
                    E::Failed(errno) => errno_err(errno, to),
                    E::StrandedAs { tmp, error } => errno_err(error, to).message(format!(
                        "case-only rename failed half way; the file is kept as {}",
                        String::from_utf8_lossy(&tmp)
                    )),
                    E::StorageKeptOldName => FsError::at(
                        FsErrorKind::NotSupported,
                        Some(to.clone()),
                    )
                    .message("this storage keeps the old letter case of the name"),
                }
            });
        }
        if !f.no_replace {
            return rfs::renameat(&ffd, fname.as_slice(), &tfd, tname.as_slice())
                .map_err(|e| errno_err(e, to));
        }
        // Publishing without replacing, by the strongest primitive the
        // filesystem has (M2):
        // 1. renameat2(RENAME_NOREPLACE): atomic (ext4, f2fs, btrfs, tmpfs,
        //    exFAT and vfat in the kernel driver).
        // 2. EINVAL/ENOSYS (FUSE daemons without rename flags — Android's
        //    MediaProvider FUSE over /sdcard and over SD cards answers EINVAL
        //    for any flag): for a regular file, link(2) the new name (atomic:
        //    EEXIST when taken), then unlink the old name.
        // 3. no hard links either (FAT/exFAT, most FUSE daemons: EPERM /
        //    EOPNOTSUPP / ENOSYS): a check right before a plain rename.  NOT
        //    atomic: a file created between the check and the rename (a
        //    window of two syscalls) is replaced.
        //
        // Which errno falls through where, deliberately (review 5 item 4;
        // fs-sort's put-back uses this very code, there is ONE copy):
        // - renameat2: only EINVAL and ENOSYS go to tier 2 — renameat2(2)
        //   documents EINVAL for "flags not supported by this filesystem",
        //   ENOSYS is a kernel/seccomp without renameat2.  EOPNOTSUPP is NOT
        //   a documented renameat2 answer: it is returned as the error it is
        //   (NotSupported), never papered over by a weaker tier.  EEXIST is
        //   matched before the fallback arm, so a taken name can never fall
        //   through (only the same-inode case-only rename proceeds).
        // - link(2): ANY failure goes to tier 3 (EPERM / EOPNOTSUPP / ENOSYS
        //   on storage without hard links, EMLINK, ...).  A real EEXIST from
        //   link is a taken name and tier 3 starts with a no-follow stat of
        //   it, so it ends as Exists, never as a rename over it.
        // - unlink(2) after a successful link: the new name is taken away
        //   again only while it still is OUR file (same dev + inode), and
        //   the unlink error is returned.
        let forced = noreplace_fallback_forced();
        let first = if forced > 0 {
            Err(Errno::INVAL)
        } else {
            rfs::renameat_with(&ffd, fname.as_slice(), &tfd, tname.as_slice(), RRenameFlags::NOREPLACE)
        };
        match first {
            Ok(()) => Ok(()),
            Err(Errno::EXIST) => {
                // Case-only rename on casefold storage: the lookup of `A`
                // finds `a`, so NOREPLACE says EEXIST.  The same (dev, ino) on
                // both sides means it is the same object and a plain rename is
                // correct (W4).  A hardlink rename is a POSIX no-op success.
                if self.same_key_at((&ffd, fname.as_slice()), (&tfd, tname.as_slice())) {
                    rfs::renameat(&ffd, fname.as_slice(), &tfd, tname.as_slice())
                        .map_err(|e| errno_err(e, to))
                } else {
                    Err(FsError::at(FsErrorKind::Exists, Some(to.clone())))
                }
            }
            Err(Errno::INVAL) | Err(Errno::NOSYS) => {
                if forced < 2 {
                    if let Some(r) = link_then_unlink((&ffd, fname.as_slice()), (&tfd, tname.as_slice()), from) {
                        return r;
                    }
                }
                // FUSE / old filesystems: pre-check, then plain rename.
                match rfs::statat(&tfd, tname.as_slice(), AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(_) => {
                        if self.same_key_at((&ffd, fname.as_slice()), (&tfd, tname.as_slice())) {
                            rfs::renameat(&ffd, fname.as_slice(), &tfd, tname.as_slice())
                                .map_err(|e| errno_err(e, to))
                        } else {
                            Err(FsError::at(FsErrorKind::Exists, Some(to.clone())))
                        }
                    }
                    Err(Errno::NOENT) => {
                        rfs::renameat(&ffd, fname.as_slice(), &tfd, tname.as_slice())
                            .map_err(|e| errno_err(e, to))
                    }
                    Err(e) => Err(errno_err(e, to)),
                }
            }
            Err(e) => Err(errno_err(e, to)),
        }
    }

    fn copy_native(
        &self,
        from: &BPath,
        to: &BPath,
        o: &fs_backend::CopyOpts,
        cx: &OpCtx<'_>,
        prog: &mut dyn FnMut(u64),
    ) -> Result<fs_backend::NativeCopy, FsError> {
        crate::copy::copy_file_fast(from, to, o.fsync, cx, prog)?;
        Ok(fs_backend::NativeCopy::Done)
    }

    fn set_attrs(
        &self,
        p: &BPath,
        a: &SetAttrs,
        follow: bool,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        cx.check()?;
        let (dirfd, name) = open_node(p)?;
        let is_link = rfs::statat(&dirfd, name.as_slice(), AtFlags::SYMLINK_NOFOLLOW)
            .map(|st| kind_from_mode(st.st_mode) == FileKind::Symlink)
            .unwrap_or(false);
        // An O_PATH fd gives an addressable handle for path-only syscalls
        // (chown, xattr) without breaking PATH_MAX or re-following symlinks.
        let node_fd = open_node_opath(p, follow)?;
        let node_path = fd_path(&node_fd);

        let mut first_err: Option<FsError> = None;
        let mut note = |e: FsError| {
            if first_err.is_none() {
                first_err = Some(e);
            }
        };

        // 1. Ownership before mode, so setuid/setgid bits survive.
        if (a.uid.is_some() || a.gid.is_some()) && !is_link {
            let uid = a.uid.map(rustix::fs::Uid::from_raw);
            let gid = a.gid.map(rustix::fs::Gid::from_raw);
            if let Err(e) = rfs::chown(node_path.as_slice(), uid, gid) {
                note(errno_err(e, p));
            }
        }

        // 2. xattrs and the SELinux label (an xattr).  /proc/self/fd/N is a
        //    magic link: follow it for a regular node, but a symlink's own
        //    xattrs must use lsetxattr on its real path.
        let write_xattr = |name: &[u8], value: &[u8]| {
            if !follow && is_link {
                rfs::lsetxattr(
                    p.to_bytes().as_slice(),
                    name,
                    value,
                    rfs::XattrFlags::empty(),
                )
            } else {
                rfs::setxattr(
                    node_path.as_slice(),
                    name,
                    value,
                    rfs::XattrFlags::empty(),
                )
            }
        };
        for (n, v) in &a.xattrs {
            if let Err(e) = write_xattr(n.as_slice(), v) {
                note(errno_err(e, p));
            }
        }
        if let Some(label) = &a.selinux {
            if let Err(e) = write_xattr(b"security.selinux".as_slice(), label) {
                note(errno_err(e, p));
            }
        }

        // 3. Mode (not meaningful for symlinks on Linux).
        if let Some(mode) = a.mode {
            if !is_link {
                if let Err(e) =
                    rfs::chmodat(&dirfd, name.as_slice(), Mode::from_raw_mode(mode), AtFlags::empty())
                {
                    note(errno_err(e, p));
                }
            }
        }

        // 4. Times last, after the data and any xattr write.
        if a.mtime.is_some() || a.atime.is_some() {
            let convert = |t: Option<TimeSpec>| match t {
                Some(t) => rustix::fs::Timespec {
                    tv_sec: t.sec,
                    tv_nsec: t.nsec as i64,
                },
                None => rustix::fs::Timespec {
                    tv_sec: 0,
                    tv_nsec: rfs::UTIME_OMIT,
                },
            };
            let times = rustix::fs::Timestamps {
                last_access: convert(a.atime),
                last_modification: convert(a.mtime),
            };
            let flags = if follow {
                AtFlags::empty()
            } else {
                AtFlags::SYMLINK_NOFOLLOW
            };
            if let Err(e) = rfs::utimensat(&dirfd, name.as_slice(), &times, flags) {
                note(errno_err(e, p));
            }
        }

        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn symlink(&self, target: &[u8], link: &BPath, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        let (dirfd, name) = open_parent(link)?;
        rfs::symlinkat(target, &dirfd, name.as_slice()).map_err(|e| errno_err(e, link))
    }

    fn hard_link(&self, existing: &BPath, link: &BPath, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        let (dirfd, name) = open_parent(link)?;
        let src_fd = open_node_opath(existing, true)?;
        let src_path = fd_path(&src_fd);
        match rfs::linkat(
            rfs::CWD,
            src_path.as_slice(),
            &dirfd,
            name.as_slice(),
            AtFlags::SYMLINK_FOLLOW,
        ) {
            Ok(()) => Ok(()),
            Err(_) => {
                // Fallback for systems where /proc is unavailable.
                rfs::linkat(
                    rfs::CWD,
                    existing.to_bytes().as_slice(),
                    &dirfd,
                    name.as_slice(),
                    AtFlags::SYMLINK_FOLLOW,
                )
                .map_err(|e| errno_err(e, link))
            }
        }
    }

    fn statfs(&self, p: &BPath, _cx: &OpCtx<'_>) -> Result<FsInfo, FsError> {
        let sv = rfs::statvfs(p.to_bytes().as_slice()).map_err(|e| errno_err(e, p))?;
        let frsize = sv.f_frsize.max(1);
        Ok(FsInfo {
            block_size: frsize,
            total_bytes: sv.f_blocks.saturating_mul(frsize),
            free_bytes: sv.f_bfree.saturating_mul(frsize),
            available_bytes: sv.f_bavail.saturating_mul(frsize),
            total_inodes: sv.f_files,
            free_inodes: sv.f_ffree,
            read_only: sv.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY),
        })
    }

    fn watch(&self, dir: &BPath, sink: WatchSink) -> Result<Box<dyn WatchGuard>, FsError> {
        crate::watcher::start(self.clone(), dir.clone(), sink)
    }

    fn list_xattrs(
        &self,
        p: &BPath,
        follow: bool,
        cx: &OpCtx<'_>,
    ) -> Result<Vec<Vec<u8>>, FsError> {
        cx.check()?;
        let fd = open_node_opath(p, follow)?;
        let path = fd_path(&fd);
        let is_link = !follow
            && rfs::statat(
                &open_node(p)?.0,
                open_node(p)?.1.as_slice(),
                AtFlags::SYMLINK_NOFOLLOW,
            )
            .map(|st| kind_from_mode(st.st_mode) == FileKind::Symlink)
            .unwrap_or(false);
        let size = if is_link {
            rfs::llistxattr_query(p.to_bytes().as_slice())
        } else {
            rfs::listxattr_query(path.as_slice())
        }
        .map_err(|e| errno_err(e, p))?;
        if size == 0 {
            return Ok(Vec::new());
        }
        let mut buf = vec![0u8; size];
        let n = if is_link {
            rfs::llistxattr(p.to_bytes().as_slice(), &mut buf[..])
        } else {
            rfs::listxattr(path.as_slice(), &mut buf[..])
        }
        .map_err(|e| errno_err(e, p))?;
        buf.truncate(n);
        Ok(buf
            .split(|b| *b == 0)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_vec())
            .collect())
    }

    fn get_xattr(
        &self,
        p: &BPath,
        name: &[u8],
        follow: bool,
        cx: &OpCtx<'_>,
    ) -> Result<Vec<u8>, FsError> {
        cx.check()?;
        let fd = open_node_opath(p, follow)?;
        let path = fd_path(&fd);
        let is_link = !follow
            && rfs::statat(
                &open_node(p)?.0,
                open_node(p)?.1.as_slice(),
                AtFlags::SYMLINK_NOFOLLOW,
            )
            .map(|st| kind_from_mode(st.st_mode) == FileKind::Symlink)
            .unwrap_or(false);
        let size = if is_link {
            rfs::lgetxattr_query(p.to_bytes().as_slice(), name)
        } else {
            rfs::getxattr_query(path.as_slice(), name)
        }
        .map_err(|e| errno_err(e, p))?;
        let mut buf = vec![0u8; size];
        let n = if is_link {
            rfs::lgetxattr(p.to_bytes().as_slice(), name, &mut buf[..])
        } else {
            rfs::getxattr(path.as_slice(), name, &mut buf[..])
        }
        .map_err(|e| errno_err(e, p))?;
        buf.truncate(n);
        Ok(buf)
    }

    fn sync_dir(&self, p: &BPath, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        let fd = open_dir_read(p)?;
        rfs::fsync(&fd).map_err(|e| errno_err(e, p))
    }

    fn file_key(&self, s: &Stat) -> Option<FileKey> {
        s.key
    }

    fn refresh(&self, _dir: Option<&BPath>) {
        self.inner.mounts.lock().unwrap().refresh();
    }
}

fn clear_nonblocking(fd: &OwnedFd, p: &BPath) -> Result<(), FsError> {
    let flags = rfs::fcntl_getfl(fd).map_err(|e| errno_err(e, p))?;
    if flags.contains(OFlags::NONBLOCK) {
        rfs::fcntl_setfl(fd, flags & !OFlags::NONBLOCK).map_err(|e| errno_err(e, p))?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Handles

struct LocalRead {
    file: File,
}

impl Read for LocalRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read(buf)
    }
}

impl ReadHandle for LocalRead {
    fn size(&self) -> Option<u64> {
        self.file.metadata().ok().map(|m| m.len())
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        self.file.read_at(buf, offset)
    }
}

struct LocalWrite {
    file: File,
    /// Opened with `O_APPEND`.  Linux `pwrite` appends on such a file no
    /// matter what offset is passed, so a positional write cannot be honest.
    append: bool,
}

impl Write for LocalWrite {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.file.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

impl WriteHandle for LocalWrite {
    fn finish(self: Box<Self>) -> Result<(), FsError> {
        rfs::fsync(&self.file).map_err(|e| FsError::from_errno(e.raw_os_error(), None))?;
        Ok(())
    }

    fn sync(&mut self) -> Result<(), FsError> {
        rfs::fsync(&self.file).map_err(|e| FsError::from_errno(e.raw_os_error(), None))
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<usize> {
        if self.append {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "positional write on an O_APPEND handle",
            ));
        }
        self.file.write_at(buf, offset)
    }
}

// Silence unused warning for `StatFlags` in this module's public surface.
#[allow(dead_code)]
fn _flags(_f: StatFlags) {}
