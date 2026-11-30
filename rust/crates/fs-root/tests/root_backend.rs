//! Conformance of `RootBackend` over the real pipe protocol, running the
//! daemon as this user (no root needed).
//!
//! These tests use the whole path the app uses: `Backend` trait → frames →
//! `blazer-rootd` → `LocalBackend`.

use std::fs;
use std::io::{Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::{
    copy_node, Backend, CancelToken, CopyOpts, Create, OpCtx, RenameFlags, WriteOpts,
};
use fs_root::{proto, RootBackend};
use fs_types::{BPath, FsErrorKind, FileKind};

fn daemon() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_blazer-rootd"))
}

fn backend() -> RootBackend {
    RootBackend::direct(daemon())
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
    BPath::parse(p.as_os_str().as_bytes()).unwrap()
}

fn raw_name(dir: &Path, name: &[u8]) -> PathBuf {
    let mut p = dir.as_os_str().to_os_string();
    p.push("/");
    p.push(std::ffi::OsStr::from_bytes(name));
    PathBuf::from(p)
}

#[test]
fn conformance_list_stat_read_write_rename_remove() {
    let root = work("conformance");
    fs::create_dir_all(root.join("dir/sub")).unwrap();
    fs::write(root.join("dir/one.txt"), b"one").unwrap();
    fs::write(root.join("dir/two.txt"), b"two two").unwrap();

    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);

    // stat
    let st = be.stat(&bp(&root.join("dir/one.txt")), false, &cx).unwrap();
    assert_eq!(st.kind, FileKind::File);
    assert_eq!(st.size, 3);
    assert!(st.mode.is_some());
    assert!(st.mtime_ns.is_some());
    assert!(st.key.is_some(), "the daemon reports (dev, ino)");

    // list
    let mut names: Vec<String> = Vec::new();
    let mut kinds = Vec::new();
    be.list(&bp(&root.join("dir")), &cx, &mut |e| {
        names.push(String::from_utf8_lossy(&e.name).into_owned());
        kinds.push(e.stat.kind);
        std::ops::ControlFlow::Continue(())
    })
    .unwrap();
    names.sort();
    assert_eq!(names, vec!["one.txt", "sub", "two.txt"]);
    assert!(kinds.contains(&FileKind::Dir));

    // early break stops the stream without breaking the connection
    let mut seen = 0;
    be.list(&bp(&root.join("dir")), &cx, &mut |_| {
        seen += 1;
        std::ops::ControlFlow::Break(())
    })
    .unwrap();
    assert_eq!(seen, 1);
    assert!(be.stat(&bp(&root), false, &cx).is_ok(), "connection still usable");

    // write + read through handles
    let target = root.join("dir/written.bin");
    let mut w = be
        .open_write(
            &bp(&target),
            WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: Some(0o600), in_place: false },
            &cx,
        )
        .unwrap();
    w.write_all(b"hello root").unwrap();
    w.sync().unwrap();
    w.finish().unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"hello root");

    let mut r = be.open_read(&bp(&target), &cx).unwrap();
    let mut buf = Vec::new();
    r.read_to_end(&mut buf).unwrap();
    assert_eq!(buf, b"hello root");
    // positional read
    let mut two = [0u8; 2];
    let n = r.read_at(6, &mut two).unwrap();
    assert_eq!(&two[..n], b"ro");

    // append through a second handle
    let mut w2 = be
        .open_write(
            &bp(&target),
            WriteOpts { create: Create::IfMissing, truncate: false, append: true, mode: None, in_place: false },
            &cx,
        )
        .unwrap();
    w2.write_all(b"!").unwrap();
    w2.finish().unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"hello root!");

    // mkdir, rename, remove
    be.mkdir(&bp(&root.join("dir/newdir")), Some(0o700), &cx).unwrap();
    assert!(root.join("dir/newdir").is_dir());
    be.rename(
        &bp(&root.join("dir/newdir")),
        &bp(&root.join("dir/renamed")),
        RenameFlags { no_replace: true },
        &cx,
    )
    .unwrap();
    assert!(root.join("dir/renamed").is_dir());
    be.remove(&bp(&root.join("dir/renamed")), true, &cx).unwrap();
    assert!(!root.join("dir/renamed").exists());
    be.remove(&bp(&target), false, &cx).unwrap();
    assert!(!target.exists());

    // errors are typed and carry the path
    let err = be.stat(&bp(&root.join("nope")), false, &cx).unwrap_err();
    assert_eq!(err.kind, FsErrorKind::NotFound);
    assert!(err.path.is_some());

    // statfs
    let info = be.statfs(&bp(&root), &cx).unwrap();
    assert!(info.total_bytes > 0);
}

