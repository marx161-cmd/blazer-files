//! Document handles: one open file, read *and written* positionally through the
//! core.
//!
//! The provider serves `openDocument` as a *seekable* proxy fd, so it needs
//! random access to a file it does not have a kernel fd for (root daemon, and
//! later network places).  A [`DocHandle`] is that: the backend that served the
//! location, the readable handle, the writable handle and the size the proxy fd
//! has to report.
//!
//! A handle **can** be evicted.  The root client stops an idle daemon after ten
//! minutes (`IDLE_SHUTDOWN`), and the old handle then belongs to a session that
//! no longer exists — an fd a media player opened, paused and later sought in
//! would read `Disconnected` forever.  So a handle keeps the location it was
//! opened from and the backing `Arc`s, and a read that fails with the
//! session-loss error reopens once and retries the same offset.
//!
//! Writes deliberately do **not** get that retry: a write may already have
//! landed before the session died, so retrying it at the same offset is only
//! safe for the bytes the backend itself reported as short (which
//! [`DocHandle::write_at`] does inside one call).  A failed write is returned to
//! the caller as-is.
//!
//! Modes are the provider's six: `r`, `w`/`wt` (truncate), `rw`, `wa` (append)
//! and `rwt` (read+write, truncate).  Creating a document is not part of this
//! layer: every write open uses `Create::Never`, so a missing document is
//! `NotFound` and nothing is created by a failed open.
//!
//! `close` calls [`WriteHandle::finish`] — the core's "this content is
//! complete" contract (local fsync, daemon verification).  A handle dropped
//! without `finish` *aborts*, and `fs-root` resolves that to "remove the target"
//! for a copy under a new name.  Every provider write here is `in_place`
//! (`DocMode::write_opts`), so even a dropped or failed handle closes the file
//! and never removes the document the caller opened.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use fs_backend::{Backend, CancelToken, Create, OpCtx, ReadHandle, WriteHandle, WriteOpts};
use fs_types::{BPath, FsError, FsErrorKind, Location, RootSpec};

use crate::ctx::Ctx;

/// What one open asks for.  Built from `blazer_doc_open`'s mode argument by
/// [`DocMode::from_code`]; the codes themselves live in [`crate::abi`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DocMode {
    pub read: bool,
    pub write: bool,
    /// The mode asks for a **truncated** file (`w`, `wt`, `rwt`).
    ///
    /// [`DocHandle::open`] does **not** act on this: since fix round 1 of task
    /// 3c, truncation is [`DocHandle::truncate`], a separate call the provider
    /// makes only *after* the proxy fd exists.  A truncating open used to empty
    /// the file before it could still fail (closing a user's file on a path that
    /// reported an error); the provider now opens, creates the fd, and truncates
    /// last, so every failure before that point leaves the content intact.
    pub truncate: bool,
    /// Append: every write goes to the end, wherever the caller points.
    pub append: bool,
}

impl DocMode {
    pub const READ: DocMode =
        DocMode { read: true, write: false, truncate: false, append: false };
    pub const WRITE: DocMode =
        DocMode { read: false, write: true, truncate: true, append: false };
    pub const READ_WRITE: DocMode =
        DocMode { read: true, write: true, truncate: false, append: false };
    pub const APPEND: DocMode =
        DocMode { read: false, write: true, truncate: false, append: true };
    pub const READ_WRITE_TRUNCATE: DocMode =
        DocMode { read: true, write: true, truncate: true, append: false };

    /// Decode the bridge's mode argument.  An unknown number is a caller bug and
    /// is typed, never guessed into a nearby mode.
    pub fn from_code(code: i32) -> Result<DocMode, FsError> {
        match code {
            crate::abi::DOC_MODE_READ => Ok(DocMode::READ),
            crate::abi::DOC_MODE_WRITE => Ok(DocMode::WRITE),
            crate::abi::DOC_MODE_READ_WRITE => Ok(DocMode::READ_WRITE),
            crate::abi::DOC_MODE_APPEND => Ok(DocMode::APPEND),
            crate::abi::DOC_MODE_READ_WRITE_TRUNCATE => Ok(DocMode::READ_WRITE_TRUNCATE),
            other => Err(FsError::with_message(
                FsErrorKind::InvalidName,
                format!("unknown document open mode {other}"),
            )),
        }
    }

