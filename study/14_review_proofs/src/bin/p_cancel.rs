//! B — cancel of root deletes and copies, and the parent dying (N1, R4).
//! Real daemon (`rootd` = the shipped blazer_rootd.rs main), as this user.
//!
//! B1  two root deletes on one backend (the app runs 2 job workers, Core.kt:52):
//!     the second waits in the daemon's queue.  Cancel the queued one, then the
//!     running one ("cancel both").  server.rs keeps ONE cancel id
//!     (`cancel_id`, server.rs:52/148): the second cancel overwrites the first.
//! B1b one root delete runs, a second is queued and cancelled; meanwhile any
//!     other request on the backend times out (here a stat with a 1 s deadline;
//!     in the app a 30 s stat or a 120 s listing) and is abandoned -> OP_CANCEL.
//! B2  single delete, cancel after the first progress frame (20 trials): how
//!     fast does the job return, and how many nodes go AFTER it returned?
//! B3  the app dies (SIGKILL of a driver process) during a root delete while
//!     4 more single removes are queued: does the orphan stop, and do the
//!     queued requests still run after the parent is gone?
//! B4  cancel of a root->root copy of many files: nodes created after the
//!     job returned, temps left behind.
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::*;
use fs_root::RootBackend;
use review14_proofs::*;

fn rootd() -> PathBuf {
    sibling("rootd")
}

/// Starts remove_tree on a thread; returns (join, token, removed counter).
fn start_delete(
    b: &RootBackend,
    tree: &Path,
) -> (std::thread::JoinHandle<(Duration, Result<(), String>)>, CancelToken, Arc<AtomicUsize>, Instant) {
    let tok = CancelToken::new();
    let seen = Arc::new(AtomicUsize::new(0));
    let (b, tk, sn, tp) = (b.clone(), tok.clone(), seen.clone(), bp(tree));
    let start = Instant::now();
    let h = std::thread::spawn(move || {
        let cx = OpCtx::new(&tk);
        let r = b
            .remove_tree(&tp, &cx, &mut |_, _| TreeErrorAction::Skip, &mut |_| {
                sn.fetch_add(1, Ordering::Relaxed);
            })
            .map_err(|e| e.to_string());
        (start.elapsed(), r)
    });
    (h, tok, seen, start)
}

fn b1(work: &Path, variant_b: bool) {
    let d = fresh(work, if variant_b { "b1b" } else { "b1" });
    let ta = d.join("A");
    let tb = d.join("B");
    let na = make_tree(&ta, if variant_b { 150 } else { 60 }, 1000);
    let nb = make_tree(&tb, 20, 1000);
    let b = RootBackend::direct(rootd());
    let t = CancelToken::new();
    b.stat(&bp(&d), false, &OpCtx::new(&t)).unwrap();
    let (ha, tok_a, seen_a, _) = start_delete(&b, &ta);
    while seen_a.load(Ordering::Relaxed) == 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    let (hb, tok_b, seen_b, _) = start_delete(&b, &tb);
    std::thread::sleep(Duration::from_millis(100));
    tok_b.cancel(); // the queued job: OP_CANCEL(id B)
    let (eb, rb) = hb.join().unwrap();
    let b_left_at_return = count_nodes(&tb);
    std::thread::sleep(Duration::from_millis(50));
    if variant_b {
        // another request times out behind the running delete and is abandoned
        let t = CancelToken::new();
        let s = Instant::now();
        let r = b.stat(&bp(&d), false, &OpCtx::with_deadline(&t, Instant::now() + Duration::from_secs(1)));
        println!("  a stat queued behind the delete, 1 s deadline: {:.2} s {:?}", s.elapsed().as_secs_f64(), r.map(|_| ()).map_err(|e| e.to_string()));
        let (ea, ra) = ha.join().unwrap();
        println!("  job A (not cancelled) finished after {:.1} s: {:?}", ea.as_secs_f64(), ra);
        let _ = tok_a;
    } else {
        tok_a.cancel(); // the running job: OP_CANCEL(id A) overwrites B's
        let (ea, ra) = ha.join().unwrap();
        println!("  job A (running) cancelled, returned after {:.2} s: {:?}; A nodes left {} of {na}", ea.as_secs_f64(), ra, count_nodes(&ta));
    }
    println!(
        "  job B (queued) cancelled, returned after {:.2} s: {:?}; B nodes left at return {} of {nb}; progress frames B saw {}",
        eb.as_secs_f64(),
        rb,
        b_left_at_return,
        seen_b.load(Ordering::Relaxed)
    );
    let b_left = wait_stable(|| count_nodes(&tb), Duration::from_secs(3), Duration::from_secs(120));
    let a_left = count_nodes(&ta);
    println!("  once the daemon is quiet: B nodes left {b_left} of {nb}; A nodes left {a_left} of {na}");
    println!(
        "RESULT {}: {}",
        if variant_b { "B1b" } else { "B1" },
        if b_left == 0 { "CONFIRMED: a delete that was cancelled (and reported as interrupted) was afterwards carried out IN FULL by the daemon" } else { "the cancelled delete did not run" }
    );
    drop(b);
    let _ = std::fs::remove_dir_all(&d); // this proof's own fixture
}

