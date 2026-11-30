//! Shared helpers for the live network tests.
//!
//! Every test works in its own scratch directory below
//! `/home/comrade/tmp_blazer_nettest` and removes it again on `finish()` or
//! `Drop`.  Nothing outside that literal path is ever removed.
//!
//! By default a test whose server is missing prints one loud `SKIPPED:` line to
//! both stdout and stderr and returns.  With `BLAZER_NET_TESTS=1` the live
//! server is required: a missing prerequisite fails the test instead.

#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const SCRATCH_ROOT: &str = "/home/comrade/tmp_blazer_nettest";

static SEQ: AtomicU64 = AtomicU64::new(0);

/// Live tests were requested: a missing server or credential is a failure.
pub fn required() -> bool {
    matches!(std::env::var("BLAZER_NET_TESTS").as_deref(), Ok("1"))
}

/// Live tests run only when `BLAZER_NET_TESTS=1`: the default
/// `cargo test --workspace` must never need a network.
pub fn enabled(protocol: &str) -> bool {
    if required() {
        return true;
    }
    println!(
        "SKIPPED: live {protocol} tests are disabled; set BLAZER_NET_TESTS=1 to run them"
    );
    eprintln!(
        "SKIPPED: live {protocol} tests are disabled; set BLAZER_NET_TESTS=1 to run them"
    );
    false
}

/// Announce a skip on stdout (shown by `cargo test -- --nocapture`) and on
/// stderr.  Panics instead when the live tests are required.
///
/// Returns `false` so the caller can write `if !support::skip(..) { return; }`.
pub fn skip(reason: &str) -> bool {
    if required() {
        panic!("BLAZER_NET_TESTS=1 but the test cannot run: {reason}");
    }
    println!("SKIPPED: {reason}");
    eprintln!("SKIPPED: {reason}");
    false
}

/// Like [`skip`], but never panics even when `BLAZER_NET_TESTS=1`.  Used for a
/// second, optional device that may simply be off.
pub fn skip_soft(reason: &str) -> bool {
    println!("SKIPPED: {reason}");
    eprintln!("SKIPPED: {reason}");
    false
}

/// Remove the scratch root itself once the last per-test directory is gone.
/// Only this literal path is ever touched.  A non-empty root means another
/// test is still running (`DirectoryNotEmpty`), and a missing root is fine.
fn remove_root_if_empty() {
    let _ = std::fs::remove_dir(SCRATCH_ROOT);
}

/// A per-test scratch directory, removed on drop.  `finish` also asserts that
/// it is gone.
pub struct Scratch {
    dir: PathBuf,
}

impl Scratch {
    pub fn new(name: &str) -> Scratch {
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = PathBuf::from(SCRATCH_ROOT)
            .join(format!("{name}-{}-{seq}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create scratch dir");
        Scratch { dir }
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    pub fn join(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    pub fn str(&self, name: &str) -> String {
        self.join(name).to_string_lossy().into_owned()
    }

    /// Remove the directory and assert it is empty/gone.
    pub fn finish(mut self) {
        self.remove();
        assert!(!self.dir.exists(), "scratch dir still exists: {}", self.dir.display());
    }

    fn remove(&mut self) {
        // Only ever the scratch root's own subpaths are removed.
        if self.dir.starts_with(SCRATCH_ROOT) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
        // The last test to finish also removes the empty root (T1).
        remove_root_if_empty();
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        self.remove();
        if self.dir.exists() {
            eprintln!("ERROR: could not clean {}", self.dir.display());
        }
    }
}
