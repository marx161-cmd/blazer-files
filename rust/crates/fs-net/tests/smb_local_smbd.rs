//! SMB tests against a **throwaway** Samba server this test starts itself.
//!
//! Each test runs the stock `/usr/sbin/smbd` as the current user (no root) on
//! `127.0.0.1:<free port>` with its own `smb.conf`, private/lock/state dirs
//! and a tdbsam passdb in a scratch dir (the account is the current user with
//! a random password, added with `pdbedit -t`), and a share on a scratch
//! folder.  The system Samba service, `/etc/samba` and its share are never
//! touched.
//!
//! Opt-in, because it starts a daemon: `BLAZER_LOCAL_SMBD=1 cargo test -p
//! fs-net --test smb_local_smbd`.  Without the variable every test prints
//! `SKIPPED:` and returns.
//!
//! What it proves (2026-12-16 phone regression): a cached SMB session whose
//! TCP connection is gone (idle close, server dropped the connection, server
//! restarted, server silent) must never leave the backend stuck: the next
//! call connects fresh and is quick.
//!
//! Cleanup does not depend on the test ending normally: smbd gets
//! `PR_SET_PDEATHSIG(SIGKILL)` (its children exit with it); `Drop` kills
//! smbd and all its children; every scratch dir holds an `owner` file and
//! stale dirs of dead owners are removed on the next run.

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::{Backend, CancelToken, OpCtx};
use fs_net::{Credentials, NetConfig, Secret, SmbBackend, StaticCredentials};
use fs_types::{BPath, FsErrorKind, RootSpec};

const SMBD: &str = "/usr/sbin/smbd";
const PDBEDIT: &str = "/usr/bin/pdbedit";
const DIR_PREFIX: &str = "blazer-smbd-";
const SHARE: &str = "share";

fn enabled(test: &str) -> bool {
    if std::env::var("BLAZER_LOCAL_SMBD").as_deref() == Ok("1") {
        return true;
    }
    println!("SKIPPED: {test} (set BLAZER_LOCAL_SMBD=1 to start a throwaway smbd)");
    eprintln!("SKIPPED: {test} (set BLAZER_LOCAL_SMBD=1 to start a throwaway smbd)");
    false
}

fn user() -> String {
    // SAFETY: getpwuid on our own uid; the name is copied out at once.
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        assert!(!pw.is_null(), "no passwd entry for this uid");
        std::ffi::CStr::from_ptr((*pw).pw_name).to_string_lossy().into_owned()
    }
}

fn free_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    l.local_addr().unwrap().port()
}

/// Delete scratch dirs a killed earlier run left (our prefix and layout,
/// owner process gone).
fn remove_stale_dirs() {
    let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) else {
        return;
    };
    for e in rd.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        let path = e.path();
        if !name.starts_with(DIR_PREFIX) || !path.join("smb.conf").exists() {
            continue;
        }
        let stale = match std::fs::read_to_string(path.join("owner")) {
            Ok(pid) => {
                let pid = pid.trim();
                !pid.is_empty() && !Path::new("/proc").join(pid).exists()
            }
            Err(_) => true,
        };
        if stale {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

/// Direct children of `pid` (all threads' child lists).
fn children(pid: u32) -> Vec<u32> {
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

fn descendants(pid: u32) -> Vec<u32> {
    let mut all = Vec::new();
    let mut todo = children(pid);
    while let Some(p) = todo.pop() {
        todo.extend(children(p));
        all.push(p);
    }
    all
}

fn comm(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm"))
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn signal(pid: u32, sig: libc::c_int) {
    // SAFETY: plain kill(2) on a pid we spawned (or a child of it).
    unsafe {
        libc::kill(pid as libc::pid_t, sig);
    }
}

fn spawn_smbd(d: &Path) -> Child {
    use std::os::unix::process::CommandExt;
    let parent = std::process::id() as libc::pid_t;
    let mut cmd = Command::new(SMBD);
    cmd.args(["-F", "--no-process-group", "--debug-stdout", "-d", "1", "-s"])
        .arg(d.join("smb.conf"))
        .stdin(Stdio::null())
        .stdout(std::fs::File::create(d.join("smbd.log")).unwrap())
        .stderr(Stdio::null());
    // SAFETY: only async-signal-safe calls (prctl, getppid, _exit) between
    // fork and exec.
    unsafe {
        cmd.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong, 0, 0, 0) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::getppid() != parent {
                libc::_exit(1);
            }
            Ok(())
        });
    }
    cmd.spawn().expect("spawn smbd")
}

