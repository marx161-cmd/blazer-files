//! Regression tests for review 14 (`study/14_review_root_fixes3.md`):
//!
//! - M1: a cancelled queued delete is **never started**, and several cancels
//!   are remembered at once (`server.rs` keeps a set, not one slot);
//! - M2: the input thread never blocks on the work queue, so `OP_CANCEL` and
//!   the EOF that means "the app is gone" are seen with more than 16 frames
//!   waiting; a flood over the cap is answered `Busy` instead;
//! - S1: a waiter of a dead daemon never cancels or tears down the new one;
//! - S2: the idle reaper counts a long single write / read / delete as activity;
//! - S3: owner inheritance is applied only to the node that was just created;
//! - S4: a daemon whose output closed while it stays alive is restarted.
//!
//! Everything runs as this user over pipes: no su, no adb, no phone.

use std::fs;
use std::io::{Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::{Backend, CancelToken, Create, OpCtx, TreeErrorAction, WriteOpts};
use fs_root::{proto, strict, RootBackend};
use fs_types::BPath;

// ---------------------------------------------------------------------------
// Helpers

fn daemon() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_blazer-rootd"))
}

fn backend() -> RootBackend {
    RootBackend::direct(daemon())
}

fn fake(mode: &str) -> RootBackend {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/testdata/fakes");
    fs::create_dir_all(&dir).unwrap();
    let link = dir.join(format!("fake-rootd-{mode}"));
    if fs::symlink_metadata(&link).is_err() {
        let _ = std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_fake-rootd"), &link);
    }
    RootBackend::direct(&link)
}

fn work(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("target/testdata")
        .join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn bp(p: &Path) -> BPath {
    BPath::parse(p.as_os_str().as_encoded_bytes()).unwrap()
}

fn count(dir: &Path) -> usize {
    let mut n = 0;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.flatten() {
            n += 1;
            if e.path().is_dir() {
                stack.push(e.path());
            }
        }
    }
    n
}

fn files(dir: &Path, n: usize) -> usize {
    fs::create_dir_all(dir).unwrap();
    for i in 0..n {
        fs::write(dir.join(format!("f{i:05}.bin")), b"").unwrap();
    }
    count(dir)
}

fn kill9(pid: u32) {
    let _ = Command::new("kill").arg("-9").arg(pid.to_string()).status();
}

// ---------------------------------------------------------------------------
// A raw protocol connection, read on demand (so the test can deliberately let
// the daemon's write block on a full pipe, which is what makes the queue fill
// without any timing luck).

struct Raw {
    child: Child,
    input: Option<ChildStdin>,
    out: std::process::ChildStdout,
}

impl Raw {
    fn start() -> Raw {
        let mut child = Command::new(daemon())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let input = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let mut raw = Raw { child, input: Some(input), out };
        let mut body = Vec::new();
        proto::put_u16(&mut body, proto::PROTOCOL_VERSION);
        proto::put_u32(&mut body, proto::CHUNK as u32);
        raw.send(proto::OP_HELLO, 1, &body);
        match raw.recv(Duration::from_secs(10)) {
            Some(f) if f[0] == proto::OP_HELLO | 0x80 => {}
            other => panic!("no hello: {:?}", other.map(|f| f[0])),
        }
        raw
    }

    fn send(&mut self, op: u8, id: u32, body: &[u8]) {
        let mut payload = Vec::with_capacity(5 + body.len());
        proto::put_u8(&mut payload, op);
        proto::put_u32(&mut payload, id);
        payload.extend_from_slice(body);
        let input = self.input.as_mut().expect("stdin is open");
        proto::write_frame(input, &payload).expect("write frame");
    }

    fn remove_tree(&mut self, id: u32, p: &Path) {
        let mut body = Vec::new();
        proto::put_blob(&mut body, p.as_os_str().as_encoded_bytes());
        self.send(proto::OP_REMOVE_TREE, id, &body);
    }

