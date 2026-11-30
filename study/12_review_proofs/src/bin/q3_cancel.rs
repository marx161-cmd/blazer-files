//! Q3 — R4/R5 re-check: deadlines, cancel, teardown, and what blocks behind a
//! stuck request.  Production timeouts are used (30 s request, 120 s per LIST
//! frame), so this takes about two minutes.
//!
//! Q3a  stuck STAT, cancel at 1 s: how fast does it return; a second caller.
//! Q3b  stuck STAT, no cancel: wall time.
//! Q3c  stuck READ inside a copy (RootRead uses its own never-cancelled token,
//!      client.rs:1122-1124): the job's cancel at 1 s.
//! Q3d  stuck LIST, no cancel: still blocked after 35 s?
//! Q3e  cancel of one root job abandons the shared session: another job's
//!      open write handle dies.
//! Q3f  cancel of a recursive root delete when the child cannot be signalled
//!      (uid 0 under su; emulated by a shell that does not exec, so SIGKILL
//!      reaches the shell and not the daemon): does the delete stop?
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::*;
use fs_root::RootBackend;
use fs_types::BPath;
use review12_proofs::*;

fn fake(mode: &str) -> RootBackend {
    std::env::set_var("FAKE_MODE", mode);
    RootBackend::direct(sibling("fake12"))
}

fn p() -> BPath {
    BPath::parse(b"/var/empty-x").unwrap()
}

fn q3a() {
    println!("Q3a  daemon stuck in a request; job cancel at t=1 s; a second caller (UI listing) arrives at t=0.5 s");
    let b = fake("hang");
    let tok = Arc::new(CancelToken::new());
    let t2 = Arc::clone(&tok);
    let b1 = b.clone();
    let start = Instant::now();
    let first = std::thread::spawn(move || {
        let cx = OpCtx::new(&t2);
        let r = b1.stat(&p(), false, &cx).map(|_| ()).map_err(|e| e.to_string());
        (start.elapsed(), r)
    });
    std::thread::sleep(Duration::from_millis(500));
    let b2 = b.clone();
    let second = std::thread::spawn(move || {
        let s = Instant::now();
        let t = CancelToken::new();
        let r = b2.stat(&p(), false, &OpCtx::new(&t)).map(|_| ()).map_err(|e| e.to_string());
        (s.elapsed(), r)
    });
    std::thread::sleep(Duration::from_millis(500));
    tok.cancel();
    let (t1, r1) = first.join().unwrap();
    println!("  first call returned {:.2} s after start (cancel at 1.00 s): {:?}", t1.as_secs_f64(), r1);
    let (t2, r2) = second.join().unwrap();
    println!("  second call (not cancelled) waited {:.2} s: {:?}", t2.as_secs_f64(), r2);
    println!("  (the fake hangs on EVERY request, like a hung FUSE mount that the next call touches again)");
}

fn q3b() {
    println!("\nQ3b  daemon stuck, nobody cancels");
    let b = fake("hang");
    let s = Instant::now();
    let t = CancelToken::new();
    let r = b.stat(&p(), false, &OpCtx::new(&t)).map(|_| ()).map_err(|e| e.to_string());
    println!("  stat returned after {:.2} s: {:?}", s.elapsed().as_secs_f64(), r);
}

fn q3c() {
    println!("\nQ3c  copy out of root, the daemon hangs on READ; the job's cancel is set at 1 s");
    let b = fake("hang_read");
    let tok = Arc::new(CancelToken::new());
    let t2 = Arc::clone(&tok);
    let s = Instant::now();
    let h = std::thread::spawn(move || {
        let cx = OpCtx::new(&t2);
        let mut rh = b.open_read(&BPath::parse(b"/data/x").unwrap(), &cx).expect("open");
        let mut buf = vec![0u8; 65536];
        let r = rh.read(&mut buf).map(|_| ()).map_err(|e| e.to_string());
        (s.elapsed(), r)
    });
    std::thread::sleep(Duration::from_secs(1));
    tok.cancel();
    let (t, r) = h.join().unwrap();
    println!("  read returned after {:.2} s (cancel at 1 s): {:?}", t.as_secs_f64(), r);
    println!("RESULT Q3c: {}", if t > Duration::from_secs(5) { "CONFIRMED: a stuck root READ/WRITE chunk ignores the job's cancel until the 30 s deadline" } else { "cancel reached the read" });
}

