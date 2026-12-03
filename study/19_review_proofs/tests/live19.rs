//! Review 19 live proofs.  BLAZER_NET_TESTS=1 only; everything stays on comrade.
//!
//! SFTP: a throwaway user sshd on 127.0.0.1:$RV19_SFTP_PORT (stock OpenSSH
//! sshd + /usr/libexec/openssh/sftp-server, key $RV19_SFTP_KEY).  Remote files
//! live under /home/comrade/tmp_blazer_rv19-sftp-<pid> and are removed.
//! SMB: this machine's Samba share `comrade` (= /home/comrade) as user
//! $SMB_USER / $SMB_PASSWORD (from the environment, never printed); files under
//! /home/comrade/tmp_blazer_rv19-smb-<pid>, removed.
//!
//! Naming: `fixed_*` asserts fixed behaviour, `bug_*` asserts the defect,
//! `measure_*` prints.

mod common;

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use common::*;
use fs_archive::{ArchiveBackend, ArchiveFormat, ExtractConflict};
use fs_backend::{Backend, CancelToken, OpCtx};
use fs_jobs::{JobEngine, JobSpec};
use fs_local::LocalBackend;
use fs_net::{Credentials, NetConfig, Secret, SftpBackend, SmbBackend, StaticCredentials};
use fs_types::wire::*;
use fs_types::{BPath, FsErrorKind, Location, RootSpec};

const HOME: &str = "/home/comrade";

fn enabled() -> bool {
    std::env::var("BLAZER_NET_TESTS").as_deref() == Ok("1")
}

fn bpath(p: &str) -> BPath {
    BPath::parse(p.as_bytes()).unwrap()
}

fn sftp_root() -> RootSpec {
    let port: u16 = std::env::var("RV19_SFTP_PORT").expect("RV19_SFTP_PORT").parse().unwrap();
    let user = std::env::var("RV19_SFTP_USER").unwrap_or_else(|_| std::env::var("USER").unwrap());
    RootSpec::Sftp { host: "127.0.0.1".into(), port, user }
}

fn sftp(known_hosts: &Path) -> SftpBackend {
    let root = sftp_root();
    let RootSpec::Sftp { user, .. } = &root else { unreachable!() };
    let mut creds = StaticCredentials::new();
    creds.add(
        root.clone(),
        Credentials {
            username: user.clone(),
            secret: Secret::KeyFile { path: PathBuf::from(std::env::var("RV19_SFTP_KEY").unwrap()), passphrase: None },
        },
    );
    creds.set_known_hosts(known_hosts.to_path_buf());
    SftpBackend::new(root, Arc::new(creds), NetConfig::default()).unwrap()
}

/// Learn the host key (TOFU) the way the UI will: stat, read the offer, accept.
fn learn(b: &SftpBackend) {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    if let Err(e) = b.stat(&bpath("/"), false, &cx) {
        assert!(matches!(e.kind, FsErrorKind::HostKeyUnknown { .. }), "{e}");
        let o = b.pending_host_offer().unwrap();
        assert!(!o.changed && !o.revoked);
        b.accept_host_key(&o.fingerprint).unwrap();
        b.stat(&bpath("/"), false, &cx).unwrap();
    }
}

fn smb_root() -> RootSpec {
    RootSpec::Smb { host: "127.0.0.1".into(), port: 445, user: String::new(), domain: None }
}

fn smb() -> SmbBackend {
    let user = std::env::var("SMB_USER").expect("SMB_USER in the environment");
    let pass = std::env::var("SMB_PASSWORD").expect("SMB_PASSWORD in the environment");
    let root = smb_root();
    let mut creds = StaticCredentials::new();
    creds.add(root.clone(), Credentials { username: user, secret: Secret::Password(pass) });
    SmbBackend::new(root, Arc::new(creds), NetConfig::default()).unwrap()
}

