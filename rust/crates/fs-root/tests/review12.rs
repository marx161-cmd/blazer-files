//! Regression tests for review 12 (`study/12_review_root_fixes.md`):
//! N1 (cancel reaches the daemon), N2 (attribute changes through an fd), N3
//! (closes are never skipped), N7 (no FIFO/device is ever opened), N8 (a
//! request is abandoned by id, the session survives), N9 (a created file takes
//! the folder's owner/group/label), N11 (the daemon file is verified before
//! every spawn) and the N14 error-kind nit.
//!
//! Everything runs as this user over pipes: no su, no adb, no phone.

use std::fs;
use std::io::Read;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::{Backend, CancelToken, Create, OpCtx, SetAttrs, TreeErrorAction, WriteOpts};
use fs_root::{proto, RootBackend};
use fs_types::BPath;

fn daemon() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_blazer-rootd"))
}

fn backend() -> RootBackend {
    RootBackend::direct(daemon())
}

/// The fake daemon, one program name per mode: tests run in parallel, so a
/// process-wide `FAKE_MODE` would race (the child inherits whatever was set
/// last).
fn fake(mode: &str) -> RootBackend {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/testdata/fakes");
    fs::create_dir_all(&dir).unwrap();
    let link = dir.join(format!("fake-rootd-{mode}"));
    if !link.exists() {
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
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            n += 1;
            if e.path().is_dir() {
                n += count(&e.path());
            }
        }
    }
    n
}

// ---------------------------------------------------------------------------
// N1: Cancel is a protocol message the daemon obeys

#[test]
fn cancel_stops_a_root_delete_and_the_session_survives() {
    let dir = work("n1_cancel");
    let tree = dir.join("big");
    for i in 0..40 {
        let sub = tree.join(format!("d{i}"));
        fs::create_dir_all(&sub).unwrap();
        for j in 0..100 {
            fs::write(sub.join(format!("f{j}")), b"").unwrap();
        }
    }
    let total = count(&tree);
    assert!(total > 3000, "the tree must be big enough to cancel in ({total})");

    let be = backend();
    let cancel = Arc::new(CancelToken::new());
    let token = Arc::clone(&cancel);
    let be2 = be.clone();
    let path = bp(&tree);
    let removed = Arc::new(AtomicUsize::new(0));
    let seen = removed.clone();
    let job = std::thread::spawn(move || {
        let cx = OpCtx::new(&token);
        be2.remove_tree(
            &path,
            &cx,
            &mut |_, _| TreeErrorAction::Skip,
            &mut |_| {
                // Cancel the moment the walk is visibly running.
                if seen.fetch_add(1, Ordering::Relaxed) == 20 {
                    cancel.cancel();
                }
            },
        )
        .map_err(|e| e.to_string())
    });
    let result = job.join().unwrap();
    assert!(result.is_err(), "a cancelled delete must not report success: {result:?}");
    assert!(
        result.as_ref().unwrap_err().contains("interrupted"),
        "the job must see an interruption: {result:?}"
    );

    // N1: the orphan used to finish the whole tree after the job returned.
    let left_at_return = count(&tree);
    std::thread::sleep(Duration::from_millis(600));
    let left_after = count(&tree);
    assert_eq!(
        left_at_return, left_after,
        "the daemon kept deleting after the job returned"
    );
    assert!(left_after > 0, "the cancel came too late to prove anything");

    // N8: the session was not torn down, so the next call is served by the
    // same daemon and works.
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    assert!(be.stat(&bp(&dir), false, &cx).is_ok(), "connection survived the cancel");
    assert!(be.list(&bp(&tree), &cx, &mut |_| std::ops::ControlFlow::Break(())).is_ok());
}

