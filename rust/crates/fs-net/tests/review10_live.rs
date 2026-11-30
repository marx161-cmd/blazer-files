//! Review-10 live regressions: SFTP extraction with nested folders (NEW-4) and
//! a revoked host key that neither accept nor replace may lift (NEW-5).
//!
//! `BLAZER_NET_TESTS=1` only.  Phone scratch is the literal
//! /data/data/com.termux/files/home/tmp_blazer_nettest and is removed.

mod support;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_archive::{ArchiveBackend, ExtractConflict};
use fs_backend::{Backend, CancelToken, OpCtx};
use fs_local::LocalBackend;
use fs_net::{Credentials, NetConfig, Secret, SftpBackend, StaticCredentials};
use fs_types::{BPath, FsErrorKind, Location, RootSpec};

const HOST: &str = "100.69.13.12";
const PORT: u16 = 8022;
const USER: &str = "system";
const REMOTE_PARENT: &str = "/data/data/com.termux/files/home/tmp_blazer_nettest";

fn root() -> RootSpec {
    RootSpec::Sftp {
        host: HOST.into(),
        port: PORT,
        user: USER.into(),
    }
}

fn identity() -> Option<PathBuf> {
    let out = std::process::Command::new("ssh")
        .args(["-G", &format!("{USER}@{HOST}")])
        .output()
        .ok()?;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(rest) = line.strip_prefix("identityfile ") {
            let p = rest.trim();
            let p = match p.strip_prefix("~/") {
                Some(r) => PathBuf::from(std::env::var("HOME").ok()?).join(r),
                None => PathBuf::from(p),
            };
            if p.exists() {
                return Some(p);
            }
        }
    }
    None
}

fn backend(known_hosts: &Path) -> Option<SftpBackend> {
    let key = identity()?;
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
    SftpBackend::new(root(), Arc::new(creds), NetConfig::default()).ok()
}

fn bp(p: &str) -> BPath {
    BPath::parse(p.as_bytes()).unwrap()
}

fn learn(b: &SftpBackend) {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    match b.stat(&bp("/"), false, &cx) {
        Ok(_) => {}
        Err(e) => {
            assert!(matches!(e.kind, FsErrorKind::HostKeyUnknown { .. }), "{e}");
            let o = b.pending_host_offer().unwrap();
            b.accept_host_key(&o.fingerprint).unwrap();
            b.stat(&bp("/"), false, &cx).unwrap();
        }
    }
}

fn phone_ed25519() -> String {
    let out = std::process::Command::new("ssh-keyscan")
        .args(["-p", &PORT.to_string(), "-t", "ed25519", HOST])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    text.lines()
        .find(|l| !l.starts_with('#') && l.contains("ssh-ed25519"))
        .expect("ssh-keyscan")
        .split_whitespace()
        .nth(2)
        .unwrap()
        .to_string()
}

fn ls(b: &dyn Backend, dir: &str) -> Vec<String> {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut v = Vec::new();
    let _ = b.list(&bp(dir), &cx, &mut |e| {
        v.push(String::from_utf8_lossy(&e.name).into_owned());
        std::ops::ControlFlow::Continue(())
    });
    v.sort();
    v
}

fn remove_tree_literal(b: &dyn Backend, dir: &str) {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    for n in ls(b, dir) {
        let p = format!("{dir}/{n}");
        if b.remove(&bp(&p), false, &cx).is_err() {
            remove_tree_literal(b, &p);
        }
    }
    let _ = b.remove(&bp(dir), true, &cx);
}

fn zip_with(path: &Path, entries: &[(&str, &[u8])]) {
    let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let o = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        w.start_file(*name, o).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap();
}

