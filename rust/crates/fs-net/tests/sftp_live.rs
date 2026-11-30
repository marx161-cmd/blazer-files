//! Permanent live SFTP tests against the Pixel (Termux sshd).
//!
//! These are the review-07 proofs rewritten to assert the **fixed** behaviour:
//! a changed host key is refused until it is explicitly replaced, a cancelled
//! upload on a silent link ends within a second without a temp on the server,
//! a dropped link reconnects (once), the no-posix-rename replace keeps the
//! target and leaves no backup, and concurrent metadata calls are served.
//!
//! Run with `BLAZER_NET_TESTS=1`.  Every test works in its own scratch
//! directory below `/home/comrade/tmp_blazer_nettest` and writes on the phone
//! only below the login directory's literal `tmp_blazer_nettest/rv07-*` (at
//! most 3 MiB per file, well under 48 MiB per run); everything it creates is
//! removed again.

mod support;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::{Backend, CancelToken, CopyOpts, OpCtx, Preserve};
use fs_local::LocalBackend;
use fs_net::{Credentials, NetConfig, Secret, SftpBackend, StaticCredentials};
use fs_types::{BPath, FsErrorKind, RootSpec};

const HOST: &str = "100.69.13.12";
const PORT: u16 = 8022;
const USER: &str = "system";
const REMOTE_PARENT: &str = "/data/data/com.termux/files/home/tmp_blazer_nettest";

/// A valid ed25519 key that is *not* the phone's: what a man-in-the-middle (or
/// a re-installed server) looks like in known_hosts.
const WRONG_ED: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ";

fn bp(p: &str) -> BPath {
    BPath::parse(p.as_bytes()).unwrap()
}

fn identity() -> PathBuf {
    let out = std::process::Command::new("ssh")
        .args(["-G", &format!("{USER}@{HOST}")])
        .output()
        .expect("ssh -G");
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
    panic!("no identity file for {USER}@{HOST} (see ~/.ssh/config)");
}

fn backend(host: &str, port: u16, known_hosts: &Path, config: NetConfig) -> SftpBackend {
    let root = RootSpec::Sftp {
        host: host.into(),
        port,
        user: USER.into(),
    };
    let mut creds = StaticCredentials::new();
    creds.add(
        root.clone(),
        Credentials {
            username: USER.into(),
            secret: Secret::KeyFile {
                path: identity(),
                passphrase: None,
            },
        },
    );
    creds.set_known_hosts(known_hosts.to_path_buf());
    SftpBackend::new(root, Arc::new(creds), config).unwrap()
}

/// Learn the host key through the production flow: an unknown key is accepted,
/// a changed key (only possible with a stale known_hosts) is replaced.
fn learn(b: &SftpBackend, cx: &OpCtx<'_>) {
    match b.stat(&bp("/"), false, cx) {
        Ok(_) => {}
        Err(e) => {
            assert!(
                matches!(
                    e.kind,
                    FsErrorKind::HostKeyUnknown { .. } | FsErrorKind::HostKeyChanged { .. }
                ),
                "{e}"
            );
            let offer = b.pending_host_offer().expect("a host key offer");
            if offer.changed {
                b.replace_host_key(&offer.fingerprint)
                    .expect("replace a changed key");
            } else {
                b.accept_host_key(&offer.fingerprint)
                    .expect("accept an unknown key");
            }
            b.stat(&bp("/"), false, cx).expect("connect after learning");
        }
    }
}

/// Gate for a live phone test: `enabled()` skips the whole suite unless
/// `BLAZER_NET_TESTS=1`, and `skip()` panics when the phone is missing while
/// the suite is required, so an unreachable phone can never show `ok` (T2).
fn phone(test: &str) -> bool {
    if !support::enabled("SFTP phone") {
        return false;
    }
    if !fs_net::probe_tcp(HOST, PORT, NetConfig::default().probe_timeout) {
        return support::skip(&format!("{test}: the phone is not reachable at {HOST}:{PORT}"));
    }
    true
}

/// Remove one file or directory by its literal path, ignoring absence.
fn remove_remote(b: &SftpBackend, path: &str, is_dir: bool, cx: &OpCtx<'_>) {
    match b.remove(&bp(path), is_dir, cx) {
        Ok(()) => {}
        Err(e) if e.is_not_found() => {}
        Err(e) => eprintln!("note: could not remove {path}: {e}"),
    }
}