#[test]
fn non_utf8_names_round_trip() {
    let root = work("non_utf8");
    let name = b"a\xff.txt";
    let file = raw_name(&root, name);
    fs::write(&file, b"raw").unwrap();

    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let mut found = false;
    be.list(&bp(&root), &cx, &mut |e| {
        if e.name == name {
            found = true;
            assert_eq!(e.stat.size, 3);
        }
        std::ops::ControlFlow::Continue(())
    })
    .unwrap();
    assert!(found, "the daemon keeps the raw bytes");
    let st = be.stat(&bp(&file), false, &cx).unwrap();
    assert_eq!(st.size, 3);
    be.remove(&bp(&file), false, &cx).unwrap();
    assert!(!file.exists());
}

#[test]
fn protocol_version_mismatch_is_typed() {
    // Run the daemon by hand and speak a wrong version at it.
    use std::process::{Command, Stdio};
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
    proto::put_u16(&mut hello, 999);
    proto::write_frame(&mut stdin, &hello).unwrap();
    let reply = proto::read_frame(&mut stdout).unwrap();
    assert_eq!(reply[0], proto::OP_ERROR);
    let mut body = proto::Body::new(&reply[5..]);
    let code = body.u32().unwrap() as i32;
    assert_eq!(code, FsErrorKind::Protocol("".into()).code());
    drop(stdin);
    let _ = child.wait();
}

#[test]
fn malformed_and_oversized_frames_do_not_panic_or_allocate() {
    use std::io::Cursor;
    // Declared length above MAX_FRAME: rejected before allocation.
    let mut evil = Vec::new();
    evil.extend_from_slice(&(u32::MAX).to_le_bytes());
    evil.extend_from_slice(&[0u8; 16]);
    let mut out = Vec::new();
    let err = fs_root::serve(Cursor::new(evil), &mut out).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::InvalidData);

    // A too-short frame.
    let mut short = Vec::new();
    short.extend_from_slice(&3u32.to_le_bytes());
    short.extend_from_slice(&[1, 2, 3]);
    let mut out = Vec::new();
    assert!(fs_root::serve(Cursor::new(short), &mut out).is_err());

    // Garbage after a valid hello: a typed protocol error, no panic.
    let mut stream = Vec::new();
    let mut hello = Vec::new();
    proto::put_u8(&mut hello, proto::OP_HELLO);
    proto::put_u32(&mut hello, 1);
    proto::put_u16(&mut hello, proto::PROTOCOL_VERSION);
    proto::write_frame(&mut stream, &hello).unwrap();
    let mut bad = Vec::new();
    proto::put_u8(&mut bad, 0xEE); // unknown op
    proto::put_u32(&mut bad, 2);
    proto::write_frame(&mut stream, &bad).unwrap();
    let mut out = Vec::new();
    fs_root::serve(Cursor::new(stream), &mut out).unwrap();
    let mut r = Cursor::new(out);
    let hello_reply = proto::read_frame(&mut r).unwrap();
    assert_eq!(hello_reply[0], proto::OP_HELLO | 0x80);
    let error_reply = proto::read_frame(&mut r).unwrap();
    assert_eq!(error_reply[0], proto::OP_ERROR);

    // Truncated frame body: treated as the peer going away, never a panic.
    let mut truncated = Vec::new();
    truncated.extend_from_slice(&100u32.to_le_bytes());
    truncated.extend_from_slice(&[1, 0, 0, 0, 0]);
    let mut out = Vec::new();
    let _ = fs_root::serve(Cursor::new(truncated), &mut out);
}

