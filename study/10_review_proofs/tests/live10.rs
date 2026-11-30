//! Review 10 live proofs.  BLAZER_NET_TESTS=1 only.
//! SFTP: the phone (Termux sshd, 100.69.13.12:8022), everything under
//! /data/data/com.termux/files/home/tmp_blazer_nettest/rv10-* and removed.
//! SMB: this machine's Samba share `comrade` (= /home/comrade); everything
//! under /home/comrade/tmp_blazer_nettest/rv10-* and removed.  Credentials are
//! read from ~/.config/blazer-files/smb.env and never printed.
//!
//! Naming: `fixed_*` asserts fixed behaviour, `bug_*` asserts the defect.

mod common;

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use fs_archive::ExtractConflict;
use fs_backend::{Backend, CancelToken, CopyOpts, OpCtx, Preserve};
use fs_local::LocalBackend;
use fs_net::{Credentials, NetConfig, Secret, SftpBackend, SmbBackend, StaticCredentials};
use fs_types::{BPath, FsErrorKind, RootSpec};

const HOST: &str = "100.69.13.12";
const PORT: u16 = 8022;
const USER: &str = "system";
const REMOTE_PARENT: &str = "/data/data/com.termux/files/home/tmp_blazer_nettest";
const SMB_HOST: &str = "100.108.8.60";
const SMB_LOCAL_PARENT: &str = "/home/comrade/tmp_blazer_nettest";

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

fn sftp_with(host: &str, port: u16, known_hosts: &Path, cfg: NetConfig) -> SftpBackend {
    let root = RootSpec::Sftp { host: host.into(), port, user: USER.into() };
    let mut creds = StaticCredentials::new();
    creds.add(root.clone(), Credentials {
        username: USER.into(),
        secret: Secret::KeyFile { path: identity(), passphrase: None },
    });
    creds.set_known_hosts(known_hosts.to_path_buf());
    SftpBackend::new(root, Arc::new(creds), cfg).unwrap()
}

fn sftp(host: &str, port: u16, known_hosts: &Path) -> SftpBackend {
    sftp_with(host, port, known_hosts, NetConfig::default())
}

fn bpath(p: &str) -> BPath {
    BPath::parse(p.as_bytes()).unwrap()
}

fn learn(b: &SftpBackend) {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    match b.stat(&bpath("/"), false, &cx) {
        Ok(_) => {}
        Err(e) => {
            assert!(matches!(e.kind, FsErrorKind::HostKeyUnknown { .. }), "{e}");
            let o = b.pending_host_offer().unwrap();
            assert!(!o.changed);
            b.accept_host_key(&o.fingerprint).unwrap();
            b.stat(&bpath("/"), false, &cx).unwrap();
        }
    }
}

/// The phone's ed25519 public key line body (public data), via ssh-keyscan.
fn phone_ed25519() -> String {
    let out = std::process::Command::new("ssh-keyscan")
        .args(["-p", &PORT.to_string(), "-t", "ed25519", HOST])
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let line = text.lines().find(|l| !l.starts_with('#') && l.contains("ssh-ed25519")).expect("keyscan");
    line.split_whitespace().nth(2).unwrap().to_string()
}

fn ls(b: &dyn Backend, dir: &str) -> Vec<String> {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut v = Vec::new();
    let _ = b.list(&bpath(dir), &cx, &mut |e| {
        v.push(String::from_utf8_lossy(&e.name).into_owned());
        std::ops::ControlFlow::Continue(())
    });
    v.sort();
    v
}

fn read_all(b: &dyn Backend, p: &str) -> Vec<u8> {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut h = b.open_read(&bpath(p), &cx).unwrap();
    let mut v = Vec::new();
    h.read_to_end(&mut v).unwrap();
    v
}

fn put(b: &dyn Backend, p: &str, data: &[u8]) {
    let t = tmp();
    let f = t.path().join("blob");
    std::fs::write(&f, data).unwrap();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let o = CopyOpts { preserve: Preserve::Basic, replace: true, fsync: true, follow_links: false, atomic_replace: true };
    fs_backend::copy_node(&LocalBackend::new(), &bp(&f), b, &bpath(p), &o, &cx, &mut |_| {}).unwrap();
}

