//! SFTP tests against a **throwaway** OpenSSH server this test starts itself.
//!
//! Each test spawns the stock `/usr/sbin/sshd` (with the stock
//! `sftp-server`) as the current user on `127.0.0.1:<free port>`, with a
//! scratch host key, a scratch client key and `UsePAM no`, and kills it again
//! when the test ends.  No real server, no `~/.ssh` file and no system config
//! is touched.  This is the recipe review 19 used by hand (study/19, "How to
//! run the proofs"), made self-contained.
//!
//! Opt-in, because it starts a daemon: `BLAZER_LOCAL_SSHD=1 cargo test -p
//! fs-net --test sftp_local_sshd`.  Without the variable every test prints
//! `SKIPPED:` and returns.
//!
//! The server's storage is this machine's, which is case-sensitive: the
//! case-insensitive half of round-3 item 1 cannot be produced here (it is
//! covered by `fs_backend::caseren`'s simulated folder and needs a real
//! case-insensitive server for the end-to-end proof).

use std::io::Write;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::{Backend, CancelToken, Create, OpCtx, RenameFlags, SetAttrs, WriteOpts};
use fs_net::{Credentials, NetConfig, Secret, SftpBackend, StaticCredentials};
use fs_types::{BPath, FsErrorKind, RootSpec, TimeSpec};

const SSHD: &str = "/usr/sbin/sshd";
const SFTP_SERVER: &str = "/usr/libexec/openssh/sftp-server";

fn enabled(test: &str) -> bool {
    if std::env::var("BLAZER_LOCAL_SSHD").as_deref() == Ok("1") {
        return true;
    }
    println!("SKIPPED: {test} (set BLAZER_LOCAL_SSHD=1 to start a throwaway sshd)");
    eprintln!("SKIPPED: {test} (set BLAZER_LOCAL_SSHD=1 to start a throwaway sshd)");
    false
}

/// One throwaway sshd plus a scratch folder the tests write in (on this
/// machine, so the test can check the server's files directly).
struct Sshd {
    child: Child,
    port: u16,
    dir: tempfile::TempDir,
}

impl Drop for Sshd {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn keygen(path: &Path) {
    let ok = Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(path)
        .stdout(Stdio::null())
        .status()
        .expect("ssh-keygen")
        .success();
    assert!(ok, "ssh-keygen failed");
}

impl Sshd {
    fn start() -> Sshd {
        assert!(Path::new(SSHD).exists() && Path::new(SFTP_SERVER).exists(), "no OpenSSH server installed");
        let dir = tempfile::Builder::new().prefix("blazer-sshd-").tempdir().unwrap();
        let d = dir.path();
        keygen(&d.join("host"));
        keygen(&d.join("client"));
        std::fs::copy(d.join("client.pub"), d.join("authorized_keys")).unwrap();
        std::fs::create_dir(d.join("files")).unwrap();
        let port = {
            let l = TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap().port()
        };
        let cfg = format!(
            "Port {port}\nListenAddress 127.0.0.1\nHostKey {host}\nAuthorizedKeysFile {ak}\n\
             StrictModes no\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n\
             PidFile none\nSubsystem sftp {SFTP_SERVER}\n",
            host = d.join("host").display(),
            ak = d.join("authorized_keys").display(),
        );
        std::fs::write(d.join("sshd_config"), cfg).unwrap();
        let child = Command::new(SSHD)
            .arg("-D")
            .arg("-e")
            .arg("-f")
            .arg(d.join("sshd_config"))
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(d.join("sshd.log")).unwrap())
            .spawn()
            .expect("spawn sshd");
        let s = Sshd { child, port, dir };
        let until = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(Instant::now() < until, "sshd did not start: {}", s.log());
            std::thread::sleep(Duration::from_millis(50));
        }
        s
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("sshd.log")).unwrap_or_default()
    }

    fn root(&self) -> RootSpec {
        RootSpec::Sftp { host: "127.0.0.1".into(), port: self.port, user: user() }
    }

    fn backend_with(&self, config: NetConfig) -> SftpBackend {
        let d = self.dir.path();
        let host_pub = std::fs::read_to_string(d.join("host.pub")).unwrap();
        let mut kh = std::fs::File::create(d.join("known_hosts")).unwrap();
        writeln!(kh, "[127.0.0.1]:{} {}", self.port, host_pub.trim()).unwrap();
        let mut creds = StaticCredentials::new();
        creds.add(
            self.root(),
            Credentials {
                username: user(),
                secret: Secret::KeyFile { path: d.join("client"), passphrase: None },
            },
        );
        creds.set_known_hosts(d.join("known_hosts"));
        SftpBackend::new(self.root(), Arc::new(creds), config).unwrap()
    }

    fn backend(&self) -> SftpBackend {
        self.backend_with(NetConfig::default())
    }

    /// The scratch folder, as a local path and as the server's path.
    fn files(&self) -> PathBuf {
        self.dir.path().join("files")
    }

    fn remote(&self, name: &str) -> BPath {
        let p = self.files().join(name);
        BPath::parse(p.to_str().unwrap().as_bytes()).unwrap()
    }
}

