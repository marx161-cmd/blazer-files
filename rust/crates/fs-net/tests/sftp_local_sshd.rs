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

use fs_backend::{Backend, CancelToken, OpCtx, RenameFlags, SetAttrs};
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