/// Remove every entry of a flat remote dir, then the dir (and the parent if empty).
fn cleanup(b: &dyn Backend, dir: &str, parent: &str) -> Vec<String> {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let left = ls(b, dir);
    for n in &left {
        let p = format!("{dir}/{n}");
        if b.remove(&bpath(&p), false, &cx).is_err() {
            for m in ls(b, &p) {
                let _ = b.remove(&bpath(&format!("{p}/{m}")), false, &cx);
            }
            let _ = b.remove(&bpath(&p), true, &cx);
        }
    }
    let _ = b.remove(&bpath(dir), true, &cx);
    let _ = b.remove(&bpath(parent), true, &cx);
    left
}

// ---------------------------------------------------------------------------

/// Proxy to the phone.  The first connection after `arm` forwards at most
/// `stall_after` bytes SERVER->CLIENT and then goes silent (a download whose
/// link dropped); `release` shuts both sockets.
fn down_proxy(stall_after: u64, arm: Arc<AtomicBool>, release: Arc<AtomicBool>) -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(c) = c else { break };
            let up = TcpStream::connect((HOST, PORT)).unwrap();
            let limit = if arm.swap(false, Ordering::SeqCst) { Some(stall_after) } else { None };
            let (c2, up2) = (c.try_clone().unwrap(), up.try_clone().unwrap());
            let rel = Arc::clone(&release);
            std::thread::spawn(move || pump(c, up, None, Arc::new(AtomicBool::new(false))));
            std::thread::spawn(move || pump(up2, c2, limit, rel));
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

// Review 07 left "SFTP download cancel on a stalled link" unchecked.
#[test]
fn fixed_sftp_download_cancel_on_a_silent_link_ends() {
    if !enabled() { eprintln!("SKIPPED (BLAZER_NET_TESTS!=1)"); return; }
    let t = tmp();
    let kh = t.path().join("known_hosts");
    std::fs::write(&kh, "").unwrap();
    let arm = Arc::new(AtomicBool::new(false));
    let release = Arc::new(AtomicBool::new(false));
    let port = down_proxy(1_200_000, Arc::clone(&arm), Arc::clone(&release));
    let b = Arc::new(sftp("127.0.0.1", port, &kh));
    learn(&b);
    let dir = format!("{REMOTE_PARENT}/rv10-dl-{}", std::process::id());
    let token0 = CancelToken::new();
    let cx0 = OpCtx::new(&token0);
    let _ = b.mkdir(&bpath(REMOTE_PARENT), None, &cx0);
    b.mkdir(&bpath(&dir), None, &cx0).unwrap();
    put(b.as_ref(), &format!("{dir}/video.bin"), &vec![0x37u8; 3 << 20]);

    b.disconnect();
    arm.store(true, Ordering::SeqCst);
    let out = t.path().join("video.bin");
    let token = CancelToken::new();
    let done = Arc::new(AtomicBool::new(false));
    let moved = Arc::new(AtomicU64::new(0));
    let (b2, tk, d2, m2, src, dst) =
        (Arc::clone(&b), token.clone(), Arc::clone(&done), Arc::clone(&moved), bpath(&format!("{dir}/video.bin")), bp(&out));
    let worker = std::thread::spawn(move || {
        let cx = OpCtx::new(&tk);
        let o = CopyOpts { preserve: Preserve::Basic, replace: false, fsync: true, follow_links: false, atomic_replace: true };
        let r = fs_backend::copy_node(b2.as_ref(), &src, &LocalBackend::new(), &dst, &o, &cx, &mut |d| {
            m2.fetch_add(d, Ordering::SeqCst);
        });
        d2.store(true, Ordering::SeqCst);
        r
    });
    let (mut last, mut quiet, t0) = (0, Instant::now(), Instant::now());
    while t0.elapsed() < Duration::from_secs(40) {
        let m = moved.load(Ordering::SeqCst);
        if m != last { last = m; quiet = Instant::now(); }
        if quiet.elapsed() > Duration::from_secs(2) { break; }
        std::thread::sleep(Duration::from_millis(100));
    }
    token.cancel();
    let (c0, w0) = (cpu_seconds(), Instant::now());
    while w0.elapsed() < Duration::from_secs(10) && !done.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(20));
    }
    let took = w0.elapsed();
    let burnt = cpu_seconds() - c0;
    let finished = done.load(Ordering::SeqCst);
    release.store(true, Ordering::SeqCst);
    let res = if finished { Some(worker.join().unwrap().map(|s| s.bytes)) } else { None };
    let local_left: Vec<String> = std::fs::read_dir(t.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    eprintln!(
        "download: silent after {} KiB; cancel -> finished={finished} in {took:?}, CPU {burnt:.2}s, result {res:?}; local dir {local_left:?}",
        last >> 10
    );
    let kh2 = t.path().join("kh_direct");
    std::fs::write(&kh2, "").unwrap();
    let c = sftp(HOST, PORT, &kh2);
    learn(&c);
    let left = cleanup(&c, &dir, REMOTE_PARENT);
    eprintln!("remote dir removed; it held {left:?}");
    assert!(finished && took < Duration::from_secs(2) && burnt < 1.0);
    assert!(!out.exists());
}