    fn stat(&mut self, id: u32, p: &Path) {
        let mut body = Vec::new();
        proto::put_blob(&mut body, p.as_os_str().as_encoded_bytes());
        proto::put_u8(&mut body, 0);
        self.send(proto::OP_STAT, id, &body);
    }

    fn ping(&mut self, id: u32) {
        self.send(proto::OP_PING, id, &[]);
    }

    fn cancel(&mut self, target: u32) {
        let mut body = Vec::new();
        proto::put_u32(&mut body, target);
        self.send(proto::OP_CANCEL, 0, &body);
    }

    fn close_stdin(&mut self) {
        self.input = None;
    }

    /// One frame, or `None` if nothing arrived within `d`.
    fn recv(&mut self, d: Duration) -> Option<Vec<u8>> {
        use rustix::event::{poll, PollFd, PollFlags, Timespec};
        let fd = unsafe { rustix::fd::BorrowedFd::borrow_raw(self.out.as_raw_fd()) };
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        let ts = Timespec {
            tv_sec: d.as_secs() as i64,
            tv_nsec: d.subsec_nanos() as i64,
        };
        loop {
            match poll(&mut fds, Some(&ts)) {
                Ok(0) => return None,
                Ok(_) => return proto::read_frame(&mut self.out).ok(),
                Err(rustix::io::Errno::INTR) => continue,
                Err(_) => return None,
            }
        }
    }

    /// Everything that arrives until the stream has been quiet for `quiet`.
    fn drain(&mut self, quiet: Duration, max: Duration) -> Vec<Vec<u8>> {
        let mut all = Vec::new();
        let start = Instant::now();
        while start.elapsed() < max {
            match self.recv(quiet) {
                Some(f) => all.push(f),
                None => break,
            }
        }
        all
    }
}

fn code_of(frame: &[u8]) -> u32 {
    proto::Body::new(&frame[5..]).u32().unwrap_or(0)
}

fn interrupted_code() -> u32 {
    fs_types::FsErrorKind::Interrupted.code() as u32
}

fn busy_code() -> u32 {
    fs_types::FsErrorKind::Busy.code() as u32
}

/// A directory big enough that its listing cannot fit in a pipe buffer: the
/// daemon's worker blocks half-way through it, which is how a test queues
/// requests behind a request that is really running.
fn blocking_dir(root: &Path, name: &str) -> (PathBuf, usize) {
    let dir = root.join(name);
    let n = files(&dir, 1500);
    (dir, n)
}

// ---------------------------------------------------------------------------
// M1: cancels live in a set, and a queued request that was cancelled never runs

#[test]
fn a_cancelled_queued_delete_is_never_started() {
    let root = work("m1_cancel_set");
    let (big, _) = blocking_dir(&root, "listing");
    let b = root.join("B");
    let c = root.join("C");
    let nb = files(&b, 40);
    let nc = files(&c, 40);

    let mut raw = Raw::start();
    raw.send(proto::OP_LIST, 2, &{
        let mut body = Vec::new();
        proto::put_blob(&mut body, big.as_os_str().as_encoded_bytes());
        body
    });
    // The worker is now blocked writing the listing: nothing is read from the
    // daemon, so its pipe fills.
    std::thread::sleep(Duration::from_millis(300));

    // Two work requests queue up behind it, and BOTH are cancelled.  With one
    // cancel slot the second cancel overwrote the first and B was deleted in
    // full (review 14, M1 / B1, B1b).
    raw.remove_tree(3, &b);
    raw.remove_tree(4, &c);
    raw.cancel(3);
    raw.cancel(4);

    let frames = raw.drain(Duration::from_millis(700), Duration::from_secs(60));
    let mut interrupted: Vec<u32> = frames
        .iter()
        .filter(|f| f[0] == proto::OP_ERROR && code_of(f) == interrupted_code())
        .map(|f| u32::from_le_bytes([f[1], f[2], f[3], f[4]]))
        .collect();
    interrupted.sort_unstable();

    assert_eq!(
        count(&b),
        nb,
        "a request cancelled while it waited was started and deleted {nb} nodes"
    );
    assert_eq!(count(&c), nc, "the second cancelled request ran too");
    assert_eq!(interrupted, vec![3, 4], "each cancelled request must be answered Interrupted");

    // The session is still usable.
    raw.ping(9);
    let ping = raw
        .recv(Duration::from_secs(10))
        .expect("a ping after the cancels");
    assert_eq!(ping[0], proto::OP_PING | 0x80);
}

