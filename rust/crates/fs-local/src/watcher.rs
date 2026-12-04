//! inotify watcher that reports changes as **diffs**, not "something changed".
//!
//! The thread keeps a baseline listing, drains the kernel queue with a short
//! quiet window so a burst of creates coalesces, re-lists the directory and
//! sends `WatchDiff { added, removed, changed }` to the sink.  A queue overflow
//! is reported as `overflow = true` with the best-effort diff.  A failed
//! re-list (transient EACCES/EIO/FUSE hiccup) is reported as `overflow = true`
//! and the watcher keeps running: the next event retries.  Deleting the watched
//! directory itself sends one final diff with `ended = true` and stops.
//!
//! The thread sleeps in `poll` with no timeout (an eventfd wakes it to stop),
//! so an idle watcher costs no wake-ups: the sorter's on-arrival watchers run
//! for days in the background.

use std::collections::{HashMap, HashSet};
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{JoinHandle, ThreadId};

use fs_backend::{Backend, CancelToken, DirEntry, OpCtx, WatchDiff, WatchGuard, WatchSink};
use fs_types::{BPath, FsError, FileKind};
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;

use crate::fsutil::errno_err;
use crate::local::LocalBackend;

const QUIET_NS: i64 = 20_000_000;
const MAX_DRAINS: usize = 50;

pub fn start(
    backend: LocalBackend,
    dir: BPath,
    sink: WatchSink,
) -> Result<Box<dyn WatchGuard>, FsError> {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);

    let st = backend.stat(&dir, true, &cx)?;
    if st.kind != FileKind::Dir {
        return Err(FsError::at(fs_types::FsErrorKind::NotDir, Some(dir.clone())));
    }

    let inot = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)
        .map_err(|e| errno_err(e, &dir))?;
    let flags = WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MODIFY
        | WatchFlags::ATTRIB
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
        | WatchFlags::ONLYDIR;
    let dir_bytes = dir.to_bytes();
    let wd = inotify::add_watch(&inot, dir_bytes.as_slice(), flags)
        .map_err(|e| errno_err(e, &dir))?;
    let wake = Arc::new(
        rustix::event::eventfd(0, rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK)
            .map_err(|e| errno_err(e, &dir))?,
    );
    let wake_thread = Arc::clone(&wake);

    let baseline = backend.list_entries(&dir, &cx)?;

    let stop = Arc::new(AtomicBool::new(false));
    let stop_thread = Arc::clone(&stop);
    let thread_id_slot = Arc::new(std::sync::Mutex::new(None));
    let thread_id_writer = Arc::clone(&thread_id_slot);
    let backend2 = backend.clone();
    let dir2 = dir.clone();
    let handle = std::thread::Builder::new()
        .name("blazer-inotify".into())
        .spawn(move || {
            *thread_id_writer.lock().unwrap() = Some(std::thread::current().id());
            run(inot, wd, &wake_thread, backend2, dir2, baseline, sink, stop_thread);
        })
        .map_err(|e| FsError::with_message(fs_types::FsErrorKind::Io { errno: 0 }, e.to_string()))?;

    // Wait until the child published its id so `stop` can detect a self-join.
    let mut id = None;
    for _ in 0..100 {
        if let Some(v) = *thread_id_slot.lock().unwrap() {
            id = Some(v);
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }

    Ok(Box::new(InotifyWatcher { stop, wake, handle: Some(handle), thread_id: id }))
}

struct InotifyWatcher {
    stop: Arc<AtomicBool>,
    /// Written once on stop so the thread leaves its untimed `poll`.
    wake: Arc<rustix::fd::OwnedFd>,
    handle: Option<JoinHandle<()>>,
    thread_id: Option<ThreadId>,
}

impl WatchGuard for InotifyWatcher {
    fn stop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = rustix::io::write(&*self.wake, &1u64.to_ne_bytes());
        let self_join = self
            .thread_id
            .map(|id| id == std::thread::current().id())
            .unwrap_or(false);
        if let Some(h) = self.handle.take() {
            if !self_join {
                let _ = h.join();
            }
            // When dropped from inside the sink callback, the thread is us:
            // detaching is correct (it sees the flag when the sink returns).
        }
    }
}

