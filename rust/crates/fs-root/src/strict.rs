//! Strict, fd-relative filesystem primitives for the root daemon.
//!
//! Every path is walked from `/` one component at a time with
//! `O_PATH|O_NOFOLLOW|O_DIRECTORY`, so no component can be swapped for a
//! symlink and followed as root (the CVE-2022-21658 class, review R2).  All
//! operations then use `*at` syscalls on the parent fd.  Recursive delete is a
//! walk over directory fds with `O_NOFOLLOW` and `unlinkat`, never a path.

use std::os::fd::AsRawFd;

use fs_backend::{DirEntry, SetAttrs};
use fs_types::{
    BPath, FileKey, FileKind, FsError, FsErrorKind, FsInfo, Stat, StatFlags, TimeSpec,
};
use rustix::fd::{AsFd, OwnedFd};
use rustix::fs::{
    self as rfs, AtFlags, Dir, Mode, OFlags, RenameFlags, StatxFlags, Timestamps, Timespec,
};
use rustix::io::Errno;
use rustix::process;

pub fn errno_err(e: Errno, p: &BPath) -> FsError {
    FsError::from_errno(e.raw_os_error(), Some(p.clone()))
}

fn kind_from_mode(mode: u32) -> FileKind {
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

fn ns(sec: i64, nsec: u32) -> i64 {
    sec.saturating_mul(1_000_000_000).saturating_add(nsec as i64)
}

fn dev_key(major: u32, minor: u32) -> u64 {
    ((major as u64) << 32) | minor as u64
}

pub fn stat_from_statx(sx: &rustix::fs::Statx) -> Stat {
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
        flags: StatFlags::empty(),
        selinux: None,
        mime_hint: None,
    }
}

fn stat_from_stat(st: &rustix::fs::Stat) -> Stat {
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
        flags: StatFlags::empty(),
        selinux: None,
        mime_hint: None,
    }
}

fn dir_path_flags() -> OFlags {
    OFlags::PATH | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW
}

fn dir_read_flags() -> OFlags {
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC | OFlags::NOFOLLOW
}

fn open_root_path() -> Result<OwnedFd, Errno> {
    rfs::openat(rfs::CWD, &b"/"[..], dir_path_flags(), Mode::empty())
}

/// Opens a directory, refusing **any** symlink component.
pub fn open_dir_strict(p: &BPath) -> Result<OwnedFd, FsError> {
    let mut fd = open_root_path().map_err(|e| errno_err(e, p))?;
    for seg in p.segments() {
        fd = rfs::openat(&fd, seg.as_slice(), dir_path_flags(), Mode::empty())
            .map_err(|e| errno_err(e, p))?;
    }
    Ok(fd)
}

/// Opens a directory for `getdents` (final component `O_NOFOLLOW`).
pub fn open_dir_read_strict(p: &BPath) -> Result<OwnedFd, FsError> {
    if p.is_root() {
        return rfs::openat(rfs::CWD, &b"/"[..], dir_read_flags(), Mode::empty())
            .map_err(|e| errno_err(e, p));
    }
    let (parent, name) = open_parent_strict(p)?;
    rfs::openat(&parent, name.as_slice(), dir_read_flags(), Mode::empty())
        .map_err(|e| errno_err(e, p))
}

/// Parent fd plus the final component; the parent walk refuses symlinks.
pub fn open_parent_strict(p: &BPath) -> Result<(OwnedFd, Vec<u8>), FsError> {
    let name = p
        .file_name()
        .ok_or_else(|| FsError::invalid_name("the root has no parent"))?
        .to_vec();
    let parent = p
        .parent()
        .ok_or_else(|| FsError::invalid_name("the root has no parent"))?;
    Ok((open_dir_strict(&parent)?, name))
}

/// `/proc/self/fd/N`: the addressable form of an fd for the few path-only
/// syscalls (setxattr, chmod, utimensat) that have no fd variant, without
/// breaking the `*at` design or `PATH_MAX` (fs-local's pattern).
fn fd_path(fd: &OwnedFd) -> Vec<u8> {
    format!("/proc/self/fd/{}", fd.as_fd().as_raw_fd()).into_bytes()
}