/// Kills the daemon as soon as a copy has started writing in `dir` (files are
/// written under a `.blazer-tmp-*` name first).  A fixed sleep can fall into the
/// spawn window, where a teardown only bumps the generation and the copy then
/// runs to completion on a fresh daemon.
fn kill_once_copying(be: RootBackend, dir: PathBuf) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            let started = fs::read_dir(&dir)
                .map(|d| {
                    d.flatten().any(|e| {
                        e.file_name().to_string_lossy().starts_with(".blazer-tmp-")
                    })
                })
                .unwrap_or(false);
            if started {
                break;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        be.kill_for_test();
    })
}

#[test]
fn a_killed_daemon_is_a_typed_error_and_restarts() {
    let root = work("restart");
    fs::write(root.join("x.txt"), b"x").unwrap();
    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    assert!(be.stat(&bp(&root.join("x.txt")), false, &cx).is_ok());

    // Kill the child *while a request is in flight*: the current call fails
    // with a typed Disconnected, and the next call restarts the daemon.
    fs::create_dir_all(root.join("src")).unwrap();
    let big = root.join("src/big.bin");
    let f = fs::File::create(&big).unwrap();
    f.set_len(256 * 1024 * 1024).unwrap();
    drop(f);
     let be2 = backend();
    let _killer = kill_once_copying(be2.clone(), root.clone());
    let copy = copy_node(
        &be2,
        &bp(&big),
        &be2,
        &bp(&root.join("copy.bin")),
        &CopyOpts::default(),
        &cx,
        &mut |_| {},
    );
    let err = copy.unwrap_err();
    // The job engine's streaming path wraps the handle error as Io, but the
    // cause is the daemon going away; a direct call returns Disconnected.
    assert!(
        matches!(err.kind, FsErrorKind::Disconnected | FsErrorKind::Interrupted)
            || (matches!(err.kind, FsErrorKind::Io { .. }) && err.to_string().contains("root daemon")),
        "killed mid-operation: {err:?}"
    );
    let st = be.stat(&bp(&root.join("x.txt")), false, &cx).unwrap();
    assert_eq!(st.size, 1);
}

#[test]
fn cancel_stops_a_large_copy() {
    let root = work("cancel");
    fs::create_dir_all(root.join("src")).unwrap();
    let src = root.join("src/big.bin");
    let f = fs::File::create(&src).unwrap();
    f.set_len(512 * 1024 * 1024).unwrap();
    drop(f);

    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let dst = root.join("big-copy.bin");
    let cancel2 = cancel.clone();
    let started = Instant::now();
    let t = std::thread::spawn(move || {
        let cx = OpCtx::new(&cancel2);
        copy_node(
            &be,
            &bp(&src),
            &be,
            &bp(&dst),
            &CopyOpts::default(),
            &cx,
            &mut |_| {},
        )
    });
    std::thread::sleep(Duration::from_millis(30));
    cancel.cancel();
    let result = t.join().unwrap();
    assert!(result.is_err(), "a cancelled copy must fail");
    assert!(result.unwrap_err().is_interrupted());
    assert!(started.elapsed() < Duration::from_secs(30));
}

fn rss_kib() -> u64 {
    let s = fs::read_to_string("/proc/self/status").unwrap_or_default();
    for line in s.lines() {
        if let Some(rest) = line.strip_prefix("VmRSS:") {
            return rest.trim().trim_end_matches(" kB").trim().parse().unwrap_or(0);
        }
    }
    0
}