#[test]
fn a_closed_stdin_stops_a_root_delete() {
    // The parent app is gone: the daemon must stop the walk instead of
    // finishing a delete nobody wants (N1).
    use std::process::{Command, Stdio};

    let dir = work("n1_eof");
    let tree = dir.join("big");
    for i in 0..40 {
        let sub = tree.join(format!("d{i}"));
        fs::create_dir_all(&sub).unwrap();
        for j in 0..100 {
            fs::write(sub.join(format!("f{j}")), b"").unwrap();
        }
    }
    let total = count(&tree);

    let mut child = Command::new(daemon())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let mut stdout = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut hello = Vec::new();
    proto::put_u8(&mut hello, proto::OP_HELLO);
    proto::put_u32(&mut hello, 1);
    proto::put_u16(&mut hello, proto::PROTOCOL_VERSION);
    proto::write_frame(&mut stdin, &hello).unwrap();
    let _ = proto::read_frame(&mut stdout).unwrap();
    let mut body = Vec::new();
    proto::put_blob(&mut body, tree.as_os_str().as_encoded_bytes());
    let mut payload = Vec::new();
    proto::put_u8(&mut payload, proto::OP_REMOVE_TREE);
    proto::put_u32(&mut payload, 2);
    payload.extend_from_slice(&body);
    proto::write_frame(&mut stdin, &payload).unwrap();
    // Let the walk run for a few progress frames, then close the pipe.
    for _ in 0..3 {
        proto::read_frame(&mut stdout).unwrap();
    }
    drop(stdin);
    let started = Instant::now();
    loop {
        match child.try_wait().unwrap() {
            Some(_) => break,
            None if started.elapsed() < Duration::from_secs(10) => {
                std::thread::sleep(Duration::from_millis(10))
            }
            None => panic!("the daemon did not exit after stdin closed"),
        }
    }
    let left = count(&tree);
    assert!(
        left > 0,
        "the daemon deleted all {total} nodes after its stdin closed"
    );
}

// ---------------------------------------------------------------------------
// N2: permission/owner/label only through an fd that was opened O_NOFOLLOW

#[test]
fn set_attrs_never_follows_a_final_symlink() {
    let dir = work("n2_swap");
    let victim = dir.join("victim-packages.xml");
    fs::write(&victim, b"precious").unwrap();
    fs::set_permissions(&victim, fs::Permissions::from_mode(0o600)).unwrap();
    let dest = dir.join("dest");
    fs::create_dir(&dest).unwrap();
    let name = dest.join(".blazer-tmp-x");

    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let attacker = {
        let name = name.clone();
        let victim = victim.clone();
        let stop = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let _ = fs::write(&name, b"tmp");
                std::thread::yield_now();
                let _ = fs::remove_file(&name);
                let _ = std::os::unix::fs::symlink(&victim, &name);
                std::thread::yield_now();
                let _ = fs::remove_file(&name);
            }
        })
    };
    let be = backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let start = Instant::now();
    let mut calls = 0;
    while start.elapsed() < Duration::from_secs(3) {
        let attrs = SetAttrs { mode: Some(0o100644), ..Default::default() };
        let _ = be.set_attrs(&bp(&name), &attrs, false, &cx);
        calls += 1;
        let mode = fs::metadata(&victim).unwrap().permissions().mode() & 0o7777;
        assert_eq!(mode, 0o600, "the chmod followed a swapped-in symlink after {calls} calls");
    }
    stop.store(true, Ordering::Relaxed);
    attacker.join().unwrap();

    // A symlink that is really there is not followed either: the attribute
    // change of the *target* is refused instead of performed by name.
    let link = dir.join("real-link");
    std::os::unix::fs::symlink(&victim, &link).unwrap();
    let err = be
        .set_attrs(&bp(&link), &SetAttrs { mode: Some(0o666), ..Default::default() }, true, &cx)
        .unwrap_err();
    assert!(
        matches!(err.kind, fs_types::FsErrorKind::NotSupported),
        "following a final symlink must be refused: {err}"
    );
    assert_eq!(fs::metadata(&victim).unwrap().permissions().mode() & 0o7777, 0o600);
}

#[test]
fn a_new_node_inherits_the_folders_group_through_the_fd() {
    // N9: a file the daemon creates takes the owner/group/label of its
    // destination folder, like a new directory does.  The directory's group is
    // another group this user is in, so the difference is observable without
    // root.
    let Some(other_gid) = other_group() else {
        return; // a host with a single group cannot show it
    };
    let dir = work("n9_inherit");
    let dest = dir.join("app-data");
    fs::create_dir(&dest).unwrap();
    std::os::unix::fs::chown(&dest, None, Some(other_gid)).unwrap();
    let dest_gid = fs::metadata(&dest).unwrap().gid();
    assert_eq!(dest_gid, other_gid, "the test folder must carry the other group");

    let be = backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let target = dest.join("created.bin");
    let mut w = be
        .open_write(&bp(&target), WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None, in_place: false }, &cx)
        .unwrap();
    w.write_all(b"hello").unwrap();
    w.finish().unwrap();
    let meta = fs::metadata(&target).unwrap();
    assert_eq!(meta.uid(), fs::metadata(&dir).unwrap().uid());
    assert_eq!(
        meta.gid(),
        dest_gid,
        "the created file must take the folder's group, not the process's"
    );
}

/// A group of this user that is not the primary one (used by the N9 test).
fn other_group() -> Option<u32> {
    let out = std::process::Command::new("id").arg("-G").output().ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let primary = unsafe_getgid();
    text.split_whitespace()
        .filter_map(|g| g.parse::<u32>().ok())
        .find(|g| *g != primary)
}

