//! T1: the last per-test `Scratch` also removes the shared scratch root, so a
//! test run leaves no empty `/home/comrade/tmp_blazer_nettest` behind.
//!
//! This binary holds a single test on purpose: the assertion "the root is gone"
//! is only true when no other scratch directory exists, and tests inside one
//! binary run concurrently.

mod support;

use std::path::Path;

#[test]
fn dropping_the_last_scratch_removes_the_shared_root() {
    // Clear a leftover from a crashed earlier run.  Only this literal path is
    // ever removed.
    let _ = std::fs::remove_dir_all(support::SCRATCH_ROOT);
    assert!(!Path::new(support::SCRATCH_ROOT).exists());

    // Drop removes both the per-test directory and the now-empty root.
    let scratch = support::Scratch::new("root-cleanup-drop");
    let dir = scratch.path().to_path_buf();
    assert!(dir.exists());
    assert!(Path::new(support::SCRATCH_ROOT).exists());
    drop(scratch);
    assert!(!dir.exists(), "per-test dir still exists: {}", dir.display());
    assert!(
        !Path::new(support::SCRATCH_ROOT).exists(),
        "the empty scratch root survived a Drop"
    );

    // `finish()` goes through the same path.
    let scratch = support::Scratch::new("root-cleanup-finish");
    let dir = scratch.path().to_path_buf();
    scratch.finish();
    assert!(!dir.exists());
    assert!(
        !Path::new(support::SCRATCH_ROOT).exists(),
        "the empty scratch root survived finish()"
    );
}