/// Opens the final component with `O_PATH|O_NOFOLLOW`: no access right is
/// requested, a symlink swapped in at the final name is opened as the link
/// itself (never followed), and the returned fd pins the inode, so nothing
/// that follows can be redirected to another file (review N2).
fn open_node_nofollow(dir: &OwnedFd, name: &[u8], p: &BPath) -> Result<OwnedFd, FsError> {
    rfs::openat(dir, name, OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW, Mode::empty())
        .map_err(|e| errno_err(e, p))
}

/// `fchownat(fd, "", …, AT_EMPTY_PATH)`: changes the owner of exactly the
/// inode the fd pins, whether it is a file, a directory or a symlink.
fn fchown_fd(fd: &OwnedFd, uid: Option<u32>, gid: Option<u32>) -> Result<(), Errno> {
    rfs::chownat(
        fd,
        &b""[..],
        uid.map(rfs::Uid::from_raw),
        gid.map(rfs::Gid::from_raw),
        AtFlags::EMPTY_PATH,
    )
}

pub fn stat_at(
    dir: &OwnedFd,
    name: &[u8],
    follow: bool,
    at: &BPath,
) -> Result<Stat, FsError> {
    let flags = if follow {
        AtFlags::empty()
    } else {
        AtFlags::SYMLINK_NOFOLLOW
    };
    match rfs::statx(dir, name, flags, StatxFlags::BASIC_STATS | StatxFlags::BTIME) {
        Ok(sx) => Ok(stat_from_statx(&sx)),
        Err(Errno::NOSYS) | Err(Errno::INVAL) | Err(Errno::PERM) => {
            let st = rfs::statat(dir, name, flags).map_err(|e| errno_err(e, at))?;
            Ok(stat_from_stat(&st))
        }
        Err(e) => Err(errno_err(e, at)),
    }
}

pub fn stat_strict(p: &BPath, follow: bool) -> Result<Stat, FsError> {
    if p.is_root() {
        let fd = open_root_path().map_err(|e| errno_err(e, p))?;
        return stat_at(&fd, b"/", follow, p);
    }
    let (dir, name) = open_parent_strict(p)?;
    stat_at(&dir, &name, follow, p)
}

pub fn list_strict(
    p: &BPath,
    sink: &mut dyn FnMut(DirEntry) -> std::ops::ControlFlow<()>,
) -> Result<(), FsError> {
    let fd = open_dir_read_strict(p)?;
    let d = Dir::read_from(&fd).map_err(|e| errno_err(e, p))?;
    let mut out: Vec<(Vec<u8>, Stat, Option<Stat>, Option<Vec<u8>>, Option<FsError>)> = Vec::new();
    for item in d {
        let ent = item.map_err(|e| errno_err(e, p))?;
        let name = ent.file_name().to_bytes().to_vec();
        if name == b"." || name == b".." {
            continue;
        }
        let entry_path = p.join(&name).unwrap_or_else(|_| p.clone());
        let stat = match stat_at(&fd, &name, false, &entry_path) {
            Ok(s) => s,
            Err(e) => {
                out.push((
                    name,
                    Stat::default(),
                    None,
                    None,
                    Some(FsError {
                        kind: FsErrorKind::EntryUnreadable,
                        path: Some(entry_path),
                        other: None,
                        message: e.to_string(),
                        detail: fs_types::ErrorDetail::None,
                    }),
                ));
                continue;
            }
        };
        let mut target = None;
        let mut link = None;
        if stat.kind == FileKind::Symlink {
            if let Ok(c) = rfs::readlinkat(&fd, name.as_slice(), Vec::new()) {
                link = Some(c.to_bytes().to_vec());
            }
            target = stat_at(&fd, &name, true, &entry_path).ok();
        }
        out.push((name, stat, target, link, None));
    }
    // fs-local's backend API hands over owned entries; build them here.
    for (name, stat, target, link, error) in out {
        let de = DirEntry {
            name,
            stat,
            target_stat: target,
            link_target: link,
            error,
        };
        if sink(de).is_break() {
            break;
        }
    }
    Ok(())
}