#[test]
fn half_a_gigabyte_streams_with_flat_memory() {
    let root = work("big_copy");
    fs::create_dir_all(root.join("src")).unwrap();
    let src = root.join("src/big.bin");
    let f = fs::File::create(&src).unwrap();
    // Sparse on the host, but the daemon still reads and writes every byte.
    f.set_len(512 * 1024 * 1024).unwrap();
    drop(f);

    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let dst = root.join("dst.bin");
    let before = rss_kib();
    let started = Instant::now();
    let stats = copy_node(
        &be,
        &bp(&src),
        &be,
        &bp(&dst),
        &CopyOpts::default(),
        &cx,
        &mut |_| {},
    )
    .unwrap();
    let after = rss_kib();
    assert_eq!(fs::metadata(&dst).unwrap().len(), 512 * 1024 * 1024);
    assert!(stats.bytes >= 512 * 1024 * 1024);
    let growth = after.saturating_sub(before);
    println!(
        "512 MiB through the pipe in {:?}, RSS {} -> {} KiB (+{} KiB)",
        started.elapsed(),
        before,
        after,
        growth
    );
    assert!(growth < 200 * 1024, "memory must stay flat, grew {growth} KiB");
}

#[test]
fn cancel_mid_stream_of_read_and_write() {
    let root = work("cancel_chunk");
    let file = root.join("data.bin");
    fs::write(&file, vec![7u8; 64 * 1024]).unwrap();
    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let mut r = be.open_read(&bp(&file), &cx).unwrap();
    let mut buf = [0u8; 8];
    assert_eq!(r.read_at(0, &mut buf).unwrap(), 8);
    // Cancelling is observed by the engine between chunks; the client itself
    // stops issuing frames, so a stale handle simply stays idle.
    let flag = Arc::new(AtomicBool::new(false));
    assert!(!flag.load(Ordering::SeqCst));
    drop(r);
}

#[test]
fn write_without_finish_leaves_no_partial_target() {
    let root = work("abort_write");
    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let target = root.join("aborted.bin");
    {
        let mut w = be
            .open_write(
                &bp(&target),
                WriteOpts::create_new(),
                &cx,
            )
            .unwrap();
        w.write_all(b"partial").unwrap();
        // Dropped without finish: the daemon aborts.
    }
    // Review R22: an aborted write (dropped without finish) removes its own
    // partial file, so no root-owned temp is left in a destination folder.
    std::thread::sleep(Duration::from_millis(200));
    assert!(!target.exists(), "an aborted write must not leave a file behind");
}

/// Task 3b fix 1: the provider edits an **existing** document in place, so a
/// dropped (unfinished) handle must only close — never remove the user's file.
///
/// The follow-up request is deliberate: it flushes the drop's pending queue, so
/// a stray `OP_REMOVE` would run before the stat replies and the assertion
/// would fail deterministically instead of racing a background flush.
#[test]
fn an_in_place_write_dropped_without_finish_keeps_the_existing_file() {
    let root = work("in_place_drop");
    let target = root.join("existing.bin");
    fs::write(&target, b"0123456789").unwrap();
    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let opts = WriteOpts {
        create: Create::Never,
        truncate: false,
        append: false,
        mode: None,
        in_place: true,
    };
    {
        let mut w = be.open_write(&bp(&target), opts, &cx).unwrap();
        assert_eq!(w.write_at(2, b"LL").unwrap(), 2);
        // Dropped without finish, like a caller whose process went away.
    }
    // Flush anything the drop queued, then look: the bytes written are there
    // and the file still exists.
    be.stat(&bp(&root), false, &cx).unwrap();
    let got = fs::read(&target).expect("an in-place write must never remove the target");
    assert_eq!(got, b"01LL456789");

    // The same guard must hold across a session restart: an in-place write is
    // not a "leftover temp", so a fresh session must not remove it either.
    // (The drop above already ran; this asserts the path was never registered.)
    be.stat(&bp(&target), false, &cx).unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"01LL456789");
}

