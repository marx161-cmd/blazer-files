//! Q4 — handle leak: `RootRead::drop` / `RootWrite::drop` use `try_lock`
//! (client.rs:1163, :1271).  When another caller holds the connection at that
//! moment, CLOSE is skipped and the daemon keeps the fd; after 256 the daemon
//! answers Busy to every open (server.rs:16).
//! Q5 — which paths the root backend routes to the LOCAL backend
//! (client.rs:133-144), observed by pointing the daemon at a missing binary:
//! a routed call works, a daemon call fails with "binary missing".
//! Q6 — idle shutdown: `last_used` is never written (client.rs:94, :172).
use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use fs_backend::*;
use fs_root::RootBackend;
use fs_types::BPath;
#[allow(unused_imports)]
use fs_backend::Backend as _;
use review12_proofs::*;

fn main() {
    let work = PathBuf::from(std::env::args().nth(1).expect("work dir"));
    let d = fresh(&work, "q4");
    for i in 0..50 {
        fs::write(d.join(format!("f{i}")), b"hello").unwrap();
    }
    println!("Q4  a copy-out job opens/reads/drops small files while a UI listing runs on the same root backend");
    let root = RootBackend::direct(sibling("rootd"));
    let stop = Arc::new(AtomicBool::new(false));
    let ui = {
        let r = root.clone();
        let stop = Arc::clone(&stop);
        let dir = bp(&d);
        std::thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                let t = CancelToken::new();
                let _ = r.list(&dir, &OpCtx::new(&t), &mut |_| std::ops::ControlFlow::Continue(()));
            }
        })
    };
    let mut first_busy = None;
    let mut ok = 0;
    for i in 0..20000 {
        let t = CancelToken::new();
        let cx = OpCtx::new(&t);
        match root.open_read(&bp(&d.join(format!("f{}", i % 50))), &cx) {
            Ok(mut h) => {
                let mut b = [0u8; 16];
                let _ = h.read(&mut b);
                ok += 1;
                drop(h);
            }
            Err(e) => {
                first_busy = Some((i, e.to_string()));
                break;
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    ui.join().unwrap();
    let fds = children_named("rootd")
        .first()
        .and_then(|pid| fs::read_dir(format!("/proc/{pid}/fd")).ok())
        .map(|r| r.count());
    match first_busy {
        Some((i, e)) => {
            println!("  after {ok} successful open/read/drop cycles, open #{i} failed: {e}; daemon fds: {fds:?}");
            println!("RESULT Q4: CONFIRMED: handles leak whenever Drop finds the lock taken; at 256 every root open fails until the daemon restarts");
        }
        None => println!("RESULT Q4: not reproduced in {ok} cycles; daemon fds: {fds:?}"),
    }

    println!("\nQ5  routing (daemon binary missing, so only LOCAL-routed paths can succeed)");
    let ghost = RootBackend::direct(d.join("no-such-daemon"));
    for p in [
        "/storage",
        "/storage/emulated/0",
        "/sdcard",
        "/sdcard/DCIM",
        "/storage/self/primary",
        "/mnt/user/0/emulated/0",
        "/mnt/pass_through/0/emulated/0",
        "/data/media/0",
        "/data/data/com.termux/files/home",
        "/data/data/com.termux/files/homeX/evil",
        "/data/data/com.termux/files/usr",
        "/data/user/0/com.termux/files/home/storage",
        "/tmp",
    ] {
        let bp = BPath::parse(p.as_bytes()).unwrap();
        let t = CancelToken::new();
        let r = ghost.stat(&bp, false, &OpCtx::new(&t));
        let route = match &r {
            Err(e) if e.to_string().contains("binary missing") => "DAEMON (uid 0)",
            _ => "LOCAL (app uid)",
        };
        println!("  {p:<46} -> {route}");
    }

    println!("\nQ6  idle shutdown");
    let t = CancelToken::new();
    let _ = root.stat(&bp(&d), false, &OpCtx::new(&t));
    println!("  RootBackend::last_used() after a call: {:?} (Registry::evict_idle keys on it; ensure() checks it only when the session is already dead)", root.last_used());

    println!("\nQ8  the LOCAL backend (what Termux-home and /storage paths use) follows a symlinked folder component");
    let d8 = fresh(&work, "q8");
    let sys = d8.join("data-system");
    fs::create_dir(&sys).unwrap();
    fs::write(sys.join("packages.xml"), b"precious").unwrap();
    let home = d8.join("termux-home");
    fs::create_dir(&home).unwrap();
    std::os::unix::fs::symlink(&sys, home.join("sys")).unwrap();
    let local = fs_local::LocalBackend::new();
    let t = CancelToken::new();
    let r = local.remove(&bp(&home.join("sys/packages.xml")), false, &OpCtx::new(&t));
    println!("  LocalBackend.remove(<home>/sys/packages.xml) -> {:?}; <data-system>/packages.xml exists afterwards: {}", r.map_err(|e| e.to_string()), sys.join("packages.xml").exists());
}