pub fn read_link_strict(p: &BPath) -> Result<Vec<u8>, FsError> {
    let (dir, name) = open_parent_strict(p)?;
    let c = rfs::readlinkat(&dir, name.as_slice(), Vec::new()).map_err(|e| errno_err(e, p))?;
    Ok(c.to_bytes().to_vec())
}

/// Refuses a node whose `open(2)` would block or have side effects: a FIFO
/// blocks until a writer appears, a socket cannot be opened, and a device's
/// open(2) is itself the side effect (a tty, a watchdog).  Checked on the name
/// *before* the open (review N7).
fn refuse_special_before_open(dir: &OwnedFd, name: &[u8], p: &BPath) -> Result<(), FsError> {
    let st = match rfs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => st,
        // The caller may be creating it; the open itself decides.
        Err(Errno::NOENT) => return Ok(()),
        Err(e) => return Err(errno_err(e, p)),
    };
    let kind = kind_from_mode(st.st_mode as u32);
    match kind {
        FileKind::Fifo | FileKind::Socket | FileKind::Chr | FileKind::Blk => {
            Err(FsError::with_message(
                FsErrorKind::NotSupported,
                format!("refusing to open a {kind:?}"),
            )
            .path(p.clone()))
        }
        _ => Ok(()),
    }
}

pub fn open_read_strict(p: &BPath) -> Result<OwnedFd, FsError> {
    let (dir, name) = open_parent_strict(p)?;
    // N7: the type is checked *before* the open, so a FIFO or a device node is
    // never opened as root at all.  O_NONBLOCK is kept as a second line of
    // defence in case the name is swapped in the meantime.
    refuse_special_before_open(&dir, &name, p)?;
    let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    let fd = rfs::openat(&dir, name.as_slice(), flags, Mode::empty()).map_err(|e| errno_err(e, p))?;
    // Re-check through the fd: if the name was swapped between the stat and
    // the open, the fd is what we judge, and O_NONBLOCK means a FIFO could not
    // have blocked us in the meantime.
    let st = rfs::fstat(&fd).map_err(|e| errno_err(e, p))?;
    let kind = kind_from_mode(st.st_mode as u32);
    match kind {
        FileKind::File | FileKind::Dir => Ok(fd),
        _ => Err(FsError::with_message(
            FsErrorKind::NotSupported,
            format!("refusing to read a {kind:?}"),
        )
        .path(p.clone())),
    }
}

pub struct OpenWrite {
    pub fd: OwnedFd,
    /// True when this call created the file (for the ownership fix-up).
    pub created: bool,
    /// The parent directory's uid/gid/label, when the parent is not root.
    pub inherit: Option<Inherit>,
}

pub struct Inherit {
    pub uid: u32,
    pub gid: u32,
    pub selinux: Option<Vec<u8>>,
}

pub fn open_write_strict(
    p: &BPath,
    create: u8,
    truncate: bool,
    append: bool,
    mode: Option<u32>,
) -> Result<OpenWrite, FsError> {
    let (dir, name) = open_parent_strict(p)?;
    let mode_bits = match create {
        0 => Mode::empty(),
        _ => Mode::from_raw_mode(mode.unwrap_or(0o666) & 0o7777),
    };
    // N7: a FIFO or a device node is refused before it is opened; a root
    // `open(O_WRONLY)` on one of those blocks or has side effects.
    refuse_special_before_open(&dir, &name, p)?;
    let mut flags = OFlags::WRONLY | OFlags::CLOEXEC | OFlags::NOFOLLOW | OFlags::NONBLOCK;
    if create != 0 {
        flags |= OFlags::CREATE;
    }
    if create == 2 {
        flags |= OFlags::EXCL;
    }
    if truncate {
        flags |= OFlags::TRUNC;
    }
    if append {
        flags |= OFlags::APPEND;
    }
    let existed = rfs::statat(&dir, name.as_slice(), AtFlags::SYMLINK_NOFOLLOW).is_ok();
    let fd = rfs::openat(&dir, name.as_slice(), flags, mode_bits).map_err(|e| errno_err(e, p))?;
    // Re-check the type through the fd (`O_CREAT` may have created the node,
    // or the name may have been swapped for a FIFO since the stat above).
    let st = rfs::fstat(&fd).map_err(|e| errno_err(e, p))?;
    let kind = kind_from_mode(st.st_mode as u32);
    if kind != FileKind::File {
        return Err(FsError::with_message(
            FsErrorKind::NotSupported,
            format!("refusing to write to a {kind:?}"),
        )
        .path(p.clone()));
    }
    let created = !existed;
    let inherit = if created { parent_inherit(&dir) } else { None };
    Ok(OpenWrite { fd, created, inherit })
}