fn user() -> String {
    std::env::var("USER").unwrap_or_else(|_| "comrade".into())
}

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> =
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
    v.sort();
    v
}

// ---------------------------------------------------------------------------
// Round-3 item 1: case-only rename

#[test]
fn case_only_rename_on_case_sensitive_storage_is_an_ordinary_rename() {
    if !enabled("case_only_rename_on_case_sensitive_storage_is_an_ordinary_rename") {
        return;
    }
    let s = Sshd::start();
    std::fs::write(s.files().join("a.txt"), b"one").unwrap();
    let b = s.backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    b.rename(&s.remote("a.txt"), &s.remote("A.txt"), RenameFlags { no_replace: true }, &cx).unwrap();
    assert_eq!(names(&s.files()), ["A.txt"]);
    assert_eq!(std::fs::read(s.files().join("A.txt")).unwrap(), b"one");
}

#[test]
fn a_distinct_case_variant_with_identical_attributes_is_still_refused() {
    // The guard of round-3 item 1: `a` and `A` are two files with the same
    // size, mtime, owner and mode, so the attributes alone would call them
    // "the same file".  The listing holds both spellings, so a no-replace
    // rename must still refuse and both files must survive.
    if !enabled("a_distinct_case_variant_with_identical_attributes_is_still_refused") {
        return;
    }
    let s = Sshd::start();
    std::fs::write(s.files().join("a"), b"AAAA").unwrap();
    std::fs::write(s.files().join("A"), b"BBBB").unwrap();
    let b = s.backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let when = SetAttrs { mtime: Some(TimeSpec::new(1_700_000_000, 0)), ..Default::default() };
    b.set_attrs(&s.remote("a"), &when, false, &cx).unwrap();
    b.set_attrs(&s.remote("A"), &when, false, &cx).unwrap();
    let e = b.rename(&s.remote("a"), &s.remote("A"), RenameFlags { no_replace: true }, &cx).unwrap_err();
    assert_eq!(e.kind, FsErrorKind::Exists, "{e:?}");
    assert_eq!(names(&s.files()), ["A", "a"]);
    assert_eq!(std::fs::read(s.files().join("a")).unwrap(), b"AAAA");
    assert_eq!(std::fs::read(s.files().join("A")).unwrap(), b"BBBB");
}

#[test]
fn a_case_variant_hard_link_is_refused_too() {
    // Same inode, so even an inode check would say "same file"; it is still
    // a second name in the folder, and no-replace must keep it.
    if !enabled("a_case_variant_hard_link_is_refused_too") {
        return;
    }
    let s = Sshd::start();
    std::fs::write(s.files().join("x"), b"data").unwrap();
    std::fs::hard_link(s.files().join("x"), s.files().join("X")).unwrap();
    let b = s.backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let e = b.rename(&s.remote("x"), &s.remote("X"), RenameFlags { no_replace: true }, &cx).unwrap_err();
    assert_eq!(e.kind, FsErrorKind::Exists, "{e:?}");
    assert_eq!(names(&s.files()), ["X", "x"]);
}