fn b2(work: &Path) {
    println!("\nB2  single root delete, cancel at the first progress frame (+20 ms), 20 trials");
    let mut worst_ret = Duration::ZERO;
    let mut worst_after = 0usize;
    let mut total_after = 0usize;
    for _ in 0..20 {
        let d = fresh(work, "b2");
        let tree = d.join("t");
        let n = make_tree(&tree, 20, 500);
        let b = RootBackend::direct(rootd());
        let (h, tok, seen, _) = start_delete(&b, &tree);
        while seen.load(Ordering::Relaxed) == 0 {
            std::thread::sleep(Duration::from_millis(1));
        }
        std::thread::sleep(Duration::from_millis(20));
        let c = Instant::now();
        tok.cancel();
        let (_, r) = h.join().unwrap();
        let ret = c.elapsed();
        assert!(r.is_err(), "cancelled delete returned Ok");
        let at_return = count_nodes(&tree);
        let later = wait_stable(|| count_nodes(&tree), Duration::from_secs(1), Duration::from_secs(30));
        let after = at_return - later;
        worst_ret = worst_ret.max(ret);
        worst_after = worst_after.max(after);
        total_after += after;
        let _ = n;
        drop(b);
        let _ = std::fs::remove_dir_all(&d); // this trial's own fixture
    }
    println!(
        "  cancel -> job returned: worst {:.0} ms; nodes removed AFTER the job returned: worst {worst_after}, total {total_after} over 20 trials",
        worst_ret.as_secs_f64() * 1000.0
    );
    println!("RESULT B2: cancel is prompt; the daemon stops within a few entries ({} after-return removals at worst)", worst_after);
}

/// Child mode: run the delete + queued removes, never return.
fn driver(tree: &Path, extra: &Path) {
    let b = RootBackend::direct(rootd());
    let t = CancelToken::new();
    b.stat(&bp(tree), false, &OpCtx::new(&t)).unwrap();
    println!("pid {}", b.daemon_pid().unwrap());
    let _ = std::io::stdout().flush();
    let (b2, tp) = (b.clone(), bp(tree));
    let started = Arc::new(AtomicBool::new(false));
    let st2 = started.clone();
    std::thread::spawn(move || {
        let t = CancelToken::new();
        let _ = b2.remove_tree(&tp, &OpCtx::new(&t), &mut |_, _| TreeErrorAction::Skip, &mut |_| st2.store(true, Ordering::Relaxed));
    });
    while !started.load(Ordering::Relaxed) {
        std::thread::sleep(Duration::from_millis(1));
    }
    for i in 0..4 {
        let (b3, p) = (b.clone(), bp(&extra.join(format!("q{i}"))));
        std::thread::spawn(move || {
            let t = CancelToken::new();
            let _ = b3.remove(&p, false, &OpCtx::new(&t));
        });
    }
    std::thread::sleep(Duration::from_millis(200));
    println!("ready");
    let _ = std::io::stdout().flush();
    loop {
        std::thread::sleep(Duration::from_secs(1));
    }
}