// ---------------------------------------------------------------------------
// M2: the reader never blocks, so control frames are seen with a full queue

#[test]
fn cancel_is_seen_with_more_than_sixteen_queued_frames() {
    let root = work("m2_cancel_queue");
    let (big, _) = blocking_dir(&root, "listing");
    let b = root.join("B");
    let nb = files(&b, 40);

    let mut raw = Raw::start();
    raw.send(proto::OP_LIST, 2, &{
        let mut body = Vec::new();
        proto::put_blob(&mut body, big.as_os_str().as_encoded_bytes());
        body
    });
    std::thread::sleep(Duration::from_millis(300));

    // The delete is the first thing after the listing, and 40 further requests
    // (more than the old 16-frame queue) plus the CANCEL follow it in the pipe.
    // A reader that blocks on a full queue never reaches the CANCEL while the
    // delete runs, and the cancelled delete is carried out in full (M2 / B5).
    raw.remove_tree(60, &b);
    for id in 10..50 {
        raw.stat(id, &big);
    }
    raw.cancel(60);

    let frames = raw.drain(Duration::from_millis(700), Duration::from_secs(60));
    let saw_cancel = frames.iter().any(|f| {
        f[0] == proto::OP_ERROR
            && u32::from_le_bytes([f[1], f[2], f[3], f[4]]) == 60
            && code_of(f) == interrupted_code()
    });
    assert!(saw_cancel, "the daemon never answered the cancel for request 60");
    assert_eq!(count(&b), nb, "with a full queue the cancel was not read and the delete ran");
}

#[test]
fn eof_is_seen_with_a_full_work_queue() {
    let root = work("m2_eof_queue");
    let (big, _) = blocking_dir(&root, "listing");

    let mut raw = Raw::start();
    // A listing whose frames fill the pipe: the worker is blocked in a write.
    raw.send(proto::OP_LIST, 2, &{
        let mut body = Vec::new();
        proto::put_blob(&mut body, big.as_os_str().as_encoded_bytes());
        body
    });
    std::thread::sleep(Duration::from_millis(300));
    // 64 requests queue behind it: more than the old 16-frame queue, after
    // which the reader used to block and stop seeing the EOF.  A delete is
    // queued too: after the EOF it must not run at all.
    let a = root.join("A");
    let na = files(&a, 40);
    raw.remove_tree(80, &a);
    for id in 10..74 {
        raw.stat(id, &big);
    }
    // The app dies.
    raw.close_stdin();
    std::thread::sleep(Duration::from_millis(200));

    // Drain so the blocked listing can continue.  It must notice the EOF
    // between two entries and answer `Interrupted` instead of running to the
    // end (review 14, M2 / B5: with a blocking reader the EOF was not seen and
    // the work finished).
    let frames = raw.drain(Duration::from_millis(700), Duration::from_secs(60));
    let listing_stopped = frames.iter().any(|f| {
        f[0] == proto::OP_ERROR
            && u32::from_le_bytes([f[1], f[2], f[3], f[4]]) == 2
            && code_of(f) == interrupted_code()
    });
    assert!(
        listing_stopped,
        "the EOF was not seen while the queue was full: the listing ran to the end"
    );
    assert_eq!(
        count(&a),
        na,
        "a queued delete was started after the app that asked for it was gone"
    );

    let started = Instant::now();
    loop {
        match raw.child.try_wait().unwrap() {
            Some(_) => break,
            None if started.elapsed() < Duration::from_secs(15) => {
                std::thread::sleep(Duration::from_millis(20))
            }
            None => panic!("the daemon did not exit after its stdin closed"),
        }
    }
}