// H3 follow-up: replace_host_key() works for a changed key and removes the old
// line.  But known_hosts' @revoked is folded into "changed", and HostKeyOffer
// has no `revoked` flag: the same replace flow un-revokes a key the user
// explicitly revoked (remove_host() drops the @revoked line too).
#[test]
fn bug_replace_host_key_unrevokes_a_revoked_key() {
    if !enabled() { eprintln!("SKIPPED (BLAZER_NET_TESTS!=1)"); return; }
    let t = tmp();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);

    // (a) a changed key: the normal replace flow.
    let kh = t.path().join("known_hosts");
    std::fs::write(&kh, format!(
        "# keep me\n[{HOST}]:{PORT} ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJdD7y3aLq454yWBdwLWbieU1ebz9/cu7/QEXn9OIeZJ\nother.example ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIA6rWI3G2sz07DnfFlrouTcysQlj2P+jpNSOEWD9OJ3X\n"
    )).unwrap();
    let b = sftp(HOST, PORT, &kh);
    let e = b.stat(&bpath("/"), false, &cx).unwrap_err();
    let o = b.pending_host_offer().unwrap();
    let acc = b.accept_host_key(&o.fingerprint);
    let rep = b.replace_host_key(&o.fingerprint);
    let after = b.stat(&bpath("/"), false, &cx).map(|s| s.kind);
    let lines: Vec<String> = std::fs::read_to_string(&kh).unwrap().lines()
        .map(|l| l.split_whitespace().take(2).collect::<Vec<_>>().join(" ")).collect();
    eprintln!("(a) changed key: connect {e}; offer.changed={}; accept -> {:?}; replace -> {rep:?}; reconnect {after:?}; known_hosts {lines:?}",
        o.changed, acc.as_ref().map_err(|e| e.to_string()));
    assert!(o.changed && acc.is_err() && rep.is_ok() && after.is_ok());

    // (b) the phone's real key is marked @revoked.
    let kh2 = t.path().join("known_hosts_revoked");
    std::fs::write(&kh2, format!("@revoked [{HOST}]:{PORT} ssh-ed25519 {}\n", phone_ed25519())).unwrap();
    let b2 = sftp(HOST, PORT, &kh2);
    let e2 = b2.stat(&bpath("/"), false, &cx).unwrap_err();
    let o2 = b2.pending_host_offer().unwrap();
    let rep2 = b2.replace_host_key(&o2.fingerprint);
    let after2 = b2.stat(&bpath("/"), false, &cx).map(|s| s.kind);
    let text2: Vec<String> = std::fs::read_to_string(&kh2).unwrap().lines()
        .map(|l| l.split_whitespace().take(2).collect::<Vec<_>>().join(" ")).collect();
    eprintln!("(b) revoked key: connect {e2}; offer {o2:?}; replace -> {rep2:?}; reconnect {after2:?}; known_hosts now {text2:?}");
    assert!(rep2.is_ok() && after2.is_ok(), "a revoked key became trusted");
}

/// Extract `arch` into a remote dir with every question answered `answer`.
fn remote_extract(arch: &Path, dest: &dyn Backend, dir: &str, answer: ExtractConflict)
    -> (Result<fs_archive::ExtractStats, fs_types::FsError>, usize) {
    extract_with(arch, dest, Path::new(dir), answer)
}

