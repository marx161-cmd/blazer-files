//! Q1 — R1 re-check: the daemon dies mid-write / mid-move and another caller
//! restarts it.
//!
//! Q1a  Real daemon (Spawn::Direct, this user), real kernel races: a move
//!      local -> root of an 8 MiB file while (1) a "UI" thread stats the root
//!      folder in a loop (so it restarts the daemon at once) and (2) a second
//!      job copies other files into the same root folder; a killer SIGKILLs the
//!      daemon after a random delay.  Every trial is classified.
//! Q1b  Client-side generation capture race (`client.rs:719-720`, `:742-743`):
//!      `open_read` takes the generation AFTER the reply, under a second lock.
//!      With a daemon that dies right after answering OPEN_READ and a second
//!      caller that restarts it in between, the handle is stamped with the NEW
//!      generation, and its READ goes to the new daemon.  The shipped daemon
//!      still refuses it (pid-seeded handle ids, server.rs:41-46); this fake
//!      answers any handle to show that this is now the only defence.
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::*;
use fs_local::LocalBackend;
use fs_root::RootBackend;
use fs_types::BPath;
use review12_proofs::*;

fn content(n: usize, seed: u8) -> Vec<u8> {
    (0..n).map(|i| (i as u32).wrapping_mul(2654435761).to_le_bytes()[i % 4] ^ seed).collect()
}

fn kill_daemons() -> usize {
    let pids = children_named("rootd");
    for p in &pids {
        let _ = std::process::Command::new("kill").arg("-9").arg(p.to_string()).status();
    }
    pids.len()
}

fn trial(work: &Path, n: u32, results: &mut [u32; 4]) {
    let d = fresh(work, &format!("q1a-{n}"));
    let local_dir = d.join("local");
    let root_dir = d.join("rootside");
    std::fs::create_dir_all(&local_dir).unwrap();
    std::fs::create_dir_all(&root_dir).unwrap();
    let data = content(8 << 20, n as u8);
    let src = local_dir.join("photo.raw");
    std::fs::File::create(&src).unwrap().write_all(&data).unwrap();
    let dst = root_dir.join("photo.raw");

    let root = RootBackend::direct(sibling("rootd"));
    let local = LocalBackend::new();
    let stop = Arc::new(AtomicBool::new(false));

    // UI listing loop: restarts the daemon as soon as it is gone.
    let ui = {
        let r = root.clone();
        let stop = Arc::clone(&stop);
        let dir = bp(&root_dir);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let t = CancelToken::new();
                let _ = r.stat(&dir, false, &OpCtx::new(&t));
                std::thread::sleep(Duration::from_millis(1));
            }
        })
    };
    // Second job: keeps opening write handles in the same folder.
    let job_b = {
        let r = root.clone();
        let stop = Arc::clone(&stop);
        let dir = root_dir.clone();
        std::thread::spawn(move || {
            let mut i = 0;
            while !stop.load(Ordering::Relaxed) {
                let t = CancelToken::new();
                let cx = OpCtx::new(&t);
                let p = bp(&dir.join(format!("other-{i}.bin")));
                if let Ok(mut h) = r.open_write(&p, WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None }, &cx) {
                    let _ = h.write_all(&vec![0xEEu8; 300_000]);
                    let _ = h.finish();
                }
                i += 1;
            }
        })
    };
    let delay = (n as u64 * 7919) % 25;
    let watch_dir = root_dir.clone();
    let killer = std::thread::spawn(move || {
        // Kill only once the move's temp file exists: the daemon dies MID-WRITE.
        let s = Instant::now();
        while s.elapsed() < Duration::from_secs(10) {
            let has_temp = std::fs::read_dir(&watch_dir)
                .map(|r| r.flatten().any(|e| e.file_name().to_string_lossy().starts_with(".blazer-tmp")))
                .unwrap_or(false);
            if has_temp {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(delay));
        kill_daemons()
    });

    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let opts = CopyOpts::default();
    let r = move_node(&local, &bp(&src), &root, &bp(&dst), &opts, &cx, &mut |_| {});
    let killed = killer.join().unwrap();
    std::thread::sleep(Duration::from_millis(30));
    stop.store(true, Ordering::Relaxed);
    ui.join().unwrap();
    job_b.join().unwrap();
    // One more call: a fresh session removes temps of the old one (R22).
    let t2 = CancelToken::new();
    let _ = root.stat(&bp(&root_dir), false, &OpCtx::new(&t2));

    let src_ok = std::fs::read(&src).map(|v| v == data).unwrap_or(false);
    let src_exists = src.exists();
    let dst_bytes = std::fs::read(&dst).ok();
    let dst_ok = dst_bytes.as_deref() == Some(&data[..]);
    let temps: Vec<String> = std::fs::read_dir(&root_dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(".blazer-tmp"))
        .collect();
    let class = match (&r, src_exists, src_ok, dst_ok, dst_bytes.is_some()) {
        (Ok(_), false, _, true, _) => 0,                // correct move
        (Err(_), true, true, false, false) => 1,        // clean failure, source kept
        (Err(_), _, true, true, _) => 1,                // failed after publish, both intact
        _ => 2,                                         // anything else is BAD
    };
    if !temps.is_empty() {
        results[3] += 1;
    }
    results[class] += 1;
    if killed > 0 { results_killed(true); }
    if class == 2 || !temps.is_empty() {
        println!(
            "  trial {n}: kill after {delay} ms ({killed} killed) -> {:?}; src exists={src_exists} intact={src_ok}; dst={:?} bytes, equal={dst_ok}; temps left={temps:?}",
            r.as_ref().map(|_| ()).map_err(|e| e.to_string()),
            dst_bytes.as_ref().map(|v| v.len())
        );
    }
}

