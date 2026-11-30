//! SFTP integration tests against 127.0.0.1:22.
//!
//! Host-key checking is tested live without credentials (an unknown key must
//! produce the typed error and can then be accepted explicitly).  Authenticated
//! copies need a key that sshd accepts; when there is none the test prints
//! `SKIPPED:` to stdout and stderr instead of passing silently.
//!
//! With `BLAZER_NET_TESTS=1` every missing prerequisite fails the test.  The
//! authenticated copy test additionally needs `BLAZER_LOCAL_SFTP=1`: this
//! machine's sshd rejects the test key, so it prints `SKIPPED:` otherwise and
//! never pretends to have run.  Each test owns a scratch directory below
//! `/home/comrade/tmp_blazer_nettest` and removes it again; the user's `~/.ssh`
//! is never written.

mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_backend::{Backend, CancelToken, CopyOpts, OpCtx};
use fs_net::{Credentials, NetConfig, Secret, SftpBackend, StaticCredentials};
use fs_types::{BPath, FsErrorKind, RootSpec};

const HOST: &str = "127.0.0.1";
const PORT: u16 = 22;

fn root() -> RootSpec {
    RootSpec::Sftp { host: HOST.into(), port: PORT, user: "comrade".into() }
}

fn key_path() -> Option<PathBuf> {
    let p = PathBuf::from("/home/comrade/.ssh/id_ed25519");
    p.exists().then_some(p)
}

/// Credentials for a test backend: a real key when there is one, otherwise an
/// obviously bogus password (enough to get past credential lookup and reach the
/// host-key check).
fn credentials(known_hosts: PathBuf) -> StaticCredentials {
    let mut creds = StaticCredentials::new();
    let secret = match key_path() {
        Some(path) => Secret::KeyFile { path, passphrase: None },
        None => Secret::Password("sftp-test-no-key".into()),
    };
    creds.add(root(), Credentials { username: "comrade".into(), secret });
    creds.set_known_hosts(known_hosts);
    creds
}

fn backend(known_hosts: &Path) -> SftpBackend {
    SftpBackend::new(
        root(),
        Arc::new(credentials(known_hosts.to_path_buf())),
        NetConfig::default(),
    )
    .expect("SftpBackend::new")
}

fn sshd_reachable() -> bool {
    if fs_net::probe_tcp(HOST, PORT, NetConfig::default().probe_timeout) {
        return true;
    }
    support::skip("sshd is not listening on 127.0.0.1:22");
    false
}

#[test]
fn host_key_is_checked_then_can_be_accepted() {
    if !support::enabled("SFTP") {
        return;
    }
    if !sshd_reachable() {
        return;
    }
    let scratch = support::Scratch::new("sftp-hostkey");
    let known_hosts = scratch.join("known_hosts");
    std::fs::write(&known_hosts, "").unwrap();
    let backend = backend(&known_hosts);
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);

    let err = backend
        .stat(&BPath::root(), true, &cx)
        .expect_err("an unknown host key must be refused");
    let fingerprint = match err.kind {
        FsErrorKind::HostKeyUnknown { fingerprint } => fingerprint,
        other => panic!("expected HostKeyUnknown, got {other:?}"),
    };
    assert!(fingerprint.starts_with("SHA256:"), "{fingerprint}");
    let pending = backend.pending_host_offer().expect("pending host key");
    assert_eq!(pending.fingerprint, fingerprint);
    assert!(!pending.algorithm.is_empty());
    assert!(!pending.changed);

    backend.accept_host_key(&fingerprint).expect("accept host key");
    assert!(backend.pending_host_key().is_none());
    let text = std::fs::read_to_string(&known_hosts).unwrap();
    assert!(text.contains(&format!("{HOST} ")), "known_hosts line missing: {text:?}");

    // The next connection must get past host-key checking; the only acceptable
    // remaining failure is authentication.
    match backend.stat(&BPath::root(), true, &cx) {
        Ok(_) => {}
        Err(e) => assert!(
            !matches!(
                e.kind,
                FsErrorKind::HostKeyUnknown { .. } | FsErrorKind::HostKeyChanged { .. }
            ),
            "the accepted key was not used: {:?}",
            e.kind
        ),
    }
    scratch.finish();
}