// NEW-4 (regression from the N8a fix).  write_data_remote() calls
// ensure_parent() with a FRESH `dirs_made` set for every file, so it mkdirs the
// parent of every file entry.  OpenSSH's sftp-server answers mkdir of an
// existing directory with SSH_FX_FAILURE (there is no "already exists" code in
// SFTP v3), which fs-net maps to Protocol("Failure"), not Exists.  Result:
// extracting to SFTP fails as soon as a file's parent directory exists, i.e.
// on the SECOND file of any subdirectory, or on the first one when the folder
// is already there.
#[test]
fn bug_new4_sftp_extract_fails_on_the_second_file_of_a_folder() {
    if !enabled() { eprintln!("SKIPPED (BLAZER_NET_TESTS!=1)"); return; }
    let t = tmp();
    let arch = t.path().join("photos.zip");
    zip_with(&arch, &[("trip/a.jpg", None, b"jpeg a"), ("trip/b.jpg", None, b"jpeg b"), ("trip/c.jpg", None, b"jpeg c")]);
    let kh = t.path().join("kh");
    std::fs::write(&kh, "").unwrap();
    let b = sftp(HOST, PORT, &kh);
    learn(&b);
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let dir = format!("{REMOTE_PARENT}/rv10-n4-{}", std::process::id());
    let _ = b.mkdir(&bpath(REMOTE_PARENT), None, &cx);
    b.mkdir(&bpath(&dir), None, &cx).unwrap();
    let (r, asked) = remote_extract(&arch, &b, &dir, ExtractConflict::Skip);
    let trip = ls(&b, &format!("{dir}/trip"));
    let mk = b.mkdir(&bpath(&format!("{dir}/trip")), None, &cx);
    eprintln!("SFTP extract of trip/{{a,b,c}}.jpg into an EMPTY folder: {r:?}, asked {asked}; trip/ = {trip:?}");
    eprintln!("SftpBackend::mkdir of the existing trip/: {:?}", mk.as_ref().map_err(|e| format!("{:?} / is_exists()={}", e.kind, e.is_exists())));
    let left = cleanup(&b, &format!("{dir}/trip"), &dir);
    let _ = b.remove(&bpath(REMOTE_PARENT), true, &cx);
    eprintln!("cleaned {left:?}");
    assert!(r.is_err() && trip == vec!["a.jpg".to_string()]);
}

// M1 / N8d live over SFTP: Replace goes through temp + rename, both with
// posix-rename (the phone) and with the backup-restore fallback forced on.
// Top-level entries only (see NEW-4 for nested ones).
#[test]
fn fixed_sftp_remote_extract_replace_both_rename_paths() {
    if !enabled() { eprintln!("SKIPPED (BLAZER_NET_TESTS!=1)"); return; }
    let t = tmp();
    let arch = t.path().join("a.zip");
    zip_with(&arch, &[("thesis.docx", None, &vec![b'N'; 300_000]), ("new.txt", None, b"new")]);
    let big = t.path().join("big.zip");
    zip_with(&big, &[("big.bin", None, &vec![b'B'; 1_000_000])]);
    for (label, posix) in [("posix-rename", None), ("fallback", Some(false))] {
        let kh = t.path().join(format!("kh_{label}"));
        std::fs::write(&kh, "").unwrap();
        let cfg = NetConfig { sftp_posix_rename: posix, ..NetConfig::default() };
        let b = sftp_with(HOST, PORT, &kh, cfg);
        learn(&b);
        let token = CancelToken::new();
        let cx = OpCtx::new(&token);
        let dir = format!("{REMOTE_PARENT}/rv10-x-{label}-{}", std::process::id());
        let _ = b.mkdir(&bpath(REMOTE_PARENT), None, &cx);
        b.mkdir(&bpath(&dir), None, &cx).unwrap();
        put(&b, &format!("{dir}/thesis.docx"), b"OLD THESIS");
        let (r, asked) = remote_extract(&arch, &b, &dir, ExtractConflict::Replace);
        let now = read_all(&b, &format!("{dir}/thesis.docx"));
        let listing = ls(&b, &dir);
        eprintln!("SFTP {label}: {r:?}, asked {asked}, thesis now {} bytes, dir = {listing:?}", now.len());
        // Cancel mid-entry must leave no temp either.
        let control_calls = std::cell::Cell::new(0u32);
        let ab = fs_archive::ArchiveBackend::new(loc(&big), Arc::new(LocalBackend::new()));
        let dir2 = format!("{dir}/cancel");
        b.mkdir(&bpath(&dir2), None, &cx).unwrap();
        let tok2 = CancelToken::new();
        let cx2 = OpCtx::new(&tok2);
        let mut ask = |_e: &fs_archive::ArchiveEntry| Ok(ExtractConflict::Skip);
        let mut control = || {
            control_calls.set(control_calls.get() + 1);
            if control_calls.get() > 6 { tok2.cancel(); Err(fs_types::FsError::interrupted()) } else { Ok(()) }
        };
        let mut progress = |_d: u64| {};
        let mut ctx = fs_archive::ExtractCtx { ask: &mut ask, control: &mut control, progress: &mut progress };
        let rc = ab.extract(&b, &bpath(&dir2), &cx2, &mut ctx);
        drop(ctx);
        let left2 = ls(&b, &dir2);
        eprintln!("SFTP {label}: cancel mid-entry -> {:?}; cancel/ = {left2:?}", rc.as_ref().map(|_| ()).map_err(|e| e.to_string()));
        cleanup(&b, &dir2, &dir);
        cleanup(&b, &dir, REMOTE_PARENT);
        assert!(r.is_ok());
        assert_eq!(now, vec![b'N'; 300_000]);
        assert_eq!(listing, vec!["new.txt".to_string(), "thesis.docx".to_string()]);
        assert!(rc.is_err() && left2.iter().all(|n| !n.starts_with(".blazer-")));
    }
}

