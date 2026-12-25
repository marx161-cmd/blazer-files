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
///
/// Cleanup does not depend on the test ending normally:
/// * the sshd gets `PR_SET_PDEATHSIG(SIGKILL)` before it execs, so it dies
///   with the thread that started it even when the test process is killed
///   or aborts (no `Drop` runs then); `Drop` kills it on a normal end;
/// * every scratch dir holds an `owner` file with the test process's pid,
///   and [`remove_stale_dirs`] deletes the dirs of dead owners on the next
///   run;
/// * the port is picked free and sshd started on it; if sshd still loses
///   the port to someone else (it exits with a bind error), a new port is
///   tried.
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

const DIR_PREFIX: &str = "blazer-sshd-";

/// Delete scratch dirs a killed earlier run left: only dirs with our prefix
/// and our layout (`sshd_config`), whose `owner` process is gone (or, from
/// before the owner file existed, older than an hour).
fn remove_stale_dirs() {
    let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        let path = e.path();
        if !name.starts_with(DIR_PREFIX) || !path.join("sshd_config").exists() {
            continue;
        }
        let stale = match std::fs::read_to_string(path.join("owner")) {
            Ok(pid) => {
                let pid = pid.trim();
                !pid.is_empty() && !Path::new("/proc").join(pid).exists()
            }
            Err(_) => e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > Duration::from_secs(3600)),
        };
        if stale {
            let _ = std::fs::remove_dir_all(&path);
        }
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

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// Spawn sshd so that it dies with the thread that spawned it.
fn spawn_sshd(d: &Path) -> Child {
    use std::os::unix::process::CommandExt;
    let parent = std::process::id() as libc::pid_t;
    let mut cmd = Command::new(SSHD);
    cmd.arg("-D")
        .arg("-e")
        .arg("-f")
        .arg(d.join("sshd_config"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(std::fs::File::create(d.join("sshd.log")).unwrap());
    // SAFETY: only async-signal-safe calls (prctl, getppid, _exit) between
    // fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            // The parent may already be gone (then no signal would come).
            if libc::getppid() != parent {
                libc::_exit(1);
            }
            Ok(())
        });
    }
    cmd.spawn().expect("spawn sshd")
}