    /// The backend options one provider write open uses.
    ///
    /// `in_place` is always true: the provider opens a document that already
    /// exists (creating one is `createDocument`), so an unfinished handle must
    /// never remove it.  `fs-root` otherwise treats a dropped handle as an
    /// aborted copy and deletes the target — which here is the user's file.
    ///
    /// `truncate` is always **false**, even for `w`/`wt`/`rwt`: the open must be
    /// unable to destroy content (see [`DocHandle::open`]).  The mode's
    /// truncation intent is served by [`DocHandle::truncate`].
    fn write_opts(self) -> WriteOpts {
        WriteOpts {
            create: Create::Never,
            truncate: false,
            append: self.append,
            mode: None,
            in_place: true,
        }
    }
}

pub struct DocHandle {
    /// The context the handle was opened in, kept so a reopen can resolve the
    /// location again (the registry is per context).
    ctx: Arc<Ctx>,
    /// The location it was opened from, for that reopen.
    location: Location,
    /// The backend that served the open, kept as the fallback for a reopen if
    /// the registry no longer resolves the location.
    backend: Arc<dyn Backend>,
    /// Only for error text and the one-shot stat below.
    path: BPath,
    /// `ReadHandle` needs `&mut` for `read_at`; the provider has one callback
    /// thread but two documents may share this handle in principle, so the
    /// handle is behind a mutex rather than assumed exclusive.  The `Option` is
    /// inside the mutex so `close`/`reopen` can take/put it under the lock.
    read: Mutex<Option<Box<dyn ReadHandle>>>,
    /// Same reasoning; `None` for a read-only mode.  `close` takes it out so
    /// `finish` runs exactly once.
    write: Mutex<Option<Box<dyn WriteHandle>>>,
    /// Append changes what a write means (position ignored, always at the end)
    /// and how a short write is retried, so it is part of the handle.
    append: bool,
    /// The size the proxy fd reports.  `-1` when the backend cannot say.
    /// Resolved once at open and deliberately *not* refreshed by a reopen or a
    /// write: the fd was handed out with this size, and growth is tracked by the
    /// provider's high-water mark, not by a stat.  The one thing that lowers it
    /// is [`DocHandle::truncate`], because a truncation really does make the file
    /// that small.
    size: AtomicI64,
    cancel: CancelToken,
}

impl DocHandle {
    /// Open one location and resolve its size.
    ///
    /// **Nothing here destroys content.**  A `w`/`wt`/`rwt` open does not
    /// truncate: that is [`DocHandle::truncate`], which the provider calls only
    /// after the proxy fd exists (fix round 1 of 3c).  Opening the read half
    /// first and the write half last is still the order, because a write handle
    /// that is not needed should never be opened — but no ordering can lose a
    /// byte any more, which is the property that matters.
    ///
    /// The reported size is the size at open.  A mode that will truncate shows
    /// the old size until `truncate` has run, and the provider reports `0` at
    /// handoff because it is about to truncate; nothing can observe the old size
    /// in between (the fd is not handed out until then).
    pub fn open(ctx: &Arc<Ctx>, location: &Location, mode: DocMode) -> Result<DocHandle, FsError> {
        // No transport refusal here (task 6 of the network-roots plan).
        // `fs-net`'s `write_at` is now enabled per transport by the *app*:
        // `NetworkGate` says which place may be written through, the provider
        // asks it before it opens a write mode, and the published flags say the
        // same thing.  A second copy of that table in the core would be a second
        // source of truth, and a transport enabled in the app but not here would
        // fail on first use; the core simply serves the backend the location
        // names.
        //
        // **Append is different** (task 6 fix round 1): it is not a per-place
        // gate but a capability of the transport.  A handle that ignored
        // `WriteOpts::append` would start at offset 0 and write over the first
        // bytes of the file — silent data loss for every caller of this ABI.
        // `fs-local` and the root daemon honour it; SFTP does since round 3
        // (item 7: `SSH_FXF_APPEND` plus a cursor at the open handle's size,
        // proven against OpenSSH in fs-net's `sftp_local_sshd` tests).  SMB
        // has the same code but no offline proof yet, so it stays refused here,
        // before the registry resolves (and connects to) the place.  The
        // provider has its own refusal (`DocumentOps.appendProblem`).
        if mode.append {
            match location.root {
                RootSpec::Smb { .. } => {
                    return Err(FsError::with_message(
                        FsErrorKind::NotSupported,
                        "append (\"wa\") is not supported on an SMB network place yet",
                    )
                    .path(location.path.clone()))
                }
                _ => {}
            }
        }

        let (backend, path) = ctx.registry.resolve(location)?;
        let path = path.clone();
        let cancel = CancelToken::new();

        // The read half first: if it is refused nothing has been opened.
        let read = if mode.read {
            let cx = OpCtx::new(&cancel);
            Some(backend.open_read(&path, &cx)?)
        } else {
            None
        };

        // The size the proxy fd reports: the size at open.
        let size = match read.as_ref().and_then(|r| r.size()) {
            Some(size) => Some(size),
            None => {
                let cx = OpCtx::new(&cancel);
                backend.stat(&path, true, &cx).ok().map(|st| st.size)
            }
        };

        // The write half last, and **never truncating** — see `write_opts`.
        let write = if mode.write {
            let cx = OpCtx::new(&cancel);
            // Create::Never and `in_place`: a provider open names an existing
            // document, never a create, and dropping this handle must never
            // remove it.
            Some(backend.open_write(&path, mode.write_opts(), &cx)?)
        } else {
            None
        };

        Ok(DocHandle {
            ctx: Arc::clone(ctx),
            location: location.clone(),
            backend,
            path,
            read: Mutex::new(read),
            write: Mutex::new(write),
            append: mode.append,
            size: AtomicI64::new(encoded_size(size)),
            cancel,
        })
    }

