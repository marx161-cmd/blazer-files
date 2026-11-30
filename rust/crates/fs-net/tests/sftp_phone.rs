//! Real SFTP test against the Pixel (Termux sshd).
//!
//! Host `100.69.13.12:8022`, user `system`.  The identity comes from
//! `ssh -G` (i.e. `~/.ssh/config`'s effective `IdentityFile`).  The host key is
//! learned through the production accept path into a private known-hosts file
//! under the scratch directory.  Everything is written below the login
//! directory's literal `tmp_blazer_nettest` and removed again; the target is
//! the phone, so the test is bounded to 8 MiB per file and well under 48 MiB
//! total.
//!
//! With `BLAZER_NET_TESTS=1` the test runs; an unreachable host or a missing
//! credential **fails** the suite (`support::skip` panics when live tests are
//! required).  Without the flag it prints `SKIPPED:` and returns.

mod support;

use std::io::Write;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use fs_backend::{Backend, CancelToken, Create, OpCtx, RenameFlags, WriteOpts};
use fs_net::{Credentials, NetConfig, Secret, SftpBackend, StaticCredentials};
use fs_types::{BPath, FsErrorKind, RootSpec};

const HOST: &str = "100.69.13.12";
const PORT: u16 = 8022;
const USER: &str = "system";
/// The Termux login directory.  The SFTP server's path namespace is the real
/// filesystem, so a bare `/tmp_blazer_nettest` would mean Android's `/tmp`,
/// not the login directory.
const REMOTE_DIR: &str = "/data/data/com.termux/files/home/tmp_blazer_nettest";

fn root() -> RootSpec {
    RootSpec::Sftp {
        host: HOST.into(),
        port: PORT,
        user: USER.into(),
    }
}

