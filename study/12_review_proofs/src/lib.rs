//! Shared helpers for the review-12 proofs.
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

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

/// A program built next to this one.
pub fn sibling(name: &str) -> PathBuf {
    let me = std::env::current_exe().unwrap();
    me.parent().unwrap().join(name)
}

/// Runs `f` on a thread; `None` if it has not returned after `secs`.
pub fn with_timeout<T: Send + 'static>(secs: f64, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs_f64(secs)).ok()
}

/// Direct children of this process whose comm is `name`.
pub fn children_named(name: &str) -> Vec<u32> {
    let me = std::process::id();
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
            // pid (comm) state ppid ...
            let Some(close) = stat.rfind(')') else { continue };
            let comm = &stat[stat.find('(').unwrap() + 1..close];
            let rest: Vec<&str> = stat[close + 2..].split(' ').collect();
            let ppid: u32 = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            if comm == name && (ppid == me || name == "rootd-orphan") {
                out.push(pid);
            }
        }
    }
    out
}

/// Every process whose comm is `name` and whose parent is `ppid` or 1/subreaper
/// (for grandchildren that outlive their shell).
pub fn procs_named(name: &str) -> Vec<(u32, u32, char)> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
            let Some(close) = stat.rfind(')') else { continue };
            let comm = &stat[stat.find('(').unwrap() + 1..close];
            let rest: Vec<&str> = stat[close + 2..].split(' ').collect();
            let state = rest.first().and_then(|s| s.chars().next()).unwrap_or('?');
            let ppid: u32 = rest.get(1).and_then(|s| s.parse().ok()).unwrap_or(0);
            if comm == name {
                out.push((pid, ppid, state));
            }
        }
    }
    out
}

pub fn count_files(p: &Path) -> usize {
    let mut n = 0;
    if let Ok(rd) = std::fs::read_dir(p) {
        for e in rd.flatten() {
            n += 1;
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                n += count_files(&e.path());
            }
        }
    }
    n
}