fn unsafe_getgid() -> u32 {
    let out = std::process::Command::new("id").arg("-g").output().unwrap();
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0)
}

// ---------------------------------------------------------------------------
// N3: a handle close is never skipped

#[test]
fn closes_are_queued_and_never_leak_handles() {
    let dir = work("n3_closes");
    for i in 0..50 {
        fs::write(dir.join(format!("f{i}")), b"hello").unwrap();
    }
    let be = backend();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    // A UI listing on the same backend keeps the connection busy, which is what
    // used to make RootRead::drop skip its CLOSE.
    let ui = {
        let be = be.clone();
        let stop = Arc::clone(&stop);
        let dir = bp(&dir);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let t = CancelToken::new();
                let _ = be.list(&dir, &OpCtx::new(&t), &mut |_| std::ops::ControlFlow::Continue(()));
            }
        })
    };
    let pid = be.daemon_pid();
    let mut first_busy = None;
    let mut ok = 0;
    for i in 0..3000 {
        let t = CancelToken::new();
        let cx = OpCtx::new(&t);
        match be.open_read(&bp(&dir.join(format!("f{}", i % 50))), &cx) {
            Ok(mut h) => {
                let mut b = [0u8; 8];
                let _ = h.read(&mut b);
                ok += 1;
            }
            Err(e) => {
                first_busy = Some(e.to_string());
                break;
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    ui.join().unwrap();
    assert!(first_busy.is_none(), "open #{ok} failed: {first_busy:?}");

    // The daemon must hold no handle at all once the closes were flushed.
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let held = be.handle_count(&cx).unwrap();
    assert_eq!(held, 0, "the daemon still holds {held} handles after {ok} closes");
    if let Some(pid) = pid {
        let fds = fs::read_dir(format!("/proc/{pid}/fd")).map(|d| d.count()).unwrap_or(0);
        assert!(fds < 40, "the daemon has {fds} open fds");
    }
    assert!(be.handle_count(&cx).is_ok(), "the session is still alive");
}

// ---------------------------------------------------------------------------
// N7: no FIFO or device node is opened, and no open can block

#[test]
fn a_fifo_is_refused_before_it_is_opened() {
    let dir = work("n7_fifo");
    let fifo = dir.join("pipe");
    let ok = std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
    assert!(ok.success());
    fs::write(dir.join("plain.txt"), b"x").unwrap();
    let be = backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);

    let started = Instant::now();
    let err = be.open_read(&bp(&fifo), &cx).err().expect("a FIFO must be refused");
    assert!(started.elapsed() < Duration::from_secs(2), "open_read blocked on the FIFO");
    assert!(
        matches!(err.kind, fs_types::FsErrorKind::NotSupported),
        "a FIFO is not readable: {err}"
    );

    let started = Instant::now();
    let err = be
        .open_write(&bp(&fifo), WriteOpts { create: Create::IfMissing, truncate: false, append: false, mode: None, in_place: false }, &cx)
        .err()
        .expect("a FIFO must be refused for writing");
    assert!(started.elapsed() < Duration::from_secs(2), "open_write blocked on the FIFO");
    assert!(matches!(err.kind, fs_types::FsErrorKind::NotSupported), "{err}");

    // Both refusals left the session usable, and an ordinary file still works.
    let mut h = be.open_read(&bp(&dir.join("plain.txt")), &cx).unwrap();
    let mut b = [0u8; 1];
    assert_eq!(h.read(&mut b).unwrap(), 1);
    assert_eq!(b[0], b'x');
}

// ---------------------------------------------------------------------------
// N8: one stuck request is abandoned by id; the session and other callers live

#[test]
fn a_stuck_request_is_abandoned_by_id_and_other_callers_are_served() {
    // The fake answers HELLO, holds the first request until it is cancelled,
    // and answers every later request at once.
    let be = fake("cancel_aware");
    let blocking = Arc::new(CancelToken::new());
    let other = Arc::new(CancelToken::new());
    let be2 = be.clone();
    let token = Arc::clone(&blocking);
    let first = std::thread::spawn(move || {
        let cx = OpCtx::new(&token);
        let started = Instant::now();
        let r = be2.stat(&BPath::parse(b"/stuck").unwrap(), false, &cx);
        (started.elapsed(), r.map(|_| ()))
    });
    std::thread::sleep(Duration::from_millis(200));
    // A second caller on the same backend is not blocked by the first: its
    // reply is routed by id.
    let started = Instant::now();
    let second = be.stat(&BPath::parse(b"/other").unwrap(), false, &OpCtx::new(&other));
    assert!(
        second.is_ok(),
        "a second caller must not fail because another request is stuck: {second:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    blocking.cancel();
    let (elapsed, result) = first.join().unwrap();
    assert!(elapsed < Duration::from_secs(5), "the cancel did not reach the request");
    assert!(result.is_err(), "a cancelled request must fail");
    assert!(
        result.unwrap_err().is_interrupted(),
        "the request must fail as Interrupted, not as a torn-down session"
    );
    // The session is the same one: had the client restarted the fake daemon,
    // this call would be the "first" one and hang.
    let third = be.stat(&BPath::parse(b"/after").unwrap(), false, &OpCtx::new(&other));
    assert!(third.is_ok(), "the session must survive an abandoned request: {third:?}");
}

// ---------------------------------------------------------------------------
// N11: the daemon file is verified before every spawn, not only at configure time

#[test]
fn a_daemon_file_that_changed_after_configure_is_not_run() {
    let dir = work("n11_digest");
    let copy = dir.join("blazer-rootd");
    fs::copy(daemon(), &copy).unwrap();
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o700)).unwrap();
    let be = RootBackend::direct(&copy);
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    // First use: the file is hashed and accepted.
    assert!(be.stat(&bp(&dir), false, &cx).is_ok());

    // Replace it under the client, exactly the window N11 describes.  The
    // running child must be gone first (a running binary is ETXTBSY).
    be.kill_for_test();
    fs::write(&copy, b"#!/bin/sh\necho pwned\n").unwrap();
    fs::set_permissions(&copy, fs::Permissions::from_mode(0o700)).unwrap();
    let err = be.stat(&bp(&dir), false, &cx).unwrap_err();
    assert!(
        err.to_string().contains("changed"),
        "a replaced daemon must be refused, not executed: {err}"
    );
}

