//! A — the rewritten client (client.rs): id routing, abandon, death of the
//! daemon, generations, leaks.
//!
//! A1  replies OUT OF ORDER (fake14-shuffle), 16 threads x 400 stats, 15 % of
//!     them cancelled at a random moment: does any Ok reply carry another
//!     request's answer?  Threads/fds before and after.
//! A2  a cancelled request's late reply vs the next request on the same
//!     thread (fake14-logger, ".../slow" answers after 400 ms).
//! A3  the daemon dies while 2 requests wait, a third thread keeps calling:
//!     how many daemons are spawned per death, how many calls on the FRESH
//!     daemon fail, and does a fresh daemon receive OP_CANCEL for ids it never
//!     abandoned (client.rs:445-448 abandon/teardown without a generation check).
//! A4  the daemon writes half a frame and exits: does the caller get a prompt
//!     error and does the next call work?
//! A5  the daemon closes stdout but stays alive: is the session ever torn down?
//! A6  idle reaper vs long operations: last_used is written only by
//!     `exchange` (client.rs:416), not by handle I/O, LIST or REMOVE_TREE.
//! A7  200 kill/respawn cycles with reads, lists and drops: threads, fds,
//!     zombies, daemon handle count.
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fs_backend::*;
use fs_root::RootBackend;
use fs_types::{BPath, FsErrorKind};
use review14_proofs::*;

fn path(s: &str) -> BPath {
    BPath::parse(s.as_bytes()).unwrap()
}

fn a1() {
    println!("A1  out-of-order replies, 16 threads x 400 stats, 40% cancelled at a random 0-8 ms");
    let t0 = threads_of_self();
    let f0 = fds_of_self();
    let b = RootBackend::direct(fake_prog("shuffle"));
    let ok = Arc::new(AtomicUsize::new(0));
    let wrong = Arc::new(AtomicUsize::new(0));
    let intr = Arc::new(AtomicUsize::new(0));
    let other = Arc::new(Mutex::new(Vec::<String>::new()));
    let start = Instant::now();
    let mut hs = Vec::new();
    for t in 0..16u64 {
        let (b, ok, wrong, intr, other) = (b.clone(), ok.clone(), wrong.clone(), intr.clone(), other.clone());
        hs.push(std::thread::spawn(move || {
            let mut rng = Rng(t * 7919 + 3);
            for i in 0..400 {
                let p = format!("/a1/t{t}/req{i}");
                let tok = CancelToken::new();
                let cancel_it = rng.below(100) < 40;
                let delay = rng.below(8);
                let killer = if cancel_it {
                    let tk = tok.clone();
                    Some(std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(delay));
                        tk.cancel();
                    }))
                } else {
                    None
                };
                match b.stat(&path(&p), false, &OpCtx::new(&tok)) {
                    Ok(st) => {
                        if st.size == fnv(p.as_bytes()) {
                            ok.fetch_add(1, Ordering::Relaxed);
                        } else {
                            wrong.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                    Err(e) if e.is_interrupted() => {
                        intr.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(e) => other.lock().unwrap().push(e.to_string()),
                }
                if let Some(k) = killer {
                    let _ = k.join();
                }
            }
        }));
    }
    for h in hs {
        h.join().unwrap();
    }
    let el = start.elapsed();
    let others = other.lock().unwrap().clone();
    println!(
        "  {:.1} s: ok {} | WRONG REPLY {} | interrupted {} | other errors {} {:?}",
        el.as_secs_f64(),
        ok.load(Ordering::Relaxed),
        wrong.load(Ordering::Relaxed),
        intr.load(Ordering::Relaxed),
        others.len(),
        others.iter().take(3).collect::<Vec<_>>()
    );
    drop(b);
    std::thread::sleep(Duration::from_millis(500));
    println!("  threads {t0} -> {} , fds {f0} -> {} (after the backend was dropped)", threads_of_self(), fds_of_self());
    println!(
        "RESULT A1: {}",
        if wrong.load(Ordering::Relaxed) == 0 { "no reply reached the wrong request" } else { "CONFIRMED: replies delivered to the wrong request" }
    );
}

