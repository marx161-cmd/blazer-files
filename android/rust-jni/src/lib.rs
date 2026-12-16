//! blazer-files JNI bridge: the one module that touches core types.
//!
//! Everything the Android app can do is a coarse call here: a location (or a
//! list of them), a sort key, flags and a job spec go in; one binary buffer in
//! the 7.5 wire format comes out.  No per-entry JNI calls, no Rust → Java
//! callbacks in a hot path; jobs are polled through fixed 128-byte snapshots
//! and questions are answered by id.
//!
//! Layout:
//! - [`abi`] — plain `extern "C"` functions over opaque handles.  Host tests
//!   call these directly (no JVM needed).
//! - [`jni_bridge`] — the thin `Java_...` layer on top of [`abi`].
//!
//! If the core's API drifts, this is the only crate that has to follow.

pub mod abi;
pub mod archive;
pub mod batch_rename;
pub mod counts;
pub mod ctx;
pub mod doc;
pub mod fsop;
pub mod handles;
pub mod hashing;
pub mod job_extras;
pub mod jni_bridge;
pub mod listing;
pub mod net;
pub mod props;
pub mod search;
pub mod sorter;
pub mod watch;
pub mod wireext;

pub use abi::*;
pub use ctx::Ctx;