/// The owner/label a new node should take from its parent (R10).
fn parent_inherit(dir: &OwnedFd) -> Option<Inherit> {
    let st = rfs::fstat(dir).ok()?;
    if st.st_uid == 0 {
        return None;
    }
    let path = fd_path(dir);
    let selinux = rfs::getxattr_query(path.as_slice(), b"security.selinux".as_slice())
        .ok()
        .and_then(|n| {
            if n == 0 || n > 4096 {
                return None;
            }
            let mut buf = vec![0u8; n];
            match rfs::getxattr(path.as_slice(), b"security.selinux".as_slice(), &mut buf[..]) {
                // rustix 1.x returns the number of bytes written.
                Ok(len) => {
                    buf.truncate(len);
                    Some(buf)
                }
                Err(_) => None,
            }
        });
    Some(Inherit {
        uid: st.st_uid as u32,
        gid: st.st_gid as u32,
        selinux,
    })
}

/// Applies the inherited owner/label through an fd that already pins the node
/// (a file the daemon just created): nothing is named a second time, so the
/// owner or the label cannot land on a file swapped in meanwhile (N2, N9).
pub fn apply_inherit_fd(fd: &OwnedFd, inherit: &Inherit) {
    let _ = fchown_fd(fd, Some(inherit.uid), Some(inherit.gid));
    let is_link = rfs::fstat(fd)
        .map(|st| kind_from_mode(st.st_mode as u32) == FileKind::Symlink)
        .unwrap_or(true);
    if is_link {
        // A symlink has no label of its own that SELinux consults, and
        // /proc/self/fd/N for a symlink fd *resolves the link* — setting a
        // label through it would relabel the target (the N2 flaw in another
        // shape).  Owner only.
        return;
    }
    if let Some(label) = &inherit.selinux {
        // fsetxattr does not accept an O_PATH fd, so the label goes through the
        // fd's own /proc entry: it can only ever reach this inode.
        let _ = rfs::setxattr(
            fd_path(fd).as_slice(),
            b"security.selinux".as_slice(),
            label,
            rfs::XattrFlags::empty(),
        );
    }
}

/// Applies the inherited owner/label to a node just created in `dir` by name.
///
/// The name is opened with `O_NOFOLLOW` (a swapped-in symlink is opened as the
/// link, never followed) and, when `expect_dir` is set, with `O_DIRECTORY`.
///
/// Review 14 (S3): the open alone is not enough — anyone who can write the
/// folder can swap the name between `mkdirat`/`symlinkat` and this open, so
/// root would chown and relabel *their* node.  The caller therefore passes the
/// identity the node had when it was created; the fd must be exactly that inode,
/// of the expected type, owned by this process, with the link count a node that
/// was just created has (1 for a symlink, 2 for an empty directory).  Anything
/// else is left alone: a wrong owner is a cosmetic bug, a foreign node relabelled
/// by root is not.
pub fn apply_inherit_created(
    dir: &OwnedFd,
    name: &[u8],
    inherit: &Inherit,
    created: &CreatedNode,
    want: NewNode,
) -> bool {
    let mut flags = OFlags::PATH | OFlags::CLOEXEC | OFlags::NOFOLLOW;
    if want == NewNode::Dir {
        flags |= OFlags::DIRECTORY;
    }
    let Ok(fd) = rfs::openat(dir, name, flags, Mode::empty()) else {
        return false;
    };
    let Ok(st) = rfs::fstat(&fd) else {
        return false;
    };
    let kind = kind_from_mode(st.st_mode as u32);
    let want_kind = match want {
        NewNode::Dir => FileKind::Dir,
        NewNode::Symlink => FileKind::Symlink,
    };
    let own_link_count_ok = match want {
        // A fresh directory has two links on ext4/f2fs, but btrfs reports one
        // for every directory; either is a node that was just created.  A hard
        // link swapped in is refused by the type check (a directory cannot be
        // hard-linked) and, for everything else, by the inode identity below.
        NewNode::Dir => st.st_nlink <= 2,
        NewNode::Symlink => st.st_nlink == 1,
    };
    if kind != want_kind
        || st.st_uid != process::geteuid().as_raw()
        || !own_link_count_ok
        || st.st_dev != created.dev
        || st.st_ino != created.ino
    {
        return false;
    }
    apply_inherit_fd(&fd, inherit);
    true
}