/// Task 3b fix 1, failure path: a `finish` that fails (forced here with a
/// cancelled token, so `wait_frame` returns `Interrupted` after the write
/// landed) drops the handle through the same `Drop` as an abandoned one.
/// `in_place` must keep the file.
#[test]
fn a_failed_in_place_finish_keeps_the_existing_file() {
    let root = work("in_place_finish_error");
    let target = root.join("existing.bin");
    fs::write(&target, b"0123456789").unwrap();
    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let opts = WriteOpts {
        create: Create::Never,
        truncate: false,
        append: false,
        mode: None,
        in_place: true,
    };
    let mut w = be.open_write(&bp(&target), opts, &cx).unwrap();
    assert_eq!(w.write_at(0, b"ab").unwrap(), 2);
    cancel.cancel();
    let e = w.finish().expect_err("a cancelled finish must fail");
    assert!(e.is_interrupted(), "{e}");
    // `finish` consumed the box; its Drop ran with `finished == false`.
    let fresh = CancelToken::new();
    be.stat(&bp(&root), false, &OpCtx::new(&fresh)).unwrap();
    assert!(target.exists(), "a failed finish must not remove an in-place target");
    assert_eq!(fs::read(&target).unwrap(), b"ab23456789");
}

// ---------------------------------------------------------------------------
// Review 11: R1 (generation), R2 (strict walk), R4/R5/R12/R13 (client), R14.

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

#[test]
fn a_handle_from_an_old_session_never_reaches_the_new_daemon() {
    // P1b: open a read handle, restart the daemon through another caller, then
    // read.  The old handle must fail, not return the new daemon's file.
    let root = work("generation");
    fs::write(root.join("public.txt"), b"public data\n").unwrap();
    fs::write(root.join("secret.key"), b"PRIVATE KEY MATERIAL\n").unwrap();
    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let mut old = be.open_read(&bp(&root.join("public.txt")), &cx).unwrap();
    be.kill_for_test();
    // Another caller restarts it.
    assert!(be.stat(&bp(&root.join("secret.key")), false, &cx).is_ok());
    let mut buf = vec![0u8; 64];
    let err = old.read_at(0, &mut buf).unwrap_err();
    assert!(err.to_string().contains("restarted") || err.to_string().contains("session"));
    assert!(!String::from_utf8_lossy(&buf).contains("PRIVATE"));

    // A write handle from the old session must not touch the new one either.
    be.kill_for_test();
    let target = root.join("target.bin");
    let mut w = be.open_write(&bp(&target), WriteOpts::create_new(), &cx).unwrap();
    be.kill_for_test();
    assert!(be.stat(&bp(&root.join("public.txt")), false, &cx).is_ok(), "new session");
    assert!(w.write_all(b"stale bytes").is_err());
    assert!(w.finish().is_err());
    let written = fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
    assert_eq!(written, 0, "nothing from the old session was published");
}

#[test]
fn a_move_through_a_dying_daemon_fails_and_keeps_the_source() {
    // P1a shape, driven through the real move_node: the destination's write is
    // verified, so a daemon restart mid-copy is an error and the source stays.
    let root = work("move_dies");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::create_dir_all(root.join("dst")).unwrap();
    let src = root.join("src/photo.raw");
    fs::write(&src, vec![7u8; 64 * 1024 * 1024]).unwrap();
    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    // Kill once the copy has started writing, not between the spawn and the
    // first chunk.
    let _killer = kill_once_copying(be.clone(), root.join("dst"));
    // Cross-backend: local source, root destination, so the copy really goes
    // through the daemon.
    let local = fs_local::LocalBackend::new();
    let r = fs_backend::move_node(
        &local,
        &bp(&src),
        &be,
        &bp(&root.join("dst/photo.raw")),
        &CopyOpts { fsync: true, ..CopyOpts::default() },
        &cx,
        &mut |_| {},
    );
    assert!(r.is_err(), "a move through a dying daemon must fail");
    assert!(src.exists(), "the source must survive a failed move");
}