/// This machine's local sshd rejects the test key (`AuthFailed`), so the
/// authenticated copy test can only pass when an operator explicitly enables
/// it.  Without the flag it prints SKIPPED and returns; it never panics just
/// because `BLAZER_NET_TESTS=1` is set for the *phone* tests.
fn local_authenticated_enabled() -> bool {
    if std::env::var("BLAZER_LOCAL_SFTP").as_deref() == Ok("1") {
        return true;
    }
    println!("SKIPPED: authenticated local SFTP test needs BLAZER_LOCAL_SFTP=1");
    eprintln!("SKIPPED: authenticated local SFTP test needs BLAZER_LOCAL_SFTP=1");
    false
}

#[test]
fn copy_and_cancel_through_the_backend() {
    if !support::enabled("SFTP") {
        return;
    }
    if !local_authenticated_enabled() {
        return;
    }
    if !sshd_reachable() {
        return;
    }
    let Some(key) = key_path() else {
        support::skip("no /home/comrade/.ssh/id_ed25519 to authenticate with");
        return;
    };
    let _ = key;
    let scratch = support::Scratch::new("sftp-copy");
    let known_hosts = scratch.join("known_hosts");
    std::fs::write(&known_hosts, "").unwrap();
    let backend = Arc::new(backend(&known_hosts));
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);

    // Learn the live host key first (this is exactly the UI flow).
    match backend.stat(&BPath::root(), true, &cx) {
        Ok(_) => {}
        Err(e) => match e.kind {
            FsErrorKind::HostKeyUnknown { fingerprint } => {
                backend.accept_host_key(&fingerprint).expect("accept host key");
            }
            other => {
                support::skip(&format!("cannot reach the SFTP host key: {other:?}"));
                return;
            }
        },
    }
    if let Err(e) = backend.stat(&BPath::root(), true, &cx) {
        support::skip(&format!("no usable SFTP credentials ({:?})", e.kind));
        return;
    }

    let local = fs_local::LocalBackend::new();
    let remote_dir = BPath::parse(scratch.str("remote").as_bytes()).unwrap();
    backend.mkdir(&remote_dir, None, &cx).expect("remote mkdir");

    let src = BPath::parse(scratch.str("x.txt").as_bytes()).unwrap();
    std::fs::write(scratch.join("x.txt"), b"sftp payload").unwrap();
    let dst = remote_dir.join(b"x.txt").unwrap();
    fs_backend::transfer::copy_node(
        &local,
        &src,
        backend.as_ref(),
        &dst,
        &CopyOpts { replace: true, ..Default::default() },
        &cx,
        &mut |_| {},
    )
    .expect("copy to sftp");
    let mut r = backend.open_read(&dst, &cx).expect("open remote file");
    use std::io::Read;
    let mut got = Vec::new();
    r.read_to_end(&mut got).unwrap();
    drop(r);
    assert_eq!(got, b"sftp payload");

    // A cancelled copy must stop early and leave no partial target.
    let big = scratch.join("big.bin");
    {
        use std::io::Write;
        let mut f = std::fs::File::create(&big).unwrap();
        let block: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
        for _ in 0..256 {
            f.write_all(&block).unwrap();
        }
        f.sync_all().unwrap();
    }
    let cancel = CancelToken::new();
    let cancel_cx = OpCtx::new(&cancel);
    let mut sent = 0u64;
    let big_src = BPath::parse(big.to_string_lossy().as_bytes()).unwrap();
    let big_dst = remote_dir.join(b"big.bin").unwrap();
    let res = fs_backend::transfer::copy_node(
        &local,
        &big_src,
        backend.as_ref(),
        &big_dst,
        &CopyOpts { replace: true, ..Default::default() },
        &cancel_cx,
        &mut |n| {
            sent += n;
            if sent >= 8 * 1024 * 1024 {
                cancel.cancel();
            }
        },
    );
    let err = res.expect_err("a cancelled SFTP copy must fail");
    assert!(err.is_interrupted(), "expected Interrupted, got {:?}", err.kind);

    let mut names = Vec::new();
    backend
        .list(&remote_dir, &cx, &mut |e| {
            names.push(String::from_utf8_lossy(&e.name).into_owned());
            std::ops::ControlFlow::Continue(())
        })
        .unwrap();
    assert_eq!(names, vec!["x.txt".to_string()], "partial target left behind");

    backend.remove(&dst, false, &cx).expect("remove remote file");
    backend.remove(&remote_dir, true, &cx).expect("remove remote dir");
    scratch.finish();
}