impl Sshd {
    fn start() -> Sshd {
        assert!(Path::new(SSHD).exists() && Path::new(SFTP_SERVER).exists(), "no OpenSSH server installed");
        remove_stale_dirs();
        let dir = tempfile::Builder::new().prefix(DIR_PREFIX).tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("owner"), std::process::id().to_string()).unwrap();
        keygen(&d.join("host"));
        keygen(&d.join("client"));
        std::fs::copy(d.join("client.pub"), d.join("authorized_keys")).unwrap();
        std::fs::create_dir(d.join("files")).unwrap();
        let mut attempt = 0;
        loop {
            attempt += 1;
            let port = free_port();
            let cfg = format!(
                "Port {port}\nListenAddress 127.0.0.1\nHostKey {host}\nAuthorizedKeysFile {ak}\n\
                 StrictModes no\nUsePAM no\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n\
                 PidFile none\nSubsystem sftp {SFTP_SERVER}\n",
                host = d.join("host").display(),
                ak = d.join("authorized_keys").display(),
            );
            std::fs::write(d.join("sshd_config"), cfg).unwrap();
            let mut child = spawn_sshd(d);
            let until = Instant::now() + Duration::from_secs(10);
            let up = loop {
                if TcpStream::connect(("127.0.0.1", port)).is_ok() {
                    break true;
                }
                if child.try_wait().ok().flatten().is_some() {
                    break false;
                }
                assert!(Instant::now() < until, "sshd did not start: {}", read_log(d));
                std::thread::sleep(Duration::from_millis(50));
            };
            if up {
                return Sshd { child, port, dir };
            }
            let _ = child.wait();
            let log = read_log(d);
            // Lost the port between the probe and sshd's bind: try another.
            let bind_failed = log.contains("Bind to port") || log.contains("Cannot bind");
            assert!(bind_failed && attempt < 5, "sshd exited: {log}");
        }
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

fn read_log(d: &Path) -> String {
    std::fs::read_to_string(d.join("sshd.log")).unwrap_or_default()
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
// The harness itself (review nit 4d)

#[test]
fn a_stale_scratch_dir_of_a_dead_run_is_removed() {
    // Needs no sshd: runs always.
    let stale = tempfile::Builder::new().prefix(DIR_PREFIX).tempdir().unwrap().keep();
    std::fs::write(stale.join("sshd_config"), "").unwrap();
    std::fs::write(stale.join("host"), "secret key").unwrap();
    // A pid above pid_max (4194304) is never alive.
    std::fs::write(stale.join("owner"), "999999999").unwrap();
    let live = tempfile::Builder::new().prefix(DIR_PREFIX).tempdir().unwrap();
    std::fs::write(live.path().join("sshd_config"), "").unwrap();
    std::fs::write(live.path().join("owner"), std::process::id().to_string()).unwrap();
    let foreign = tempfile::Builder::new().prefix(DIR_PREFIX).tempdir().unwrap();
    std::fs::write(foreign.path().join("owner"), "999999999").unwrap();
    remove_stale_dirs();
    assert!(!stale.exists(), "the dead run's dir stayed");
    assert!(live.path().exists(), "a live run's dir was removed");
    assert!(foreign.path().exists(), "a dir without our layout was touched");
}

#[test]
fn the_sshd_dies_with_the_thread_that_started_it() {
    if !enabled("the_sshd_dies_with_the_thread_that_started_it") {
        return;
    }
    // A test that never reaches `Drop` (killed, aborted): simulated by
    // forgetting the guard in a thread that then ends.
    let (pid, dir) = std::thread::spawn(|| {
        let s = Sshd::start();
        let pid = s.child.id();
        let dir = s.dir.path().to_path_buf();
        std::mem::forget(s);
        (pid, dir)
    })
    .join()
    .unwrap();
    let until = Instant::now() + Duration::from_secs(10);
    loop {
        // Killed = gone or a zombie (this process never reaps it).
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
        let state = stat.rsplit(") ").next().and_then(|r| r.chars().next());
        if stat.is_empty() || state == Some('Z') {
            break;
        }
        assert!(Instant::now() < until, "sshd {pid} outlived its thread: {stat}");
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = std::fs::remove_dir_all(dir);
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

// ---------------------------------------------------------------------------
// 2026-12-16: a connection that is gone under a cached session (the SMB phone
// regression, checked for SFTP too).

/// Direct children of `pid` (all threads' child lists).
fn child_pids(pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(tasks) = std::fs::read_dir(format!("/proc/{pid}/task")) else {
        return out;
    };
    for t in tasks.flatten() {
        if let Ok(s) = std::fs::read_to_string(t.path().join("children")) {
            out.extend(s.split_whitespace().filter_map(|p| p.parse::<u32>().ok()));
        }
    }
    out
}

fn descendant_pids(pid: u32) -> Vec<u32> {
    let mut all = Vec::new();
    let mut todo = child_pids(pid);
    while let Some(p) = todo.pop() {
        todo.extend(child_pids(p));
        all.push(p);
    }
    all
}

fn send_signal(pid: u32, sig: libc::c_int) {
    // SAFETY: plain kill(2) on a process this test started (or its child).
    unsafe {
        libc::kill(pid as libc::pid_t, sig);
    }
}

impl Sshd {
    /// The server side of every client connection (sshd's children).
    fn connection_pids(&self) -> Vec<u32> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let p = descendant_pids(self.child.id());
            if !p.is_empty() || Instant::now() > until {
                return p;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The server drops every client connection; the listener stays.
    fn drop_connections(&self) {
        let conns = self.connection_pids();
        assert!(!conns.is_empty(), "no client connection to drop");
        for p in conns {
            send_signal(p, libc::SIGKILL);
        }
        let until = Instant::now() + Duration::from_secs(5);
        while !descendant_pids(self.child.id()).is_empty() {
            assert!(Instant::now() < until, "connection processes still alive");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Stop the server and start it again on the same port.
    fn restart(&mut self) {
        for p in descendant_pids(self.child.id()) {
            send_signal(p, libc::SIGKILL);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
        std::thread::sleep(Duration::from_millis(200));
        self.child = spawn_sshd(self.dir.path());
        let until = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(("127.0.0.1", self.port)).is_err() {
            assert!(Instant::now() < until, "sshd did not restart: {}", read_log(self.dir.path()));
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// Well below the 10 s op timeout a stuck call would wait.  A reconnect is
/// a full SSH handshake (debug build): ~0.5 s idle, measured up to 3.7 s
/// while other builds load this machine.
const QUICK: Duration = Duration::from_secs(6);

fn list_quickly(s: &Sshd, b: &SftpBackend, what: &str) {
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let mut got = Vec::new();
    let start = Instant::now();
    b.list(&s.remote(""), &cx, &mut |e| {
        got.push(String::from_utf8_lossy(&e.name).into_owned());
        std::ops::ControlFlow::Continue(())
    })
    .unwrap_or_else(|e| panic!("{what}: list failed after {:?}: {e}", start.elapsed()));
    let took = start.elapsed();
    eprintln!("{what}: {took:?}");
    got.sort();
    assert_eq!(got, ["a.txt"], "{what}");
    assert!(took < QUICK, "{what}: list took {took:?}");
}

fn dead_link_config() -> NetConfig {
    NetConfig { op_timeout: Duration::from_secs(10), ..NetConfig::default() }
}

#[test]
fn a_connection_the_server_dropped_is_replaced_at_once() {
    if !enabled("a_connection_the_server_dropped_is_replaced_at_once") {
        return;
    }
    let s = Sshd::start();
    std::fs::write(s.files().join("a.txt"), b"x").unwrap();
    let b = s.backend_with(dead_link_config());
    list_quickly(&s, &b, "first list");
    s.drop_connections();
    std::thread::sleep(Duration::from_millis(300));
    list_quickly(&s, &b, "list after the server dropped the connection");
    list_quickly(&s, &b, "second list after the drop");
}

#[test]
fn a_create_on_a_dropped_connection_runs_exactly_once() {
    if !enabled("a_create_on_a_dropped_connection_runs_exactly_once") {
        return;
    }
    let s = Sshd::start();
    std::fs::write(s.files().join("a.txt"), b"x").unwrap();
    let b = s.backend_with(dead_link_config());
    list_quickly(&s, &b, "first list");
    s.drop_connections();
    std::thread::sleep(Duration::from_millis(300));
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let start = Instant::now();
    let r = b.mkdir(&s.remote("made"), None, &cx);
    let took = start.elapsed();
    assert!(took < QUICK, "mkdir took {took:?}: {r:?}");
    r.expect("mkdir on a fresh connection");
    assert!(s.files().join("made").is_dir());
    // It ran once: a second mkdir is refused (OpenSSH's protocol-3
    // sftp-server answers a plain FAILURE, not "exists").
    assert!(b.mkdir(&s.remote("made"), None, &cx).is_err());
}

#[test]
fn a_restarted_server_is_reconnected_at_once() {
    if !enabled("a_restarted_server_is_reconnected_at_once") {
        return;
    }
    let mut s = Sshd::start();
    std::fs::write(s.files().join("a.txt"), b"x").unwrap();
    let b = s.backend_with(dead_link_config());
    list_quickly(&s, &b, "first list");
    s.restart();
    list_quickly(&s, &b, "list after the restart");
    list_quickly(&s, &b, "second list after the restart");
}

#[test]
fn a_silent_server_times_out_once_and_the_next_call_reconnects() {
    if !enabled("a_silent_server_times_out_once_and_the_next_call_reconnects") {
        return;
    }
    let s = Sshd::start();
    std::fs::write(s.files().join("a.txt"), b"x").unwrap();
    let op = Duration::from_secs(3);
    let b = s.backend_with(NetConfig { op_timeout: op, ..NetConfig::default() });
    list_quickly(&s, &b, "first list");
    let frozen = s.connection_pids();
    assert!(!frozen.is_empty());
    for p in &frozen {
        send_signal(*p, libc::SIGSTOP);
    }
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let start = Instant::now();
    let r = b.list(&s.remote(""), &cx, &mut |_| std::ops::ControlFlow::Continue(()));
    let took = start.elapsed();
    assert!(took < op * 2 + QUICK, "list on a frozen server took {took:?}");
    if let Err(e) = &r {
        assert!(
            matches!(e.kind, FsErrorKind::Timeout | FsErrorKind::Disconnected),
            "a timeout must be a transport failure: {e:?}"
        );
    }
    list_quickly(&s, &b, "list after the timeout");
    for p in &frozen {
        send_signal(*p, libc::SIGCONT);
        send_signal(*p, libc::SIGKILL);
    }
}

/// 2026-12-25: a phone -> comrade copy stopped at 0.9995 GiB with "SFTP
/// operation timed out".  russh renews the session keys after 1 GiB written
/// (`Limits::default()`), so an upload past that mark must survive the key
/// renewal.  `BLAZER_BIG_MIB` sets the size (default 1,200 MiB: past 1 GiB).
#[test]
fn an_upload_past_one_gib_survives_the_key_renewal() {
    if !enabled("an_upload_past_one_gib_survives_the_key_renewal") {
        return;
    }
    let mib: u64 = std::env::var("BLAZER_BIG_MIB").ok().and_then(|v| v.parse().ok()).unwrap_or(1200);
    let s = Sshd::start();
    let b = s.backend();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let opts = WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None, in_place: false };
    let mut w = b.open_write(&s.remote("big.bin"), opts, &cx).unwrap();
    let mut chunk = vec![0u8; 1 << 20];
    let mut hasher_in = 0u64;
    let start = Instant::now();
    for i in 0..mib {
        for (j, c) in chunk.iter_mut().enumerate() {
            *c = (i as u8).wrapping_mul(31).wrapping_add(j as u8);
        }
        hasher_in = hasher_in.wrapping_add(i);
        if let Err(e) = w.write_all(&chunk) {
            panic!("write failed at {i} MiB after {:?}: {e}", start.elapsed());
        }
    }
    w.finish().unwrap_or_else(|e| panic!("finish failed after {:?}: {e}", start.elapsed()));
    let took = start.elapsed().as_secs_f64();
    eprintln!("uploaded {mib} MiB in {took:.1} s ({:.0} MiB/s)", mib as f64 / took);
    let len = std::fs::metadata(s.files().join("big.bin")).unwrap().len();
    assert_eq!(len, mib << 20);
    let _ = hasher_in;
}

// ---------------------------------------------------------------------------
// The fast path (2026-12-25): an SFTP place whose host answers the knock
// moves file content through `fs-fast`; everything else stays on SFTP.

/// A `blazer-fastd` stand-in in this process on 127.0.0.1 (the Tailscale
/// check is off: everything here is loopback).
fn fast_listener() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    std::thread::spawn(move || {
        let opts = fs_fast::server::ServeOpts { require_tailscale: false, user: user() };
        for s in l.incoming().flatten() {
            let o = opts.clone();
            std::thread::spawn(move || fs_fast::server::serve(s, &o));
        }
    });
    port
}

fn served() -> u64 {
    fs_fast::server::SERVED_OK.load(std::sync::atomic::Ordering::SeqCst)
}

/// The listener counts after its own close, a moment after our side is done.
fn wait_served(n: u64) -> u64 {
    let until = Instant::now() + Duration::from_secs(5);
    while served() < n && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(10));
    }
    served()
}

fn tmp_names(dir: &Path) -> Vec<String> {
    names(dir).into_iter().filter(|n| n.starts_with(".blazer-tmp")).collect()
}

#[test]
fn the_copy_engine_moves_content_over_the_fast_path_both_ways() {
    if !enabled("the_copy_engine_moves_content_over_the_fast_path_both_ways") {
        return;
    }
    let s = Sshd::start();
    let fast = fast_listener();
    let b = s.backend_with(NetConfig { fast_port: Some(fast), ..NetConfig::default() });
    let local = fs_local::LocalBackend::new();
    let here = tempfile::tempdir().unwrap();
    let body: Vec<u8> = (0..(24u32 << 20) + 77).map(|i| (i.wrapping_mul(2654435761) >> 11) as u8).collect();
    std::fs::write(here.path().join("up.bin"), &body).unwrap();
    let lp = |n: &str| BPath::parse(here.path().join(n).to_str().unwrap().as_bytes()).unwrap();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let opts = fs_backend::CopyOpts::default();

    let before = served();
    let mut moved = 0u64;
    fs_backend::copy_node(&local, &lp("up.bin"), &b, &s.remote("up.bin"), &opts, &cx, &mut |d| moved += d).unwrap();
    assert_eq!(wait_served(before + 1), before + 1, "the upload did not use the fast path");
    assert_eq!(moved, body.len() as u64, "progress");
    assert_eq!(std::fs::read(s.files().join("up.bin")).unwrap(), body);
    assert!(tmp_names(&s.files()).is_empty(), "{:?}", tmp_names(&s.files()));

    let before = served();
    fs_backend::copy_node(&b, &s.remote("up.bin"), &local, &lp("down.bin"), &opts, &cx, &mut |_| {}).unwrap();
    assert_eq!(wait_served(before + 1), before + 1, "the download did not use the fast path");
    assert_eq!(std::fs::read(here.path().join("down.bin")).unwrap(), body);
    assert!(tmp_names(here.path()).is_empty());

    // A cancel half way: nothing published, no temp file on either end.
    let t2 = CancelToken::new();
    let cx2 = OpCtx::new(&t2);
    let mut seen = 0u64;
    let r = fs_backend::copy_node(&local, &lp("up.bin"), &b, &s.remote("again.bin"), &opts, &cx2, &mut |d| {
        seen += d;
        if seen > (4 << 20) {
            t2.cancel();
        }
    });
    assert!(r.unwrap_err().is_interrupted());
    let until = Instant::now() + Duration::from_secs(10);
    while !tmp_names(&s.files()).is_empty() && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(tmp_names(&s.files()).is_empty(), "{:?}", tmp_names(&s.files()));
    assert!(!s.files().join("again.bin").exists());
}

#[test]
fn without_a_listener_the_copy_stays_on_sftp() {
    if !enabled("without_a_listener_the_copy_stays_on_sftp") {
        return;
    }
    let s = Sshd::start();
    let closed = free_port();
    let b = s.backend_with(NetConfig { fast_port: Some(closed), ..NetConfig::default() });
    let local = fs_local::LocalBackend::new();
    let here = tempfile::tempdir().unwrap();
    std::fs::write(here.path().join("a.bin"), vec![5u8; 3 << 20]).unwrap();
    let lp = BPath::parse(here.path().join("a.bin").to_str().unwrap().as_bytes()).unwrap();
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let start = Instant::now();
    fs_backend::copy_node(&local, &lp, &b, &s.remote("a.bin"), &fs_backend::CopyOpts::default(), &cx, &mut |_| {}).unwrap();
    assert_eq!(std::fs::read(s.files().join("a.bin")).unwrap(), vec![5u8; 3 << 20]);
    assert!(start.elapsed() < Duration::from_secs(10), "{:?}", start.elapsed());
}