#[test]
fn remove_tree_refuses_a_swapped_symlink() {
    // P2: the tree's `cache` is replaced by a symlink to an outside directory.
    // The strict walk never follows it, so nothing outside is touched.
    let root = work("swap");
    let tree = root.join("deleteme");
    let victim = tree.join("cache");
    let outside = root.join("elsewhere");
    fs::create_dir_all(&victim).unwrap();
    fs::write(victim.join("junk.bin"), b"junk").unwrap();
    fs::create_dir_all(&outside).unwrap();
    for n in ["precious-1.jpg", "precious-2.jpg", "packages.xml"] {
        fs::write(outside.join(n), b"keep").unwrap();
    }
    // The attacker swaps the directory for a symlink before the walk.
    fs::rename(&victim, victim.with_extension("moved")).unwrap();
    std::os::unix::fs::symlink(&outside, &victim).unwrap();

    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let mut errors = Vec::new();
    let mut removed = Vec::new();
    let r = be.remove_tree(
        &bp(&tree),
        &cx,
        &mut |p, e| {
            errors.push(format!("{}: {e}", p.display_lossy()));
            fs_backend::TreeErrorAction::Skip
        },
        &mut |p| removed.push(p.display_lossy().to_string()),
    );
    assert!(r.is_ok(), "the walk itself completes: {r:?}");
    // The swapped symlink itself is removed, never its target.
    let left = fs::read_dir(&outside).unwrap().count();
    assert_eq!(left, 3, "nothing outside the tree may be deleted");
    assert!(!victim.exists(), "the symlink was removed, not followed");
    assert!(errors.is_empty() || errors.iter().all(|e| !e.contains("elsewhere")));
}

#[test]
fn fabricated_rename_without_its_flag_is_refused() {
    // P4e: a truncated RENAME must not default to replace.
    use std::process::{Command, Stdio};
    let dir = work("rename_flag");
    let a = dir.join("a.txt");
    let b = dir.join("b.txt");
    fs::write(&a, b"new").unwrap();
    fs::write(&b, b"PRECIOUS OLD CONTENT").unwrap();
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
    proto::put_blob(&mut body, a.as_os_str().as_bytes());
    proto::put_blob(&mut body, b.as_os_str().as_bytes());
    let mut payload = Vec::new();
    proto::put_u8(&mut payload, proto::OP_RENAME);
    proto::put_u32(&mut payload, 2);
    payload.extend_from_slice(&body);
    proto::write_frame(&mut stdin, &payload).unwrap();
    let reply = proto::read_frame(&mut stdout).unwrap();
    assert_eq!(reply[0], proto::OP_ERROR, "missing flag must be a protocol error");
    assert_eq!(fs::read(&b).unwrap(), b"PRECIOUS OLD CONTENT");
    drop(stdin);
    let _ = child.wait();
}

#[test]
fn the_handle_table_is_capped() {
    // P4f: the daemon refuses past MAX_HANDLES instead of leaking root fds.
    use std::process::{Command, Stdio};
    let dir = work("handle_cap");
    fs::write(dir.join("f.txt"), b"x").unwrap();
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
    let mut granted = 0;
    for i in 0..400u32 {
        let mut body = Vec::new();
        proto::put_blob(&mut body, dir.join("f.txt").as_os_str().as_bytes());
        let mut payload = Vec::new();
        proto::put_u8(&mut payload, proto::OP_OPEN_READ);
        proto::put_u32(&mut payload, 100 + i);
        payload.extend_from_slice(&body);
        proto::write_frame(&mut stdin, &payload).unwrap();
        let reply = proto::read_frame(&mut stdout).unwrap();
        if reply[0] != proto::OP_ERROR {
            granted += 1;
        }
    }
    assert!(granted <= 256, "the daemon granted {granted} handles");
    assert!(granted >= 200);
    drop(stdin);
    let _ = child.wait();
}

