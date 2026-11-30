//! Live SFTP proofs against the phone (Termux sshd, 100.69.13.12:8022).
//! Run only with BLAZER_NET_TESTS=1.  Each test asserts the BUGGY behaviour.
//! Phone writes stay below 4 MiB; everything goes to
//! /data/data/com.termux/files/home/tmp_blazer_nettest/rv07-* and is removed.

mod common;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use fs_backend::{Backend, CancelToken, CopyOpts, OpCtx, Preserve};
use fs_local::LocalBackend;
use fs_net::{Credentials, NetConfig, Secret, SftpBackend, StaticCredentials};
use fs_types::{BPath, FsErrorKind, RootSpec};

const HOST: &str = "100.69.13.12";
const PORT: u16 = 8022;
const USER: &str = "system";
const REMOTE_PARENT: &str = "/data/data/com.termux/files/home/tmp_blazer_nettest";

fn enabled() -> bool {
    std::env::var("BLAZER_NET_TESTS").as_deref() == Ok("1")
}

fn identity() -> PathBuf {
    let out = std::process::Command::new("ssh").args(["-G", &format!("{USER}@{HOST}")]).output().unwrap();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(rest) = line.strip_prefix("identityfile ") {
            let p = rest.trim();
            let p = match p.strip_prefix("~/") {
                Some(r) => PathBuf::from(std::env::var("HOME").unwrap()).join(r),
                None => PathBuf::from(p),
            };
            if p.exists() {
                return p;
            }
        }
    }
    panic!("no identity file");
}

fn backend(host: &str, port: u16, known_hosts: &Path) -> SftpBackend {
    let root = RootSpec::Sftp { host: host.into(), port, user: USER.into() };
    let mut creds = StaticCredentials::new();
    creds.add(root.clone(), Credentials {
        username: USER.into(),
        secret: Secret::KeyFile { path: identity(), passphrase: None },
    });
    creds.set_known_hosts(known_hosts.to_path_buf());
    SftpBackend::new(root, Arc::new(creds), NetConfig::default()).unwrap()
}

fn bpath(p: &str) -> BPath {
    BPath::parse(p.as_bytes()).unwrap()
}

/// Learn the host key through the production accept path.
fn learn(b: &SftpBackend) {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    match b.stat(&bpath("/"), false, &cx) {
        Ok(_) => {}
        Err(e) => {
            assert!(matches!(e.kind, FsErrorKind::HostKeyUnknown { .. }), "{e}");
            let (fp, _) = b.pending_host_key().unwrap();
            b.accept_host_key(&fp).unwrap();
            b.stat(&bpath("/"), false, &cx).unwrap();
        }
    }
}

// L1: accept_host_key() also accepts a CHANGED key.  pending_host_key() looks
// the same for "unknown" and "changed", accept appends the new key, and from
// then on known_hosts says Known (any matching line wins).  One tap on the
// same dialog trusts a MITM permanently.
#[test]
fn l1_accept_host_key_trusts_a_changed_key() {
    if !enabled() { eprintln!("SKIPPED (BLAZER_NET_TESTS!=1)"); return; }
    let t = tmp();
    let kh = t.path().join("known_hosts");
    // A recorded key that is NOT the phone's: exactly what a MITM looks like.
    std::fs::write(&kh, format!(
        "[{HOST}]:{PORT} ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ\n"
    )).unwrap();
    let b = backend(HOST, PORT, &kh);
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let e = b.stat(&bpath("/"), false, &cx).unwrap_err();
    eprintln!("first connect: {e}");
    assert!(matches!(e.kind, FsErrorKind::HostKeyChanged { .. }));
    let pending = b.pending_host_key();
    eprintln!("pending_host_key() after a CHANGED key: {pending:?}");
    let (fp, _) = pending.expect("pending key offered for a changed host");
    let acc = b.accept_host_key(&fp);
    eprintln!("accept_host_key(changed) -> {acc:?}");
    assert!(acc.is_ok());
    let r = b.stat(&bpath("/"), false, &cx);
    eprintln!("reconnect after accepting the changed key: {:?}", r.as_ref().map(|s| s.kind));
    assert!(r.is_ok());
    eprintln!("known_hosts now:\n{}", std::fs::read_to_string(&kh).unwrap()
        .lines().map(|l| l.split_whitespace().take(2).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>().join("\n"));
}

/// TCP proxy to the phone.  The first connection made after `arm` is set
/// stops forwarding client->server after `stall_after` bytes (a link that goes
/// silent); every other connection passes through.
fn proxy(stall_after: u64, arm: Arc<AtomicBool>, release: Arc<AtomicBool>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(c) = c else { break };
            let up = TcpStream::connect((HOST, PORT)).unwrap();
            let limit = if arm.swap(false, Ordering::SeqCst) { Some(stall_after) } else { None };
            let (c2, up2) = (c.try_clone().unwrap(), up.try_clone().unwrap());
            let rel = Arc::clone(&release);
            std::thread::spawn(move || pump(c, up, limit, rel));
            std::thread::spawn(move || pump(up2, c2, None, Arc::new(AtomicBool::new(false))));
        }
    });
    port
}