struct Smbd {
    child: Option<Child>,
    port: u16,
    password: String,
    dir: tempfile::TempDir,
}

impl Drop for Smbd {
    fn drop(&mut self) {
        self.kill_all();
    }
}

impl Smbd {
    fn start() -> Smbd {
        assert!(Path::new(SMBD).exists() && Path::new(PDBEDIT).exists(), "no Samba server installed");
        remove_stale_dirs();
        let dir = tempfile::Builder::new().prefix(DIR_PREFIX).tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("owner"), std::process::id().to_string()).unwrap();
        for sub in ["priv", "lock", "state", "cache", "pid", "ncalrpc", "log", "files"] {
            std::fs::create_dir(d.join(sub)).unwrap();
        }
        std::fs::write(d.join("files/a.txt"), b"hello").unwrap();
        std::fs::create_dir(d.join("files/sub")).unwrap();
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let password = format!("Pw{}x{nanos:x}", std::process::id());
        let mut smbd = Smbd { child: None, port: free_port(), password, dir };
        smbd.write_conf();
        let mut add = Command::new(PDBEDIT)
            .arg("-s")
            .arg(smbd.dir.path().join("smb.conf"))
            .args(["-a", "-t", "-u", &user()])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("pdbedit");
        {
            use std::io::Write;
            let mut stdin = add.stdin.take().unwrap();
            writeln!(stdin, "{}\n{}", smbd.password, smbd.password).unwrap();
        }
        assert!(add.wait().unwrap().success(), "pdbedit could not add the test account");
        smbd.launch();
        smbd
    }

    fn write_conf(&self) {
        let d = self.dir.path();
        let p = |s: &str| d.join(s).display().to_string();
        let conf = format!(
            "[global]\n  workgroup = BLAZERTEST\n  server role = standalone server\n\
             \x20 private dir = {priv_}\n  lock directory = {lock}\n  state directory = {state}\n\
             \x20 cache directory = {cache}\n  pid directory = {pid}\n  ncalrpc dir = {ncalrpc}\n\
             \x20 log file = {log}/log.%m\n  passdb backend = tdbsam:{priv_}/passdb.tdb\n\
             \x20 smb ports = {port}\n  interfaces = 127.0.0.1\n  bind interfaces only = yes\n\
             \x20 disable netbios = yes\n  load printers = no\n  printing = bsd\n\
             \x20 printcap name = /dev/null\n  disable spoolss = yes\n\
             \x20 server min protocol = SMB2_02\n  map to guest = never\n\
             [{SHARE}]\n  path = {files}\n  read only = no\n",
            priv_ = p("priv"),
            lock = p("lock"),
            state = p("state"),
            cache = p("cache"),
            pid = p("pid"),
            ncalrpc = p("ncalrpc"),
            log = p("log"),
            files = p("files"),
            port = self.port,
        );
        std::fs::write(d.join("smb.conf"), conf).unwrap();
    }

    /// Start smbd on `self.port`; on a lost port pick another one.
    fn launch(&mut self) {
        let mut attempt = 0;
        loop {
            attempt += 1;
            let mut child = spawn_smbd(self.dir.path());
            let until = Instant::now() + Duration::from_secs(15);
            let up = loop {
                if TcpStream::connect(("127.0.0.1", self.port)).is_ok() {
                    break true;
                }
                if child.try_wait().ok().flatten().is_some() {
                    break false;
                }
                assert!(Instant::now() < until, "smbd did not start: {}", self.log());
                std::thread::sleep(Duration::from_millis(50));
            };
            if up {
                self.child = Some(child);
                return;
            }
            let _ = child.wait();
            assert!(attempt < 5, "smbd exited: {}", self.log());
            self.port = free_port();
            self.write_conf();
        }
    }

    fn log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("smbd.log")).unwrap_or_default()
    }

    fn main_pid(&self) -> u32 {
        self.child.as_ref().expect("smbd running").id()
    }

    /// The per-connection smbd processes (`smbd[127.0.0.1]`).
    fn connection_children(&self) -> Vec<u32> {
        descendants(self.main_pid())
            .into_iter()
            .filter(|p| comm(*p).starts_with("smbd["))
            .collect()
    }

    fn wait_connections(&self, n: usize) -> Vec<u32> {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            let c = self.connection_children();
            if c.len() == n || Instant::now() > until {
                return c;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The server drops every client connection (its connection processes die).
    fn drop_connections(&self) {
        let conns = self.connection_children();
        assert!(!conns.is_empty(), "no client connection to drop");
        for p in &conns {
            signal(*p, libc::SIGKILL);
        }
        assert!(self.wait_connections(0).is_empty(), "connection processes still alive");
    }

    /// smbd and every child of it, gone.
    fn kill_all(&mut self) {
        if let Some(mut child) = self.child.take() {
            let pid = child.id();
            let kids = descendants(pid);
            let _ = child.kill();
            let _ = child.wait();
            for k in kids {
                signal(k, libc::SIGCONT);
                signal(k, libc::SIGKILL);
            }
        }
    }

    /// Stop the whole server and start it again on the same port.
    fn restart(&mut self) {
        self.kill_all();
        // The listening socket is closed with the process; give the kernel a
        // moment so the new bind succeeds.
        std::thread::sleep(Duration::from_millis(200));
        let port = self.port;
        self.launch();
        assert_eq!(self.port, port, "restarted on another port");
    }

    fn root(&self) -> RootSpec {
        RootSpec::Smb { host: "127.0.0.1".into(), port: self.port, user: user(), domain: None }
    }

    fn backend(&self, op_timeout: Duration) -> SmbBackend {
        let mut creds = StaticCredentials::new();
        creds.add(
            self.root(),
            Credentials { username: user(), secret: Secret::Password(self.password.clone()) },
        );
        let config = NetConfig { op_timeout, ..NetConfig::default() };
        SmbBackend::new(self.root(), Arc::new(creds), config).unwrap()
    }

    fn files(&self) -> PathBuf {
        self.dir.path().join("files")
    }
}

fn path(rel: &str) -> BPath {
    if rel.is_empty() {
        BPath::parse(format!("/{SHARE}").as_bytes()).unwrap()
    } else {
        BPath::parse(format!("/{SHARE}/{rel}").as_bytes()).unwrap()
    }
}

/// List the share root; returns the names and how long it took.
fn list(b: &SmbBackend) -> (Result<Vec<String>, fs_types::FsError>, Duration) {
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut names = Vec::new();
    let t = Instant::now();
    let r = b.list(&path(""), &cx, &mut |e| {
        names.push(String::from_utf8_lossy(&e.name).into_owned());
        std::ops::ControlFlow::Continue(())
    });
    let took = t.elapsed();
    let mut names = r.map(|()| names);
    if let Ok(n) = names.as_mut() {
        n.sort();
    }
    (names, took)
}

/// The op timeout these tests use: long enough for a healthy local call,
/// and the bound a stuck call would wait.  "Quick" is well below it.
const OP_TIMEOUT: Duration = Duration::from_secs(10);
const QUICK: Duration = Duration::from_secs(4);

fn assert_lists_quickly(b: &SmbBackend, what: &str) {
    let (r, took) = list(b);
    let names = r.unwrap_or_else(|e| panic!("{what}: list failed after {took:?}: {e}"));
    assert_eq!(names, ["a.txt", "sub"], "{what}");
    assert!(took < QUICK, "{what}: list took {took:?}");
}

#[test]
fn an_idle_close_then_the_next_list_connects_fresh() {
    if !enabled("an_idle_close_then_the_next_list_connects_fresh") {
        return;
    }
    let server = Smbd::start();
    let b = server.backend(OP_TIMEOUT);
    assert_lists_quickly(&b, "first list");
    let before = server.wait_connections(1);
    assert_eq!(before.len(), 1, "one connection after the first list");
    // The sweep with a zero idle limit: the session is unused, so it closes.
    assert!(b.close_idle_session(Duration::ZERO), "the idle session was closed");
    // The detached drop ends the server's connection process.
    assert!(server.wait_connections(0).is_empty(), "the idle close left the connection open");
    assert_lists_quickly(&b, "list after the idle close");
    assert_lists_quickly(&b, "second list after the idle close");
    let after = server.wait_connections(1);
    assert_eq!(after.len(), 1);
    assert_ne!(after, before, "a new connection was made");
}

#[test]
fn a_connection_the_server_dropped_is_replaced_at_once() {
    // The phone case: the connection was closed under a cached session.  The
    // old code waited the whole op timeout on every later call
    // ("Operation timed out: ReceiveNextMessage") and never reconnected.
    if !enabled("a_connection_the_server_dropped_is_replaced_at_once") {
        return;
    }
    let server = Smbd::start();
    let b = server.backend(OP_TIMEOUT);
    assert_lists_quickly(&b, "first list");
    server.drop_connections();
    std::thread::sleep(Duration::from_millis(300));
    assert_lists_quickly(&b, "list after the server dropped the connection");
    assert_lists_quickly(&b, "second list after the drop");
    assert_eq!(server.wait_connections(1).len(), 1, "exactly one live connection");
}

#[test]
fn a_restarted_server_is_reconnected_at_once() {
    if !enabled("a_restarted_server_is_reconnected_at_once") {
        return;
    }
    let mut server = Smbd::start();
    let b = server.backend(OP_TIMEOUT);
    assert_lists_quickly(&b, "first list");
    server.restart();
    assert_lists_quickly(&b, "list after the restart");
    assert_lists_quickly(&b, "second list after the restart");
}

#[test]
fn a_create_on_a_dropped_connection_runs_exactly_once() {
    // Non-idempotent calls are never silently run twice; on a connection
    // that is known to be gone they reconnect *before* sending anything.
    if !enabled("a_create_on_a_dropped_connection_runs_exactly_once") {
        return;
    }
    let server = Smbd::start();
    let b = server.backend(OP_TIMEOUT);
    assert_lists_quickly(&b, "first list");
    server.drop_connections();
    std::thread::sleep(Duration::from_millis(300));
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let t = Instant::now();
    let r = b.mkdir(&path("made"), None, &cx);
    let took = t.elapsed();
    assert!(took < QUICK, "mkdir took {took:?}: {r:?}");
    r.expect("mkdir on a fresh connection");
    assert!(server.files().join("made").is_dir());
    // Run again: it must say Exists (it ran once, and only once).
    let again = b.mkdir(&path("made"), None, &cx).unwrap_err();
    assert_eq!(again.kind, FsErrorKind::Exists);
}

#[test]
fn a_silent_server_times_out_once_and_the_next_call_reconnects() {
    // A connection that stays open but never answers (the server process is
    // frozen): the call ends at the op timeout, and the backend must not keep
    // that connection.  The detached close of the old session (which waits
    // the op timeout per request on the frozen link) must not delay the new
    // session.
    if !enabled("a_silent_server_times_out_once_and_the_next_call_reconnects") {
        return;
    }
    let server = Smbd::start();
    let op = Duration::from_secs(3);
    let b = server.backend(op);
    assert_lists_quickly(&b, "first list");
    let frozen = server.wait_connections(1);
    assert_eq!(frozen.len(), 1);
    signal(frozen[0], libc::SIGSTOP);
    let (r, took) = list(&b);
    // Either the retry on a new connection succeeded, or the call failed at
    // the op timeout; never longer than one timeout plus a reconnect.
    assert!(took < op * 2 + QUICK, "list on a frozen server took {took:?}");
    if let Err(e) = &r {
        assert!(
            matches!(e.kind, FsErrorKind::Timeout | FsErrorKind::Disconnected),
            "a timeout must be a transport failure: {e}"
        );
    }
    // The next call does not touch the frozen connection.
    assert_lists_quickly(&b, "list after the timeout");
    signal(frozen[0], libc::SIGCONT);
    signal(frozen[0], libc::SIGKILL);
}