/// The identity of a node right after the daemon created it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CreatedNode {
    pub dev: u64,
    pub ino: u64,
}

/// Which node `apply_inherit_created` must find.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewNode {
    Dir,
    Symlink,
}

/// Records the (dev, ino) of the node just created under `dir`/`name`.
pub fn created_node(dir: &OwnedFd, name: &[u8]) -> Option<CreatedNode> {
    let st = rfs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).ok()?;
    Some(CreatedNode { dev: st.st_dev, ino: st.st_ino })
}

/// A name nobody can guess, inside the destination folder: the node is created
/// under it, the inherit is applied to **that** inode, and only then is it
/// renamed to the real name (review 14, S3).  A writer of the destination
/// folder races the published name all they like: no attribute change ever
/// names it.
fn unique_temp(prefix: &str) -> Vec<u8> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{prefix}-{}-{nanos}-{n}", std::process::id()).into_bytes()
}

/// Publishes the node created under `temp` as `name`, never replacing anything.
fn publish_created(dir: &OwnedFd, temp: &[u8], name: &[u8], p: &BPath) -> Result<(), FsError> {
    match rfs::renameat_with(dir, temp, dir, name, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(()),
        Err(Errno::INVAL) => {
            // Filesystem without RENAME_NOREPLACE: emulate with a stat.
            if rfs::statat(dir, name, AtFlags::SYMLINK_NOFOLLOW).is_ok() {
                return Err(FsError::at(FsErrorKind::Exists, Some(p.clone())));
            }
            rfs::renameat(dir, temp, dir, name).map_err(|e| errno_err(e, p))
        }
        Err(Errno::EXIST) | Err(Errno::NOTEMPTY) => {
            Err(FsError::at(FsErrorKind::Exists, Some(p.clone())))
        }
        Err(e) => Err(errno_err(e, p)),
    }
}

/// Creates a directory under `name` in `dir`, with the inherited owner/label
/// applied to the node that was just made (never to whatever the name holds
/// afterwards — review 14, S3).
fn create_dir(
    dir: &OwnedFd,
    name: &[u8],
    mode: Mode,
    inherit: Option<&Inherit>,
    p: &BPath,
) -> Result<(), FsError> {
    let temp = unique_temp(".blazer-newdir");
    rfs::mkdirat(dir, temp.as_slice(), mode).map_err(|e| errno_err(e, p))?;
    let outcome = (|| {
        if let Some(i) = inherit {
            if let Some(created) = created_node(dir, &temp) {
                apply_inherit_created(dir, &temp, i, &created, NewNode::Dir);
            }
        }
        publish_created(dir, &temp, name, p)
    })();
    if outcome.is_err() {
        let _ = rfs::unlinkat(dir, temp.as_slice(), AtFlags::REMOVEDIR);
    }
    outcome
}