fn tree(dir: &Path) -> Vec<String> {
    fn walk(base: &Path, d: &Path, out: &mut Vec<String>) {
        if let Ok(rd) = std::fs::read_dir(d) {
            for e in rd {
                let e = e.unwrap();
                let p = e.path();
                let rel = p.strip_prefix(base).unwrap().to_string_lossy().into_owned();
                if e.file_type().unwrap().is_dir() {
                    out.push(format!("{rel}/"));
                    walk(base, &p, out);
                } else {
                    out.push(format!("{rel}={}", std::fs::metadata(&p).unwrap().len()));
                }
            }
        }
    }
    let mut v = Vec::new();
    walk(dir, dir, &mut v);
    v.sort();
    v
}

/// Remove a scratch dir this test created; the prefix is fixed.
fn scrub(dir: &Path) {
    let s = dir.to_string_lossy();
    assert!(s.starts_with("/home/comrade/tmp_blazer_rv19-"), "refusing to remove {s}");
    let _ = std::process::Command::new("chmod").arg("-R").arg("u+rwx").arg(dir).status();
    let _ = std::fs::remove_dir_all(dir);
}

fn photos_zip(t: &Path) -> PathBuf {
    let arch = t.join("photos.zip");
    zip_with(
        &arch,
        &[
            ("trip/a.jpg", None, b"jpeg a"),
            ("trip/b.jpg", None, b"jpeg b"),
            ("trip/c.jpg", None, b"jpeg c"),
            ("pics/2024/x.jpg", None, &vec![b'x'; 300_000]),
        ],
    );
    arch
}

fn registry_with(spec: RootSpec, b: Arc<dyn Backend>) -> fs_backend::Registry {
    let reg = fs_sort::local_registry();
    reg.register(spec, b);
    reg
}

fn read_entry(ab: &ArchiveBackend, p: &str) -> Result<Vec<u8>, String> {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut h = ab.open_read(&bpath(p), &cx).map_err(|e| e.to_string())?;
    let mut v = Vec::new();
    h.read_to_end(&mut v).map_err(|e| e.to_string())?;
    Ok(v)
}

fn list_names(b: &dyn Backend, p: &str) -> Vec<String> {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut v = Vec::new();
    let r = b.list(&bpath(p), &cx, &mut |e| {
        v.push(String::from_utf8_lossy(&e.name).into_owned());
        std::ops::ControlFlow::Continue(())
    });
    if let Err(e) = r {
        v.push(format!("<error {e}>"));
    }
    v.sort();
    v
}