// ---------------------------------------------------------------------------
// N14: a failed entry reports its real kind

#[test]
fn remove_tree_reports_the_real_error_kind() {
    let dir = work("n14_kind");
    let tree = dir.join("tree");
    let locked = tree.join("locked");
    fs::create_dir_all(&locked).unwrap();
    fs::write(locked.join("inside.txt"), b"x").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();

    let be = backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let mut errors: Vec<fs_types::FsError> = Vec::new();
    let _ = be.remove_tree(
        &bp(&tree),
        &cx,
        &mut |_, e| {
            errors.push(e.clone());
            TreeErrorAction::Skip
        },
        &mut |_| {},
    );
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).ok();
    assert!(!errors.is_empty(), "a file in a read-only folder cannot be removed");
    assert!(
        errors
            .iter()
            .any(|e| matches!(e.kind, fs_types::FsErrorKind::AccessDenied | fs_types::FsErrorKind::NotEmpty)),
        "the real errno kind must reach the caller, not EntryUnreadable: {:?}",
        errors.iter().map(|e| e.to_string()).collect::<Vec<_>>()
    );
    let doubled = errors.iter().any(|e| {
        let text = e.to_string();
        let path = e.path.as_ref().map(|p| p.display_lossy().to_string()).unwrap_or_default();
        text.matches(&path).count() > 1
    });
    assert!(!doubled, "the error text repeats the path: {errors:?}");
}

#[test]
fn a_file_kind_is_refused_for_a_device_node() {
    // /dev/null is a character device: a root read of it is refused without
    // opening it (the daemon runs as this user here, but the check is the same).
    let be = backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let path = BPath::parse(b"/dev/null").unwrap();
    match be.open_read(&path, &cx) {
        Ok(_) => panic!("open_read must refuse a character device"),
        Err(e) => {
            assert!(matches!(e.kind, fs_types::FsErrorKind::NotSupported), "{e}");
            // The daemon is still fine.
            assert!(be.stat(&BPath::parse(b"/").unwrap(), false, &cx).is_ok());
        }
    }
    // Sanity: the type really is a device.
    assert_eq!(
        fs::symlink_metadata("/dev/null").map(|m| m.file_type().is_char_device()).unwrap_or(false),
        true
    );
}

// ---------------------------------------------------------------------------
// R23: an idle daemon is stopped instead of living as long as the app

#[test]
fn an_idle_daemon_is_stopped() {
    let dir = work("r23_idle");
    let be = backend().with_idle_shutdown(Duration::from_millis(300));
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    assert!(be.stat(&bp(&dir), false, &cx).is_ok());
    assert!(be.last_used().is_some(), "a call must record when it happened (R23)");
    let pid = be.daemon_pid().expect("a daemon was started");
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(5) {
        if be.daemon_pid().is_none() && !Path::new(&format!("/proc/{pid}")).exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("the idle daemon was never stopped (pid {pid})");
}