impl Drop for InotifyWatcher {
    fn drop(&mut self) {
        self.stop();
    }
}

fn fingerprint(e: &DirEntry) -> (u8, u64, i64, u64, u32) {
    (
        e.stat.kind.to_u8(),
        e.stat.size,
        e.stat.mtime_ns.unwrap_or(i64::MIN),
        e.stat.key.map(|k| k.b).unwrap_or(0),
        e.stat.mode.unwrap_or(0) & 0o7777,
    )
}

fn diff(old: &[DirEntry], new: &[DirEntry], overflow: bool, ended: bool) -> WatchDiff {
    let old_map: HashMap<&[u8], &DirEntry> =
        old.iter().map(|e| (e.name.as_slice(), e)).collect();
    let mut added = Vec::new();
    let mut changed = Vec::new();
    let mut seen: HashSet<&[u8]> = HashSet::with_capacity(new.len());
    for e in new {
        match old_map.get(e.name.as_slice()) {
            None => added.push(e.clone()),
            Some(o) => {
                if fingerprint(o) != fingerprint(e) {
                    changed.push(e.clone());
                }
            }
        }
        seen.insert(e.name.as_slice());
    }
    let mut removed: Vec<Vec<u8>> = old
        .iter()
        .filter(|o| !seen.contains(o.name.as_slice()))
        .map(|o| o.name.clone())
        .collect();
    removed.sort();
    WatchDiff { added, removed, changed, overflow, ended }
}