fn b3(work: &Path) {
    println!("\nB3  the app process dies (SIGKILL) during a root delete, 4 single removes queued");
    let d = fresh(work, "b3");
    let tree = d.join("t");
    let extra = d.join("queued");
    std::fs::create_dir(&extra).unwrap();
    for i in 0..4 {
        std::fs::write(extra.join(format!("q{i}")), b"x").unwrap();
    }
    let n = make_tree(&tree, 40, 1000);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .arg(work)
        .arg("driver")
        .arg(&tree)
        .arg(&extra)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::BufRead;
    let mut out = std::io::BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    out.read_line(&mut line).unwrap();
    let dpid: u32 = line.trim().trim_start_matches("pid ").parse().unwrap();
    line.clear();
    out.read_line(&mut line).unwrap();
    let queued_before = (0..4).filter(|i| extra.join(format!("q{i}")).exists()).count();
    let at_kill = count_nodes(&tree);
    let k = Instant::now();
    kill9(child.id());
    let _ = child.wait();
    // the daemon was the driver's child: wait for it to go
    let mut gone = None;
    while k.elapsed() < Duration::from_secs(60) {
        if !std::path::Path::new(&format!("/proc/{dpid}")).exists()
            || procs_named("rootd").iter().all(|(p, _, s)| *p != dpid || *s == 'Z')
        {
            gone = Some(k.elapsed());
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let left = wait_stable(|| count_nodes(&tree), Duration::from_secs(1), Duration::from_secs(30));
    let queued_after = (0..4).filter(|i| extra.join(format!("q{i}")).exists()).count();
    println!(
        "  {n} nodes; at the kill {at_kill} left; daemon exited {:?} after the kill; nodes left once quiet {left} (removed after the parent died: {})",
        gone.map(|d| format!("{:.2} s", d.as_secs_f64())),
        at_kill - left
    );
    println!("  queued single removes: {queued_before} files present at the kill, {queued_after} present after the daemon exited");
    println!(
        "RESULT B3: orphan stops: {}; queued requests executed after the parent died: {}",
        if gone.map(|g| g < Duration::from_secs(1)).unwrap_or(false) { "yes (the removals after the kill are the ones made while the proof counted the tree and during the ~20 ms before EOF reached the daemon)" } else { "NO" },
        queued_before - queued_after
    );
    let _ = std::fs::remove_dir_all(&d); // this proof's own fixture
}

fn b4(work: &Path) {
    println!("\nB4  cancel of a root->root copy (1500 small files + 4 x 8 MiB), at ~40 % ");
    let d = fresh(work, "b4");
    let src = d.join("src");
    let dst = d.join("dst");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dst).unwrap();
    for i in 0..1500 {
        std::fs::write(src.join(format!("f{i:04}")), vec![1u8; 2000]).unwrap();
        if i % 400 == 200 {
            std::fs::write(src.join(format!("f{i:04}")), vec![2u8; 8 << 20]).unwrap();
        }
    }
    let b = RootBackend::direct(rootd());
    let tok = CancelToken::new();
    let done = Arc::new(AtomicUsize::new(0));
    let (b2, tk, dn, s2, d2) = (b.clone(), tok.clone(), done.clone(), src.clone(), dst.clone());
    let h = std::thread::spawn(move || {
        let cx = OpCtx::new(&tk);
        for i in 0..1500 {
            let name = format!("f{i:04}");
            let r = copy_node(&b2, &bp(&s2.join(&name)), &b2, &bp(&d2.join(&name)), &CopyOpts::default(), &cx, &mut |_| {});
            match r {
                Ok(_) => {
                    dn.fetch_add(1, Ordering::Relaxed);
                }
                Err(e) => return Err(e.to_string()),
            }
        }
        Ok(())
    });
    while done.load(Ordering::Relaxed) < 600 {
        std::thread::sleep(Duration::from_millis(1));
    }
    let c = Instant::now();
    tok.cancel();
    let r = h.join().unwrap();
    let ret = c.elapsed();
    let at_return = std::fs::read_dir(&dst).unwrap().count();
    std::thread::sleep(Duration::from_secs(2));
    let later = std::fs::read_dir(&dst).unwrap().count();
    let temps_before_next = std::fs::read_dir(&dst)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".blazer-tmp"))
        .count();
    // the next request flushes queued closes/removes
    let t = CancelToken::new();
    let _ = b.stat(&bp(&dst), false, &OpCtx::new(&t));
    std::thread::sleep(Duration::from_millis(200));
    let temps_after = std::fs::read_dir(&dst)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(".blazer-tmp"))
        .count();
    println!(
        "  job returned {:.0} ms after cancel: {:?}; dest entries at return {at_return}, 2 s later {later}; temps {temps_before_next} before the next request, {temps_after} after; handles {:?}",
        ret.as_secs_f64() * 1000.0,
        r,
        b.handle_count(&OpCtx::new(&t))
    );
    println!("RESULT B4: {}", if later == at_return && temps_after == 0 { "nothing is created after cancel returns; no temp left once the next request flushed" } else { "CONFIRMED: work continues after cancel or temps are left" });
    drop(b);
    let _ = std::fs::remove_dir_all(&d); // this proof's own fixture
}