#[test]
fn a_flood_over_the_cap_is_answered_busy_and_control_still_works() {
    let root = work("m2_busy");
    let (big, _) = blocking_dir(&root, "listing");

    let mut raw = Raw::start();
    raw.send(proto::OP_LIST, 2, &{
        let mut body = Vec::new();
        proto::put_blob(&mut body, big.as_os_str().as_encoded_bytes());
        body
    });
    std::thread::sleep(Duration::from_millis(300));

    // Far more than the work-queue cap (1024 in server.rs).  The reader must
    // keep reading: the surplus is answered Busy, never queued, and never
    // stops it from seeing the cancel below.
    for id in 1000..2100 {
        raw.stat(id, &big);
    }
    raw.cancel(1500);

    let frames = raw.drain(Duration::from_millis(700), Duration::from_secs(60));
    let busy = frames
        .iter()
        .filter(|f| f[0] == proto::OP_ERROR && code_of(f) == busy_code())
        .count();
    let cancelled_seen = frames.iter().any(|f| {
        f[0] == proto::OP_ERROR
            && u32::from_le_bytes([f[1], f[2], f[3], f[4]]) == 1500
            && code_of(f) == interrupted_code()
    });
    assert!(busy >= 50, "only {busy} of the surplus 76 requests were answered Busy");
    assert!(cancelled_seen, "a cancel sent after the flood was not seen");
}

// ---------------------------------------------------------------------------
// S2: the idle reaper must not kill a single long operation

#[test]
fn a_long_single_operation_is_not_killed_by_the_idle_reaper() {
    let root = work("s2_idle_activity");
    let be = backend().with_idle_shutdown(Duration::from_millis(400));
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let pid = {
        assert!(be.stat(&bp(&root), false, &cx).is_ok());
        be.daemon_pid().expect("a daemon")
    };

    // A slow write: 12 chunks, 100 ms apart (1.2 s > the 0.4 s TTL).
    let mut w = be
        .open_write(
            &bp(&root.join("slow.bin")),
            WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None, in_place: false },
            &cx,
        )
        .expect("open_write");
    for _ in 0..12 {
        w.write_all(&vec![7u8; 65536]).expect("a slow write must not be killed");
        std::thread::sleep(Duration::from_millis(100));
    }
    w.finish().expect("finish a slow write");
    assert_eq!(fs::metadata(root.join("slow.bin")).unwrap().len(), 12 * 65536);
    assert_eq!(be.daemon_pid(), Some(pid), "the idle reaper restarted the daemon under a write");

    // A slow read of a 2 MiB file: 32 chunks, 50 ms apart (1.6 s).
    fs::write(root.join("src.bin"), vec![3u8; 2 << 20]).unwrap();
    let mut r = be.open_read(&bp(&root.join("src.bin")), &cx).expect("open_read");
    let mut buf = vec![0u8; 65536];
    let mut got = 0usize;
    loop {
        let n = r.read(&mut buf).expect("a slow read must not be killed");
        if n == 0 {
            break;
        }
        got += n;
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(got, 2 << 20);
    assert_eq!(be.daemon_pid(), Some(pid), "the idle reaper restarted the daemon under a read");
    drop(r);

    // A slow recursive delete: 1 ms per reported node (1.2 s for 1200 nodes).
    let tree = root.join("tree");
    for i in 0..6 {
        let sub = tree.join(format!("d{i}"));
        fs::create_dir_all(&sub).unwrap();
        for j in 0..200 {
            fs::write(sub.join(format!("f{j}")), b"").unwrap();
        }
    }
    let total = count(&tree);
    let result = be.remove_tree(
        &bp(&tree),
        &cx,
        &mut |_, _| TreeErrorAction::Skip,
        &mut |_| std::thread::sleep(Duration::from_millis(1)),
    );
    assert!(result.is_ok(), "a slow delete must not be killed: {result:?}");
    assert_eq!(count(&tree), 0, "the delete of {total} nodes did not finish");
    assert_eq!(be.daemon_pid(), Some(pid), "the idle reaper restarted the daemon under a delete");
    assert_eq!(be.in_flight(), 0, "every activity guard was released");

    // An idle daemon is still stopped (R23 must keep working).
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if be.daemon_pid().is_none() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the idle daemon was never stopped");
}