// ---------------------------------------------------------------------------
// Round-3 item 5: `.blazer-bak-*` leftovers

#[test]
fn a_leftover_backup_is_settled_by_the_next_successful_call() {
    if !enabled("a_leftover_backup_is_settled_by_the_next_successful_call") {
        return;
    }
    let s = Sshd::start();
    let f = s.files();
    // (1) The link dropped between "target -> backup" and the publish: the
    //     target is missing and the backup is the only copy.
    std::fs::write(f.join(".blazer-bak-1"), b"only copy").unwrap();
    // (2) The publish succeeded and the drop of the backup did not.
    std::fs::write(f.join("new.txt"), b"new version").unwrap();
    std::fs::write(f.join(".blazer-bak-2"), b"old version").unwrap();
    // (4) The publish succeeded, the drop did not, and the new file was
    //     deleted since: the old version must not come back (review fix).
    std::fs::write(f.join(".blazer-bak-4"), b"stale version").unwrap();
    // (3) Both exist and the publish's reply was lost: not provable.
    std::fs::write(f.join("unsure.txt"), b"maybe new").unwrap();
    std::fs::write(f.join(".blazer-bak-3"), b"maybe old").unwrap();
    let b = s.backend_with(NetConfig { sftp_posix_rename: Some(false), ..NetConfig::default() });
    let path = |n: &str| f.join(n).to_str().unwrap().to_string();
    b.note_backup_leftover_for_test(&path(".blazer-bak-1"), &path("restored.txt"), false);
    b.note_backup_leftover_for_test(&path(".blazer-bak-2"), &path("new.txt"), true);
    b.note_backup_leftover_for_test(&path(".blazer-bak-3"), &path("unsure.txt"), false);
    b.note_backup_leftover_for_test(&path(".blazer-bak-4"), &path("deleted.txt"), true);
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    b.stat(&s.remote("new.txt"), true, &cx).unwrap();
    assert_eq!(std::fs::read(f.join("restored.txt")).unwrap(), b"only copy");
    assert_eq!(std::fs::read(f.join("new.txt")).unwrap(), b"new version");
    assert_eq!(std::fs::read(f.join(".blazer-bak-3")).unwrap(), b"maybe old");
    assert_eq!(std::fs::read(f.join("unsure.txt")).unwrap(), b"maybe new");
    assert_eq!(std::fs::read(f.join(".blazer-bak-4")).unwrap(), b"stale version");
    assert_eq!(names(&f), [".blazer-bak-3", ".blazer-bak-4", "new.txt", "restored.txt", "unsure.txt"]);
    assert!(b.pending_backups().is_empty(), "{:?}", b.pending_backups());
    let mut kept = b.kept_leftovers();
    kept.sort();
    assert_eq!(kept, [path(".blazer-bak-3"), path(".blazer-bak-4")]);
}

#[test]
fn the_fallback_replace_leaves_nothing_behind_on_a_healthy_link() {
    if !enabled("the_fallback_replace_leaves_nothing_behind_on_a_healthy_link") {
        return;
    }
    let s = Sshd::start();
    let f = s.files();
    std::fs::write(f.join("t.txt"), b"old").unwrap();
    std::fs::write(f.join("src.txt"), b"new").unwrap();
    let b = s.backend_with(NetConfig { sftp_posix_rename: Some(false), ..NetConfig::default() });
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    b.rename(&s.remote("src.txt"), &s.remote("t.txt"), RenameFlags { no_replace: false }, &cx).unwrap();
    assert_eq!(names(&f), ["t.txt"]);
    assert_eq!(std::fs::read(f.join("t.txt")).unwrap(), b"new");
    assert!(b.pending_backups().is_empty());
}

// ---------------------------------------------------------------------------
// Round-3 item 7: append ("wa")