fn smb() -> Option<SmbBackend> {
    let text = std::fs::read_to_string("/home/comrade/.config/blazer-files/smb.env").ok()?;
    let mut user = None;
    let mut pass = None;
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("SMB_USER=") { user = Some(v.trim().to_string()); }
        if let Some(v) = line.strip_prefix("SMB_PASSWORD=") { pass = Some(v.trim().to_string()); }
    }
    let root = RootSpec::Smb { host: SMB_HOST.into(), port: 445, user: String::new(), domain: None };
    let mut creds = StaticCredentials::new();
    creds.add(root.clone(), Credentials { username: user?, secret: Secret::Password(pass?) });
    SmbBackend::new(root, Arc::new(creds), NetConfig::default()).ok()
}

// M1 / N8a live over SMB: Replace via temp + SMB rename(replace_if_exists).
#[test]
fn fixed_smb_remote_extract_replace() {
    if !enabled() { eprintln!("SKIPPED (BLAZER_NET_TESTS!=1)"); return; }
    let b = smb().expect("SMB backend (smb.env + Samba)");
    let name = format!("rv10-smb-{}", std::process::id());
    let local_dir = PathBuf::from(SMB_LOCAL_PARENT).join(&name);
    std::fs::create_dir_all(local_dir.join("docs")).unwrap();
    std::fs::write(local_dir.join("docs/thesis.docx"), b"OLD THESIS").unwrap();
    let t = tmp();
    let arch = t.path().join("a.zip");
    zip_with(&arch, &[("docs/thesis.docx", None, &vec![b'S'; 400_000]), ("pics/2024/a.jpg", None, b"jpeg")]);
    let share_dir = format!("/comrade/tmp_blazer_nettest/{name}");
    let (r, asked) = remote_extract(&arch, &b, &share_dir, ExtractConflict::Replace);
    let now = std::fs::read(local_dir.join("docs/thesis.docx")).unwrap();
    let docs: Vec<String> = std::fs::read_dir(local_dir.join("docs")).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    let pic = local_dir.join("pics/2024/a.jpg").exists();
    eprintln!("SMB: {r:?}, asked {asked}, thesis now {} bytes, docs/ = {docs:?}, pics/2024/a.jpg exists = {pic}", now.len());
    std::fs::remove_dir_all(&local_dir).unwrap();
    let _ = std::fs::remove_dir(SMB_LOCAL_PARENT);
    assert!(r.is_ok() && now == vec![b'S'; 400_000] && docs == vec!["thesis.docx".to_string()] && pic);
}