// ---------------------------------------------------------------------------
// S1: a stale waiter must not cancel or tear down a new session

#[test]
fn a_stale_generation_can_neither_cancel_nor_tear_down_a_live_session() {
    // Deterministic form of S1 (the stress test above is the reviewer's A3
    // shape, which only reproduces now and then): a leftover waiter carries the
    // generation it sent its request in, and that check is what protects the
    // new session.
    let logdir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/testdata/fakes");
    fs::create_dir_all(&logdir).unwrap();
    let be = fake("logger");
    let t = CancelToken::new();
    assert!(be.stat(&bp(Path::new("/s1s/warm")), false, &OpCtx::new(&t)).is_ok());
    let pid = be.daemon_pid().expect("a daemon");
    let log_path = logdir.join(format!("{pid}.log"));
    let cancels = || {
        fs::read_to_string(&log_path)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with("04 "))
            .count()
    };
    let generation = be.generation();
    let stale = generation.wrapping_sub(1);

    // A cancel from the previous session is not sent at all.
    assert_eq!(cancels(), 0);
    be.abandon_for_test(999, stale);
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(cancels(), 0, "a stale generation sent OP_CANCEL to the live daemon");
    // …while a cancel of the current session is sent (the check is not simply
    // "never abandon").
    be.abandon_for_test(999, generation);
    let started = Instant::now();
    while cancels() == 0 && started.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(cancels(), 1, "a current cancel must reach the daemon");

    // A stale tear-down leaves the session alone.
    be.teardown_for_test(stale, "stale");
    assert_eq!(be.daemon_pid(), Some(pid), "a stale waiter tore the live session down");
    let t = CancelToken::new();
    assert!(be.stat(&bp(Path::new("/s1s/after")), false, &OpCtx::new(&t)).is_ok());
    // …and a tear-down of the current session still works.
    be.teardown_for_test(be.generation(), "current");
    assert_eq!(be.daemon_pid(), None, "a current tear-down must stop the session");
}