fn pump(mut from: TcpStream, mut to: TcpStream, limit: Option<u64>, release: Arc<AtomicBool>) {
    let mut buf = vec![0u8; 16 * 1024];
    let mut done = 0u64;
    loop {
        if let Some(l) = limit {
            if done >= l {
                // stall: stop reading until released, then drop both sockets
                while !release.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let _ = from.shutdown(std::net::Shutdown::Both);
                let _ = to.shutdown(std::net::Shutdown::Both);
                return;
            }
        }
        let want = match limit { Some(l) => ((l - done) as usize).min(buf.len()), None => buf.len() };
        let n = match from.read(&mut buf[..want]) { Ok(0) | Err(_) => break, Ok(n) => n };
        if to.write_all(&buf[..n]).is_err() { break; }
        done += n as u64;
    }
    let _ = to.shutdown(std::net::Shutdown::Both);
}

// L2: cancelling an SFTP upload while the link is silent.  SftpWrite::write
// returns ErrorKind::Interrupted on cancel and std's write_all() retries
// Interrupted, so the worker busy-loops for as long as the link stays silent.
#[test]
fn l2_cancel_of_a_stalled_sftp_upload_spins() {
    if !enabled() { eprintln!("SKIPPED (BLAZER_NET_TESTS!=1)"); return; }
    let t = tmp();
    let kh = t.path().join("known_hosts");
    std::fs::write(&kh, "").unwrap();
    let release = Arc::new(AtomicBool::new(false));
    // ~300 KiB of handshake + about 1 MiB of file data, then silence.
    let arm = Arc::new(AtomicBool::new(false));
    let port = proxy(1_300_000, Arc::clone(&arm), Arc::clone(&release));
    let b = Arc::new(backend("127.0.0.1", port, &kh));
    learn(&b);
    let dir = format!("{REMOTE_PARENT}/rv07-{}", std::process::id());
    let token0 = CancelToken::new();
    let cx0 = OpCtx::new(&token0);
    let _ = b.mkdir(&bpath(REMOTE_PARENT), None, &cx0);
    b.mkdir(&bpath(&dir), None, &cx0).unwrap();

    let src = t.path().join("upload.bin");
    std::fs::write(&src, vec![0x42u8; 3 << 20]).unwrap();
    // the upload runs on a fresh connection, the one that will go silent
    b.disconnect();
    arm.store(true, Ordering::SeqCst);
    let token = CancelToken::new();
    let done = Arc::new(AtomicBool::new(false));
    let moved = Arc::new(AtomicU64::new(0));
    let (b2, tk, d2, m2, srcp, dst) = (Arc::clone(&b), token.clone(), Arc::clone(&done), Arc::clone(&moved), bp(&src), bpath(&format!("{dir}/upload.bin")));
    let worker = std::thread::spawn(move || {
        let cx = OpCtx::new(&tk);
        let o = CopyOpts { preserve: Preserve::Basic, replace: false, fsync: true, follow_links: false, atomic_replace: true };
        let r = fs_backend::copy_node(&LocalBackend::new(), &srcp, b2.as_ref(), &dst, &o, &cx, &mut |d| { m2.fetch_add(d, Ordering::SeqCst); });
        d2.store(true, Ordering::SeqCst);
        r
    });
    // wait until the link is silent (no progress for 2 s)
    let mut last = 0;
    let mut quiet = Instant::now();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(40) {
        let m = moved.load(Ordering::SeqCst);
        if m != last { last = m; quiet = Instant::now(); }
        if quiet.elapsed() > Duration::from_secs(2) { break; }
        std::thread::sleep(Duration::from_millis(100));
    }
    eprintln!("link silent after {} KiB queued", last >> 10);
    token.cancel();
    let c0 = cpu_seconds();
    let w0 = Instant::now();
    while w0.elapsed() < Duration::from_secs(10) && !done.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let burnt = cpu_seconds() - c0;
    let finished = done.load(Ordering::SeqCst);
    eprintln!("10 s after cancel: copy finished = {finished}, CPU seconds burnt = {burnt:.1}");
    // Now close the silent connection completely (both sockets shut down).
    release.store(true, Ordering::SeqCst);
    let c1 = cpu_seconds();
    let w1 = Instant::now();
    while w1.elapsed() < Duration::from_secs(60) && !done.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(200));
    }
    let after_close = done.load(Ordering::SeqCst);
    eprintln!(
        "60 s after the TCP connection was closed: copy finished = {after_close}, CPU seconds burnt = {:.1}",
        cpu_seconds() - c1
    );
    if after_close {
        eprintln!("copy result: {:?}", worker.join().unwrap().map(|s| s.bytes));
    }
    // Clean up through a fresh direct connection (the spinning thread is left
    // to die with the process).
    let kh2 = t.path().join("known_hosts_direct");
    std::fs::write(&kh2, "").unwrap();
    let c = backend(HOST, PORT, &kh2);
    learn(&c);
    let cx = OpCtx::new(&token0);
    let mut left = Vec::new();
    let _ = c.list(&bpath(&dir), &cx, &mut |e| { left.push(String::from_utf8_lossy(&e.name).into_owned()); std::ops::ControlFlow::Continue(()) });
    for n in &left {
        let _ = c.remove(&bpath(&format!("{dir}/{n}")), false, &cx);
    }
    eprintln!("left on the phone and removed: {left:?}");
    c.remove(&bpath(&dir), true, &cx).unwrap();
    let _ = c.remove(&bpath(REMOTE_PARENT), true, &cx);
    assert!(!finished && burnt > 5.0 && !after_close, "worker spun after cancel");
}