fn expand(p: &str) -> PathBuf {
    if let Some(rest) = p.strip_prefix("~/") {
        if let Ok(home) = std::env::var("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(p)
}

/// Effective identity files from `ssh -G`, in order, that actually exist.
fn identities() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(res) = std::process::Command::new("ssh")
        .args(["-G", &format!("{USER}@{HOST}")])
        .output()
    {
        for line in String::from_utf8_lossy(&res.stdout).lines() {
            if let Some(rest) = line.strip_prefix("identityfile ") {
                let p = expand(rest.trim());
                if p.exists() && p.extension().map(|e| e != "pub").unwrap_or(true) {
                    out.push(p);
                }
            }
        }
    }
    out
}

fn backend(known_hosts: &std::path::Path, key: PathBuf) -> SftpBackend {
    let mut creds = StaticCredentials::new();
    creds.add(
        root(),
        Credentials {
            username: USER.into(),
            secret: Secret::KeyFile {
                path: key,
                passphrase: None,
            },
        },
    );
    creds.set_known_hosts(known_hosts.to_path_buf());
    SftpBackend::new(root(), Arc::new(creds), NetConfig::default()).expect("SftpBackend::new")
}

fn bp(p: &str) -> BPath {
    BPath::parse(p.as_bytes()).unwrap()
}

/// `read_at` may return a short read; fill the buffer or fail at EOF.
fn read_full(h: &mut dyn fs_backend::ReadHandle, mut off: u64, buf: &mut [u8]) {
    let mut done = 0usize;
    while done < buf.len() {
        let n = h.read_at(off, &mut buf[done..]).expect("read_at");
        if n == 0 {
            break;
        }
        off += n as u64;
        done += n;
    }
    assert_eq!(done, buf.len(), "short read at offset");
}

#[test]
fn phone_upload_download_replace_and_host_key_accept() {
    if !support::enabled("SFTP phone") {
        return;
    }
    if !fs_net::probe_tcp(HOST, PORT, NetConfig::default().probe_timeout) {
        support::skip(&format!("the phone is not reachable at {HOST}:{PORT}"));
        return;
    }
    let keys = identities();
    let Some(key) = keys.first().cloned() else {
        support::skip("no usable identity file from ssh -G (~/.ssh/config)");
        return;
    };
    let scratch = support::Scratch::new("sftp-phone");
    let known_hosts = scratch.join("known_hosts");
    std::fs::write(&known_hosts, "").unwrap();
    let backend = backend(&known_hosts, key);
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);

    // W8: the first connection must be refused with a fingerprint, then the
    // key is accepted into our private known_hosts and the next call works.
    let err = backend
        .stat(&BPath::root(), true, &cx)
        .expect_err("unknown host key must be refused");
    let fingerprint = match err.kind {
        FsErrorKind::HostKeyUnknown { fingerprint } => fingerprint,
        other => panic!("expected HostKeyUnknown, got {other:?}"),
    };
    assert!(fingerprint.starts_with("SHA256:"), "{fingerprint}");
    let pending = backend.pending_host_offer().expect("pending host key");
    assert_eq!(pending.fingerprint, fingerprint);
    assert!(!pending.changed, "a fresh known_hosts must be Unknown, not Changed");
    backend.accept_host_key(&fingerprint).expect("accept host key");
    let st = backend
        .stat(&BPath::root(), true, &cx)
        .expect("authenticated stat after accepting the host key");
    assert!(st.kind.is_dir(), "{st:?}");

    // Prepare the literal scratch directory in the login directory.  Anything
    // left by an earlier aborted run of this test is removed first; only this
    // exact literal name is ever touched.
    let dir = bp(REMOTE_DIR);
    let _ = backend.remove_tree(
        &dir,
        &cx,
        &mut |_, _| fs_backend::TreeErrorAction::Skip,
        &mut |_| {},
    );
    backend.mkdir(&dir, None, &cx).expect("mkdir scratch dir");

    // Upload 8 MiB (pattern data, not zeros) in one stream.
    let payload: Vec<u8> = (0..8 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let name = format!("{REMOTE_DIR}/upload-{}.bin", std::process::id());
    let remote = bp(&name);
    let t0 = Instant::now();
    {
        let mut w = backend
            .open_write(
                &remote,
                WriteOpts {
                    create: Create::Exclusive,
                    truncate: false,
                    append: false,
                    mode: Some(0o600),
                    in_place: false,
                },
                &cx,
            )
            .expect("open_write");
        w.write_all(&payload).expect("write payload");
        w.finish().expect("finish upload");
    }
    let up = t0.elapsed();
    let up_mib = payload.len() as f64 / (1024.0 * 1024.0) / up.as_secs_f64();
    eprintln!("SFTP phone upload: {up_mib:.1} MiB/s ({} bytes)", payload.len());

    let st = backend.stat(&remote, false, &cx).unwrap();
    assert_eq!(st.size, payload.len() as u64);

    // Read the first and last MiB back (bounded, no whole-file download).
    let mut first = vec![0u8; 1024 * 1024];
    let mut h = backend.open_read(&remote, &cx).unwrap();
    read_full(h.as_mut(), 0, &mut first);
    assert_eq!(first, payload[..first.len()]);
    let mut last = vec![0u8; 1024 * 1024];
    let off = payload.len() as u64 - last.len() as u64;
    read_full(h.as_mut(), off, &mut last);
    assert_eq!(last, payload[off as usize..]);

    // Full 8 MiB download for a real throughput number.
    let t0 = Instant::now();
    let mut all = Vec::with_capacity(payload.len());
    {
        use std::io::Read;
        let mut h = backend.open_read(&remote, &cx).unwrap();
        h.read_to_end(&mut all).unwrap();
    }
    let down = t0.elapsed();
    assert_eq!(all, payload);
    let down_mib = all.len() as f64 / (1024.0 * 1024.0) / down.as_secs_f64().max(1e-6);
    eprintln!("SFTP phone download: {down_mib:.1} MiB/s ({} bytes)", all.len());

    // D5: replacing an existing target through rename keeps the old name and
    // the new content, with no "target missing" window we can observe.
    let src_name = format!("{REMOTE_DIR}/replace-src-{}.bin", std::process::id());
    let src = bp(&src_name);
    {
        let mut w = backend
            .open_write(
                &src,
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
        w.write_all(b"second version").unwrap();
        w.finish().unwrap();
    }
    backend
        .rename(&src, &remote, RenameFlags { no_replace: false }, &cx)
        .expect("replace rename");
    drop(h);
    let mut check = vec![0u8; 32];
    let mut h = backend.open_read(&remote, &cx).unwrap();
    let n = h.read_at(0, &mut check).unwrap();
    check.truncate(n);
    assert_eq!(check, b"second version");

    // Download the (small) replaced file and time it.
    let t0 = Instant::now();
    let mut got = Vec::new();
    {
        use std::io::Read;
        let mut h = backend.open_read(&remote, &cx).unwrap();
        h.read_to_end(&mut got).unwrap();
    }
    let down = t0.elapsed();
    assert_eq!(got, b"second version");
    let down_mib = got.len() as f64 / (1024.0 * 1024.0) / down.as_secs_f64().max(1e-6);
    eprintln!("SFTP phone download: {down_mib:.1} MiB/s ({} bytes)", got.len());

    // Remove exactly our file and the literal scratch directory (rmdir only
    // succeeds when it is empty, which also proves nothing was left).
    let _ = backend.remove(&remote, false, &cx);
    let _ = backend.remove(&src, false, &cx);
    match backend.remove(&dir, true, &cx) {
        Ok(()) => {}
        Err(e) if e.is_not_found() => {}
        Err(e) => eprintln!("note: {REMOTE_DIR} not removed (not empty?): {e}"),
    }
    scratch.finish();
}