#[test]
fn a_stale_waiter_never_cancels_or_tears_down_the_new_session() {
    let logdir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/testdata/fakes");
    fs::create_dir_all(&logdir).unwrap();
    let mut stray = 0usize;
    let mut extra_spawns = 0usize;
    for trial in 0..8 {
        let be = fake("logger");
        let t = CancelToken::new();
        assert!(be.stat(&bp(Path::new("/s1/warm")), false, &OpCtx::new(&t)).is_ok());
        let first = be.daemon_pid().expect("first daemon");

        // A request the fake never answers.
        let (b2, t2) = (be.clone(), CancelToken::new());
        let waiter = std::thread::spawn(move || {
            b2.stat(&bp(Path::new("/s1/hang")), false, &OpCtx::new(&t2))
                .map(|_| ())
                .map_err(|e| e.to_string())
        });
        std::thread::sleep(Duration::from_millis(80));

        // A caller that keeps the backend busy, as the app's UI and job
        // workers do; it is what spawns the replacement session the moment the
        // old one dies.
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let pids = std::sync::Arc::new(std::sync::Mutex::new(Vec::<u32>::new()));
        let hammer = {
            let (be, stop, pids) = (be.clone(), stop.clone(), pids.clone());
            std::thread::spawn(move || {
                let mut n = 0u64;
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    n += 1;
                    let t = CancelToken::new();
                    let _ = be.stat(&bp(Path::new(&format!("/s1/hammer/{n}"))), false, &OpCtx::new(&t));
                    if let Some(pid) = be.daemon_pid() {
                        let mut p = pids.lock().unwrap();
                        if !p.contains(&pid) {
                            p.push(pid);
                        }
                    }
                }
            })
        };

        // The daemon dies.  The waiter learns `Disconnected` and would (without
        // the generation check) abandon its id and tear the session down —
        // whichever session is current by then, i.e. the new one.
        kill9(first);
        std::thread::sleep(Duration::from_millis(400));
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        hammer.join().unwrap();
        let _ = waiter.join().unwrap();
        let pids = pids.lock().unwrap().clone();
        assert!(!pids.is_empty(), "trial {trial}: no session ever served the hammer");

        // One replacement, not two: a stale tear-down would have killed it and
        // left a third daemon.
        let fresh_pids: Vec<u32> = pids.iter().copied().filter(|p| *p != first).collect();
        extra_spawns += fresh_pids.len().saturating_sub(1);
        // No cancel may reach a daemon that never had a cancelled request.
        for pid in &fresh_pids {
            let log = fs::read_to_string(logdir.join(format!("{pid}.log"))).unwrap_or_default();
            stray += log.lines().filter(|l| l.starts_with("04 ")).count();
        }
        // The surviving daemon is still alive and answering.
        let t = CancelToken::new();
        assert!(be.stat(&bp(Path::new("/s1/after")), false, &OpCtx::new(&t)).is_ok());
        drop(be);
    }
    assert_eq!(stray, 0, "a stale waiter sent OP_CANCEL to the new daemon {stray} times");
    assert_eq!(extra_spawns, 0, "a stale waiter tore the new daemon down {extra_spawns} times");
}

// ---------------------------------------------------------------------------
// S4: a live child with a dead output pipe is detected and replaced

#[test]
fn a_daemon_whose_output_closed_is_restarted() {
    let be = fake("close_stdout");
    let mut pids: Vec<u32> = Vec::new();
    let mut gens: Vec<u64> = Vec::new();
    let mut disconnected = 0usize;
    for i in 0..4 {
        let t = CancelToken::new();
        let deadline = Instant::now() + Duration::from_millis(1500);
        let started = Instant::now();
        let r = be.stat(
            &bp(Path::new(&format!("/s4/{i}"))),
            false,
            &OpCtx::with_deadline(&t, deadline),
        );
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(1200),
            "call {i} waited {elapsed:?}: a dead reader was not noticed"
        );
        // Either a typed `Disconnected`, or the answer of a session that was
        // replaced mid-call; never a full-deadline timeout in a dead router.
        if let Err(e) = &r {
            assert!(
                matches!(e.kind, fs_types::FsErrorKind::Disconnected),
                "call {i} must fail as disconnected, not {:?}",
                e.kind
            );
            disconnected += 1;
        }
        gens.push(be.generation());
        if let Some(pid) = be.daemon_pid() {
            if !pids.contains(&pid) {
                pids.push(pid);
            }
        }
    }
    assert!(disconnected >= 1, "the closed output was never noticed");
    // Every call either tore the dead session down or started a replacement:
    // the generation moves on instead of staying at the dead session's.
    assert!(
        gens[gens.len() - 1] > gens[0],
        "the dead-reader session was never replaced (generations {gens:?})"
    );
    assert!(
        pids.len() >= 2,
        "four calls were all served by one daemon whose output is closed: {pids:?}"
    );
}

// ---------------------------------------------------------------------------
// S3: inheritance only lands on the node that was just created

fn open_dir(p: &Path) -> rustix::fd::OwnedFd {
    rustix::fs::open(
        p,
        rustix::fs::OFlags::PATH
            | rustix::fs::OFlags::DIRECTORY
            | rustix::fs::OFlags::CLOEXEC,
        rustix::fs::Mode::empty(),
    )
    .unwrap()
}

