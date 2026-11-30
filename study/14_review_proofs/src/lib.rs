//! Shared helpers for the review-14 proofs.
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

/// `fake14-<mode>`: a symlink to fake14 next to it (the mode is the program
/// name, so parallel backends never race on an environment variable).
pub fn fake_prog(mode: &str) -> PathBuf {
    let target = sibling("fake14");
    let link = sibling(&format!("fake14-{mode}"));
    if std::fs::symlink_metadata(&link).is_err() {
        let _ = std::os::unix::fs::symlink(&target, &link);
    }
    link
}

/// Runs `f` on a thread; `None` if it has not returned after `secs`.
pub fn with_timeout<T: Send + 'static>(secs: f64, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs_f64(secs)).ok()
}

/// (pid, ppid, state) of every process whose comm is `name`.
pub fn procs_named(name: &str) -> Vec<(u32, u32, char)> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir("/proc") {
        for e in rd.flatten() {
            let Ok(pid) = e.file_name().to_string_lossy().parse::<u32>() else { continue };
            let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { continue };
            let Some(close) = stat.rfind(')') else { continue };
            let Some(open) = stat.find('(') else { continue };
            let comm = &stat[open + 1..close];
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

/// Live (not zombie) processes named `name` whose parent is `ppid`.
pub fn live_children(name: &str, ppid: u32) -> Vec<u32> {
    procs_named(name)
        .into_iter()
        .filter(|(_, pp, st)| *pp == ppid && *st != 'Z')
        .map(|(p, _, _)| p)
        .collect()
}

pub fn threads_of_self() -> usize {
    std::fs::read_dir("/proc/self/task").map(|d| d.count()).unwrap_or(0)
}

pub fn fds_of_self() -> usize {
    std::fs::read_dir("/proc/self/fd").map(|d| d.count()).unwrap_or(0)
}

pub fn count_nodes(p: &Path) -> usize {
    let mut n = 0;
    let mut stack = vec![p.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            n += 1;
            if e.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                stack.push(e.path());
            }
        }
    }
    n
}

/// `dirs` directories of `files` empty files each below `root`.
pub fn make_tree(root: &Path, dirs: usize, files: usize) -> usize {
    for i in 0..dirs {
        let sub = root.join(format!("d{i:03}"));
        std::fs::create_dir_all(&sub).unwrap();
        for j in 0..files {
            std::fs::write(sub.join(format!("f{j:05}")), b"").unwrap();
        }
    }
    count_nodes(root)
}

/// Waits until `count()` has not changed for `quiet`, at most `max`.
pub fn wait_stable(count: impl Fn() -> usize, quiet: Duration, max: Duration) -> usize {
    let start = std::time::Instant::now();
    let mut last = count();
    let mut since = std::time::Instant::now();
    while start.elapsed() < max {
        std::thread::sleep(Duration::from_millis(100));
        let now = count();
        if now != last {
            last = now;
            since = std::time::Instant::now();
        } else if since.elapsed() >= quiet {
            break;
        }
    }
    last
}

/// FNV-1a of a path: the size the fake daemons report for it, so a reply
/// that reaches the wrong request is visible.
pub fn fnv(b: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &x in b {
        h ^= x as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h >> 8
}

/// Tiny xorshift, no dependency.
pub struct Rng(pub u64);
impl Rng {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n.max(1)
    }
}

pub fn kill9(pid: u32) {
    let _ = std::process::Command::new("kill").arg("-9").arg(pid.to_string()).status();
}
