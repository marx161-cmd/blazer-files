//! `fs-backend`: the synchronous `Backend` trait, the registry, cancellation
//! and the generic single-node copy/move layer.

pub mod cancel;
pub mod caseren;
pub mod registry;
pub mod traits;
pub mod transfer;

#[cfg(test)]
mod testutil;
#[cfg(test)]
mod tests;

pub use cancel::{CancelToken, OpCtx};
pub use registry::Registry;
pub use traits::{
    same_file, Backend, CopyOpts, CopyStats, Create, DirEntry, FastIncoming, FastOutgoing, NativeCopy, Preserve, ReadHandle,
    RenameFlags, SetAttrs, TreeErrorAction, WatchDiff, WatchGuard, WatchSink, WriteHandle, WriteOpts,
};
pub use transfer::{
    copy_metadata, copy_node, is_copied_source_kept, is_source_changed, move_node,
    refresh_dir_metadata, resolve_path, same_backend, same_dir, self_target, source_changed,
    set_transfer_log, temp_path_for, MoveStats, SelfTarget, COPIED_SOURCE_KEPT, SOURCE_CHANGED,
    SOURCE_CHANGED_AFTER_PUBLISH,
};