/// The symlink twin of [`create_dir`].
fn create_symlink(
    dir: &OwnedFd,
    name: &[u8],
    target: &[u8],
    inherit: Option<&Inherit>,
    p: &BPath,
) -> Result<(), FsError> {
    let temp = unique_temp(".blazer-newlink");
    rfs::symlinkat(target, dir, temp.as_slice()).map_err(|e| errno_err(e, p))?;
    let outcome = (|| {
        if let Some(i) = inherit {
            if let Some(created) = created_node(dir, &temp) {
                apply_inherit_created(dir, &temp, i, &created, NewNode::Symlink);
            }
        }
        publish_created(dir, &temp, name, p)
    })();
    if outcome.is_err() {
        let _ = rfs::unlinkat(dir, temp.as_slice(), AtFlags::empty());
    }
    outcome
}

pub fn make_dir_strict(p: &BPath, mode: Option<u32>) -> Result<(), FsError> {
    let (dir, name) = open_parent_strict(p)?;
    let inherit = parent_inherit(&dir);
    let m = Mode::from_raw_mode(mode.unwrap_or(0o777) & 0o7777);
    create_dir(&dir, &name, m, inherit.as_ref(), p)
}

pub fn remove_strict(p: &BPath, is_dir: bool) -> Result<(), FsError> {
    let (dir, name) = open_parent_strict(p)?;
    let flags = if is_dir {
        AtFlags::REMOVEDIR
    } else {
        AtFlags::empty()
    };
    rfs::unlinkat(&dir, name.as_slice(), flags).map_err(|e| errno_err(e, p))
}

/// Removes one empty directory only if it is still the node the caller listed.
pub fn remove_dir_checked_strict(p: &BPath, expected: Option<FileKey>) -> Result<(), FsError> {
    let (dir, name) = open_parent_strict(p)?;
    if let Some(want) = expected {
        let st = stat_at(&dir, &name, false, p)?;
        if st.key != Some(want) {
            return Err(FsError::with_message(
                FsErrorKind::Loop,
                "the directory changed since it was listed",
            ));
        }
    }
    rfs::unlinkat(&dir, name.as_slice(), AtFlags::REMOVEDIR).map_err(|e| errno_err(e, p))
}

pub fn rename_strict(from: &BPath, to: &BPath, no_replace: bool) -> Result<(), FsError> {
    let (old_dir, old_name) = open_parent_strict(from)?;
    let (new_dir, new_name) = open_parent_strict(to)?;
    let flags = if no_replace {
        RenameFlags::NOREPLACE
    } else {
        RenameFlags::empty()
    };
    match rfs::renameat_with(&old_dir, old_name.as_slice(), &new_dir, new_name.as_slice(), flags) {
        Ok(()) => Ok(()),
        Err(Errno::INVAL) if no_replace => {
            // Filesystem without RENAME_NOREPLACE: emulate with a stat.
            if rfs::statat(&new_dir, new_name.as_slice(), AtFlags::SYMLINK_NOFOLLOW).is_ok() {
                return Err(FsError::at(FsErrorKind::Exists, Some(to.clone())));
            }
            rfs::renameat(&old_dir, old_name.as_slice(), &new_dir, new_name.as_slice())
                .map_err(|e| errno_err(e, to))
        }
        Err(e) => Err(errno_err(e, to)),
    }
}

pub fn symlink_strict(target: &[u8], link: &BPath) -> Result<(), FsError> {
    let (dir, name) = open_parent_strict(link)?;
    let inherit = parent_inherit(&dir);
    create_symlink(&dir, &name, target, inherit.as_ref(), link)
}

pub fn hard_link_strict(existing: &BPath, link: &BPath) -> Result<(), FsError> {
    let (old_dir, old_name) = open_parent_strict(existing)?;
    let (new_dir, new_name) = open_parent_strict(link)?;
    rfs::linkat(
        &old_dir,
        old_name.as_slice(),
        &new_dir,
        new_name.as_slice(),
        AtFlags::empty(),
    )
    .map_err(|e| errno_err(e, link))
}

pub fn sync_dir_strict(p: &BPath) -> Result<(), FsError> {
    let fd = open_dir_strict(p)?;
    rfs::fsync(&fd).map_err(|e| errno_err(e, p))
}