fn other_group() -> Option<u32> {
    let out = Command::new("id").arg("-G").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let primary: u32 = String::from_utf8_lossy(&Command::new("id").arg("-g").output().ok()?.stdout)
        .trim()
        .parse()
        .unwrap_or(0);
    text.split_whitespace()
        .filter_map(|g| g.parse::<u32>().ok())
        .find(|g| *g != primary)
}

#[test]
fn inherit_is_not_applied_to_a_node_swapped_in_after_creation() {
    let Some(gid) = other_group() else {
        return; // a host with a single group cannot show an inheritance
    };
    let root = work("s3_swap");
    let dest = root.join("app-data");
    fs::create_dir(&dest).unwrap();
    std::os::unix::fs::chown(&dest, None, Some(gid)).unwrap();
    let mine = fs::metadata(&dest).unwrap().uid();
    let inherit = strict::Inherit { uid: mine, gid, selinux: None };
    let dirfd = open_dir(&dest);

    // A symlink the daemon "just created", whose name is then swapped for a
    // hard link of a victim file (E1).  The proof names the inode the daemon
    // created, so the swap is refused.
    let victim = root.join("victim");
    fs::write(&victim, b"precious").unwrap();
    std::os::unix::fs::chown(&victim, None, Some(0)).ok();
    let victim_gid = fs::metadata(&victim).unwrap().gid();
    let link = dest.join("new-link");
    std::os::unix::fs::symlink("/target", &link).unwrap();
    let proof = strict::created_node(&dirfd, b"new-link").expect("the new link");
    fs::remove_file(&link).unwrap();
    fs::hard_link(&victim, &link).unwrap();
    let applied = strict::apply_inherit_created(
        &dirfd,
        b"new-link",
        &inherit,
        &proof,
        strict::NewNode::Symlink,
    );
    assert!(!applied, "root applied the inherit to a hard link swapped in at the new name");
    assert_eq!(
        fs::metadata(&victim).unwrap().gid(),
        victim_gid,
        "the victim file's group was changed through the swapped-in name"
    );

    // A directory renamed over the new one (E2): a different inode.
    let other = root.join("other-dir");
    fs::create_dir(&other).unwrap();
    fs::create_dir(dest.join("new-dir")).unwrap();
    let proof = strict::created_node(&dirfd, b"new-dir").expect("the new dir");
    fs::remove_dir(dest.join("new-dir")).unwrap();
    fs::rename(&other, dest.join("new-dir")).unwrap();
    let applied = strict::apply_inherit_created(
        &dirfd,
        b"new-dir",
        &inherit,
        &proof,
        strict::NewNode::Dir,
    );
    assert!(!applied, "root applied the inherit to a directory renamed over the new one");
    assert_ne!(
        fs::metadata(dest.join("new-dir")).unwrap().gid(),
        gid,
        "the foreign directory took the inherited group"
    );
}