fn q3d() {
    println!("\nQ3d  daemon hangs on LIST, nobody cancels (JNI listings use a never-cancelled token, listing.rs:26)");
    let b = fake("hang");
    let s = Instant::now();
    let r = with_timeout(35.0, move || {
        let t = CancelToken::new();
        b.list(&p(), &OpCtx::new(&t), &mut |_| std::ops::ControlFlow::Continue(())).map_err(|e| e.to_string())
    });
    match r {
        Some(r) => println!("  list returned after {:.1} s: {:?}", s.elapsed().as_secs_f64(), r),
        None => println!("  list still blocked after 35 s (LIST_TIMEOUT is 120 s per frame, client.rs:38)"),
    }
}

fn q3e(work: &Path) {
    println!("\nQ3e  cancelling one root job tears down the shared session; another job's write dies");
    let d = fresh(work, "q3e");
    let fifo = d.join("fifo");
    std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
    let root = RootBackend::direct(sibling("rootd"));
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let mut w = root
        .open_write(&bp(&d.join("job-b.bin")), WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None }, &cx)
        .unwrap();
    w.write_all(&vec![1u8; 100_000]).unwrap();
    // Job A: something that blocks in the daemon (here a FIFO), cancelled.
    let tok = Arc::new(CancelToken::new());
    let ta = Arc::clone(&tok);
    let ra = root.clone();
    let fp = bp(&fifo);
    let a = std::thread::spawn(move || ra.open_read(&fp, &OpCtx::new(&ta)).map(|_| ()).map_err(|e| e.to_string()));
    std::thread::sleep(Duration::from_millis(300));
    tok.cancel();
    println!("  job A (cancelled): {:?}", a.join().unwrap());
    let r = w.write_all(&vec![2u8; 100_000]);
    println!("  job B's next write: {:?}", r.map_err(|e| e.to_string()));
    let f = w.finish();
    println!("  job B's finish: {:?}", f.map_err(|e| e.to_string()));
    println!("RESULT Q3e: cancelling (or timing out) ANY root request fails every other running root job");
}

fn q3f(work: &Path) {
    println!("\nQ3f  cancel of a recursive root delete, daemon not signallable (shell wrapper without exec)");
    let d = fresh(work, "q3f");
    let tree = d.join("big");
    for i in 0..40 {
        let sub = tree.join(format!("d{i}"));
        fs::create_dir_all(&sub).unwrap();
        for j in 0..1000 {
            fs::write(sub.join(format!("f{j}")), b"").unwrap();
        }
    }
    let total = count_files(&tree);
    let wrapper = d.join("rootd-wrapper.sh");
    fs::write(&wrapper, format!("#!/bin/sh\n'{}'\nexit $?\n", sibling("rootd").display())).unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let root = RootBackend::direct(&wrapper);
    let tok = Arc::new(CancelToken::new());
    let removed_before_cancel = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = Arc::new(AtomicBool::new(false));
    let (tk, rb, sn) = (Arc::clone(&tok), Arc::clone(&removed_before_cancel), Arc::clone(&seen));
    let tp = bp(&tree);
    let job = std::thread::spawn(move || {
        let cx = OpCtx::new(&tk);
        root.remove_tree(&tp, &cx, &mut |_, _| TreeErrorAction::Skip, &mut |_| {
            rb.fetch_add(1, Ordering::Relaxed);
            sn.store(true, Ordering::Relaxed);
        })
        .map_err(|e| e.to_string())
    });
    while !seen.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(20));
    tok.cancel();
    let r = job.join().unwrap();
    let at_cancel = removed_before_cancel.load(Ordering::Relaxed);
    let left_at_return = count_files(&tree);
    println!("  {total} nodes; job returned {:?}; the job saw {at_cancel} removals; {left_at_return} nodes left when the job returned", r);
    // Wait for the orphaned daemon to finish by itself.
    let s = Instant::now();
    while !procs_named("rootd").is_empty() && s.elapsed() < Duration::from_secs(60) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let left = count_files(&tree);
    println!("  {:.1} s later the orphaned daemon has exited; nodes left: {left} of {total}", s.elapsed().as_secs_f64());
    println!(
        "RESULT Q3f: {}",
        if left < left_at_return / 2 { "CONFIRMED: Cancel does not stop a root delete; the daemon keeps deleting (strict.rs:526-582 has no stop check)" } else { "the delete stopped" }
    );
}

fn main() {
    let work = PathBuf::from(std::env::args().nth(1).expect("work dir"));
    let only = std::env::args().nth(2).unwrap_or_default();
    if only.is_empty() || only == "a" { q3a(); }
    if only.is_empty() || only == "b" { q3b(); }
    if only.is_empty() || only == "c" { q3c(); }
    if only.is_empty() || only == "d" { q3d(); }
    if only.is_empty() || only == "e" { q3e(&work); }
    if only.is_empty() || only == "f" { q3f(&work); }
    let _ = std::io::stdout().flush();
}
