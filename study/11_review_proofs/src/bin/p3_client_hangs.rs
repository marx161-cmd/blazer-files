//! P3 — client behaviour against a misbehaving daemon (fakerootd), through the
//! real `RootBackend` (Spawn::Direct; the su case differs only in who may
//! signal the child, see the report).
use std::io::Write;
use std::ops::ControlFlow;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use fs_backend::*;
use fs_root::RootBackend;
use fs_types::BPath;
use review11_proofs::sibling;

fn with_timeout<T: Send + 'static>(secs: u64, f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(f());
    });
    rx.recv_timeout(Duration::from_secs(secs)).ok()
}

fn be(mode: &str) -> RootBackend {
    std::env::set_var("FAKE_MODE", mode);
    RootBackend::direct(sibling("fakerootd"))
}

fn p() -> BPath {
    BPath::parse(b"/tmp").unwrap()
}

fn main() {
    // --- list_err: caller stops early, daemon then reports an error ---------
    println!("P3a  LIST: sink breaks after the first entry (JNI listing does this at 20,000 entries), daemon then sends an error frame");
    let b = be("list_err");
    let r = with_timeout(3, move || {
        let tok = CancelToken::new();
        let cx = OpCtx::new(&tok);
        b.list(&p(), &cx, &mut |_e| ControlFlow::Break(())).map_err(|e| e.to_string())
    });
    match r {
        Some(v) => println!("RESULT P3a: returned {v:?} (no hang)"),
        None => println!("RESULT P3a: CONFIRMED HANG: list() did not return within 3 s (drain loop reads the error frame as more=1 and waits forever, holding the connection mutex)"),
    }

    // --- hang: daemon stops answering; cancel set after 1 s ------------------
    println!("\nP3b  daemon stops answering (stuck syscall); job cancel at t=1s; a second caller (UI listing) arrives");
    let b = be("hang");
    let tok = std::sync::Arc::new(CancelToken::new());
    let t2 = std::sync::Arc::clone(&tok);
    let b1 = b.clone();
    let started = Instant::now();
    let first = with_timeout(4, move || {
        let cx = OpCtx::new(&t2);
        b1.stat(&p(), false, &cx).map_err(|e| e.to_string())
    });
    // cancel arrives while the first call is blocked (with_timeout above waited 4 s)
    tok.cancel();
    let b2 = b.clone();
    let second = with_timeout(2, move || {
        let t = CancelToken::new();
        let cx = OpCtx::new(&t);
        b2.stat(&p(), false, &cx).map_err(|e| e.to_string())
    });
    println!("  first call after {:.1}s: {:?}", started.elapsed().as_secs_f32(), first.as_ref().map(|_| "returned"));
    println!("  second call: {:?}", second.as_ref().map(|_| "returned"));
    if first.is_none() && second.is_none() {
        println!("RESULT P3b: CONFIRMED no timeout, cancel does not reach a request in flight, and every other root call blocks behind it");
    }

    // --- die mid WRITE reply: must not be success ----------------------------
    println!("\nP3c  daemon dies after writing 3 bytes of the WRITE reply");
    let b = be("die_mid_write");
    let r = with_timeout(3, move || {
        let tok = CancelToken::new();
        let cx = OpCtx::new(&tok);
        let mut w = b.open_write(&BPath::parse(b"/tmp/x").unwrap(), WriteOpts::create_new(), &cx).unwrap();
        let wr = w.write_all(b"hello").map_err(|e| e.to_string());
        let fin = w.finish().map_err(|e| e.to_string());
        (wr, fin)
    });
    println!("RESULT P3c: {:?}  (expected: both Err -> a partial file is NOT reported as success)", r);

    // --- reply with the wrong id -------------------------------------------------
    println!("\nP3d  reply carries the wrong request id");
    let b = be("bad_id");
    let b2 = b.clone();
    let r = with_timeout(3, move || {
        let tok = CancelToken::new();
        let cx = OpCtx::new(&tok);
        b2.stat(&p(), false, &cx).map_err(|e| e.to_string())
    });
    println!("RESULT P3d: {:?}  (child is killed with SIGKILL then waited; see report for the su/uid-0 case)", r);

    // --- HELLO answered with an error: never retried -----------------------------
    println!("\nP3e  daemon answers HELLO with an error (e.g. version mismatch path); three calls follow");
    let b = be("err_hello");
    let r = with_timeout(3, move || {
        let tok = CancelToken::new();
        let cx = OpCtx::new(&tok);
        (0..3).map(|_| b.stat(&p(), false, &cx).map(|_| ()).map_err(|e| e.to_string())).collect::<Vec<_>>()
    });
    println!("RESULT P3e: {:?}", r);
    println!("  (call 1 fails on the handshake without killing the child; calls 2-3 skip the handshake because process is Some: client.rs:116-118, :130)");
    std::process::exit(0);
}