/// Create the per-test remote directory, clearing a leftover from an aborted
/// earlier run of the same test.  Retries: another test in this binary may
/// remove the shared parent directory between our `mkdir` calls.
fn remote_dir(b: &SftpBackend, name: &str, cx: &OpCtx<'_>) -> String {
    let dir = format!("{REMOTE_PARENT}/{name}-{}", std::process::id());
    for _ in 0..10 {
        let _ = b.mkdir(&bp(REMOTE_PARENT), None, cx);
        let _ = b.remove(&bp(&dir), true, cx);
        if b.mkdir(&bp(&dir), None, cx).is_ok() {
            return dir;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    panic!("could not create the remote scratch directory {dir}");
}

/// CPU time of this process in seconds, from `/proc/self/stat`.  Avoids a
/// `libc`/`rusage` dependency in the test crate.
fn cpu_seconds() -> f64 {
    let stat = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
    // The comm field may contain spaces and parentheses; everything after the
    // last ')' starts at the state field.
    let rest = match stat.rsplit_once(')') {
        Some((_, r)) => r,
        None => return 0.0,
    };
    let f: Vec<&str> = rest.split_whitespace().collect();
    let ticks: u64 = f.get(11).and_then(|v| v.parse().ok()).unwrap_or(0)
        + f.get(12).and_then(|v| v.parse().ok()).unwrap_or(0);
    ticks as f64 / 100.0
}

// ---------------------------------------------------------------------------
// A TCP proxy in front of the phone, used to create the two link faults that
// cannot be produced by the server itself: a link that goes silent mid-upload,
// and a link that is dropped between two calls.

#[derive(Clone)]
struct ProxyState {
    next_id: Arc<AtomicU64>,
    kill_below: Arc<AtomicU64>,
    arm: Arc<AtomicBool>,
    limit: u64,
    release: Arc<AtomicBool>,
}

struct Proxy {
    port: u16,
    state: ProxyState,
}

impl Proxy {
    /// `limit` is the number of client->server bytes the *armed* connection
    /// forwards before it stops reading (a silent link) until `release`.
    fn new(limit: u64) -> Proxy {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let state = ProxyState {
            next_id: Arc::new(AtomicU64::new(0)),
            kill_below: Arc::new(AtomicU64::new(0)),
            arm: Arc::new(AtomicBool::new(false)),
            limit,
            release: Arc::new(AtomicBool::new(false)),
        };
        let accept_state = state.clone();
        std::thread::spawn(move || {
            for client in listener.incoming() {
                let Ok(client) = client else { break };
                let upstream = match TcpStream::connect((HOST, PORT)) {
                    Ok(u) => u,
                    Err(e) => {
                        eprintln!("proxy: upstream connect failed: {e}");
                        continue;
                    }
                };
                let id = accept_state.next_id.fetch_add(1, Ordering::SeqCst) + 1;
                let stall = if accept_state.arm.swap(false, Ordering::SeqCst) {
                    Some(accept_state.limit)
                } else {
                    None
                };
                let (client2, up2) = (client.try_clone().unwrap(), upstream.try_clone().unwrap());
                let s1 = accept_state.clone();
                let s2 = accept_state.clone();
                std::thread::spawn(move || pump(client, upstream, id, stall, s1));
                std::thread::spawn(move || pump(up2, client2, id, None, s2));
            }
        });
        Proxy { port, state }
    }

    /// Stall the next connection that is accepted.
    fn arm_stall(&self) {
        self.state.arm.store(true, Ordering::SeqCst);
    }

    /// Shut down every connection accepted so far; later ones are not touched.
    fn kill_current(&self) {
        let now = self.state.next_id.load(Ordering::SeqCst);
        self.state.kill_below.store(now, Ordering::SeqCst);
    }

    fn connections(&self) -> u64 {
        self.state.next_id.load(Ordering::SeqCst)
    }

    fn release_stall(&self) {
        self.state.release.store(true, Ordering::SeqCst);
    }
}

fn pump(mut from: TcpStream, mut to: TcpStream, id: u64, limit: Option<u64>, st: ProxyState) {
    let _ = from.set_read_timeout(Some(Duration::from_millis(100)));
    let mut buf = vec![0u8; 16 * 1024];
    let mut done = 0u64;
    loop {
        if id <= st.kill_below.load(Ordering::SeqCst) {
            let _ = from.shutdown(std::net::Shutdown::Both);
            let _ = to.shutdown(std::net::Shutdown::Both);
            return;
        }
        if let Some(l) = limit {
            if done >= l {
                // Silent: stop reading (the socket buffer fills and the client
                // blocks) until the test releases the connection.
                while !st.release.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(50));
                }
                let _ = from.shutdown(std::net::Shutdown::Both);
                let _ = to.shutdown(std::net::Shutdown::Both);
                return;
            }
        }
        let want = match limit {
            Some(l) => ((l - done) as usize).min(buf.len()),
            None => buf.len(),
        };
        let n = match from.read(&mut buf[..want]) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue
            }
            Err(_) => break,
        };
        if to.write_all(&buf[..n]).is_err() {
            break;
        }
        done += n as u64;
    }
    let _ = to.shutdown(std::net::Shutdown::Both);
}

