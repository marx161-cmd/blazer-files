//! `fs-local`: the local POSIX backend on `rustix`.
//!
//! Paths are bytes.  All operations are relative to directory file descriptors
//! walked one component at a time, so names that are not UTF-8 and paths longer
//! than `PATH_MAX` both work.

pub mod caseren;
pub mod copy;
pub mod fsutil;
pub mod local;
pub mod mounts;
pub mod watcher;

pub use local::LocalBackend;
pub use mounts::{MountEntry, MountTable};

#[cfg(test)]
mod tests;