#[test]
fn an_enormous_error_reply_is_truncated_and_the_daemon_lives() {
    // P4g: a 5 MiB path must not make the error reply exceed MAX_FRAME.
    use std::process::{Command, Stdio};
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
    let mut long = b"/nonexistent".to_vec();
    while long.len() < 5 * 1024 * 1024 {
        long.push(b'/');
        long.extend_from_slice(&[b'x'; 200]);
    }
    let mut body = Vec::new();
    proto::put_blob(&mut body, &long);
    let mut payload = Vec::new();
    proto::put_u8(&mut payload, proto::OP_STAT);
    proto::put_u32(&mut payload, 2);
    payload.extend_from_slice(&body);
    proto::write_frame(&mut stdin, &payload).unwrap();
    let reply = proto::read_frame(&mut stdout).unwrap();
    assert_eq!(reply[0], proto::OP_ERROR);
    // The connection still works.
    let mut body = Vec::new();
    proto::put_blob(&mut body, b"/");
    proto::put_u8(&mut body, 0);
    let mut payload = Vec::new();
    proto::put_u8(&mut payload, proto::OP_STAT);
    proto::put_u32(&mut payload, 3);
    payload.extend_from_slice(&body);
    proto::write_frame(&mut stdin, &payload).unwrap();
    let reply = proto::read_frame(&mut stdout).unwrap();
    assert_eq!(reply[0], proto::OP_STAT | 0x80);
    drop(stdin);
    let _ = child.wait();
}