fn a2(work: &Path) {
    println!("\nA2  a cancelled slow request, then the next request on the same thread (200 rounds)");
    let logdir = fresh(work, "a2-log");
    std::env::set_var("FAKE14_LOG", &logdir);
    let b = RootBackend::direct(fake_prog("logger"));
    let mut wrong = 0;
    let mut errs = 0;
    for i in 0..200 {
        let tok = CancelToken::new();
        let tk = tok.clone();
        let k = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            tk.cancel();
        });
        let r = b.stat(&path(&format!("/a2/{i}/slow")), false, &OpCtx::new(&tok));
        k.join().unwrap();
        if r.is_ok() {
            println!("  round {i}: cancelled request returned Ok?");
        }
        let p = format!("/a2/{i}/fast");
        let t = CancelToken::new();
        match b.stat(&path(&p), false, &OpCtx::new(&t)) {
            Ok(st) if st.size == fnv(p.as_bytes()) => {}
            Ok(_) => wrong += 1,
            Err(_) => errs += 1,
        }
    }
    println!("  200 rounds: wrong replies {wrong}, errors on the following request {errs}");
    println!("RESULT A2: {}", if wrong == 0 && errs == 0 { "a late reply never reaches a later request" } else { "CONFIRMED: late reply corrupts a later request" });
}

fn a3(work: &Path) {
    println!("\nA3  the daemon dies while two requests wait; a third thread keeps calling (60 trials)");
    let logdir = fresh(work, "a3-log");
    std::env::set_var("FAKE14_LOG", &logdir);
    let mut spawns_per_death = Vec::new();
    let mut fresh_failures = 0usize;
    let mut fresh_calls = 0usize;
    let mut stray_cancels = 0usize;
    let mut daemons_with_stray = 0usize;
    for _trial in 0..60 {
        let b = RootBackend::direct(fake_prog("logger"));
        let t = CancelToken::new();
        b.stat(&path("/a3/warm"), false, &OpCtx::new(&t)).unwrap();
        let first_pid = b.daemon_pid().unwrap();
        let mut waiters = Vec::new();
        for w in 0..2 {
            let b = b.clone();
            waiters.push(std::thread::spawn(move || {
                let t = CancelToken::new();
                b.stat(&path(&format!("/a3/w{w}/hang")), false, &OpCtx::new(&t)).map(|_| ()).map_err(|e| e.to_string())
            }));
        }
        std::thread::sleep(Duration::from_millis(50));
        let stop = Arc::new(AtomicBool::new(false));
        let pids = Arc::new(Mutex::new(vec![first_pid]));
        let results = Arc::new(Mutex::new(Vec::<(u32, bool)>::new()));
        let hammer = {
            let (b, stop, pids, results) = (b.clone(), stop.clone(), pids.clone(), results.clone());
            std::thread::spawn(move || {
                let mut n = 0;
                while !stop.load(Ordering::Relaxed) {
                    n += 1;
                    let t = CancelToken::new();
                    let r = b.stat(&path(&format!("/a3/h{n}")), false, &OpCtx::new(&t));
                    let pid = b.daemon_pid().unwrap_or(0);
                    {
                        let mut p = pids.lock().unwrap();
                        if pid != 0 && !p.contains(&pid) {
                            p.push(pid);
                        }
                    }
                    results.lock().unwrap().push((pid, r.is_ok()));
                }
            })
        };
        std::thread::sleep(Duration::from_millis(20));
        kill9(first_pid);
        for w in waiters {
            let _ = w.join();
        }
        std::thread::sleep(Duration::from_millis(300));
        stop.store(true, Ordering::Relaxed);
        hammer.join().unwrap();
        let pids = pids.lock().unwrap().clone();
        spawns_per_death.push(pids.len() - 1);
        // calls whose daemon was a fresh one (spawned after the kill)
        for (pid, okk) in results.lock().unwrap().iter() {
            if *pid != first_pid && *pid != 0 {
                fresh_calls += 1;
                if !okk {
                    fresh_failures += 1;
                }
            }
        }
        for pid in pids.iter().skip(1) {
            let log = std::fs::read_to_string(logdir.join(format!("{pid}.log"))).unwrap_or_default();
            let c = log.lines().filter(|l| l.starts_with("0x04")).count();
            if c > 0 {
                daemons_with_stray += 1;
                stray_cancels += c;
            }
        }
        drop(b);
    }
    let multi = spawns_per_death.iter().filter(|&&n| n > 1).count();
    println!("  daemons spawned after each death: {:?}", spawns_per_death);
    println!("  deaths that cost MORE than one respawn (a fresh session torn down by a stale waiter): {multi} of 60");
    println!("  calls served by a fresh daemon: {fresh_calls}, of which failed: {fresh_failures}");
    println!("  fresh daemons that received OP_CANCEL although nothing on them was cancelled: {daemons_with_stray} ({stray_cancels} frames)");
    println!(
        "RESULT A3: {}",
        if multi > 0 || daemons_with_stray > 0 { "CONFIRMED: a waiter from the dead session cancels/tears down the NEW session (no generation check in exchange/list/remove_tree abandon)" } else { "not reproduced" }
    );
}