/// The whole archive round trip the UI will drive, against one remote place:
/// extract into the place (twice: the second run meets existing folders),
/// pack tar.zst + zip INTO the place through the job engine, browse the
/// packed archive in the place, extract it from the place to local storage.
fn round_trip(label: &str, spec: RootSpec, remote: Arc<dyn Backend>, remote_dir: &str, local_dir: &Path) -> Vec<String> {
    let mut fails = Vec::new();
    let t = tmp();
    let arch = photos_zip(t.path());
    // 1. extract into the place, then again with Skip (folders exist now).
    let (r1, a1) = extract_with(&arch, remote.as_ref(), Path::new(remote_dir), ExtractConflict::Skip);
    let after1 = tree(local_dir);
    let (r2, a2) = extract_with(&arch, remote.as_ref(), Path::new(remote_dir), ExtractConflict::Skip);
    eprintln!("{label} extract #1: {:?} asked {a1}; tree {after1:?}", r1.as_ref().map(|s| s.written).map_err(|e| e.to_string()));
    eprintln!("{label} extract #2 (Skip): {:?} asked {a2}", r2.as_ref().map(|s| (s.written, s.skipped)).map_err(|e| e.to_string()));
    if r1.is_err() || r2.is_err() || !after1.contains(&"pics/2024/x.jpg=300000".to_string()) {
        fails.push(format!("{label}: extract into the place"));
    }
    // 2. pack through the engine into the place.
    let engine = JobEngine::new(Arc::new(registry_with(spec.clone(), Arc::clone(&remote))), 2);
    let src = t.path().join("album");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("sub/song.flac"), vec![b'f'; 700_000]).unwrap();
    std::fs::write(src.join("notes.txt"), b"notes").unwrap();
    for (fmt, name, pw) in [
        (ArchiveFormat::TarZst, "album.tar.zst", None),
        (ArchiveFormat::Zip, "album.zip", None),
        (ArchiveFormat::Zip, "secret.zip", Some("pw".to_string())),
    ] {
        let out = Location::new(spec.clone(), bpath(&format!("{remote_dir}/{name}")));
        let id = engine.submit(JobSpec::Pack { sources: vec![loc(&src)], output: out.clone(), format: fmt, password: pw.clone() });
        let st = wait(&engine, id);
        let err = engine.job_error(id).map(|e| e.to_string());
        eprintln!("{label} pack {name}: state {st} (DONE={STATE_DONE}) err {err:?}");
        if pw.is_some() {
            if st == STATE_DONE {
                fails.push(format!("{label}: encrypted zip to a remote place should be refused"));
            }
            continue;
        }
        if st != STATE_DONE {
            fails.push(format!("{label}: pack {name}"));
            continue;
        }
        // 3. browse the packed archive inside the place.
        let ab = ArchiveBackend::new(out.clone(), Arc::clone(&remote));
        let root = list_names(&ab, "/");
        let sub = list_names(&ab, "/album/sub");
        let song = read_entry(&ab, "/album/sub/song.flac").map(|v| v.len());
        eprintln!("{label} browse {name}: / = {root:?}; /album/sub = {sub:?}; song.flac read -> {song:?}");
        if song != Ok(700_000) {
            fails.push(format!("{label}: browse {name}"));
        }
        // 4. extract it from the place to local storage via the engine.
        let x = t.path().join(format!("x-{name}"));
        let id = engine.submit(JobSpec::Extract { archives: vec![out], target_dir: loc(&x), password: None });
        let st = wait(&engine, id);
        let got = tree(&x);
        eprintln!("{label} extract {name} to local: state {st}; {got:?}");
        if st != STATE_DONE || !got.contains(&"album/sub/song.flac=700000".to_string()) {
            fails.push(format!("{label}: extract {name} from the place"));
        }
    }
    let left: Vec<String> = tree(local_dir).into_iter().filter(|n| n.contains(".blazer-")).collect();
    eprintln!("{label} leftovers named .blazer-*: {left:?}");
    if !left.is_empty() {
        fails.push(format!("{label}: leftovers {left:?}"));
    }
    fails
}

#[test]
fn fixed_sftp_archive_round_trip_incl_new4() {
    if !enabled() {
        eprintln!("SKIPPED (BLAZER_NET_TESTS!=1)");
        return;
    }
    let t = tmp();
    let kh = t.path().join("known_hosts");
    let b = Arc::new(sftp(&kh));
    learn(&b);
    let name = format!("tmp_blazer_rv19-sftp-{}", std::process::id());
    let local_dir = PathBuf::from(HOME).join(&name);
    std::fs::create_dir_all(&local_dir).unwrap();
    let fails = round_trip("SFTP", sftp_root(), b.clone(), &format!("{HOME}/{name}"), &local_dir);
    scrub(&local_dir);
    eprintln!("cleanup: {} exists = {}", local_dir.display(), local_dir.exists());
    assert!(fails.is_empty(), "{fails:?}");
}

#[test]
fn fixed_smb_archive_round_trip() {
    if !enabled() {
        eprintln!("SKIPPED (BLAZER_NET_TESTS!=1)");
        return;
    }
    let b = Arc::new(smb());
    let name = format!("tmp_blazer_rv19-smb-{}", std::process::id());
    let local_dir = PathBuf::from(HOME).join(&name);
    std::fs::create_dir_all(&local_dir).unwrap();
    let fails = round_trip("SMB", smb_root(), b.clone(), &format!("/comrade/{name}"), &local_dir);
    scrub(&local_dir);
    eprintln!("cleanup: {} exists = {}", local_dir.display(), local_dir.exists());
    assert!(fails.is_empty(), "{fails:?}");
}

