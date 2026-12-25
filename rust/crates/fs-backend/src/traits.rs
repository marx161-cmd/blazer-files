//! The synchronous `Backend` trait and its supporting types.
//!
//! Every method is blocking and is called from an engine worker thread or a JNI
//! thread.  Backends that speak a network protocol own a runtime and
//! `block_on` inside, with the cancel token selected against the I/O.

use std::io::{self, Read, Write};
use std::ops::ControlFlow;

use fs_types::{
    BPath, Caps, FileKey, FileKind, FsError, FsInfo, Stat, TimeSpec,
};

/// One file arriving over a fast data path ([`Backend::fast_fetch`]).
pub trait FastIncoming: Send {
    /// Bytes that will arrive.
    fn size(&self) -> u64;
    /// Stream the content into `out` (length and checksum verified before
    /// `Ok`); `out` is neither synced nor finished here.
    fn receive(
        self: Box<Self>,
        out: &mut dyn Write,
        cx: &super::OpCtx<'_>,
        prog: &mut dyn FnMut(u64),
    ) -> Result<u64, FsError>;
}

/// One file leaving over a fast data path ([`Backend::fast_store`]).
pub trait FastOutgoing: Send {
    /// Stream exactly the announced size from `input`.  `Ok` only after the
    /// far side verified length + checksum and published the file at the
    /// path given to `fast_store`.
    fn send(
        self: Box<Self>,
        input: &mut dyn Read,
        cx: &super::OpCtx<'_>,
        prog: &mut dyn FnMut(u64),
    ) -> Result<u64, FsError>;
}

/// One directory entry, as produced by [`Backend::list`].
///
/// `stat` is the `lstat` view (the link itself for a symlink).  For a symlink
/// the backend also reports the target (following it once) when it is healthy;
/// `target_stat == None` on a symlink means a broken link.  `error` is set for
/// entries that could not be stat-ed: the entry is still returned with
/// `kind = Unknown` and `ERR` so the caller can show it instead of silently
/// dropping it.
#[derive(Debug, Clone, Default)]
pub struct DirEntry {
    pub name: Vec<u8>,
    pub stat: Stat,
    pub link_target: Option<Vec<u8>>,
    pub target_stat: Option<Stat>,
    pub error: Option<FsError>,
}

impl DirEntry {
    pub fn new(name: Vec<u8>, stat: Stat) -> Self {
        DirEntry { name, stat, link_target: None, target_stat: None, error: None }
    }

    pub fn errored(name: Vec<u8>, error: FsError) -> Self {
        DirEntry {
            name,
            stat: Stat::default(),
            link_target: None,
            target_stat: None,
            error: Some(error),
        }
    }

    pub fn effective_kind(&self) -> FileKind {
        self.stat.effective_kind(self.target_stat.as_ref())
    }

    pub fn effective_size(&self) -> u64 {
        self.stat.effective_size(self.target_stat.as_ref())
    }

    /// The stat the UI should act on (target's for a healthy link).
    pub fn effective_stat(&self) -> &Stat {
        if self.stat.is_symlink() {
            self.target_stat.as_ref().unwrap_or(&self.stat)
        } else {
            &self.stat
        }
    }

    pub fn key(&self) -> Option<FileKey> {
        self.stat.key
    }
}

// ---------------------------------------------------------------------------
// Handles

/// A readable file.  `read_at` is optional and lets a caller serve random
/// access without seeking the shared cursor.
pub trait ReadHandle: Read + Send {
    /// Total size when the backend knows it.
    fn size(&self) -> Option<u64> {
        None
    }

    /// Positional read.  The default implementation reports unsupported.
    fn read_at(&mut self, _offset: u64, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "positional read unsupported"))
    }
}

/// A writable file.
///
/// `finish` means "this content is complete": it fsyncs (local), completes the
/// upload (network) and closes.  Dropping without calling `finish` aborts: the
/// job engine relies on that to leave no partial target behind.
pub trait WriteHandle: Write + Send {
    fn finish(self: Box<Self>) -> Result<(), FsError>;

    /// Flush the data to durable storage without closing.  Default: no-op.
    fn sync(&mut self) -> Result<(), FsError> {
        Ok(())
    }