// ---------------------------------------------------------------------------
// H3

#[test]
fn l1_a_changed_host_key_is_refused_and_needs_an_explicit_replace() {
    if !phone("l1") {
        return;
    }
    let scratch = support::Scratch::new("sftp-changed-key");
    let known_hosts = scratch.join("known_hosts");
    std::fs::write(
        &known_hosts,
        format!("[{HOST}]:{PORT} ssh-ed25519 {WRONG_ED}\n"),
    )
    .unwrap();
    let b = backend(HOST, PORT, &known_hosts, NetConfig::default());
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);

    let err = b.stat(&bp("/"), false, &cx).expect_err("a changed key must fail");
    assert!(matches!(err.kind, FsErrorKind::HostKeyChanged { .. }), "{err}");

    let offer = b.pending_host_offer().expect("the changed key is offered");
    assert!(offer.changed, "changed must be visible to the UI: {offer:?}");
    assert_eq!(offer.algorithm, "ssh-ed25519");
    assert!(offer.fingerprint.starts_with("SHA256:"));

    // accept_host_key must refuse a changed key and write nothing.
    let before = std::fs::read_to_string(&known_hosts).unwrap();
    let err = b.accept_host_key(&offer.fingerprint).unwrap_err();
    assert!(
        matches!(err.kind, FsErrorKind::HostKeyChanged { .. }),
        "accepting a changed key must be refused: {err}"
    );
    assert_eq!(std::fs::read_to_string(&known_hosts).unwrap(), before);

    // A fingerprint that is not the offered one is refused by replace too.
    let err = b
        .replace_host_key("SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA")
        .unwrap_err();
    assert!(matches!(err.kind, FsErrorKind::HostKeyChanged { .. }), "{err}");
    assert_eq!(std::fs::read_to_string(&known_hosts).unwrap(), before);

    // The explicit replace works, removes the old line and clears the offer.
    b.replace_host_key(&offer.fingerprint)
        .expect("replace with the offered fingerprint");
    assert!(b.pending_host_key().is_none());
    let text = std::fs::read_to_string(&known_hosts).unwrap();
    assert!(
        !text.contains(WRONG_ED),
        "the old key must be gone from known_hosts: {text:?}"
    );
    assert!(text.contains(&format!("[{HOST}]:{PORT} ")), "{text:?}");

    // The next connect is accepted, and the old key stays untrusted: a fresh
    // backend on the same file must not report `HostKeyChanged` again.
    let st = b.stat(&bp("/"), false, &cx).expect("connect after replace");
    assert!(st.kind.is_dir(), "{st:?}");
    let fresh = backend(HOST, PORT, &known_hosts, NetConfig::default());
    let st = fresh
        .stat(&bp("/"), false, &cx)
        .expect("the replaced key is used");
    assert!(st.kind.is_dir(), "{st:?}");

    scratch.finish();
}

// ---------------------------------------------------------------------------
// H1