static KILLED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
fn results_killed(_b: bool) { KILLED.fetch_add(1, Ordering::Relaxed); }

fn q1b() {
    println!("\nQ1b  generation stamped after the reply: daemon dies right after OPEN_READ, another caller restarts it");
    std::env::set_var("FAKE_MODE", "die_on_open");
    let mut wrong = 0;
    let mut clean = 0;
    let tries = 200;
    for _ in 0..tries {
        let root = RootBackend::direct(sibling("fake12"));
        let stop = Arc::new(AtomicBool::new(false));
        let other = {
            let r = root.clone();
            let stop = Arc::clone(&stop);
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let t = CancelToken::new();
                    let _ = r.stat(&BPath::parse(b"/x").unwrap(), false, &OpCtx::new(&t));
                }
            })
        };
        let t = CancelToken::new();
        let cx = OpCtx::new(&t);
        if let Ok(mut h) = root.open_read(&BPath::parse(b"/public.txt").unwrap(), &cx) {
            let mut buf = [0u8; 64];
            match h.read(&mut buf) {
                Ok(n) if n > 0 => {
                    wrong += 1;
                    if wrong == 1 {
                        println!("  read through the handle of daemon #1: {:?}", String::from_utf8_lossy(&buf[..n]));
                    }
                }
                _ => clean += 1,
            }
            drop(h);
        }
        stop.store(true, Ordering::Relaxed);
        other.join().unwrap();
    }
    println!("  {tries} tries: {wrong} reads were served by a NEWER daemon instance, {clean} failed cleanly");
    if wrong > 0 {
        println!("RESULT Q1b: CONFIRMED (client side): the generation check can be bypassed; the shipped daemon's pid-seeded ids are the only remaining guard");
    } else {
        println!("RESULT Q1b: not reproduced in {tries} tries");
    }
}

fn main() {
    let work = std::path::PathBuf::from(std::env::args().nth(1).expect("work dir"));
    println!("Q1a  move local -> root (8 MiB) with the daemon SIGKILLed mid-transfer, UI loop + second job restarting it");
    let mut results = [0u32; 4];
    let started = Instant::now();
    let trials = 40;
    for n in 0..trials {
        trial(&work, n, &mut results);
    }
    println!(
        "  {trials} trials in {:.1} s: correct move {}, clean failure with source kept {}, BAD {}, trials with temp files left {}",
        started.elapsed().as_secs_f64(),
        results[0], results[1], results[2], results[3]
    );
    println!("  trials in which a daemon was actually SIGKILLed after the temp file appeared: {}", KILLED.load(Ordering::Relaxed));
    println!(
        "RESULT Q1a: {}",
        if results[2] == 0 { "R1 not reproduced (no false success, no wrong-file write, no lost source)" } else { "CONFIRMED BAD OUTCOME" }
    );
    q1b();
}