    /// The size the proxy fd reports, when known.
    pub fn size(&self) -> Option<u64> {
        let raw = self.size.load(Ordering::Relaxed);
        if raw < 0 {
            None
        } else {
            Some(raw as u64)
        }
    }

    /// Truncate the document to zero bytes.  The provider's last step before it
    /// hands a truncating fd out (`w`, `wt`, `rwt`).
    ///
    /// Why it is a separate call at all: `open` used to truncate, so a failure
    /// *after* the open — the read half, the daemon refusing the second handle,
    /// the framework refusing the proxy fd — emptied a file the caller was told
    /// had failed to open.  With this split the fd exists before anything is
    /// destroyed, and a proxy fd that cannot be created costs nothing.
    ///
    /// How it truncates: a **fresh truncating in-place open**, immediately
    /// dropped.  The truncation is the kernel's (or the daemon's) own
    /// `open(O_TRUNC)`, so it either happens completely or the open fails before
    /// touching the file — there is no "truncate, then fail" step.
    ///
    /// - local (`fs-local`): `openat(O_WRONLY|O_TRUNC)` as this process; the
    ///   existing write/read descriptors see the new size through the inode.
    /// - root (`fs-root`): `OP_OPEN_WRITE` with `truncate`, which the daemon
    ///   serves as `openat(O_WRONLY|O_TRUNC)` as uid 0; the handle is dropped
    ///   with `in_place`, so the drop only closes it (no `OP_REMOVE`, no
    ///   leftover-temp registration) and the owner-inherit is skipped because
    ///   `create = Never` means nothing was created.
    /// - network: the place's own writable handle, exactly as a file on the
    ///   server.  `DocHandle::open` no longer refuses a transport — the app's
    ///   `NetworkGate` decides which place may be written through, and the core
    ///   serves the backend the location names — so this is `fs-net`'s
    ///   `open_write` with `truncate`, opened and dropped like the others.
    /// - archive: unreachable.  An archive has no writable handle, so the fd is
    ///   never writable and this call is refused above as `NotSupported`.
    ///
    /// A read-only handle refuses (`NotSupported`): there is no writable fd to
    /// serve.
    pub fn truncate(&self) -> Result<(), FsError> {
        self.cancel.check()?;
        let writable = self
            .write
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some();
        if !writable {
            return Err(FsError::with_message(
                FsErrorKind::NotSupported,
                "this document is open read-only",
            ));
        }
        let cx = OpCtx::new(&self.cancel);
        let opts = WriteOpts {
            create: Create::Never,
            truncate: true,
            append: false,
            mode: None,
            // Dropping a root handle must close it, never remove the document.
            in_place: true,
        };
        // The open *is* the truncation; dropping it is the close.
        let truncated = self.backend.open_write(&self.path, opts, &cx)?;
        drop(truncated);
        self.size.store(0, Ordering::Relaxed);
        Ok(())
    }

