//! One-shot filesystem operations for the provider (task 3c): the create,
//! delete and rename half of a `DocumentsProvider`.
//!
//! These are deliberately *not* job-engine operations.  An Android document
//! provider must answer `createDocument`/`deleteDocument`/`renameDocument`
//! synchronously and truthfully, so each call is one backend call on this
//! thread:
//!
//! | op | what it does |
//! |----|--------------|
//! | [`FS_OP_MKDIR`] | create one directory |
//! | [`FS_OP_CREATE_FILE`] | create one **empty, exclusive** regular file and finish it |
//! | [`FS_OP_REMOVE`] | remove one file/symlink, or one **empty** directory |
//! | [`FS_OP_RENAME`] | rename one node inside **one** backend, never replacing |
//!
//! Refusals, all typed:
//!
//! - anything this core cannot serve (an archive is read-only, a host tree is
//!   somebody else's provider).  A network place is served: the per-transport
//!   write gate lives in the app (`NetworkWrites`), not here (task 6 of the
//!   network-roots plan) — the provider asks it before every change, and its
//!   flags say the same thing;
//! - a rename between two roots or two backend instances: that is a copy plus
//!   a delete, a job engine task, not a provider call (`CrossDevice`);
//! - a rename onto an existing name (`Exists`, never replace): a move that
//!   silently replaced a file would be data loss.
//!
//! Removal is single-node by contract.  A non-empty directory is `NotEmpty`
//! (the backend's `rmdir` answer); it is never walked and never partially
//! deleted.

use std::sync::Arc;

use fs_backend::{Backend, CancelToken, Create, OpCtx, RenameFlags, WriteOpts};
use fs_types::{BPath, FsError, FsErrorKind, Location, RootSpec};

use crate::ctx::Ctx;

/// The op numbers of `blazer_fs_op`.  Part of the Kotlin contract
/// (`NativeBridge.nativeFsOp`, `DocumentOps`).
pub const FS_OP_MKDIR: i32 = 1;
/// Create one empty file, failing with `Exists` if the name is taken.
pub const FS_OP_CREATE_FILE: i32 = 2;
/// Remove one file/symlink or one empty directory.
pub const FS_OP_REMOVE: i32 = 3;
/// Rename inside one backend; `other` is the destination location.
pub const FS_OP_RENAME: i32 = 4;

/// Run one operation.  `mode` carries creation mode bits before the umask
/// (`0` = the backend's default) and is ignored by remove and rename.
pub fn fs_op(
    ctx: &Arc<Ctx>,
    op: i32,
    location: &Location,
    other: Option<&Location>,
    mode: i32,
) -> Result<(), FsError> {
    check_backend(&location.root)?;
    if let Some(dest) = other {
        check_backend(&dest.root)?;
    }

    let cancel = CancelToken::new();
    let (backend, path) = ctx.registry.resolve(location)?;
    let mode_bits = if mode <= 0 { None } else { Some(mode as u32) };

    match op {
        FS_OP_MKDIR => {
            let cx = OpCtx::new(&cancel);
            backend.mkdir(path, mode_bits, &cx)
        }
        FS_OP_CREATE_FILE => create_file(backend.as_ref(), path, mode_bits, &cancel),
        FS_OP_REMOVE => {
            let cx = OpCtx::new(&cancel);
            // `lstat`: a symlink is a file to remove, never the directory it
            // points at.
            let st = backend.stat(path, false, &cx)?;
            backend.remove(path, st.kind.is_dir(), &cx)
        }
        FS_OP_RENAME => {
            let dest = other.ok_or_else(|| FsError::invalid_name("rename without a destination"))?;
            let to_path = rename_target(ctx, &backend, location, dest)?;
            let cx = OpCtx::new(&cancel);
            backend.rename(path, to_path, RenameFlags { no_replace: true }, &cx)
        }
        other => Err(FsError::with_message(
            FsErrorKind::NotSupported,
            format!("unknown filesystem operation {other}"),
        )),
    }
}

/// The destination path of a rename, or the typed refusal.
///
/// Same root **and** the same backend instance: the registry keeps one instance
/// per [`RootSpec`], so a different instance would be a copy through another
/// session, and a different root (two `RootSpec`s) is a cross-root move.
fn rename_target<'a>(
    ctx: &Arc<Ctx>,
    from_backend: &Arc<dyn Backend>,
    from: &Location,
    to: &'a Location,
) -> Result<&'a BPath, FsError> {
    if to.root != from.root {
        return Err(FsError::with_message(
            FsErrorKind::CrossDevice,
            "moving a document between two roots needs a copy and is not enabled yet",
        )
        .other(to.path.clone()));
    }
    let (to_backend, to_path) = ctx.registry.resolve(to)?;
    if !Arc::ptr_eq(from_backend, &to_backend) {
        return Err(FsError::with_message(
            FsErrorKind::CrossDevice,
            "the destination is served by another backend instance; that is a copy, not a rename",
        )
        .other(to.path.clone()));
    }
    Ok(to_path)
}

/// Create one empty file and finish it, so the caller can hand out a document
/// id that already exists and is durable.
///
/// `Create::Exclusive` is the data-loss guard: an existing name is `Exists`,
/// never a truncate.  `in_place: false` is right here — this name did not exist
/// before the open, so an unfinished handle may remove it (and `fs-root` does),
/// and a failed create leaves nothing behind.
fn create_file(
    backend: &dyn Backend,
    path: &BPath,
    mode: Option<u32>,
    cancel: &CancelToken,
) -> Result<(), FsError> {
    let opts = WriteOpts {
        create: Create::Exclusive,
        truncate: false,
        append: false,
        mode,
        in_place: false,
    };
    let writer = {
        let cx = OpCtx::new(cancel);
        backend.open_write(path, opts, &cx)?
    };
    match writer.finish() {
        Ok(()) => Ok(()),
        Err(e) => {
            // Nothing existed under this name before the exclusive create, so
            // removing it on a failed finish cannot lose a byte the caller
            // knows about; leaving an empty document a caller was told does not
            // exist would.
            let cx = OpCtx::new(cancel);
            let _ = backend.remove(path, false, &cx);
            Err(e)
        }
    }
}

/// Which roots these operations are enabled for.  Fails closed.
///
/// A network place is **not** refused here any more (task 6 of the
/// network-roots plan): the per-transport gate lives in the app
/// (`NetworkWrites`), the provider asks it before every change, and the
/// published flags say the same thing.  A second table in the core would be a
/// second source of truth, and a transport the app enabled would fail here on
/// first use.  Everything this core cannot serve — an archive, a host tree
/// someone else's provider owns — still fails closed.
fn check_backend(root: &RootSpec) -> Result<(), FsError> {
    match root {
        RootSpec::Local | RootSpec::Root | RootSpec::Sftp { .. } | RootSpec::Smb { .. } => Ok(()),
        _ => Err(FsError::with_message(
            FsErrorKind::NotSupported,
            "create, delete and rename are only enabled for local storage, the root daemon and network places yet",
        )),
    }
}