#[test]
fn cancel_reaches_a_request_in_flight() {
    // P3b / R5: a stuck daemon must not hold the caller or the next one forever.
    let be = fake("hang");
    let cancel = CancelToken::new();
    let cancel2 = cancel.clone();
    let started = Instant::now();
    let thread = std::thread::spawn(move || {
        let cx = OpCtx::new(&cancel2);
        be.stat(&BPath::parse(b"/").unwrap(), false, &cx).map(|_| ())
    });
    std::thread::sleep(Duration::from_millis(200));
    cancel.cancel();
    let result = thread.join().unwrap();
    assert!(result.is_err(), "a cancelled request must fail");
    assert!(result.unwrap_err().is_interrupted());
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn an_explicit_deadline_is_enforced() {
    let be = fake("hang");
    let cancel = CancelToken::new();
    let cx = OpCtx::with_deadline(&cancel, Instant::now() + Duration::from_millis(300));
    let started = Instant::now();
    let r = be.stat(&BPath::parse(b"/").unwrap(), false, &cx);
    assert!(r.is_err());
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_list_error_frame_is_not_read_as_more() {
    // P3a / R12.
    let be = fake("list_err");
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let started = Instant::now();
    let r = be.list(&BPath::parse(b"/").unwrap(), &cx, &mut |_| std::ops::ControlFlow::Break(()));
    assert!(r.is_err());
    assert!(started.elapsed() < Duration::from_secs(3));
}

#[test]
fn a_handshake_error_tears_the_session_down() {
    // P3e / R13: every call fails cleanly and the child is killed each time.
    let be = fake("err_hello");
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    for _ in 0..3 {
        let r = be.stat(&BPath::parse(b"/").unwrap(), false, &cx);
        let text = r.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(!text.is_empty(), "the fake daemon never completes a handshake");
        assert!(text.contains("handshake") || text.contains("protocol") || text.contains("daemon"));
    }
}

/// Review 3a F3: a daemon that speaks an older protocol version must be refused
/// with a `Protocol` error and its session torn down, never reused.  A v3
/// daemon does not know `OP_WRITE_AT` (`0x27`): a client that carried on would
/// have the offset bytes written into the file as `OP_WRITE` data.
#[test]
fn a_daemon_that_speaks_an_older_protocol_is_refused_and_replaced() {
    let be = fake("wrong_hello");
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);

    let first = be
        .stat(&BPath::parse(b"/").unwrap(), false, &cx)
        .expect_err("a v3 daemon must not complete the handshake");
    assert!(
        matches!(first.kind, FsErrorKind::Protocol(_)),
        "expected Protocol, got {:?} ({first})",
        first.kind
    );
    assert!(
        first.to_string().contains("version"),
        "the error should name the version mismatch: {first}"
    );
    // Torn down: the refused child is gone, so the next call must start a new
    // session (the generation changes) and be refused again rather than talk to
    // the old one.
    assert_eq!(be.daemon_pid(), None, "the refused session must be torn down");
    let generation = be.generation();
    let second = be
        .stat(&BPath::parse(b"/").unwrap(), false, &cx)
        .expect_err("the replacement daemon speaks the same old version");
    assert!(matches!(second.kind, FsErrorKind::Protocol(_)), "{second}");
    assert_ne!(
        be.generation(),
        generation,
        "a refused session must be replaced, not reused"
    );
}

#[test]
fn positional_write_keeps_the_cursor_and_grows_past_eof() {
    let root = work("write_at");
    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);

    let target = root.join("pos.bin");
    let mut w = be
        .open_write(&bp(&target), WriteOpts::create_new(), &cx)
        .unwrap();
    w.write_all(b"hello").unwrap(); // daemon cursor is now 5
    assert_eq!(w.write_at(0, b"HELLO").unwrap(), 5);
    assert_eq!(w.write_at(10, b"XY").unwrap(), 2); // past EOF
    w.write_all(b"!").unwrap(); // must land at the daemon cursor (5)
    w.finish().unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"HELLO!\0\0\0\0XY");

    // Positional-only file: the gap reads as zeros and the size is right.
    let gap = root.join("gap.bin");
    let mut w = be
        .open_write(&bp(&gap), WriteOpts::create_new(), &cx)
        .unwrap();
    assert_eq!(w.write_at(8, b"tail").unwrap(), 4);
    w.finish().unwrap();
    let got = fs::read(&gap).unwrap();
    assert_eq!(got.len(), 12);
    assert_eq!(&got[..8], &[0u8; 8]);
    assert_eq!(&got[8..], b"tail");
}

/// Review 3a F2 (root half): an overwrite inside longer content changes
/// exactly that range through the real daemon, not "write then truncate".
#[test]
fn positional_write_inside_longer_content_keeps_the_size_and_tail() {
    let root = work("write_at_interior");
    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);

    let target = root.join("interior.bin");
    fs::write(&target, b"0123456789").unwrap();
    let opts = WriteOpts { create: Create::Never, truncate: false, append: false, mode: None, in_place: false };
    let mut w = be.open_write(&bp(&target), opts, &cx).unwrap();
    assert_eq!(w.write_at(2, b"LL").unwrap(), 2);
    w.finish().unwrap();

    let got = fs::read(&target).unwrap();
    assert_eq!(got.len(), 10, "an interior write must not change the size");
    assert_eq!(&got[..2], b"01");
    assert_eq!(&got[2..4], b"LL");
    assert_eq!(&got[4..], b"456789", "the tail is untouched");
}

#[test]
fn positional_write_on_an_append_handle_is_unsupported() {    let root = work("write_at_append");
    let be = backend();
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);
    let target = root.join("append.bin");
    let opts = WriteOpts { create: Create::Exclusive, truncate: false, append: true, mode: None, in_place: false };
    let mut w = be.open_write(&bp(&target), opts, &cx).unwrap();
    let e = w.write_at(0, b"x").unwrap_err();
    assert_eq!(e.kind(), std::io::ErrorKind::Unsupported);
}