pub fn set_attrs_strict(p: &BPath, a: &SetAttrs, follow: bool) -> Result<(), FsError> {
    let (dirfd, name) = open_parent_strict(p)?;
    // N2: the node is opened ONCE, with O_PATH|O_NOFOLLOW, and every change
    // below goes through that fd (`AT_EMPTY_PATH` or the fd's own /proc
    // entry).  The old code re-named the final component for each syscall, so
    // anyone who could write the parent could swap in a symlink and have root
    // chmod, chown or relabel an unrelated file.
    let fd = open_node_nofollow(&dirfd, &name, p)?;
    let st = rfs::fstat(&fd).map_err(|e| errno_err(e, p))?;
    let is_link = kind_from_mode(st.st_mode as u32) == FileKind::Symlink;
    if follow && is_link {
        // `follow` used to mean "name the target a second time".  Inside the
        // strict walk the target is not addressable, so this is refused
        // instead of resolved (fail-closed, review N2).
        return Err(FsError::with_message(
            FsErrorKind::NotSupported,
            "refusing to change the attributes of a symlink's target",
        )
        .path(p.clone()));
    }
    let mut first_err: Option<FsError> = None;
    let mut note = |e: FsError| {
        if first_err.is_none() {
            first_err = Some(e);
        }
    };

    if a.uid.is_some() || a.gid.is_some() {
        if let Err(e) = fchown_fd(&fd, a.uid, a.gid) {
            note(errno_err(e, p));
        }
    }
    if let Some(label) = &a.selinux {
        if !is_link {
            if let Err(e) = rfs::setxattr(
                fd_path(&fd).as_slice(),
                b"security.selinux".as_slice(),
                label,
                rfs::XattrFlags::empty(),
            ) {
                note(errno_err(e, p));
            }
        }
    }
    if let Some(mode) = a.mode {
        if !is_link {
            // No `fchmodat(AT_EMPTY_PATH)` exists (and fchmod does not take an
            // O_PATH fd), so the mode goes through the fd's own /proc entry,
            // which resolves to exactly this inode.
            if let Err(e) =
                rfs::chmodat(rfs::CWD, fd_path(&fd).as_slice(), Mode::from_raw_mode(mode), AtFlags::empty())
            {
                note(errno_err(e, p));
            }
        }
    }
    if a.mtime.is_some() || a.atime.is_some() {
        let convert = |t: Option<TimeSpec>| match t {
            Some(t) => Timespec { tv_sec: t.sec, tv_nsec: t.nsec as i64 },
            None => Timespec { tv_sec: 0, tv_nsec: rfs::UTIME_OMIT },
        };
        let times = Timestamps { last_access: convert(a.atime), last_modification: convert(a.mtime) };
        // Same reason: utimensat on the fd's /proc entry, not on the name.
        if let Err(e) = rfs::utimensat(rfs::CWD, fd_path(&fd).as_slice(), &times, AtFlags::empty()) {
            note(errno_err(e, p));
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

pub fn statfs_strict(p: &BPath) -> Result<FsInfo, FsError> {
    let fd = open_dir_strict(p)?;
    let s = rfs::fstatvfs(&fd).map_err(|e| errno_err(e, p))?;
    let fr = s.f_frsize.max(1);
    Ok(FsInfo {
        block_size: fr,
        total_bytes: s.f_blocks.saturating_mul(fr),
        free_bytes: s.f_bfree.saturating_mul(fr),
        available_bytes: s.f_bavail.saturating_mul(fr),
        total_inodes: s.f_files,
        free_inodes: s.f_ffree,
        read_only: s.f_flag.contains(rustix::fs::StatVfsMountFlags::RDONLY),
    })
}

pub enum Step {
    /// A node that was removed (the path is reported to the caller).
    Removed(BPath),
    Error(BPath, FsError),
}

/// Recursive remove over directory fds: no path is ever re-resolved, so a
/// component swapped for a symlink cannot redirect anything.
///
/// `should_stop` is asked between every node (and before recursing into a
/// directory): the daemon uses it to obey a `CANCEL` or a closed stdin, so a
/// cancelled delete really stops instead of running to the end as an orphan
/// (review N1).
pub fn remove_tree_strict(
    p: &BPath,
    on_event: &mut dyn FnMut(Step),
    should_stop: &dyn Fn() -> bool,
) -> Result<(), FsError> {
    if should_stop() {
        return Err(FsError::interrupted());
    }
    let st = stat_strict(p, false)?;
    if !st.kind.is_dir() {
        remove_strict(p, false)?;
        on_event(Step::Removed(p.clone()));
        return Ok(());
    }
    let fd = open_dir_read_strict(p)?;
    let mut names: Vec<Vec<u8>> = Vec::new();
    {
        let d = Dir::read_from(&fd).map_err(|e| errno_err(e, p))?;
        for item in d {
            if should_stop() {
                return Err(FsError::interrupted());
            }
            match item {
                Ok(ent) => {
                    let name = ent.file_name().to_bytes().to_vec();
                    if name != b"." && name != b".." {
                        names.push(name);
                    }
                }
                Err(e) => {
                    on_event(Step::Error(p.clone(), errno_err(e, p)));
                }
            }
        }
    }
    for name in &names {
        if should_stop() {
            return Err(FsError::interrupted());
        }
        let child = p.join(name).unwrap_or_else(|_| p.clone());
        let cst = match stat_at(&fd, name, false, &child) {
            Ok(s) => s,
            Err(e) => {
                on_event(Step::Error(child, e));
                continue;
            }
        };
        if cst.kind.is_dir() {
            if let Err(e) = remove_tree_strict(&child, on_event, should_stop) {
                if e.is_interrupted() {
                    return Err(e);
                }
                on_event(Step::Error(child.clone(), e));
            }
        }
        match rfs::unlinkat(&fd, name.as_slice(), AtFlags::empty()) {
            Ok(()) => on_event(Step::Removed(child.clone())),
            Err(Errno::ISDIR) => {
                if let Err(e) = rfs::unlinkat(&fd, name.as_slice(), AtFlags::REMOVEDIR) {
                    on_event(Step::Error(child, errno_err(e, p)));
                } else {
                    on_event(Step::Removed(child.clone()));
                }
            }
            Err(e) => on_event(Step::Error(child, errno_err(e, p))),
        }
    }
    // The caller removes the root itself (it may be the listed node).
    Ok(())
}

/// Creates `segments` below `root` as directories if missing, refusing any
/// symlink on the way (used by `write_beneath`).
pub fn mkdir_beneath(root: &BPath, segments: &[Vec<u8>], mode: Option<u32>) -> Result<BPath, FsError> {
    let mut fd = open_dir_strict(root)?;
    let mut current = root.clone();
    for (i, seg) in segments.iter().enumerate() {
        let child = current.join(seg)?;
        match rfs::statat(&fd, seg.as_slice(), AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => {
                if kind_from_mode(st.st_mode as u32) != FileKind::Dir {
                    return Err(FsError::at(FsErrorKind::NotDir, Some(child)));
                }
            }
            Err(Errno::NOENT) if i + 1 < segments.len() => {
                let inherit = parent_inherit(&fd);
                create_dir(
                    &fd,
                    seg,
                    Mode::from_raw_mode(mode.unwrap_or(0o777) & 0o7777),
                    inherit.as_ref(),
                    &child,
                )?;
            }
            Err(Errno::NOENT) => {
                return Err(FsError::at(FsErrorKind::NotFound, Some(child)));
            }
            Err(e) => return Err(errno_err(e, &child)),
        }
        fd = rfs::openat(&fd, seg.as_slice(), dir_path_flags(), Mode::empty())
            .map_err(|e| errno_err(e, &child))?;
        current = child;
    }
    Ok(current)
}

/// Makes sure a file's mode has no setuid/setgid bits when ownership was not
/// preserved (review R19).
pub fn strip_suid(mode: u32) -> u32 {
    mode & !0o6000
}