#[allow(clippy::too_many_arguments)]
fn run(
    inot: rustix::fd::OwnedFd,
    wd: i32,
    wake: &rustix::fd::OwnedFd,
    backend: LocalBackend,
    dir: BPath,
    mut baseline: Vec<DirEntry>,
    sink: WatchSink,
    stop: Arc<AtomicBool>,
) {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut buf = vec![MaybeUninit::uninit(); 64 * 1024];

    loop {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        {
            let mut fds = [PollFd::new(&inot, PollFlags::IN), PollFd::new(wake, PollFlags::IN)];
            // No timeout: an idle watcher must not wake the CPU.  Stop writes
            // the eventfd; EINTR just loops.
            let _ = poll(&mut fds, None::<&Timespec>);
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }

        let mut events = 0usize;
        let mut overflow = false;
        let mut gone = false;
        let mut drains = 0usize;
        loop {
            let mut got = 0usize;
            {
                let mut reader = inotify::Reader::new(&inot, &mut buf);
                loop {
                    match reader.next() {
                        Ok(ev) => {
                            got += 1;
                            let m: ReadFlags = ev.events();
                            if m.contains(ReadFlags::QUEUE_OVERFLOW) {
                                overflow = true;
                            }
                            if m.contains(ReadFlags::DELETE_SELF)
                                || m.contains(ReadFlags::IGNORED)
                                || m.contains(ReadFlags::MOVE_SELF)
                            {
                                gone = true;
                            }
                        }
                        Err(Errno::AGAIN) => break,
                        Err(Errno::INTR) => continue,
                        Err(_) => {
                            gone = true;
                            break;
                        }
                    }
                }
            }
            events += got;
            drains += 1;
            if got == 0 || gone || drains >= MAX_DRAINS || stop.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_nanos(QUIET_NS as u64));
        }

        if events == 0 && !overflow && !gone {
            continue;
        }

        let new = if gone {
            Vec::new()
        } else {
            match backend.list_entries(&dir, &cx) {
                Ok(v) => v,
                Err(_) => {
                    // Keep watching: report "reload" and try again on the next
                    // event.  The baseline is kept so a later successful
                    // re-list still produces the right diff.
                    let d = WatchDiff { overflow: true, ..Default::default() };
                    sink(d);
                    continue;
                }
            }
        };
        let d = diff(&baseline, &new, overflow, gone);
        baseline = new;

        if !d.is_empty() {
            sink(d);
        }
        if gone {
            break;
        }
    }

    let _ = inotify::remove_watch(&inot, wd);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::mpsc;
    use std::time::Duration;

    fn bp(p: &std::path::Path) -> BPath {
        BPath::parse(p.to_str().unwrap().as_bytes()).unwrap()
    }

    fn recv_diff(rx: &mpsc::Receiver<WatchDiff>) -> WatchDiff {
        rx.recv_timeout(Duration::from_secs(5))
            .expect("watcher must deliver a diff within 5s")
    }

    /// The thread sleeps in an untimed poll: it must still stop at once, and
    /// an idle watcher must not burn CPU (no periodic wake-ups).
    #[test]
    fn an_idle_watcher_sleeps_and_stops_promptly() {
        let tmp = tempfile::Builder::new()
            .prefix("blazer-watch-idle-")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        // Other tests run watchers in parallel: ours is the one thread named
        // blazer-inotify that appears with it (skip the count if unclear).
        let inotify_tids = || -> std::collections::HashSet<String> {
            std::fs::read_dir("/proc/self/task")
                .map(|r| {
                    r.filter_map(|e| e.ok())
                        .filter(|e| {
                            std::fs::read_to_string(e.path().join("comm"))
                                .map(|c| c.trim() == "blazer-inotify")
                                .unwrap_or(false)
                        })
                        .map(|e| e.file_name().to_string_lossy().into_owned())
                        .collect()
                })
                .unwrap_or_default()
        };
        let before = inotify_tids();
        let backend = LocalBackend::new();
        let mut guard = backend.watch(&bp(tmp.path()), Box::new(|_| {})).unwrap();
        let new: Vec<String> = inotify_tids().difference(&before).cloned().collect();
        let switches = |tid: &str| -> Option<u64> {
            std::fs::read_to_string(format!("/proc/self/task/{tid}/status"))
                .ok()?
                .lines()
                .find_map(|l| l.strip_prefix("voluntary_ctxt_switches:"))
                .and_then(|v| v.trim().parse().ok())
        };
        if let [tid] = new.as_slice() {
            std::thread::sleep(Duration::from_millis(100));
            if let (Some(a), Some(b)) = (switches(tid), {
                std::thread::sleep(Duration::from_millis(600));
                switches(tid)
            }) {
                // The old 50 ms poll made about 12 switches here.
                assert!(b - a <= 2, "idle watcher woke {} times in 600 ms", b - a);
            }
        }
        let t = std::time::Instant::now();
        guard.stop();
        assert!(t.elapsed() < Duration::from_millis(500), "stop took {:?}", t.elapsed());
    }

    #[test]
    fn reports_create_delete_and_rename_as_diffs() {
        let tmp = tempfile::Builder::new()
            .prefix("blazer-watch-")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let backend = LocalBackend::new();
        let (tx, rx) = mpsc::channel();
        let guard = backend
            .watch(
                &bp(tmp.path()),
                Box::new(move |d| {
                    let _ = tx.send(d);
                }),
            )
            .unwrap();

        std::fs::write(tmp.path().join("created.txt"), b"x").unwrap();
        let d = recv_diff(&rx);
        let names: Vec<Vec<u8>> = d.added.iter().map(|e| e.name.clone()).collect();
        assert!(names.contains(&b"created.txt".to_vec()), "got {names:?}");

        std::fs::remove_file(tmp.path().join("created.txt")).unwrap();
        let d = recv_diff(&rx);
        assert!(d.removed.contains(&b"created.txt".to_vec()));

        std::fs::write(tmp.path().join("old.txt"), b"y").unwrap();
        let d = recv_diff(&rx);
        assert!(d.added.iter().any(|e| e.name == b"old.txt"));
        std::fs::rename(tmp.path().join("old.txt"), tmp.path().join("new.txt")).unwrap();
        let mut ok = false;
        for _ in 0..3 {
            let d = recv_diff(&rx);
            if d.added.iter().any(|e| e.name == b"new.txt")
                && d.removed.contains(&b"old.txt".to_vec())
            {
                ok = true;
                break;
            }
        }
        assert!(ok, "rename must appear as remove + add");

        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(tmp.path().join("new.txt"))
            .unwrap();
        f.write_all(b"more").unwrap();
        f.flush().unwrap();
        drop(f);
        let mut changed = false;
        for _ in 0..4 {
            let d = recv_diff(&rx);
            if d.changed.iter().any(|e| e.name == b"new.txt") {
                changed = true;
                break;
            }
        }
        assert!(changed, "append must show up as a changed entry");

        drop(guard);
    }

    #[test]
    fn burst_of_creates_coalesces() {
        let tmp = tempfile::Builder::new()
            .prefix("blazer-watch-burst-")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let backend = LocalBackend::new();
        let (tx, rx) = mpsc::channel();
        let guard = backend
            .watch(
                &bp(tmp.path()),
                Box::new(move |d| {
                    let _ = tx.send(d);
                }),
            )
            .unwrap();

        for i in 0..300 {
            std::fs::write(tmp.path().join(format!("f{i:03}")), b"x").unwrap();
        }
        let mut total = 0usize;
        let mut diffs = 0usize;
        while total < 300 && diffs < 20 {
            let d = recv_diff(&rx);
            total += d.added.len();
            diffs += 1;
        }
        assert!(total >= 300, "all creates must be reported (got {total})");
        assert!(diffs <= 20, "the burst must coalesce, got {diffs} diffs");
        drop(guard);
    }

    #[test]
    fn deleting_the_watched_directory_ends_the_watch() {
        let tmp = tempfile::Builder::new()
            .prefix("blazer-watch-del-")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let target = tmp.path().join("sub");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("a"), b"x").unwrap();
        let backend = LocalBackend::new();
        let (tx, rx) = mpsc::channel();
        let guard = backend
            .watch(
                &bp(&target),
                Box::new(move |d| {
                    let _ = tx.send(d);
                }),
            )
            .unwrap();
        std::fs::remove_file(target.join("a")).unwrap();
        std::fs::remove_dir(&target).unwrap();
        let mut saw_removal = false;
        let mut saw_end = false;
        for _ in 0..4 {
            if let Ok(d) = rx.recv_timeout(Duration::from_secs(3)) {
                if d.removed.contains(&b"a".to_vec()) {
                    saw_removal = true;
                }
                if d.ended {
                    saw_end = true;
                }
            }
        }
        assert!(saw_removal, "removal of entries must be reported");
        assert!(saw_end, "the watch must end with an explicit event");
        drop(guard);
    }

    #[test]
    fn a_failed_relist_keeps_the_watcher_alive() {
        if read_uid() == 0 {
            eprintln!("SKIPPED: running as root, chmod 000 does not block listing");
            return;
        }
        let tmp = tempfile::Builder::new()
            .prefix("blazer-watch-recover-")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let backend = LocalBackend::new();
        let (tx, rx) = mpsc::channel();
        let guard = backend
            .watch(
                &bp(tmp.path()),
                Box::new(move |d| {
                    let _ = tx.send(d);
                }),
            )
            .unwrap();

        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o000)).unwrap();
        let first = rx.recv_timeout(Duration::from_secs(3)).unwrap();
        assert!(first.overflow, "a failed re-list must be reported as overflow");
        std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o755)).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        std::fs::write(tmp.path().join("new.txt"), b"x").unwrap();
        let mut found = false;
        for _ in 0..4 {
            if let Ok(d) = rx.recv_timeout(Duration::from_secs(3)) {
                if d.added.iter().any(|e| e.name == b"new.txt") {
                    found = true;
                    break;
                }
            }
        }
        assert!(found, "a create after recovery must still be reported");
        drop(guard);
    }

    #[test]
    fn dropping_the_guard_from_the_sink_does_not_panic() {
        let tmp = tempfile::Builder::new()
            .prefix("blazer-watch-selfjoin-")
            .tempdir_in(std::env::temp_dir())
            .unwrap();
        let backend = LocalBackend::new();
        let slot: Arc<std::sync::Mutex<Option<Box<dyn WatchGuard>>>> =
            Arc::new(std::sync::Mutex::new(None));
        let slot2 = Arc::clone(&slot);
        let guard = backend
            .watch(
                &bp(tmp.path()),
                Box::new(move |_d| {
                    // Dropping the guard from inside the callback must not
                    // attempt a self-join.
                    slot2.lock().unwrap().take();
                }),
            )
            .unwrap();
        *slot.lock().unwrap() = Some(guard);
        std::fs::write(tmp.path().join("x"), b"1").unwrap();
        std::thread::sleep(Duration::from_millis(300));
    }

    fn read_uid() -> u32 {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                return rest.split_whitespace().next().unwrap().parse().unwrap_or(0);
            }
        }
        0
    }
}