/// NEW-4: several files in the same folder, and a pre-existing folder, over
/// real SFTP.
#[test]
fn fixed_sftp_extract_nested_folders_and_several_files() {
    if !support::enabled("SFTP extract") {
        return;
    }
    if !fs_net::probe_tcp(HOST, PORT, NetConfig::default().probe_timeout) {
        support::skip("the phone is not reachable");
        return;
    }
    let Some(_key) = identity() else {
        support::skip("no identity file from ssh -G");
        return;
    };
    let scratch = support::Scratch::new("sftp-nested");
    let kh = scratch.join("known_hosts");
    std::fs::write(&kh, "").unwrap();
    let b = backend(&kh).expect("SftpBackend");
    learn(&b);

    let arch = scratch.join("photos.zip");
    zip_with(
        &arch,
        &[
            ("trip/a.jpg", b"aaaa"),
            ("trip/b.jpg", b"bbbb"),
            ("trip/c.jpg", b"cccc"),
            ("trip/2024/d.jpg", b"dddd"),
        ],
    );
    let dir = format!("{REMOTE_PARENT}/rv10n4-{}", std::process::id());
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let _ = b.mkdir(&bp(REMOTE_PARENT), None, &cx);
    let _ = b.remove(&bp(&dir), true, &cx);
    b.mkdir(&bp(&dir), None, &cx).unwrap();
    // A pre-existing folder: the first file's parent already exists.
    b.mkdir(&bp(&format!("{dir}/trip")), None, &cx).unwrap();
    std::fs::write(scratch.join("pre"), b"").unwrap();

    let local: Arc<dyn Backend> = Arc::new(LocalBackend::new());
    let ab = ArchiveBackend::new(
        Location::local_bytes(arch.to_string_lossy().as_bytes()).unwrap(),
        local,
    );
    let mut asked = 0usize;
    let mut ask = |_e: &fs_archive::ArchiveEntry| {
        asked += 1;
        Ok(ExtractConflict::Skip)
    };
    let mut control = || Ok(());
    let mut progress = |_n: u64| {};
    let mut ctx = fs_archive::ExtractCtx {
        ask: &mut ask,
        control: &mut control,
        progress: &mut progress,
    };
    let r = ab.extract(&b, &bp(&dir), &cx, &mut ctx);
    let trip = ls(&b, &format!("{dir}/trip"));
    let deep = ls(&b, &format!("{dir}/trip/2024"));
    eprintln!("SFTP nested extract: {r:?}, asked {asked}, trip = {trip:?}, 2024 = {deep:?}");
    remove_tree_literal(&b, &dir);
    let _ = b.remove(&bp(REMOTE_PARENT), true, &cx);
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(trip, vec!["2024", "a.jpg", "b.jpg", "c.jpg"]);
    assert_eq!(deep, vec!["d.jpg"]);
    scratch.finish();
}

/// NEW-5: a revoked key cannot be accepted or replaced, and the @revoked line
/// stays.
#[test]
fn fixed_revoked_host_key_cannot_be_lifted() {
    if !support::enabled("SFTP host key") {
        return;
    }
    if !fs_net::probe_tcp(HOST, PORT, NetConfig::default().probe_timeout) {
        support::skip("the phone is not reachable");
        return;
    }
    let scratch = support::Scratch::new("revoked");
    let kh = scratch.join("known_hosts");
    std::fs::write(
        &kh,
        format!("@revoked [{HOST}]:{PORT} ssh-ed25519 {}\n", phone_ed25519()),
    )
    .unwrap();
    let b = backend(&kh).expect("SftpBackend");
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let e = b.stat(&bp("/"), false, &cx).unwrap_err();
    assert!(matches!(e.kind, FsErrorKind::HostKeyChanged { .. }), "{e}");
    let offer = b.pending_host_offer().expect("offer");
    assert!(offer.revoked, "the offer must say revoked: {offer:?}");
    assert_eq!(offer.state(), fs_net::HostKeyOfferState::Revoked);
    assert!(b.accept_host_key(&offer.fingerprint).is_err());
    assert!(b.replace_host_key(&offer.fingerprint).is_err());
    let text = std::fs::read_to_string(&kh).unwrap();
    assert!(text.contains("@revoked"), "replace removed the revocation: {text:?}");
    let again = b.stat(&bp("/"), false, &cx);
    assert!(again.is_err(), "a revoked key became trusted");
    // No atomic-write temp remains.
    let leftovers: Vec<String> = std::fs::read_dir(scratch.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.contains(".tmp-"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    scratch.finish();
}