    /// Positional write at `offset`, mirroring [`ReadHandle::read_at`]: the
    /// sequential cursor used by [`Write::write`] is not moved.  An offset
    /// past the end extends the file (the gap reads as zeros).  A backend that
    /// cannot write at an offset keeps this default.
    fn write_at(&mut self, _offset: u64, _buf: &[u8]) -> io::Result<usize> {
        Err(io::Error::new(io::ErrorKind::Unsupported, "positional write unsupported"))
    }
}

// ---------------------------------------------------------------------------
// Options

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Create {
    /// Never create; fail with NotFound.
    #[default]
    Never,
    /// Create if missing.
    IfMissing,
    /// Create; fail with Exists if it already exists.
    Exclusive,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteOpts {
    pub create: Create,
    pub truncate: bool,
    pub append: bool,
    /// Creation mode, before umask.  `None` = backend default.
    pub mode: Option<u32>,
    /// The target already existed and is being modified **in place**, so an
    /// unfinished handle must never remove it.
    ///
    /// The job engine writes a copy under a new name and relies on the
    /// opposite rule: dropping a handle without `finish` is an abort, and
    /// `fs-root` removes the partial target so a destination folder is never
    /// left with a root-owned temp.  A provider that opens an existing document
    /// for editing cannot accept that — the "target" is the user's file — so it
    /// sets this flag and a dropped (or failed) handle only closes.
    pub in_place: bool,
}

impl Default for WriteOpts {
    fn default() -> Self {
        WriteOpts {
            create: Create::Never,
            truncate: false,
            append: false,
            mode: None,
            in_place: false,
        }
    }
}

impl WriteOpts {
    pub fn create_new() -> Self {
        WriteOpts {
            create: Create::Exclusive,
            truncate: true,
            append: false,
            mode: None,
            in_place: false,
        }
    }

    pub fn truncate_existing() -> Self {
        WriteOpts {
            create: Create::IfMissing,
            truncate: true,
            append: false,
            mode: None,
            in_place: false,
        }
    }

    /// Modify an existing document in place: never create, never truncate, and
    /// never remove the file when the handle is dropped without `finish`.
    pub fn in_place_existing() -> Self {
        WriteOpts {
            create: Create::Never,
            truncate: false,
            append: false,
            mode: None,
            in_place: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RenameFlags {
    /// Fail with `Exists` instead of replacing the target.
    pub no_replace: bool,
}

/// How much metadata a copy must preserve.
///
/// `Basic` = mode + mtime (the Material Files default).  `All` = owner, atime
/// and non-`user.*` xattrs too.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Preserve {
    #[default]
    Basic,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CopyOpts {
    pub preserve: Preserve,
    /// Replace an existing target.
    pub replace: bool,
    /// fsync the target (and its directory) before reporting success.  Set by
    /// the job engine for moves and replaces.
    pub fsync: bool,
    /// Follow a symlink source instead of copying the link itself.
    pub follow_links: bool,
    /// Write a temp name in the target directory and rename over the old file.
    /// Always true in the engine; exposed for tests and special backends.
    pub atomic_replace: bool,
}

impl Default for CopyOpts {
    fn default() -> Self {
        CopyOpts {
            preserve: Preserve::Basic,
            replace: false,
            fsync: false,
            follow_links: false,
            atomic_replace: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NativeCopy {
    Done,
    Unsupported,
}

/// Attributes to apply after a copy (or directly, for a chmod/chown job).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SetAttrs {
    pub mtime: Option<TimeSpec>,
    pub atime: Option<TimeSpec>,
    /// Full mode bits including the file type, masked by the backend.
    pub mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    /// SELinux label.  Written as the `security.selinux` xattr on Linux.
    pub selinux: Option<Vec<u8>>,
    pub xattrs: Vec<(Vec<u8>, Vec<u8>)>,
}

impl SetAttrs {
    pub fn is_empty(&self) -> bool {
        self.mtime.is_none()
            && self.atime.is_none()
            && self.mode.is_none()
            && self.uid.is_none()
            && self.gid.is_none()
            && self.selinux.is_none()
            && self.xattrs.is_empty()
    }
}

/// Metadata warnings collected during a copy: never fatal.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CopyStats {
    /// Bytes of file data copied.
    pub bytes: u64,
    /// Number of metadata operations that failed (times, mode, owner, xattr).
    pub metadata_warnings: u32,
    /// The last metadata error, for reporting.
    pub last_metadata_error: Option<FsError>,
}

impl CopyStats {
    pub fn warn(&mut self, e: FsError) {
        self.metadata_warnings = self.metadata_warnings.saturating_add(1);
        self.last_metadata_error = Some(e);
    }
}

// ---------------------------------------------------------------------------
// Watching

/// Diffs produced by a watcher.
///
/// `added` / `changed` carry complete entry records so the UI can patch its
/// model without a re-list.  `removed` carries names only.  `overflow` means
/// the kernel queue overflowed: the diff is the best effort after a full
/// re-list, and the consumer may prefer to reload.
#[derive(Debug, Clone, Default)]
pub struct WatchDiff {
    pub added: Vec<DirEntry>,
    pub removed: Vec<Vec<u8>>,
    pub changed: Vec<DirEntry>,
    pub overflow: bool,
    /// The watch has ended (the directory was deleted or the watch was
    /// closed).  No further diffs will arrive.
    pub ended: bool,
}

impl WatchDiff {
    pub fn is_empty(&self) -> bool {
        self.added.is_empty()
            && self.removed.is_empty()
            && self.changed.is_empty()
            && !self.overflow
            && !self.ended
    }
}

pub type WatchSink = Box<dyn Fn(WatchDiff) + Send + 'static>;

/// Stops the watch when dropped; `stop` may be called explicitly first.
pub trait WatchGuard: Send {
    fn stop(&mut self);
}

/// What a recursive-remove callback wants to do after an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeErrorAction {
    Retry,
    Skip,
}

// ---------------------------------------------------------------------------
// The trait

pub trait Backend: Send + Sync {
    /// Capabilities at one path.  Casefold, read-only and case sensitivity can
    /// differ per mount or directory, so this takes a path.
    fn caps(&self, at: &BPath) -> Caps;

    /// `lstat` or `stat` depending on `follow`.
    fn stat(&self, p: &BPath, follow: bool, cx: &super::OpCtx<'_>) -> Result<Stat, FsError>;

    /// Stream entries to `sink`.  The sink returns `Break` to stop early (the
    /// call then returns `Ok(())`).  Per-entry failures are `DirEntry::error`,
    /// not `Err` of the whole call; only a failure to open/read the directory
    /// itself is an error.
    fn list(
        &self,
        dir: &BPath,
        cx: &super::OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> ControlFlow<()>,
    ) -> Result<(), FsError>;

    fn read_link(&self, p: &BPath, cx: &super::OpCtx<'_>) -> Result<Vec<u8>, FsError>;

    fn open_read(&self, p: &BPath, cx: &super::OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError>;

    fn open_write(
        &self,
        p: &BPath,
        o: WriteOpts,
        cx: &super::OpCtx<'_>,
    ) -> Result<Box<dyn WriteHandle>, FsError>;

    fn mkdir(&self, p: &BPath, mode: Option<u32>, cx: &super::OpCtx<'_>) -> Result<(), FsError>;

    /// Remove a single node; never recursive.
    fn remove(&self, p: &BPath, is_dir: bool, cx: &super::OpCtx<'_>) -> Result<(), FsError>;

    /// Rename inside one backend.  `CrossDevice` means the caller must fall
    /// back to copy + remove.
    fn rename(
        &self,
        from: &BPath,
        to: &BPath,
        f: RenameFlags,
        cx: &super::OpCtx<'_>,
    ) -> Result<(), FsError>;

    /// Server-side or kernel-side copy of one *regular file's data*.
    ///
    /// Contract: `to` must not exist unless `o.replace`; with `o.replace` the
    /// implementation must be atomic (write a temp name, rename over).  The
    /// implementation does not apply metadata; the generic layer does.  Return
    /// `Unsupported` when the fast path does not apply, so the caller streams.
    fn copy_native(
        &self,
        _from: &BPath,
        _to: &BPath,
        _o: &CopyOpts,
        _cx: &super::OpCtx<'_>,
        _prog: &mut dyn FnMut(u64),
    ) -> Result<NativeCopy, FsError> {
        Ok(NativeCopy::Unsupported)
    }

    /// A file's content over this backend's own fast data path (2026-12-25:
    /// SFTP places whose host runs `blazer-fastd`).  `Ok(None)` = not
    /// available here or right now: the caller streams through `open_read`
    /// as before.  `Some` is already connected and authenticated; nothing
    /// local has been opened yet.
    fn fast_fetch(
        &self,
        _p: &BPath,
        _cx: &super::OpCtx<'_>,
    ) -> Result<Option<Box<dyn FastIncoming>>, FsError> {
        Ok(None)
    }

    /// The counterpart of [`Backend::fast_fetch`] for writing: `p` (which must
    /// not exist) receives exactly `size` bytes.  `Ok(None)` = stream through
    /// `open_write` as before.
    fn fast_store(
        &self,
        _p: &BPath,
        _size: u64,
        _cx: &super::OpCtx<'_>,
    ) -> Result<Option<Box<dyn FastOutgoing>>, FsError> {
        Ok(None)
    }

    fn set_attrs(
        &self,
        p: &BPath,
        a: &SetAttrs,
        follow: bool,
        cx: &super::OpCtx<'_>,
    ) -> Result<(), FsError>;

    fn symlink(
        &self,
        _target: &[u8],
        _link: &BPath,
        _cx: &super::OpCtx<'_>,
    ) -> Result<(), FsError> {
        Err(FsError::new(fs_types::FsErrorKind::NotSupported))
    }

    fn hard_link(
        &self,
        _existing: &BPath,
        _link: &BPath,
        _cx: &super::OpCtx<'_>,
    ) -> Result<(), FsError> {
        Err(FsError::new(fs_types::FsErrorKind::NotSupported))
    }

    fn statfs(&self, _p: &BPath, _cx: &super::OpCtx<'_>) -> Result<FsInfo, FsError> {
        Err(FsError::new(fs_types::FsErrorKind::NotSupported))
    }

    fn watch(
        &self,
        _dir: &BPath,
        _sink: WatchSink,
    ) -> Result<Box<dyn WatchGuard>, FsError> {
        Err(FsError::new(fs_types::FsErrorKind::NotSupported))
    }

    /// List the xattr names on one node.  Used by the generic copy to read the
    /// values from the **source**.
    fn list_xattrs(
        &self,
        _p: &BPath,
        _follow: bool,
        _cx: &super::OpCtx<'_>,
    ) -> Result<Vec<Vec<u8>>, FsError> {
        Ok(Vec::new())
    }

    fn get_xattr(
        &self,
        p: &BPath,
        name: &[u8],
        _follow: bool,
        _cx: &super::OpCtx<'_>,
    ) -> Result<Vec<u8>, FsError> {
        let _ = name;
        Err(FsError::not_found(p.clone()).message("xattr unsupported"))
    }

    /// fsync a directory so a rename/create inside it is durable.  Default
    /// no-op for backends without local durability.
    fn sync_dir(&self, _p: &BPath, _cx: &super::OpCtx<'_>) -> Result<(), FsError> {
        Ok(())
    }

    /// Identity of one stat, for "into itself" checks.  Local: (dev, ino).
    fn file_key(&self, s: &Stat) -> Option<FileKey> {
        s.key
    }

    /// Create one entry below `root` without ever following a symlink
    /// component.  `segments` are relative and already sanitised (no `..`,
    /// no empty, no NUL).  `reader` carries the file data for regular files.
    /// Symlinks are created at the final component only.  `replace` writes a
    /// temp sibling and renames over an existing target; otherwise an existing
    /// target returns `Exists` (the caller asks the conflict question).
    ///
    /// The default returns `NotSupported`; `LocalBackend` implements it with
    /// `openat`/`O_NOFOLLOW` per component.
    #[allow(clippy::too_many_arguments)]
    fn write_beneath(
        &self,
        _root: &BPath,
        _segments: &[Vec<u8>],
        _kind: fs_types::FileKind,
        _mode: Option<u32>,
        _link_target: Option<&[u8]>,
        _replace: bool,
        _reader: Option<&mut dyn std::io::Read>,
        _cx: &super::OpCtx<'_>,
        _prog: &mut dyn FnMut(u64),
    ) -> Result<(), FsError> {
        Err(FsError::new(fs_types::FsErrorKind::NotSupported))
    }

    /// Remove one empty directory after checking that it still is the object
    /// the caller stat-ed.  The default is a plain `remove`; the local backend
    /// verifies (dev, ino) through the parent fd so a component swapped for a
    /// symlink cannot redirect the rmdir.
    fn remove_dir_checked(
        &self,
        p: &BPath,
        _expected: Option<fs_types::FileKey>,
        cx: &super::OpCtx<'_>,
    ) -> Result<(), FsError> {
        self.remove(p, true, cx)
    }

    /// Recursively remove `p`, never following a symbolic link.
    ///
    /// The default implementation walks paths through `list`/`remove`, which is
    /// the best a protocol backend can do.  `LocalBackend` overrides it with a
    /// directory-fd implementation that is immune to a component being swapped
    /// for a symlink during the walk (CVE-2022-21658 class).
    ///
    /// Individual node failures go to `on_error`; `Retry` retries that node,
    /// `Skip` leaves it and continues with its siblings.  `Err` is reserved for
    /// cancellation and for a failure to start the walk.
    fn remove_tree(
        &self,
        p: &BPath,
        cx: &super::OpCtx<'_>,
        on_error: &mut dyn FnMut(&BPath, &FsError) -> TreeErrorAction,
        on_removed: &mut dyn FnMut(&BPath),
    ) -> Result<(), FsError> {
        enum Step {
            Enter(BPath),
            Remove(BPath, bool),
        }
        let mut stack = vec![Step::Enter(p.clone())];
        while let Some(step) = stack.pop() {
            cx.check()?;
            match step {
                Step::Enter(path) => {
                    let st = match self.stat(&path, false, cx) {
                        Ok(st) => st,
                        Err(e) if e.is_not_found() => continue,
                        Err(e) => {
                            if on_error(&path, &e) == TreeErrorAction::Retry {
                                stack.push(Step::Enter(path));
                            }
                            continue;
                        }
                    };
                    if st.kind.is_dir() {
                        let mut names: Vec<Vec<u8>> = Vec::new();
                        match self.list(&path, cx, &mut |e| {
                            names.push(e.name);
                            ControlFlow::Continue(())
                        }) {
                            Ok(()) => {}
                            Err(e) => {
                                if on_error(&path, &e) == TreeErrorAction::Retry {
                                    stack.push(Step::Enter(path));
                                }
                                continue;
                            }
                        }
                        stack.push(Step::Remove(path.clone(), true));
                        for n in names.into_iter().rev() {
                            if let Ok(child) = path.join(&n) {
                                stack.push(Step::Enter(child));
                            }
                        }
                    } else {
                        stack.push(Step::Remove(path, false));
                    }
                }
                Step::Remove(path, is_dir) => loop {
                    match self.remove(&path, is_dir, cx) {
                        Ok(()) => {
                            on_removed(&path);
                            break;
                        }
                        Err(e) if e.is_not_found() => break,
                        Err(e) => {
                            if on_error(&path, &e) == TreeErrorAction::Skip {
                                break;
                            }
                        }
                    }
                },
            }
        }
        Ok(())
    }

    /// When this backend instance last served a call (diagnostics; network
    /// backends use it for [`Backend::close_idle_session`]).
    fn last_used(&self) -> Option<std::time::Instant> {
        None
    }

    /// Close this backend's cached network session when it has served nothing
    /// for `idle_for` **and** nothing is using it (no call in flight, no open
    /// handle).  The backend instance stays; its next call reconnects.
    /// Returns `true` when a session was closed.  Called by
    /// [`Registry::close_idle_sessions`](crate::Registry::close_idle_sessions)
    /// on the thread of an unrelated call, so it **must not block**: never
    /// wait for a busy lock (skip, the next sweep retries) and never let a
    /// session's drop talk to the network on this thread (drop it on a
    /// detached thread).  The default has nothing to close.
    fn close_idle_session(&self, _idle_for: std::time::Duration) -> bool {
        false
    }

    /// Drop caches (archive index, SAF caches).  Called on explicit reload.
    fn refresh(&self, _dir: Option<&BPath>) {}
}

/// Whether a stat key matches another (both must have keys).
pub fn same_file(a: &Stat, b: &Stat) -> bool {
    match (a.key, b.key) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}