fn append_opts() -> WriteOpts {
    // What rust-jni's DocHandle asks for on a `wa` open.
    WriteOpts { create: Create::Never, truncate: false, append: true, mode: None, in_place: true }
}

#[test]
fn an_append_handle_writes_after_the_existing_bytes() {
    if !enabled("an_append_handle_writes_after_the_existing_bytes") {
        return;
    }
    let s = Sshd::start();
    std::fs::write(s.files().join("log.txt"), b"line 1\n").unwrap();
    let b = s.backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    for line in [&b"line 2\n"[..], &b"line 3\n"[..]] {
        let mut w = b.open_write(&s.remote("log.txt"), append_opts(), &cx).unwrap();
        w.write_all(line).unwrap();
        w.finish().unwrap();
    }
    // Before round 3 the handle started at offset 0: "line 3\n" over the
    // first bytes, the old content lost.
    assert_eq!(std::fs::read(s.files().join("log.txt")).unwrap(), b"line 1\nline 2\nline 3\n");
}

#[test]
fn a_plain_write_handle_still_starts_at_zero() {
    // The append change must not move an ordinary in-place handle.
    if !enabled("a_plain_write_handle_still_starts_at_zero") {
        return;
    }
    let s = Sshd::start();
    std::fs::write(s.files().join("f.txt"), b"abcdef").unwrap();
    let b = s.backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let opts = WriteOpts { append: false, ..append_opts() };
    let mut w = b.open_write(&s.remote("f.txt"), opts, &cx).unwrap();
    w.write_all(b"XY").unwrap();
    w.finish().unwrap();
    assert_eq!(std::fs::read(s.files().join("f.txt")).unwrap(), b"XYcdef");
}

#[test]
fn append_to_a_missing_file_with_create_never_is_not_found() {
    if !enabled("append_to_a_missing_file_with_create_never_is_not_found") {
        return;
    }
    let s = Sshd::start();
    let b = s.backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let e = b.open_write(&s.remote("nope.txt"), append_opts(), &cx).err().expect("must fail");
    assert_eq!(e.kind, FsErrorKind::NotFound, "{e:?}");
    assert!(names(&s.files()).is_empty());
}

// ---------------------------------------------------------------------------
// Round-3 item 4: idle sessions

#[test]
fn an_idle_session_closes_and_the_next_call_reconnects() {
    if !enabled("an_idle_session_closes_and_the_next_call_reconnects") {
        return;
    }
    let s = Sshd::start();
    std::fs::write(s.files().join("big.bin"), vec![7u8; 300_000]).unwrap();
    let b = s.backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    // Nothing connected yet: nothing to close.
    assert!(!b.close_idle_session(Duration::ZERO));
    b.stat(&s.remote("big.bin"), true, &cx).unwrap();
    // Used just now: kept for a 10-minute limit.
    assert!(!b.close_idle_session(Duration::from_secs(600)));
    // An open read handle keeps it, and keeps working.
    let mut r = b.open_read(&s.remote("big.bin"), &cx).unwrap();
    assert!(!b.close_idle_session(Duration::ZERO), "a handle is using the session");
    let mut buf = vec![0u8; 1000];
    assert_eq!(r.read_at(200_000, &mut buf).unwrap(), 1000);
    assert!(buf.iter().all(|&x| x == 7));
    drop(r);
    assert!(b.close_idle_session(Duration::ZERO), "idle and unused");
    // A NON-idempotent first call after the close reconnects transparently.
    b.mkdir(&s.remote("made"), None, &cx).unwrap();
    assert!(s.files().join("made").is_dir());
    assert!(b.close_idle_session(Duration::ZERO));
    let mut w = b.open_write(&s.remote("made/new.txt"), WriteOpts { create: Create::Exclusive, ..Default::default() }, &cx).unwrap();
    w.write_all(b"after reconnect").unwrap();
    w.finish().unwrap();
    assert_eq!(std::fs::read(s.files().join("made/new.txt")).unwrap(), b"after reconnect");
}