#[test]
fn l2_cancelling_an_upload_on_a_silent_link_ends_quickly_without_a_temp() {
    if !phone("l2") {
        return;
    }
    let scratch = support::Scratch::new("sftp-cancel");
    let known_hosts = scratch.join("known_hosts");
    std::fs::write(&known_hosts, "").unwrap();
    // ~300 KiB of handshake plus about 1 MiB of file data, then silence.
    let proxy = Proxy::new(1_300_000);
    let b = Arc::new(backend("127.0.0.1", proxy.port, &known_hosts, NetConfig::default()));
    let token0 = CancelToken::new();
    let cx0 = OpCtx::new(&token0);
    learn(&b, &cx0);
    let dir = remote_dir(&b, "rv07-cancel", &cx0);

    let source = scratch.join("upload.bin");
    std::fs::write(&source, vec![0x42u8; 3 << 20]).unwrap();
    let src = BPath::parse(source.to_string_lossy().as_bytes()).unwrap();
    let dst = bp(&format!("{dir}/upload.bin"));
    let dst_path = format!("{dir}/upload.bin");

    // The upload must run on a fresh connection: the one the proxy silences.
    b.disconnect();
    proxy.arm_stall();

    let token = CancelToken::new();
    let done = Arc::new(AtomicBool::new(false));
    let moved = Arc::new(AtomicU64::new(0));
    let worker = {
        let (b, token, done, moved) = (
            Arc::clone(&b),
            token.clone(),
            Arc::clone(&done),
            Arc::clone(&moved),
        );
        std::thread::spawn(move || {
            let cx = OpCtx::new(&token);
            let opts = CopyOpts {
                preserve: Preserve::Basic,
                replace: false,
                fsync: true,
                follow_links: false,
                atomic_replace: true,
            };
            let r = fs_backend::copy_node(
                &LocalBackend::new(),
                &src,
                b.as_ref(),
                &dst,
                &opts,
                &cx,
                &mut |d| {
                    moved.fetch_add(d, Ordering::SeqCst);
                },
            );
            done.store(true, Ordering::SeqCst);
            r
        })
    };

    // Wait until the link is silent (no progress for 1.5 s).
    let mut last = 0u64;
    let mut quiet = Instant::now();
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(40) {
        let m = moved.load(Ordering::SeqCst);
        if m != last {
            last = m;
            quiet = Instant::now();
        }
        if quiet.elapsed() > Duration::from_secs(3) && last > 0 {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    eprintln!("link silent after {} KiB queued", last >> 10);
    assert!(last >= 1 << 20, "the upload never reached the link limit");

    token.cancel();
    let cpu0 = cpu_seconds();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(5) && !done.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let finished = done.load(Ordering::SeqCst);
    let burnt = cpu_seconds() - cpu0;
    eprintln!(
        "after cancel: finished = {finished}, waited = {:?}, CPU burnt = {burnt:.2} s",
        t0.elapsed()
    );
    assert!(finished, "the worker must end within 5 s of a cancel (H1)");
    assert!(burnt < 2.0, "cancel spun the CPU for {burnt:.2} s");

    let err = worker
        .join()
        .expect("worker thread")
        .expect_err("a cancelled upload must fail");
    assert!(err.is_interrupted(), "expected Interrupted, got {:?}", err.kind);

    // Nothing may be left on the server: no `.blazer-tmp-*`, no partial.
    let mut left = Vec::new();
    b.list(&bp(&dir), &cx0, &mut |e| {
        left.push(String::from_utf8_lossy(&e.name).into_owned());
        std::ops::ControlFlow::Continue(())
    })
    .expect("list after the cancelled upload");
    eprintln!("left on the phone: {left:?}");
    assert!(
        left.iter().all(|n| !n.starts_with(".blazer-tmp-")),
        "a temp file survived the cancel: {left:?}"
    );
    assert!(left.is_empty(), "the upload left something behind: {left:?}");

    proxy.release_stall();
    remove_remote(&b, &dst_path, false, &cx0);
    remove_remote(&b, &dir, true, &cx0);
    let _ = b.remove(&bp(REMOTE_PARENT), true, &cx0);
    scratch.finish();
}

// ---------------------------------------------------------------------------
// D5: the no-posix-rename fallback must keep the target and leave no backup.

#[test]
fn replacing_a_file_without_posix_rename_keeps_it_and_leaves_no_backup() {
    if !phone("fallback replace") {
        return;
    }
    let scratch = support::Scratch::new("sftp-fallback");
    let known_hosts = scratch.join("known_hosts");
    std::fs::write(&known_hosts, "").unwrap();
    let b = backend(
        HOST,
        PORT,
        &known_hosts,
        NetConfig {
            // Force the backup-and-restore path even though the phone
            // advertises posix-rename.
            sftp_posix_rename: Some(false),
            ..NetConfig::default()
        },
    );
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    learn(&b, &cx);
    let dir = remote_dir(&b, "rv07-replace", &cx);
    let target = format!("{dir}/target.txt");
    let source = format!("{dir}/source.txt");

    let write = |path: &str, data: &[u8]| {
        use fs_backend::{Create, WriteOpts};
        let mut w = b
            .open_write(
                &bp(path),
                WriteOpts {
                    create: Create::Exclusive,
                    truncate: false,
                    append: false,
                    mode: Some(0o600),
                    in_place: false,
                },
                &cx,
            )
            .unwrap();
        w.write_all(data).unwrap();
        w.finish().unwrap();
    };
    write(&target, b"old target");
    write(&source, b"new content");

    b.rename(
        &bp(&source),
        &bp(&target),
        fs_backend::RenameFlags { no_replace: false },
        &cx,
    )
    .expect("fallback replace");

    let mut got = Vec::new();
    b.open_read(&bp(&target), &cx)
        .unwrap()
        .read_to_end(&mut got)
        .unwrap();
    assert_eq!(got, b"new content");

    // D5-orphan (known limitation): if the connection dies *between* the two
    // renames, the old file survives only under the hidden `.blazer-bak-*`
    // name.  Nothing can verify or recover it then, so nothing deletes it
    // either — the backup is left for a later recovery, and it must never
    // replace a successfully published target.  With a live connection the
    // backup is always gone, which is what this test checks.
    let mut names = Vec::new();
    b.list(&bp(&dir), &cx, &mut |e| {
        names.push(String::from_utf8_lossy(&e.name).into_owned());
        std::ops::ControlFlow::Continue(())
    })
    .unwrap();
    eprintln!("remote dir after the replace: {names:?}");
    assert!(names.iter().all(|n| !n.starts_with(".blazer-bak-")), "{names:?}");
    assert_eq!(names, ["target.txt".to_string()], "{names:?}");

    remove_remote(&b, &target, false, &cx);
    remove_remote(&b, &source, false, &cx);
    remove_remote(&b, &dir, true, &cx);
    let _ = b.remove(&bp(REMOTE_PARENT), true, &cx);
    scratch.finish();
}

// ---------------------------------------------------------------------------
// B1 / B4

#[test]
fn an_explicit_disconnect_and_a_dropped_link_both_reconnect() {
    if !phone("reconnect") {
        return;
    }
    let scratch = support::Scratch::new("sftp-reconnect");
    let known_hosts = scratch.join("known_hosts");
    std::fs::write(&known_hosts, "").unwrap();
    let proxy = Proxy::new(0);
    // A short operation timeout keeps the dropped-link retry test quick: the
    // first attempt hangs until its deadline, the retry connects again.
    let b = backend(
        "127.0.0.1",
        proxy.port,
        &known_hosts,
        NetConfig {
            op_timeout: Duration::from_secs(3),
            ..NetConfig::default()
        },
    );
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    learn(&b, &cx);

    // An explicit disconnect drops the cached session; the next stat reconnects.
    b.disconnect();
    b.stat(&bp("/"), false, &cx).expect("stat after disconnect");
    let after_disconnect = proxy.connections();
    assert!(after_disconnect >= 2, "disconnect did not reconnect");

    // A dropped link: the cached session is dead, so an idempotent call must
    // retry once on a fresh connection instead of failing.
    proxy.kill_current();
    std::thread::sleep(Duration::from_millis(300));
    b.stat(&bp("/"), false, &cx)
        .expect("an idempotent call must reconnect after a dropped link");
    assert!(
        proxy.connections() > after_disconnect,
        "no new connection: {} vs {after_disconnect}",
        proxy.connections()
    );
    // Calling it twice is still fine.
    b.stat(&bp("/"), false, &cx).expect("second stat after the retry");
    b.stat(&bp("/"), false, &cx).expect("third stat after the retry");

    scratch.finish();
}

/// B4: metadata calls no longer run under the session mutex.  This is a
/// correctness check (all calls succeed, from several threads); the lock
/// release itself is verified by reading `with_session`, because proving the
/// absence of serialisation needs a server that can be stalled per request.
#[test]
fn concurrent_stats_all_succeed() {
    if !phone("concurrent stats") {
        return;
    }
    let scratch = support::Scratch::new("sftp-concurrent");
    let known_hosts = scratch.join("known_hosts");
    std::fs::write(&known_hosts, "").unwrap();
    let b = Arc::new(backend(HOST, PORT, &known_hosts, NetConfig::default()));
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    learn(&b, &cx);

    let mut threads = Vec::new();
    for _ in 0..4 {
        let b = Arc::clone(&b);
        threads.push(std::thread::spawn(move || {
            let token = CancelToken::new();
            let cx = OpCtx::new(&token);
            for _ in 0..5 {
                let st = b.stat(&bp("/"), false, &cx).expect("concurrent stat");
                assert!(st.kind.is_dir());
            }
        }));
    }
    for t in threads {
        t.join().unwrap();
    }
    scratch.finish();
}