fn a4() {
    println!("\nA4  the daemon writes half a frame and exits");
    let b = RootBackend::direct(fake_prog("midframe"));
    for i in 0..3 {
        let s = Instant::now();
        let t = CancelToken::new();
        let r = b.stat(&path("/a4/x"), false, &OpCtx::new(&t)).map(|_| ()).map_err(|e| format!("{:?}", e.kind));
        println!("  call {i}: {:.2} s {:?}", s.elapsed().as_secs_f64(), r);
    }
}

fn a5() {
    println!("\nA5  the daemon closes stdout but stays alive (each call with a 2 s deadline)");
    let b = RootBackend::direct(fake_prog("close_stdout"));
    let mut pids = Vec::new();
    for i in 0..4 {
        let s = Instant::now();
        let t = CancelToken::new();
        let cx = OpCtx::with_deadline(&t, Instant::now() + Duration::from_secs(2));
        let r = b.stat(&path("/a5/x"), false, &cx).map(|_| ()).map_err(|e| format!("{:?}", e.kind));
        pids.push(b.daemon_pid());
        println!("  call {i}: {:.2} s {:?} daemon pid {:?}", s.elapsed().as_secs_f64(), r, b.daemon_pid());
    }
    pids.dedup();
    println!(
        "RESULT A5: {}",
        if pids.len() == 1 { "CONFIRMED (theoretical trigger): the dead-reader session is never torn down; every call waits its full deadline (30 s in production) until the idle reaper" } else { "the session was replaced" }
    );
}

