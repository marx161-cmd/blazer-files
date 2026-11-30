//! `fs-root`: the root backend.
//!
//! - [`server::serve`] runs the local backend behind a pipe protocol; the
//!   `blazer-rootd` binary is the only caller.
//! - [`client::RootBackend`] implements the `Backend` trait by speaking that
//!   protocol to one long-lived child started through `su`.

pub mod client;
pub mod proto;
pub mod server;
pub mod strict;

pub use client::{RootBackend, Spawn};
pub use proto::{PROTOCOL_VERSION, MAX_FRAME, CHUNK};
pub use server::serve;