/// NEW-5 / NEW-6 live: a revoked key is flagged and can be neither accepted
/// nor replaced; a changed key is replaced atomically and other lines survive.
#[test]
fn fixed_new5_new6_host_key_flows() {
    if !enabled() {
        eprintln!("SKIPPED (BLAZER_NET_TESTS!=1)");
        return;
    }
    let RootSpec::Sftp { port, .. } = sftp_root() else { unreachable!() };
    let out = std::process::Command::new("ssh-keyscan")
        .args(["-p", &port.to_string(), "-t", "ed25519", "127.0.0.1"])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let key = text.lines().find(|l| l.contains("ssh-ed25519")).unwrap().split_whitespace().nth(2).unwrap().to_string();
    let t = tmp();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    // (a) revoked
    let kh = t.path().join("kh_revoked");
    std::fs::write(&kh, format!("@revoked [127.0.0.1]:{port} ssh-ed25519 {key}\n")).unwrap();
    let b = sftp(&kh);
    let e = b.stat(&bpath("/"), false, &cx).unwrap_err();
    let o = b.pending_host_offer().unwrap();
    let acc = b.accept_host_key(&o.fingerprint);
    let rep = b.replace_host_key(&o.fingerprint);
    let again = b.stat(&bpath("/"), false, &cx);
    let kept = std::fs::read_to_string(&kh).unwrap();
    eprintln!("(a) revoked: connect {e}; offer revoked={} changed={}; accept {:?}; replace {:?}; reconnect ok={}; @revoked kept={}",
        o.revoked, o.changed, acc.as_ref().map_err(|e| e.to_string()), rep.as_ref().map_err(|e| e.to_string()), again.is_ok(), kept.contains("@revoked"));
    // (b) changed: another (valid) key recorded for this host plus an unrelated line.
    let other = "AAAAC3NzaC1lZDI1NTE5AAAAIOMqqnkVzrm0SdG6UOoqKLsabgH5C9okWi0dh2l9GKJl";
    let kh2 = t.path().join("kh_changed");
    std::fs::write(&kh2, format!("# my hosts\n[127.0.0.1]:{port} ssh-ed25519 {other}\nexample.org ssh-ed25519 {other}\n")).unwrap();
    let b2 = sftp(&kh2);
    let e2 = b2.stat(&bpath("/"), false, &cx).unwrap_err();
    let o2 = b2.pending_host_offer().unwrap();
    let acc2 = b2.accept_host_key(&o2.fingerprint);
    let rep2 = b2.replace_host_key(&o2.fingerprint);
    let again2 = b2.stat(&bpath("/"), false, &cx);
    let after = std::fs::read_to_string(&kh2).unwrap();
    let tmp_left: Vec<String> = names_in(t.path()).into_iter().filter(|n| n.contains(".tmp-")).collect();
    eprintln!("(b) changed: connect {e2}; accept {:?}; replace {:?}; reconnect ok={}; file now {:?}; temp files left {tmp_left:?}",
        acc2.as_ref().map_err(|e| e.to_string()), rep2.as_ref().map_err(|e| e.to_string()), again2.is_ok(),
        after.lines().map(|l| l.split_whitespace().take(2).collect::<Vec<_>>().join(" ")).collect::<Vec<_>>());
    assert!(o.revoked && acc.is_err() && rep.is_err() && again.is_err() && kept.contains("@revoked"));
    assert!(acc2.is_err() && rep2.is_ok() && again2.is_ok());
    assert!(after.contains("# my hosts") && after.contains("example.org") && !after.contains(&format!("{port}] ssh-ed25519 {other}")));
    assert!(tmp_left.is_empty());
}

fn names_in(d: &Path) -> Vec<String> {
    std::fs::read_dir(d).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect()
}
