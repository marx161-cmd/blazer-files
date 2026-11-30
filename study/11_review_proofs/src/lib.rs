//! Shared helpers for the proofs.
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use fs_types::BPath;

pub fn bp(p: &Path) -> BPath {
    BPath::parse(p.as_os_str().as_bytes()).unwrap()
}

/// A fresh, empty directory `<work>/<name>-<pid>-<n>` (never reuses or deletes anything).
pub fn fresh(work: &Path, name: &str) -> PathBuf {
    for n in 0.. {
        let d = work.join(format!("{name}-{}-{n}", std::process::id()));
        if std::fs::create_dir(&d).is_ok() {
            return d;
        }
    }
    unreachable!()
}

/// The daemon built next to this program (`rootd`, same code as the shipped
/// `android/rust-jni/src/bin/blazer_rootd.rs`: `fs_root::serve` on stdin/stdout).
pub fn sibling(name: &str) -> PathBuf {
    let me = std::env::current_exe().unwrap();
    me.parent().unwrap().join(name)
}