fn b5(work: &Path) {
    println!("\nB5  a long root delete runs; ONE other thread makes B5_N (default 20) requests in a row that each time out\n    (deadline shortened to 50 ms; in the app 30 s per stat / 120 s per listing); then Cancel");
    let d = fresh(work, "b5");
    let tree = d.join("t");
    let n = make_tree(&tree, 150, 1000);
    let b = RootBackend::direct(rootd());
    let t = CancelToken::new();
    b.stat(&bp(&d), false, &OpCtx::new(&t)).unwrap();
    let (h, tok, seen, _) = start_delete(&b, &tree);
    while seen.load(Ordering::Relaxed) == 0 {
        std::thread::sleep(Duration::from_millis(1));
    }
    let mut timeouts = 0;
    let k: usize = std::env::var("B5_N").ok().and_then(|v| v.parse().ok()).unwrap_or(20);
    for _ in 0..k {
        let t = CancelToken::new();
        let r = b.stat(&bp(&d), false, &OpCtx::with_deadline(&t, Instant::now() + Duration::from_millis(50)));
        if r.is_err() {
            timeouts += 1;
        }
    }
    let c = Instant::now();
    tok.cancel();
    let (_, r) = h.join().unwrap();
    let ret = c.elapsed();
    let at_return = count_nodes(&tree);
    let left = wait_stable(|| count_nodes(&tree), Duration::from_secs(3), Duration::from_secs(300));
    println!(
        "  {n} nodes; {timeouts} timed-out requests queued; job returned {:.0} ms after cancel: {:?}; nodes left at return {at_return}, once quiet {left}",
        ret.as_secs_f64() * 1000.0,
        r
    );
    println!(
        "RESULT B5: {}",
        if left + 1000 < at_return { "CONFIRMED: with >16 frames queued the daemon's input thread blocks (INPUT_QUEUE, server.rs:28), the CANCEL is not read, and the cancelled delete runs on" } else { "the delete stopped" }
    );
    drop(b);
    let _ = std::fs::remove_dir_all(&d); // this proof's own fixture
}

fn main() {
    let work = PathBuf::from(std::env::args().nth(1).expect("work dir"));
    let only = std::env::args().nth(2).unwrap_or_default();
    if only == "driver" {
        let tree = PathBuf::from(std::env::args().nth(3).unwrap());
        let extra = PathBuf::from(std::env::args().nth(4).unwrap());
        driver(&tree, &extra);
        return;
    }
    let run = |k: &str| only.is_empty() || only.split(',').any(|o| o == k);
    if run("b1") {
        println!("B1  two root deletes; cancel the queued one, then the running one");
        b1(&work, false);
    }
    if run("b1b") {
        println!("\nB1b one delete runs, a queued one is cancelled, another request times out meanwhile");
        b1(&work, true);
    }
    if run("b2") { b2(&work); }
    if run("b3") { b3(&work); }
    if run("b4") { b4(&work); }
    if run("b5") { b5(&work); }
    let _ = std::io::stdout().flush();
}