fn a6(work: &Path) {
    println!("\nA6  idle reaper (shortened to 0.8 s) vs operations that do not call `touch`");
    let rootd = sibling("rootd");
    let d = fresh(work, "a6");
    // (1) a slow write of one file
    let b = RootBackend::direct(&rootd).with_idle_shutdown(Duration::from_millis(800));
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let mut w = b
        .open_write(&bp(&d.join("big.bin")), WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None }, &cx)
        .unwrap();
    let s = Instant::now();
    let mut res = Ok(());
    for _ in 0..30 {
        if let Err(e) = w.write_all(&vec![7u8; 65536]) {
            res = Err(e.to_string());
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    println!("  slow 1.9 MB write (100 ms between chunks): after {:.1} s -> {:?}", s.elapsed().as_secs_f64(), res);
    drop(w);
    // (2) a slow recursive delete (the progress callback is slow, as a UI is)
    let tree = d.join("tree");
    let total = make_tree(&tree, 4, 500);
    let b2 = RootBackend::direct(&rootd).with_idle_shutdown(Duration::from_millis(800));
    let t2 = CancelToken::new();
    // the engine stats the item first (that call is what writes last_used)
    let _ = b2.stat(&bp(&tree), false, &OpCtx::new(&t2));
    let s = Instant::now();
    let r = b2.remove_tree(&bp(&tree), &OpCtx::new(&t2), &mut |_, _| TreeErrorAction::Skip, &mut |_| {
        std::thread::sleep(Duration::from_millis(1))
    });
    println!(
        "  remove_tree of {total} nodes with a 1 ms progress callback: {:.1} s -> {:?}; {} nodes left",
        s.elapsed().as_secs_f64(),
        r.map_err(|e| e.to_string()),
        count_nodes(&tree)
    );
    // (3) a slow read
    std::fs::write(d.join("src.bin"), vec![1u8; 4 << 20]).unwrap();
    let b3 = RootBackend::direct(&rootd).with_idle_shutdown(Duration::from_millis(800));
    let t3 = CancelToken::new();
    let mut rh = b3.open_read(&bp(&d.join("src.bin")), &OpCtx::new(&t3)).unwrap();
    let mut buf = vec![0u8; 65536];
    let s = Instant::now();
    let mut got = 0usize;
    let mut res = Ok(());
    loop {
        match rh.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) => {
                res = Err(e.to_string());
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    println!("  slow read of 4 MiB: {got} bytes in {:.1} s -> {:?}", s.elapsed().as_secs_f64(), res);
    println!("RESULT A6: production IDLE_SHUTDOWN is 600 s with a 30 s tick: a single root file copy, read, delete or listing that runs > 10 min is killed mid-way (fail-safe: an error, not a loss) if the lines above show errors");
}

fn a7(work: &Path) {
    println!("\nA7  200 kill/respawn cycles with reads, a listing and drops");
    let d = fresh(work, "a7");
    for i in 0..20 {
        std::fs::write(d.join(format!("f{i}")), vec![3u8; 1000]).unwrap();
    }
    let t0 = threads_of_self();
    let f0 = fds_of_self();
    let b = RootBackend::direct(sibling("rootd"));
    let me = std::process::id();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    for c in 0..200 {
        let mut handles = Vec::new();
        for i in 0..5 {
            if let Ok(mut h) = b.open_read(&bp(&d.join(format!("f{i}"))), &cx) {
                let mut buf = [0u8; 100];
                let _ = h.read(&mut buf);
                handles.push(h);
            }
        }
        let _ = b.list(&bp(&d), &cx, &mut |_| std::ops::ControlFlow::Continue(()));
        if c % 2 == 0 {
            drop(handles);
            b.kill_for_test();
        } else {
            b.kill_for_test();
            drop(handles);
        }
    }
    let hc = b.handle_count(&cx);
    std::thread::sleep(Duration::from_millis(500));
    let zombies = procs_named("rootd").into_iter().filter(|(_, pp, st)| *pp == me && *st == 'Z').count();
    let live = live_children("rootd", me).len();
    println!(
        "  threads {t0} -> {}, fds {f0} -> {}, rootd children: {live} live, {zombies} zombies, handle_count on the last daemon {:?}",
        threads_of_self(),
        fds_of_self(),
        hc
    );
    drop(b);
}

fn main() {
    let work = PathBuf::from(std::env::args().nth(1).expect("work dir"));
    let only = std::env::args().nth(2).unwrap_or_default();
    let run = |k: &str| only.is_empty() || only.split(',').any(|o| o == k);
    if run("a1") { a1(); }
    if run("a2") { a2(&work); }
    if run("a3") { a3(&work); }
    if run("a4") { a4(); }
    if run("a5") { a5(); }
    if run("a6") { a6(&work); }
    if run("a7") { a7(&work); }
    let _ = std::io::stdout().flush();
    let _ = FsErrorKind::Busy;
}