    /// Positional read.  `read_at` is the only path: falling back to a shared
    /// cursor would silently serve the wrong bytes to a seekable fd.
    ///
    /// One retry, and only for [`is_session_loss`]: the root daemon was stopped
    /// while this handle sat idle, so the handle is reopened at the same
    /// location and the same offset is read again.  Every other failure — a
    /// real `NotFound`, `AccessDenied`, `Io`, a cancel — is returned unchanged,
    /// and a failed reopen or a failed retry returns the *original* error, so
    /// the caller always learns why the first read failed.
    pub fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        self.cancel.check()?;
        if buf.is_empty() {
            return Ok(0);
        }
        match self.read_once(offset, buf) {
            Err(first) if is_session_loss(&first) => match self.reopen() {
                Ok(()) => match self.read_once(offset, buf) {
                    Ok(n) => Ok(n),
                    // The retry failed too: report the original cause, never
                    // the secondary one, and never a short read.
                    Err(_) => Err(first),
                },
                Err(_) => Err(first),
            },
            other => other,
        }
    }

    fn read_once(&self, offset: u64, buf: &mut [u8]) -> Result<usize, FsError> {
        let mut slot = self.read.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(handle) = slot.as_mut() else {
            return Err(FsError::with_message(
                FsErrorKind::NotSupported,
                "this document is open for writing only",
            ));
        };
        handle
            .read_at(offset, buf)
            .map_err(|e| FsError::from_io(&e, Some(self.path.clone())))
    }

    /// One reopen at the same location; the fresh handle replaces the stale one
    /// in place, so this read and every later read use the new session.
    ///
    /// Resolving again is deliberate: the registry may hold a different
    /// backend instance than the one that served the original open, and the
    /// location is what names the document.  If it no longer resolves at all,
    /// the backend the handle was created with is used, which is at worst a
    /// typed failure from the same session.
    fn reopen(&self) -> Result<(), FsError> {
        // A read-only handle is the only one that can get here; check before
        // resolving so a write-only fd never opens a second session it cannot
        // use.
        if !self.has_read() {
            return Err(FsError::with_message(
                FsErrorKind::NotSupported,
                "this document is open for writing only",
            ));
        }
        let cx = OpCtx::new(&self.cancel);
        let (backend, path) = match self.ctx.registry.resolve(&self.location) {
            Ok((backend, path)) => (backend, path.clone()),
            Err(_) => (Arc::clone(&self.backend), self.path.clone()),
        };
        let fresh = backend.open_read(&path, &cx)?;
        let mut slot = self.read.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        *slot = Some(fresh);
        Ok(())
    }

    fn has_read(&self) -> bool {
        self.read
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_some()
    }

    /// Positional write.  Returns the number of bytes written: every byte, or an
    /// error — a short backend write is retried inside this call, never reported
    /// as success (the provider's `onWrite` contract depends on it).
    ///
    /// No session-loss retry here: see the module note.  An append handle uses
    /// the sequential path, because `O_APPEND` means the offset is ignored and
    /// the core refuses `write_at` on such a handle (Linux `pwrite` would append
    /// anyway, so an offset-based write would be a lie).
    pub fn write_at(&self, offset: u64, buf: &[u8]) -> Result<usize, FsError> {
        self.cancel.check()?;
        let mut slot = self.write.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(writer) = slot.as_mut() else {
            return Err(FsError::with_message(
                FsErrorKind::NotSupported,
                "this document is open read-only",
            ));
        };
        if buf.is_empty() {
            return Ok(0);
        }
        if self.append {
            use std::io::Write as _;
            writer
                .write_all(buf)
                .map_err(|e| FsError::from_io(&e, Some(self.path.clone())))?;
            return Ok(buf.len());
        }
        let mut done = 0usize;
        while done < buf.len() {
            let at = offset.checked_add(done as u64).ok_or_else(|| {
                FsError::with_message(FsErrorKind::InvalidName, "write offset overflows")
            })?;
            let n = writer
                .write_at(at, &buf[done..])
                .map_err(|e| FsError::from_io(&e, Some(self.path.clone())))?;
            // A backend that reports no progress would spin forever; that is a
            // backend bug, not a short write.
            if n == 0 {
                return Err(FsError::with_message(
                    FsErrorKind::Io { errno: 0 },
                    "the backend wrote no bytes",
                ));
            }
            done += n.min(buf.len() - done);
        }
        Ok(done)
    }

    /// Flush without closing.  A read-only handle has nothing to flush, and
    /// saying so is better than a silent success.
    pub fn sync(&self) -> Result<(), FsError> {
        self.cancel.check()?;
        let mut slot = self.write.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(writer) = slot.as_mut() else {
            return Err(FsError::with_message(
                FsErrorKind::NotSupported,
                "this document is open read-only",
            ));
        };
        writer.sync()
    }

    /// Close both handles, finishing the write one.
    ///
    /// `finish` is the "content is complete" contract: it fsyncs (local) or
    /// verifies and closes (root daemon).  Taking the write handle out of the
    /// mutex first means a second close has nothing to finish and cannot call
    /// `finish` twice; the registry makes a repeated close a typed `NotFound`.
    ///
    /// A `finish` that fails is reported to the caller (the provider logs it,
    /// because an fd release has nobody to tell).  It does not endanger the
    /// document: every provider write opens with `WriteOpts::in_place`, so
    /// `fs-root` never removes the target of an unfinished or failed handle —
    /// that rule belongs to the job engine's copy-under-a-new-name path.
    pub fn close(&self) -> Result<(), FsError> {
        let writer = self
            .write
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        // Closing the read handle before `finish` means a long flush cannot keep
        // a read session alive.
        let _ = self.read.lock().unwrap_or_else(|e| e.into_inner()).take();
        match writer {
            Some(writer) => writer.finish(),
            // A read-only close: nothing is flushed and nothing is truncated.
            None => Ok(()),
        }
    }
}