#[test]
fn a_symlink_and_a_folder_still_inherit_through_the_verified_fd() {
    let Some(gid) = other_group() else {
        return;
    };
    let root = work("s3_ok");
    let dest = root.join("app-data");
    fs::create_dir(&dest).unwrap();
    std::os::unix::fs::chown(&dest, None, Some(gid)).unwrap();

    let be = backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    assert!(be.mkdir(&bp(&dest.join("new-dir")), Some(0o755), &cx).is_ok());
    assert_eq!(
        fs::metadata(dest.join("new-dir")).unwrap().gid(),
        gid,
        "a folder the daemon created must take its parent's group"
    );
    assert!(be
        .symlink(b"/target", &bp(&dest.join("new-link")), &cx)
        .is_ok());
    assert_eq!(
        fs::symlink_metadata(dest.join("new-link")).unwrap().gid(),
        gid,
        "a symlink the daemon created must take its parent's group"
    );
    // The link is still a link: nothing was followed.
    assert_eq!(fs::read_link(dest.join("new-link")).unwrap(), Path::new("/target"));
    // And the folder is still usable (nothing was chowned away).
    assert_eq!(
        fs::metadata(dest.join("new-dir")).unwrap().permissions().mode() & 0o777,
        0o755
    );

    // An existing name is refused and left exactly as it was: the creation is
    // published with RENAME_NOREPLACE, so a node that is already there can
    // never take the new owner (S3).
    let existing = dest.join("already");
    fs::create_dir(&existing).unwrap();
    std::os::unix::fs::chown(&existing, None, Some(0)).ok();
    let before = fs::metadata(&existing).unwrap();
    let err = be.mkdir(&bp(&existing), Some(0o755), &cx).unwrap_err();
    assert!(
        matches!(err.kind, fs_types::FsErrorKind::Exists),
        "mkdir over an existing name must fail with Exists: {err:?}"
    );
    let after = fs::metadata(&existing).unwrap();
    assert_eq!(after.ino(), before.ino(), "the existing directory was replaced");
    assert_eq!(after.gid(), before.gid(), "the existing directory took the inherited group");

    // No temporary name is left behind anywhere in the folder.
    let names: Vec<String> = fs::read_dir(&dest)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !names.iter().any(|n| n.starts_with(".blazer-new")),
        "a temporary creation name was left behind: {names:?}"
    );
}

/// The E2 shape of review 14/S3: a writer of the destination folder renames
/// another directory over the new name as fast as it can.  The inherited group
/// must land on the daemon's own node, never on theirs.
#[test]
fn a_directory_renamed_over_a_new_one_never_takes_its_group() {
    let Some(gid) = other_group() else {
        return;
    };
    let root = work("s3_race");
    let folder = root.join("folder");
    fs::create_dir(&folder).unwrap();
    std::os::unix::fs::chown(&folder, None, Some(gid)).unwrap();
    let victim = root.join("victimdir");
    fs::create_dir(&victim).unwrap();
    fs::write(victim.join("inside"), b"x").unwrap();
    let victim_gid = fs::metadata(&victim).unwrap().gid();
    assert_ne!(victim_gid, gid, "the victim must not already have the inherited group");

    let target = folder.join("nd");
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let attacker = {
        let (stop, target, victim) = (Arc::clone(&stop), target.clone(), victim.clone());
        std::thread::spawn(move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                if fs::symlink_metadata(&target).map(|m| m.is_dir()).unwrap_or(false) {
                    let _ = fs::rename(&victim, &target);
                }
            }
        })
    };
    let be = backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let start = Instant::now();
    let mut calls = 0;
    while start.elapsed() < Duration::from_millis(1500) {
        calls += 1;
        let _ = be.mkdir(&bp(&target), Some(0o755), &cx);
        if fs::metadata(&target).map(|m| m.ino()).ok() == fs::metadata(&victim).map(|m| m.ino()).ok() {
            // The attacker's directory is there: it must be untouched, and goes
            // back to its own name for the next round.
            assert_eq!(
                fs::metadata(&victim).unwrap().gid(),
                victim_gid,
                "the inheriting mkdir changed the group of a directory it never created ({calls} calls)"
            );
            let _ = fs::rename(&target, &victim);
        } else {
            let _ = fs::remove_dir(&target);
        }
    }
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    attacker.join().unwrap();
    assert!(calls > 10);
    if fs::symlink_metadata(&victim).is_err() {
        let _ = fs::rename(&target, &victim);
    }
    assert_eq!(
        fs::metadata(&victim).unwrap().gid(),
        victim_gid,
        "the victim directory took the destination folder's group"
    );
}

// ---------------------------------------------------------------------------
// The tests above use a real pipe; make sure the daemon really is the shipped
// binary, not a reimplementation.

#[test]
fn the_daemon_under_test_is_the_shipped_main() {
    let shipped = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/bin/blazer_rootd.rs");
    let source = fs::read_to_string(shipped).unwrap();
    assert!(source.contains("fs_root::serve(io::stdin()"));
    let _ = MetadataExt::mode(&fs::metadata(daemon()).unwrap());
}