/// [`DocHandle::size`]'s storage form: `-1` is "unknown", everything else is the
/// size.  A file of more than `i64::MAX` bytes does not exist on a phone, so the
/// saturation the ABI already did cannot be observed.
fn encoded_size(size: Option<u64>) -> i64 {
    match size {
        Some(v) => i64::try_from(v).unwrap_or(-1),
        None => -1,
    }
}

/// The error class that means "the daemon session this handle belonged to is
/// gone" — `RootBackend`'s restarted-session and died-session errors.
///
/// The core types them as `FsErrorKind::Disconnected`, and that is matched
/// directly.  A *read*, however, goes through `ReadHandle::read_at`, whose
/// `io::Error` has already stringified the core error
/// (`…: disconnected: the root daemon was restarted …`), so the class is also
/// recognised by the `FsError` display prefix and the absence of an OS errno
/// (`Io { errno: 0 }`).  Narrow on purpose: a real `NotFound`, `AccessDenied`,
/// `Io { errno: 5 }`, a cancel or an unsupported read never matches and is
/// never retried, and the prefix is this crate's own stable format
/// (`FsErrorKind::Disconnected.name()` + `": "`).
fn is_session_loss(e: &FsError) -> bool {
    match e.kind {
        FsErrorKind::Disconnected => true,
        FsErrorKind::Io { errno } if errno == 0 => e.message.starts_with("disconnected: "),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Task 3b fix 1: every provider write mode opens **in place**.  Without
    /// this flag `fs-root` treats a dropped handle as an aborted copy and
    /// removes the target, which for the provider is the user's own file.
    ///
    /// Task 3c fix round 1: and none of them truncates.  A truncating open is
    /// what emptied a file whose open then failed; the truncation is
    /// [`DocHandle::truncate`], after the fd exists.
    #[test]
    fn provider_write_modes_are_in_place_and_never_create_or_truncate() {
        for mode in [
            DocMode::WRITE,
            DocMode::READ_WRITE,
            DocMode::APPEND,
            DocMode::READ_WRITE_TRUNCATE,
        ] {
            let opts = mode.write_opts();
            assert!(opts.in_place, "{mode:?} must be in place");
            assert_eq!(Create::Never, opts.create, "{mode:?} must not create");
            assert!(!opts.truncate, "{mode:?} must not truncate at open");
            assert_eq!(mode.append, opts.append, "{mode:?}");
        }
        // The modes themselves still *ask* for a truncated file: that is what
        // the provider turns into a `truncate` call.
        assert!(DocMode::WRITE.truncate);
        assert!(DocMode::READ_WRITE_TRUNCATE.truncate);
        assert!(!DocMode::READ_WRITE.truncate);
        assert!(!DocMode::APPEND.truncate);
    }

    #[test]
    fn mode_codes_are_the_bridge_contract() {
        assert_eq!(DocMode::READ, DocMode::from_code(crate::abi::DOC_MODE_READ).unwrap());
        assert_eq!(DocMode::WRITE, DocMode::from_code(crate::abi::DOC_MODE_WRITE).unwrap());
        assert_eq!(
            DocMode::READ_WRITE,
            DocMode::from_code(crate::abi::DOC_MODE_READ_WRITE).unwrap()
        );
        assert_eq!(DocMode::APPEND, DocMode::from_code(crate::abi::DOC_MODE_APPEND).unwrap());
        assert_eq!(
            DocMode::READ_WRITE_TRUNCATE,
            DocMode::from_code(crate::abi::DOC_MODE_READ_WRITE_TRUNCATE).unwrap()
        );
        let e = DocMode::from_code(5).unwrap_err();
        assert_eq!(e.kind, FsErrorKind::InvalidName);
        assert!(e.to_string().contains('5'));
    }
}
