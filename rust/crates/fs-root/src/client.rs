//! `RootBackend`: the `Backend` trait spoken to a `blazer-rootd` child.
//!
//! One long-lived child, one pipe, requests carried by id.  The client owns a
//! **generation** that changes whenever the child is torn down, so a handle
//! from an older daemon is a typed `Disconnected` and never reaches the new one
//! (review R1).
//!
//! One request no longer blocks the others (reviews N8, P3b):
//! - a reply is routed to its own request by id, so the connection lock is
//!   held only while a frame is written, never while a reply is awaited;
//! - a request that times out or is cancelled is **abandoned by id**: the
//!   client sends `OP_CANCEL` for it, stops waiting for its reply and drops the
//!   frames that still arrive for that id.  The session and every other job
//!   keep running;
//! - `CLOSE_*` frames are never skipped: a close that cannot be written at
//!   once (the connection is busy with something else) is queued and flushed
//!   before the next request (review N3).
//!
//! Writes are verified: the client counts and hashes every byte it sends and
//! `finish` compares that with the size and BLAKE3 the daemon reports, so a
//! destination that is not exactly the source fails before a move deletes
//! anything.
//!
//! Paths the app can reach as its own uid (shared storage, and the Termux home
//! where the build shares Termux's uid) are routed to `LocalBackend` instead of
//! the daemon (review R10), so files written there keep the owner, group and
//! SELinux label of their directory.  The Termux route is conditional: a build
//! that cannot read that home must not take it (see `local_route`).

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::PathBuf;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant};

use fs_backend::{
    Backend, CancelToken, CopyOpts, Create, DirEntry, NativeCopy, OpCtx, ReadHandle, RenameFlags,
    SetAttrs, TreeErrorAction, WriteHandle, WriteOpts,
};
use fs_local::LocalBackend;
use fs_types::{BPath, Caps, FileKind, FsError, FsErrorKind, FsInfo, Stat};

use crate::proto::*;
use crate::strict::strip_suid;

/// Default deadline for one request.  Listings and tree walks refresh it per
/// frame.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const LIST_TIMEOUT: Duration = Duration::from_secs(120);
const CANCEL_POLL: Duration = Duration::from_millis(50);
const IDLE_SHUTDOWN: Duration = Duration::from_secs(600);
const REAP_WAIT: Duration = Duration::from_millis(300);
/// A leftover temp is removed with a short deadline: it is cleanup, and a hung
/// mount must not cost the full request timeout per file (review N14).
const LEFTOVER_TIMEOUT: Duration = Duration::from_secs(3);
/// How many times one tree walk may hand a failed path back to the caller's
/// `Retry` answer (review N14).
const MAX_TREE_RETRIES: usize = 8;

/// How to start the daemon: through `su` (the app) or directly (tests).
#[derive(Clone, Debug)]
pub enum Spawn {
    /// `su -c "exec <program>"`: the daemon runs as uid 0.
    Su(PathBuf),
    /// `program` as this user, for host tests.
    Direct(PathBuf),
}

impl Spawn {
    fn program(&self) -> &PathBuf {
        match self {
            Spawn::Su(p) => p,
            Spawn::Direct(p) => p,
        }
    }
}

/// The daemon file as it was when the app configured it (review N11): every
/// later spawn must see the same bytes, or root is not started at all.
#[derive(Clone, Copy)]
struct DaemonStamp {
    size: u64,
    hash: [u8; 32],
}

struct Conn {
    process: Option<Child>,
    stdin: Option<ChildStdin>,
    generation: u64,
    next_id: u32,
    /// Reply routing for the current child; replaced on every spawn.
    router: Option<Arc<Router>>,
    /// Paths opened for writing that never reached `finish`; removed on the
    /// next session so a crashed copy leaves no root-owned temp behind (R22).
    unfinished: Vec<BPath>,
    stderr: Vec<u8>,
}

impl Conn {
    fn new() -> Self {
        Conn {
            process: None,
            stdin: None,
            generation: 0,
            next_id: 1,
            router: None,
            unfinished: Vec::new(),
            stderr: Vec::new(),
        }
    }

    fn alive(&self) -> bool {
        // S4: a router whose reader has ended can never deliver a reply.  The
        // child may still be running (its stdout is what closed), but the
        // session is dead and the next request must start a new one instead of
        // waiting its full deadline in a router nobody reads.
        self.process.is_some()
            && self.stdin.is_some()
            && self.router.as_ref().map(|r| !r.is_closed()).unwrap_or(false)
    }
}

// ---------------------------------------------------------------------------
// Reply routing

enum Slot {
    /// A request whose reply is still wanted.
    Live { op: u8, tx: SyncSender<Vec<u8>> },
    /// A request the client gave up on: its frames are dropped until the last
    /// one of its stream has arrived (review N8).
    Abandoned { op: u8 },
}

#[derive(Default)]
struct RouterInner {
    slots: HashMap<u32, Slot>,
}

/// Routes reply frames to the request that asked for them, by id.
struct Router {
    inner: Mutex<RouterInner>,
    /// Set when the reader reached the end of the daemon's output.  A router
    /// that has been closed can never deliver another reply, so the session it
    /// belongs to must be treated as dead even if the child is still running
    /// (review 14, S4).
    closed: AtomicBool,
}

impl Router {
    fn new() -> Arc<Router> {
        Arc::new(Router { inner: Mutex::new(RouterInner::default()), closed: AtomicBool::new(false) })
    }

    fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    fn register(&self, id: u32, op: u8) -> Option<Receiver<Vec<u8>>> {
        let (tx, rx) = sync_channel(8);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if self.is_closed() {
            // S4: a session whose reader ended can never answer; refuse
            // instead of filling a router nobody reads and waiting the full
            // deadline for a reply that cannot come.
            return None;
        }
        inner.slots.insert(id, Slot::Live { op, tx });
        Some(rx)
    }

    /// Stop waiting for `id`.  Frames that still arrive for it are dropped.
    fn abandon(&self, id: u32) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(Slot::Live { op, .. }) = inner.slots.get(&id) {
            let op = *op;
            inner.slots.insert(id, Slot::Abandoned { op });
        }
    }

    fn route(&self, id: u32, frame: Vec<u8>) {
        // The sender is cloned out of the lock: a blocked `send` must never
        // stop another request from registering (and abandoning must never
        // deadlock behind it).
        let tx = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            match inner.slots.get(&id) {
                Some(Slot::Live { op, tx }) => {
                    let op = *op;
                    let tx = tx.clone();
                    if is_terminal(op, &frame) {
                        inner.slots.remove(&id);
                    }
                    Some(tx)
                }
                Some(Slot::Abandoned { op }) => {
                    let op = *op;
                    if is_terminal(op, &frame) {
                        inner.slots.remove(&id);
                    }
                    None
                }
                // A fire-and-forget frame (id 0) or a stale reply.
                None => None,
            }
        };
        if let Some(tx) = tx {
            let _ = tx.send(frame);
        }
    }

    /// The child is gone: every waiter sees `Disconnected`.
    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.slots.clear();
    }
}

/// Is this the last frame of `op`'s reply?  LIST and REMOVE_TREE stream several
/// frames, each with a `more` byte; everything else answers once.
fn is_terminal(op: u8, frame: &[u8]) -> bool {
    let Some(&r_op) = frame.first() else {
        return true;
    };
    if r_op == OP_ERROR {
        return true;
    }
    let streaming = (op == OP_LIST && r_op == OP_LIST | 0x80)
        || (op == OP_REMOVE_TREE && r_op == OP_REMOVE_TREE | 0x80);
    if !streaming {
        return true;
    }
    // body: u8 more | (LIST: u32 count | REMOVE_TREE: u8 kind) | …
    frame.get(5).copied().unwrap_or(1) == 0
}

fn reader_loop(stdout: impl Read, router: Arc<Router>) {
    let mut reader = BufReader::with_capacity(CHUNK, stdout);
    loop {
        match read_frame(&mut reader) {
            // A frame that cannot be decoded (or a closed pipe) ends the
            // session; the router wakes every waiter with Disconnected.
            Ok(frame) if frame.len() >= 5 => {
                let id = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
                router.route(id, frame);
            }
            Ok(_) => break,
            Err(_) => break,
        }
    }
    router.close();
}

fn stderr_loop(stderr: impl Read, buf: Arc<Mutex<Vec<u8>>>) {
    let mut reader = BufReader::new(stderr);
    let mut line = Vec::new();
    while let Ok(n) = reader.read_until(b'\n', &mut line) {
        if n == 0 {
            return;
        }
        if let Ok(mut guard) = buf.lock() {
            let room = 4096usize.saturating_sub(guard.len());
            if room > 0 {
                let take = room.min(line.len());
                guard.extend_from_slice(&line[..take]);
            }
        }
        line.clear();
    }
}

// ---------------------------------------------------------------------------
// Fire-and-forget frames (closes, aborted-write cleanups)

struct Pending {
    generation: u64,
    op: u8,
    body: Vec<u8>,
}

/// Writes every queued close/cleanup frame for the current child.  Queued
/// frames are addressed to id 0, whose (unwanted) replies the router drops.
fn flush_pending(pending: &Mutex<Vec<Pending>>, st: &mut Conn) {
    let items = {
        let mut q = pending.lock().unwrap_or_else(|e| e.into_inner());
        if q.is_empty() {
            return;
        }
        std::mem::take(&mut *q)
    };
    if !st.alive() {
        // The handles died with their child; nothing to close.
        return;
    }
    let generation = st.generation;
    for p in items {
        if p.generation != generation {
            continue;
        }
        if !send_frame(st, 0, p.op, &p.body) {
            teardown_locked(st, "queued frame failed");
            return;
        }
    }
}

fn close_body(handle: u32) -> Vec<u8> {
    let mut body = Vec::new();
    put_u32(&mut body, handle);
    body
}

// ---------------------------------------------------------------------------
// The backend

pub struct RootBackend {
    conn: Arc<Mutex<Conn>>,
    spawn: Spawn,
    last_used: Arc<Mutex<Option<Instant>>>,
    /// Requests currently inside this backend (any path: `exchange`, a
    /// listing, a tree walk, a handle read/write).  The idle reaper never tears
    /// the daemon down while one is running: a copy, read, listing or delete
    /// that takes longer than `idle_shutdown` must not be killed half-way
    /// (review 14, S2).
    in_flight: Arc<AtomicUsize>,
    pending: Arc<Mutex<Vec<Pending>>>,
    /// Size and BLAKE3 of the daemon file as first used (review N11).
    stamp: Arc<Mutex<Option<DaemonStamp>>>,
    reaper_started: Arc<AtomicBool>,
    idle_shutdown: Duration,
    local: LocalBackend,
}

/// One request's hold on the session: counted while it runs, recorded when it
/// ends.  Dropped on every return path, including a panic.
struct Activity {
    in_flight: Arc<AtomicUsize>,
    last_used: Arc<Mutex<Option<Instant>>>,
}

impl Drop for Activity {
    fn drop(&mut self) {
        self.in_flight.fetch_sub(1, Ordering::SeqCst);
        *self.last_used.lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now());
    }
}

impl Activity {
    fn begin(
        in_flight: &Arc<AtomicUsize>,
        last_used: &Arc<Mutex<Option<Instant>>>,
    ) -> Activity {
        in_flight.fetch_add(1, Ordering::SeqCst);
        Activity { in_flight: Arc::clone(in_flight), last_used: Arc::clone(last_used) }
    }
}

impl Clone for RootBackend {
    fn clone(&self) -> Self {
        RootBackend {
            conn: Arc::clone(&self.conn),
            spawn: self.spawn.clone(),
            last_used: Arc::clone(&self.last_used),
            in_flight: Arc::clone(&self.in_flight),
            pending: Arc::clone(&self.pending),
            stamp: Arc::clone(&self.stamp),
            reaper_started: Arc::clone(&self.reaper_started),
            idle_shutdown: self.idle_shutdown,
            local: self.local.clone(),
        }
    }
}

impl RootBackend {
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self::with_spawn(Spawn::Su(program.into()))
    }

    pub fn direct(program: impl Into<PathBuf>) -> Self {
        Self::with_spawn(Spawn::Direct(program.into()))
    }

    pub fn with_spawn(spawn: Spawn) -> Self {
        RootBackend {
            conn: Arc::new(Mutex::new(Conn::new())),
            spawn,
            last_used: Arc::new(Mutex::new(None)),
            in_flight: Arc::new(AtomicUsize::new(0)),
            pending: Arc::new(Mutex::new(Vec::new())),
            stamp: Arc::new(Mutex::new(None)),
            reaper_started: Arc::new(AtomicBool::new(false)),
            idle_shutdown: IDLE_SHUTDOWN,
            local: LocalBackend::new(),
        }
    }

    /// Test seam and app tuning: how long a daemon may sit idle before it is
    /// stopped (review R23).
    pub fn with_idle_shutdown(mut self, d: Duration) -> Self {
        self.idle_shutdown = d;
        self
    }

    /// Test seam: kill the child so the next call sees a dead session.
    pub fn kill_for_test(&self) {
        self.teardown("killed for test");
    }

    /// Test seam: the pid of the current daemon, if one is running.
    pub fn daemon_pid(&self) -> Option<u32> {
        let st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        st.process.as_ref().map(|c| c.id())
    }

    /// Test seam (review 14, S1): the session generation that request ids are
    /// currently drawn from.  Ids restart at 1 in every session, so this is
    /// what tells two sessions apart.
    pub fn generation(&self) -> u64 {
        self.conn.lock().unwrap_or_else(|e| e.into_inner()).generation
    }

    /// Test seam (review 14, S1): abandon `id` as a waiter of session
    /// `generation` would.  A generation that is no longer current must be
    /// ignored, exactly as a leftover waiter of a dead daemon is.
    pub fn abandon_for_test(&self, id: u32, generation: u64) {
        self.abandon_gen(id, generation);
    }

    /// Test seam (review 14, S1): tear the session down only if it is still
    /// the one `generation` names.
    pub fn teardown_for_test(&self, generation: u64, why: &str) {
        self.teardown_gen(generation, why);
    }

    /// How many handles the daemon holds right now.  Queued closes are flushed
    /// first, so this is what the daemon really has open (review N3).
    pub fn handle_count(&self, cx: &OpCtx<'_>) -> Result<u32, FsError> {
        let (_, out, _) = self.request(OP_PING, &[], cx)?;
        Ok(Body::new(&out).u32().unwrap_or(0))
    }

    /// Paths served by the app's own uid are not root work (R10).
    ///
    /// R10 exists so files written under shared storage keep the owner, group
    /// and SELinux label of their directory instead of becoming root-owned.
    ///
    /// The two Termux prefixes used to be unconditional, which was written for
    /// the `dev` flavour: it shares uid 1000 with Termux (`android.uid.system`)
    /// and can read that home itself.  The `system` flavour does not share that
    /// uid (10251 on the phone) and cannot read it, so a local route it could
    /// not serve turned every document under `termux:` into `not-found` — the
    /// failure happened in the app process, inside the zygote mount namespace
    /// where `/data/data/com.termux` does not exist, and the daemon was never
    /// asked.  They are therefore conditional on [`termux_home_is_readable`]:
    /// green when the app can serve them, daemon otherwise.
    ///
    /// Every prefix matches on a path-segment boundary (the directory itself or
    /// below it).  A raw byte prefix also captured `/data/data/com.termux/
    /// files/homework` and `/storageX`.
    fn local_route(p: &BPath) -> bool {
        Self::local_route_with(p, termux_home_is_readable())
    }

    /// The matcher, with the Termux decision injected so tests do not depend on
    /// the host's filesystem.  Production passes
    /// [`termux_home_is_readable`] (see [`Self::local_route`]).
    fn local_route_with(p: &BPath, allow_termux_local: bool) -> bool {
        /// The app's own mounts: always local, whatever the probe says.
        const PREFIXES: &[&[u8]] = &[b"/storage", b"/sdcard", b"/mnt/user", b"/mnt/runtime"];
        /// Termux's home: local only where this process can read it.
        const TERMUX_HOMES: &[&[u8]] = &[
            b"/data/data/com.termux/files/home",
            b"/data/user/0/com.termux/files/home",
        ];
        let b = p.to_bytes();
        // `dir` itself or something below it — never a sibling that merely
        // starts with the same bytes.
        let under = |dir: &[u8]| {
            b.as_slice() == dir || (b.starts_with(dir) && b.get(dir.len()) == Some(&b'/'))
        };
        PREFIXES.iter().any(|dir| under(dir))
            || (allow_termux_local && TERMUX_HOMES.iter().any(|dir| under(dir)))
    }

    fn teardown(&self, why: &str) {
        let mut st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        teardown_locked(&mut st, why);
    }

    fn deadline(cx: &OpCtx<'_>, default: Duration) -> Instant {
        let mine = Instant::now() + default;
        match cx.deadline {
            Some(d) if d < mine => d,
            _ => mine,
        }
    }

    /// Counts this request as activity for as long as the returned guard
    /// lives, so the idle reaper cannot stop the daemon under it (S2).  Every
    /// request path takes one; the guard records the finish time on drop.
    fn activity(&self) -> Activity {
        Activity::begin(&self.in_flight, &self.last_used)
    }

    /// How many requests are inside this backend right now (test seam).
    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }

    /// One request, one reply.  The connection lock is held only while the
    /// frame is written (review P3b).
    fn request(&self, op: u8, body: &[u8], cx: &OpCtx<'_>) -> Result<(u8, Vec<u8>, u64), FsError> {
        self.exchange(op, body, cx, REQUEST_TIMEOUT, None)
    }

    fn exchange(
        &self,
        op: u8,
        body: &[u8],
        cx: &OpCtx<'_>,
        default: Duration,
        must_generation: Option<u64>,
    ) -> Result<(u8, Vec<u8>, u64), FsError> {
        let _busy = self.activity();
        cx.check()?;
        let deadline = Self::deadline(cx, default);
        let (id, rx, generation) = {
            let mut st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            match must_generation {
                Some(g) if st.generation != g || !st.alive() => return Err(session_changed()),
                Some(_) => {}
                None => self.ensure(&mut st, cx, deadline)?,
            }
            flush_pending(&self.pending, &mut st);
            let generation = st.generation;
            let (id, rx) = register(&mut st, op)?;
            if !send_frame(&mut st, id, op, body) {
                abandon_locked(&mut st, id);
                teardown_locked(&mut st, "write failed");
                return Err(died("write failed"));
            }
            (id, rx, generation)
        };
        match wait_frame(&rx, cx, deadline) {
            Ok(frame) => {
                if frame[0] == OP_ERROR {
                    // A typed refusal is an answer: the session is fine.
                    return Err(decode_error(&frame));
                }
                Ok((frame[0] & 0x7f, frame[5..].to_vec(), generation))
            }
            Err(e) => {
                // Abandon by id, but only in the session the request was sent
                // to: ids restart at 1 in every new session, so a leftover
                // waiter of a dead daemon must never cancel a request of the
                // new one (review 14, S1).
                self.abandon_gen(id, generation);
                if matches!(e.kind, FsErrorKind::Protocol(_) | FsErrorKind::Disconnected) {
                    self.teardown_gen(generation, "desynchronised");
                }
                Err(e)
            }
        }
    }

    /// Gives up on request `id` of session `generation`: drop its frames and
    /// ask that daemon to stop.  If the child has been replaced since, the id
    /// belongs to the old one and nothing is sent.
    fn abandon_gen(&self, id: u32, generation: u64) {
        let mut st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if st.generation != generation {
            return;
        }
        abandon_locked(&mut st, id);
    }

    /// Tears the session down only if it is still the one that failed.
    fn teardown_gen(&self, generation: u64, why: &str) {
        let mut st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if st.generation != generation {
            return;
        }
        teardown_locked(&mut st, why);
    }

    fn ensure(&self, st: &mut Conn, cx: &OpCtx<'_>, deadline: Instant) -> Result<(), FsError> {
        if st.alive() {
            return Ok(());
        }
        if st.process.is_some() || st.stdin.is_some() || st.router.is_some() {
            // A session that is not alive but still holds a child: its reader
            // ended while the child kept running (S4), or its stdin broke.
            // Reap it before starting a new one, so no orphan is left behind.
            teardown_locked(st, "replacing a dead session");
        }
        let program = self.spawn.program();
        let text = program.to_string_lossy().into_owned();
        // R21: the su command line must not depend on shell quoting.
        if text.is_empty()
            || !text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'.' | b'_' | b'-'))
        {
            return Err(FsError::with_message(
                FsErrorKind::InvalidName,
                format!("refusing to run a daemon path with unusual characters: {text:?}"),
            ));
        }
        if !program.exists() {
            return Err(FsError::with_message(
                FsErrorKind::NotFound,
                format!("root daemon binary missing: {}", program.display()),
            ));
        }
        // N11: the file was checked when the app configured it; check the very
        // bytes we are about to run as root, every time (not just at configure
        // time), so a replacement in between is refused instead of executed.
        self.verify_daemon_file(program)?;

        let mut cmd = match &self.spawn {
            Spawn::Su(_) => {
                let mut c = Command::new("su");
                // `exec` keeps no shell in between, so signals and EOF reach
                // the daemon itself.
                c.arg("-c").arg(format!("exec {text}"));
                c
            }
            Spawn::Direct(_) => Command::new(program),
        };
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = cmd.spawn().map_err(|e| {
            FsError::with_message(
                FsErrorKind::AccessDenied,
                format!("could not start the root daemon (su/root refused?): {e}"),
            )
        })?;
        let stdin = child.stdin.take().ok_or_else(|| died("no stdin"))?;
        let stdout = child.stdout.take().ok_or_else(|| died("no stdout"))?;
        let stderr = child.stderr.take();
        let router = Router::new();
        {
            let router = Arc::clone(&router);
            std::thread::Builder::new()
                .name("blazer-rootd-read".into())
                .spawn(move || reader_loop(stdout, router))
                .map_err(|e| FsError::with_message(FsErrorKind::Internal, e.to_string()))?;
        }
        let stderr_buf = Arc::new(Mutex::new(Vec::new()));
        if let Some(err) = stderr {
            let buf = Arc::clone(&stderr_buf);
            std::thread::Builder::new()
                .name("blazer-rootd-err".into())
                .spawn(move || stderr_loop(err, buf))
                .ok();
        }

        st.process = Some(child);
        st.stdin = Some(stdin);
        st.router = Some(router);
        st.generation = st.generation.wrapping_add(1);
        st.next_id = 1;
        // Stale closes belong to the previous child.
        self.pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();

        // Handshake.  Any failure tears the session down so the next call
        // starts fresh (R13).
        let mut body = Vec::new();
        put_u16(&mut body, PROTOCOL_VERSION);
        let (id, rx) = register(st, OP_HELLO)?;
        if !send_frame(st, id, OP_HELLO, &body) {
            teardown_locked(st, "hello write");
            return Err(died("write failed"));
        }
        match wait_frame(&rx, cx, deadline) {
            Ok(frame) if frame[0] == OP_HELLO | 0x80 => {
                let mut b = Body::new(&frame[5..]);
                let version = b.u16_le().unwrap_or(0);
                if version != PROTOCOL_VERSION {
                    teardown_locked(st, "version mismatch");
                    return Err(FsError::with_message(
                        FsErrorKind::Protocol(format!("root daemon speaks version {version}")),
                        "version mismatch",
                    ));
                }
            }
            other => {
                st.stderr = stderr_buf.lock().map(|g| g.clone()).unwrap_or_default();
                teardown_locked(st, "hello failed");
                let suffix = stderr_suffix(&st.stderr);
                let e = match other {
                    Ok(_) => FsError::with_message(
                        FsErrorKind::Protocol("root daemon refused the handshake".into()),
                        "handshake",
                    ),
                    Err(e) => e,
                };
                if e.is_interrupted() {
                    return Err(e);
                }
                return Err(FsError::with_message(e.kind.clone(), format!("{e}{suffix}")));
            }
        }

        // R22: drop temp files a previous session left behind.
        let leftovers: Vec<BPath> = std::mem::take(&mut st.unfinished);
        for path in leftovers {
            let mut body = Vec::new();
            put_blob(&mut body, &path.to_bytes());
            put_u8(&mut body, 0);
            let (id, rx) = register(st, OP_REMOVE)?;
            if send_frame(st, id, OP_REMOVE, &body) {
                let never = CancelToken::new();
                let cx = OpCtx::new(&never);
                // N14: a hung mount must not cost 30 s per leftover temp.
                let _ = wait_frame(&rx, &cx, Instant::now() + LEFTOVER_TIMEOUT);
            }
        }
        self.start_reaper();
        Ok(())
    }

    /// Size and BLAKE3 of the daemon file must not change under us (N11).
    fn verify_daemon_file(&self, program: &PathBuf) -> Result<(), FsError> {
        let bytes = std::fs::read(program).map_err(|e| {
            FsError::with_message(
                FsErrorKind::AccessDenied,
                format!("the root daemon could not be read ({}): {e}", program.display()),
            )
        })?;
        let now = DaemonStamp { size: bytes.len() as u64, hash: *blake3::hash(&bytes).as_bytes() };
        let mut slot = self.stamp.lock().unwrap_or_else(|e| e.into_inner());
        match *slot {
            None => {
                *slot = Some(now);
                Ok(())
            }
            Some(then) if then.size == now.size && then.hash == now.hash => Ok(()),
            Some(_) => Err(FsError::with_message(
                FsErrorKind::AccessDenied,
                "the root daemon file changed after the app verified it; refusing to run it \
                 as root (restart the app to re-extract and re-verify it)",
            )),
        }
    }

    /// Stops the daemon once it has been idle for `idle_shutdown` (R23).  The
    /// thread only holds weak references, so it dies with the backend.
    ///
    /// "Idle" means no request finished recently **and none is running**: a
    /// single copy, read, listing or recursive delete that takes longer than
    /// the TTL keeps the session alive (review 14, S2).
    fn start_reaper(&self) {
        if self.reaper_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let conn: Weak<Mutex<Conn>> = Arc::downgrade(&self.conn);
        let last: Weak<Mutex<Option<Instant>>> = Arc::downgrade(&self.last_used);
        let busy: Weak<AtomicUsize> = Arc::downgrade(&self.in_flight);
        let ttl = self.idle_shutdown;
        let tick = (ttl / 4).clamp(Duration::from_millis(50), Duration::from_secs(30));
        std::thread::Builder::new()
            .name("blazer-rootd-idle".into())
            .spawn(move || loop {
                std::thread::sleep(tick);
                let (Some(conn), Some(last), Some(busy)) = (conn.upgrade(), last.upgrade(), busy.upgrade()) else {
                    return;
                };
                if busy.load(Ordering::SeqCst) > 0 {
                    continue;
                }
                let idle_since = *last.lock().unwrap_or_else(|e| e.into_inner());
                let expired = idle_since.map(|t| t.elapsed() >= ttl).unwrap_or(false);
                if !expired {
                    continue;
                }
                let mut st = conn.lock().unwrap_or_else(|e| e.into_inner());
                // A request may have started between the two checks; it will
                // be blocked on this lock, so re-check before tearing down:
                // otherwise it would be killed and respawned for nothing.
                if busy.load(Ordering::SeqCst) > 0 {
                    continue;
                }
                if st.alive() {
                    teardown_locked(&mut st, "idle");
                }
            })
            .ok();
    }

    fn routed<T>(&self, p: &BPath, local: impl FnOnce(&LocalBackend) -> T) -> Option<T> {
        if Self::local_route(p) {
            Some(local(&self.local))
        } else {
            None
        }
    }
}

/// Whether this process can read Termux's home itself — the `dev` flavour
/// shares uid 1000 with Termux, the `system` flavour does not (uid 10251 on the
/// phone, where the directory is `0700 system:system`).
///
/// Probed once: the uid cannot change while the process lives, and this is on
/// the path of every `caps`/`stat`/`list` decision.  Deliberately a plain
/// `metadata`: it answers "can this process traverse to it", which is the
/// question the route asks (the dev flavour's owner bit grants read too; a
/// setup that could traverse but not read would fail the local `list` and is
/// not one we ship).
fn termux_home_is_readable() -> bool {
    static ALLOW: OnceLock<bool> = OnceLock::new();
    *ALLOW.get_or_init(|| std::fs::metadata("/data/data/com.termux/files/home").is_ok())
}

fn stderr_suffix(buf: &[u8]) -> String {
    if buf.is_empty() {
        return String::new();
    }
    let text = String::from_utf8_lossy(buf);
    format!(" ({})", text.trim().chars().take(200).collect::<String>())
}

/// Registers one request id and returns its reply channel.
fn register(st: &mut Conn, op: u8) -> Result<(u32, Receiver<Vec<u8>>), FsError> {
    let id = st.next_id;
    st.next_id = st.next_id.wrapping_add(1).max(1);
    match st.router.as_ref() {
        Some(router) => match router.register(id, op) {
            Some(rx) => Ok((id, rx)),
            None => Err(died("the connection's reader has ended")),
        },
        None => Err(died("no daemon")),
    }
}

fn send_frame(st: &mut Conn, id: u32, op: u8, body: &[u8]) -> bool {
    let mut payload = Vec::with_capacity(5 + body.len());
    put_u8(&mut payload, op);
    put_u32(&mut payload, id);
    payload.extend_from_slice(body);
    st.stdin
        .as_mut()
        .map(|s| write_frame(s, &payload).is_ok())
        .unwrap_or(false)
}

/// Marks `id` abandoned and asks the daemon to stop working on it.  Both steps
/// are best effort: the id is never reused, so a late cancel is harmless.
fn abandon_locked(st: &mut Conn, id: u32) {
    if let Some(router) = st.router.as_ref() {
        router.abandon(id);
    }
    if st.alive() {
        let mut body = Vec::new();
        put_u32(&mut body, id);
        let _ = send_frame(st, 0, OP_CANCEL, &body);
    }
}

/// Waits for one frame of this request.  Cancellation and the deadline are
/// polled, so a stuck daemon never pins the caller for longer than its own
/// deadline.
fn wait_frame(rx: &Receiver<Vec<u8>>, cx: &OpCtx<'_>, deadline: Instant) -> Result<Vec<u8>, FsError> {
    loop {
        if cx.cancel.is_cancelled() {
            return Err(FsError::interrupted());
        }
        if Instant::now() >= deadline {
            return Err(FsError::with_message(
                FsErrorKind::Timeout,
                "the root daemon did not answer in time",
            ));
        }
        match rx.recv_timeout(CANCEL_POLL) {
            Ok(frame) if frame.len() >= 5 => return Ok(frame),
            Ok(_) => {
                return Err(FsError::with_message(
                    FsErrorKind::Protocol("short reply".into()),
                    "short reply",
                ))
            }
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                return Err(died("the root daemon closed the connection"))
            }
        }
    }
}

/// Tears a session down: close stdin first (the daemon sees EOF, stops what it
/// is doing and exits), then wait a bounded time.  Never waits forever on a
/// child we cannot signal (a root child refuses SIGKILL from uid 1000) — R4.
fn teardown_locked(st: &mut Conn, _why: &str) {
    st.stdin = None;
    if let Some(router) = st.router.take() {
        router.close();
    }
    if let Some(mut child) = st.process.take() {
        let _ = child.kill();
        let start = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if start.elapsed() < REAP_WAIT => std::thread::sleep(Duration::from_millis(10)),
                _ => break,
            }
        }
    }
    st.generation = st.generation.wrapping_add(1);
    st.next_id = 1;
    st.unfinished.clear();
}

fn died(msg: &str) -> FsError {
    FsError::with_message(FsErrorKind::Disconnected, format!("root daemon: {msg}"))
}

fn session_changed() -> FsError {
    FsError::with_message(
        FsErrorKind::Disconnected,
        "the root daemon was restarted; this handle belongs to the old session",
    )
}

fn protocol(what: &str) -> FsError {
    FsError::with_message(FsErrorKind::Protocol(what.into()), what)
}

fn decode_error(frame: &[u8]) -> FsError {
    let mut b = Body::new(&frame[5..]);
    let code = b.u32().unwrap_or(FsErrorKind::Internal.code() as u32) as i32;
    let msg = b
        .blob()
        .map(|s| String::from_utf8_lossy(s).into_owned())
        .unwrap_or_default();
    let path = b.blob().and_then(|p| BPath::parse(p).ok());
    FsError::at(kind_from_code(code), path).message(msg)
}

/// The stable codes of `FsErrorKind::code`, decoded without touching fs-types.
fn kind_from_code(code: i32) -> FsErrorKind {
    match code {
        1 => FsErrorKind::NotFound,
        2 => FsErrorKind::Exists,
        3 => FsErrorKind::NotDir,
        4 => FsErrorKind::IsDir,
        5 => FsErrorKind::NotEmpty,
        6 => FsErrorKind::AccessDenied,
        7 => FsErrorKind::ReadOnly,
        8 => FsErrorKind::CrossDevice,
        9 => FsErrorKind::InvalidName,
        10 => FsErrorKind::Loop,
        11 => FsErrorKind::NoSpace,
        12 => FsErrorKind::NotSupported,
        13 => FsErrorKind::PasswordRequired,
        14 => FsErrorKind::AuthFailed,
        16 => FsErrorKind::Timeout,
        17 => FsErrorKind::Interrupted,
        18 => FsErrorKind::Disconnected,
        19 => FsErrorKind::Protocol("daemon".into()),
        20 => FsErrorKind::Io { errno: 0 },
        21 => FsErrorKind::EntryUnreadable,
        23 => FsErrorKind::Busy,
        24 => FsErrorKind::HostKeyChanged { fingerprint: String::new() },
        _ => FsErrorKind::Internal,
    }
}

impl Drop for RootBackend {
    fn drop(&mut self) {
        if Arc::strong_count(&self.conn) == 1 {
            let mut st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            flush_pending(&self.pending, &mut st);
            if st.alive() {
                let _ = send_frame(&mut st, 0, OP_BYE, &[]);
            }
            teardown_locked(&mut st, "drop");
        }
    }
}

// ---------------------------------------------------------------------------
// Backend impl

impl Backend for RootBackend {
    fn caps(&self, at: &BPath) -> Caps {
        if Self::local_route(at) {
            return self.local.caps(at);
        }
        // Only what the daemon really implements (review R20): no XATTR,
        // SELINUX or NATIVE_WATCH.
        let mut c = Caps::empty();
        for bit in [
            Caps::SYMLINKS,
            Caps::HARDLINKS,
            Caps::POSIX_MODE,
            Caps::OWNERSHIP,
            Caps::SET_MTIME,
            Caps::SET_ATIME,
            Caps::RANDOM_READ,
            Caps::RANDOM_WRITE,
            Caps::TRUNCATE_NONZERO,
            Caps::RENAME_REPLACES,
            Caps::RENAME_NOREPLACE,
            Caps::SEEKABLE,
        ] {
            c = Caps(c.0 | bit.0);
        }
        c
    }

    fn stat(&self, p: &BPath, follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        if let Some(r) = self.routed(p, |l| l.stat(p, follow, cx)) {
            return r;
        }
        let mut body = Vec::new();
        put_blob(&mut body, &p.to_bytes());
        put_u8(&mut body, follow as u8);
        let (_, out, _) = self.request(OP_STAT, &body, cx)?;
        decode_stat(&out).ok_or_else(|| protocol("stat"))
    }

    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> std::ops::ControlFlow<()>,
    ) -> Result<(), FsError> {
        if let Some(r) = self.routed(dir, |l| l.list(dir, cx, sink)) {
            return r;
        }
        let _busy = self.activity();
        cx.check()?;
        let mut body = Vec::new();
        put_blob(&mut body, &dir.to_bytes());
        let (id, rx, generation) = {
            let mut st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let deadline = Self::deadline(cx, LIST_TIMEOUT);
            self.ensure(&mut st, cx, deadline)?;
            flush_pending(&self.pending, &mut st);
            let generation = st.generation;
            let (id, rx) = register(&mut st, OP_LIST)?;
            if !send_frame(&mut st, id, OP_LIST, &body) {
                teardown_locked(&mut st, "list write");
                return Err(died("write failed"));
            }
            (id, rx, generation)
        };
        let mut result = Ok(());
        let mut unfinished_stream = false;
        loop {
            let deadline = Self::deadline(cx, LIST_TIMEOUT);
            let frame = match wait_frame(&rx, cx, deadline) {
                Ok(f) => f,
                Err(e) => {
                    result = Err(e);
                    unfinished_stream = true;
                    break;
                }
            };
            if frame[0] == OP_ERROR {
                result = Err(decode_error(&frame));
                break;
            }
            let mut b = Body::new(&frame[5..]);
            let more = b.u8().unwrap_or(0) != 0;
            let count = b.u32().unwrap_or(0);
            let mut broke = false;
            for _ in 0..count {
                let Some(entry) = decode_entry(&mut b) else {
                    result = Err(protocol("entry"));
                    break;
                };
                if sink(entry).is_break() {
                    broke = true;
                    break;
                }
            }
            if result.is_err() {
                unfinished_stream = true;
                break;
            }
            if broke {
                // The caller wants no more: drop the rest of this listing by
                // id instead of reading (or tearing the session down for) it.
                unfinished_stream = more;
                break;
            }
            if !more {
                break;
            }
        }
        if unfinished_stream {
            self.abandon_gen(id, generation);
        }
        result
    }

    fn read_link(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        if let Some(r) = self.routed(p, |l| l.read_link(p, cx)) {
            return r;
        }
        let mut body = Vec::new();
        put_blob(&mut body, &p.to_bytes());
        let (_, out, _) = self.request(OP_READLINK, &body, cx)?;
        let mut b = Body::new(&out);
        Ok(b.blob().map(|s| s.to_vec()).unwrap_or_default())
    }

    fn open_read(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        if let Some(r) = self.routed(p, |l| l.open_read(p, cx)) {
            return r;
        }
        let mut body = Vec::new();
        put_blob(&mut body, &p.to_bytes());
        // N10: the generation comes from the same reply that carried the
        // handle, not from a second lock (which a restart could slip into).
        let (_, out, generation) = self.request(OP_OPEN_READ, &body, cx)?;
        let mut b = Body::new(&out);
        let handle = b.u32().ok_or_else(|| protocol("handle"))?;
        let size = self.stat(p, true, cx).ok().map(|s| s.size);
        Ok(Box::new(RootRead {
            conn: Arc::clone(&self.conn),
            pending: Arc::clone(&self.pending),
            in_flight: Arc::clone(&self.in_flight),
            last_used: Arc::clone(&self.last_used),
            handle,
            generation,
            size,
            seq: 0,
            cancel: cx.cancel.clone(),
        }))
    }

    fn open_write(
        &self,
        p: &BPath,
        o: WriteOpts,
        cx: &OpCtx<'_>,
    ) -> Result<Box<dyn WriteHandle>, FsError> {
        if let Some(r) = self.routed(p, |l| l.open_write(p, o, cx)) {
            return r;
        }
        let mut body = Vec::new();
        put_blob(&mut body, &p.to_bytes());
        encode_write_opts(&mut body, &o);
        let (_, out, generation) = self.request(OP_OPEN_WRITE, &body, cx)?;
        let mut b = Body::new(&out);
        let handle = b.u32().ok_or_else(|| protocol("handle"))?;
        if !o.in_place {
            // A *new* target: if this session dies before `finish`, the next
            // session treats the path as a leftover temp and removes it (R22).
            // An in-place write names a file that existed before this handle,
            // so it must never enter that list.
            let mut st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            st.unfinished.push(p.clone());
        }
        Ok(Box::new(RootWrite {
            conn: Arc::clone(&self.conn),
            pending: Arc::clone(&self.pending),
            in_flight: Arc::clone(&self.in_flight),
            last_used: Arc::clone(&self.last_used),
            handle,
            generation,
            path: p.clone(),
            append: o.append,
            in_place: o.in_place,
            written: 0,
            hash: blake3::Hasher::new(),
            finished: false,
            cancel: cx.cancel.clone(),
        }))
    }

    fn mkdir(&self, p: &BPath, mode: Option<u32>, cx: &OpCtx<'_>) -> Result<(), FsError> {
        if let Some(r) = self.routed(p, |l| l.mkdir(p, mode, cx)) {
            return r;
        }
        let mut body = Vec::new();
        put_blob(&mut body, &p.to_bytes());
        put_u32(&mut body, mode.unwrap_or(u32::MAX));
        self.request(OP_MKDIR, &body, cx).map(|_| ())
    }

    fn remove(&self, p: &BPath, is_dir: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        if let Some(r) = self.routed(p, |l| l.remove(p, is_dir, cx)) {
            return r;
        }
        let mut body = Vec::new();
        put_blob(&mut body, &p.to_bytes());
        put_u8(&mut body, is_dir as u8);
        self.request(OP_REMOVE, &body, cx).map(|_| ())
    }

    fn remove_tree(
        &self,
        p: &BPath,
        cx: &OpCtx<'_>,
        on_error: &mut dyn FnMut(&BPath, &FsError) -> TreeErrorAction,
        on_removed: &mut dyn FnMut(&BPath),
    ) -> Result<(), FsError> {
        if let Some(r) = self.routed(p, |l| l.remove_tree(p, cx, on_error, on_removed)) {
            return r;
        }
        remove_tree_inner(self, p, cx, on_error, on_removed, MAX_TREE_RETRIES)
    }

    fn remove_dir_checked(
        &self,
        p: &BPath,
        expected: Option<fs_types::FileKey>,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        if let Some(r) = self.routed(p, |l| l.remove_dir_checked(p, expected, cx)) {
            return r;
        }
        let mut body = Vec::new();
        put_blob(&mut body, &p.to_bytes());
        match expected {
            Some(k) => {
                put_u8(&mut body, 1);
                put_u64(&mut body, k.a);
                put_u64(&mut body, k.b);
            }
            None => put_u8(&mut body, 0),
        }
        self.request(OP_REMOVE_DIR_CHECKED, &body, cx).map(|_| ())
    }

    fn rename(&self, from: &BPath, to: &BPath, f: RenameFlags, cx: &OpCtx<'_>) -> Result<(), FsError> {
        let from_local = Self::local_route(from);
        let to_local = Self::local_route(to);
        if from_local != to_local {
            // A rename across the boundary is a copy+remove in the caller; do
            // not silently rename through a different backend.
            return Err(FsError::at(FsErrorKind::CrossDevice, Some(to.clone())));
        }
        if from_local {
            return self.local.rename(from, to, f, cx);
        }
        let mut body = Vec::new();
        put_blob(&mut body, &from.to_bytes());
        put_blob(&mut body, &to.to_bytes());
        put_u8(&mut body, f.no_replace as u8);
        self.request(OP_RENAME, &body, cx).map(|_| ())
    }

    fn copy_native(
        &self,
        _from: &BPath,
        _to: &BPath,
        _o: &CopyOpts,
        _cx: &OpCtx<'_>,
        _prog: &mut dyn FnMut(u64),
    ) -> Result<NativeCopy, FsError> {
        Ok(NativeCopy::Unsupported)
    }

    fn set_attrs(&self, p: &BPath, a: &SetAttrs, follow: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        if let Some(r) = self.routed(p, |l| l.set_attrs(p, a, follow, cx)) {
            return r;
        }
        let mut attrs = a.clone();
        // R19: no setuid/setgid when ownership is not preserved.
        if attrs.uid.is_none() {
            if let Some(m) = attrs.mode {
                attrs.mode = Some(strip_suid(m));
            }
        }
        let mut body = Vec::new();
        put_blob(&mut body, &p.to_bytes());
        put_u8(&mut body, follow as u8);
        encode_attrs(&mut body, &attrs);
        self.request(OP_SETATTRS, &body, cx).map(|_| ())
    }

    fn statfs(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<FsInfo, FsError> {
        if let Some(r) = self.routed(p, |l| l.statfs(p, cx)) {
            return r;
        }
        let mut body = Vec::new();
        put_blob(&mut body, &p.to_bytes());
        let (_, out, _) = self.request(OP_STATFS, &body, cx)?;
        let mut b = Body::new(&out);
        Ok(FsInfo {
            block_size: b.u64().unwrap_or(0),
            total_bytes: b.u64().unwrap_or(0),
            free_bytes: b.u64().unwrap_or(0),
            available_bytes: b.u64().unwrap_or(0),
            total_inodes: b.u64().unwrap_or(0),
            free_inodes: b.u64().unwrap_or(0),
            read_only: b.u8().unwrap_or(0) != 0,
        })
    }

    fn symlink(&self, target: &[u8], link: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        if let Some(r) = self.routed(link, |l| l.symlink(target, link, cx)) {
            return r;
        }
        let mut body = Vec::new();
        put_blob(&mut body, target);
        put_blob(&mut body, &link.to_bytes());
        self.request(OP_SYMLINK, &body, cx).map(|_| ())
    }

    fn hard_link(&self, existing: &BPath, link: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        if Self::local_route(existing) != Self::local_route(link) {
            return Err(FsError::at(FsErrorKind::CrossDevice, Some(link.clone())));
        }
        if let Some(r) = self.routed(link, |l| l.hard_link(existing, link, cx)) {
            return r;
        }
        let mut body = Vec::new();
        put_blob(&mut body, &existing.to_bytes());
        put_blob(&mut body, &link.to_bytes());
        self.request(OP_LINK, &body, cx).map(|_| ())
    }

    fn sync_dir(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        if let Some(r) = self.routed(p, |l| l.sync_dir(p, cx)) {
            return r;
        }
        let mut body = Vec::new();
        put_blob(&mut body, &p.to_bytes());
        self.request(OP_SYNC_DIR, &body, cx).map(|_| ())
    }

    fn write_beneath(
        &self,
        root: &BPath,
        segments: &[Vec<u8>],
        kind: FileKind,
        mode: Option<u32>,
        link_target: Option<&[u8]>,
        replace: bool,
        reader: Option<&mut dyn Read>,
        cx: &OpCtx<'_>,
        prog: &mut dyn FnMut(u64),
    ) -> Result<(), FsError> {
        if segments.is_empty() {
            return Err(FsError::invalid_name("empty segments"));
        }
        let mut full = root.clone();
        for s in segments {
            full = full.join(s)?;
        }
        if Self::local_route(&full) {
            return self.local.write_beneath(
                root, segments, kind, mode, link_target, replace, reader, cx, prog,
            );
        }
        match kind {
            FileKind::Dir => {
                let mut body = Vec::new();
                put_blob(&mut body, &root.to_bytes());
                put_u32(&mut body, segments.len() as u32);
                for s in segments {
                    put_blob(&mut body, s);
                }
                put_u32(&mut body, mode.unwrap_or(u32::MAX));
                self.request(OP_MKDIR_BENEATH, &body, cx).map(|_| ())
            }
            FileKind::Symlink => {
                let Some(target) = link_target else {
                    return Err(FsError::invalid_name("symlink without a target"));
                };
                let mut body = Vec::new();
                put_blob(&mut body, &root.to_bytes());
                put_u32(&mut body, segments.len() as u32);
                for s in segments {
                    put_blob(&mut body, s);
                }
                put_blob(&mut body, target);
                put_u8(&mut body, replace as u8);
                self.request(OP_SYMLINK_BENEATH, &body, cx).map(|_| ())
            }
            FileKind::File => {
                let Some(reader) = reader else {
                    return Err(FsError::invalid_name("file without a reader"));
                };
                // Parents first, then a temp name + rename when replacing, so
                // the published file is never partial.
                if segments.len() > 1 {
                    let mut body = Vec::new();
                    put_blob(&mut body, &root.to_bytes());
                    put_u32(&mut body, (segments.len() - 1) as u32);
                    for s in &segments[..segments.len() - 1] {
                        put_blob(&mut body, s);
                    }
                    put_u32(&mut body, mode.unwrap_or(u32::MAX));
                    self.request(OP_MKDIR_BENEATH, &body, cx)?;
                }
                let temp_name = format!(".blazer-tmp-{}-{}", std::process::id(), cx_check_nanos());
                let temp_bpath = full
                    .parent()
                    .map(|p| p.join(temp_name.as_bytes()))
                    .transpose()?;
                let write_path = if replace {
                    temp_bpath.clone().unwrap_or_else(|| full.clone())
                } else {
                    full.clone()
                };
                let opts = WriteOpts {
                    create: Create::Exclusive,
                    truncate: true,
                    append: false,
                    mode,
                    in_place: false,
                };
                let mut handle = self.open_write(&write_path, opts, cx)?;
                let mut buf = vec![0u8; CHUNK];
                loop {
                    cx.check()?;
                    let n = reader.read(&mut buf).map_err(|e| {
                        FsError::with_message(
                            FsErrorKind::Io { errno: e.raw_os_error().unwrap_or(0) },
                            e.to_string(),
                        )
                    })?;
                    if n == 0 {
                        break;
                    }
                    handle.write_all(&buf[..n]).map_err(|e| {
                        FsError::with_message(
                            FsErrorKind::Io { errno: e.raw_os_error().unwrap_or(0) },
                            e.to_string(),
                        )
                    })?;
                    prog(n as u64);
                }
                handle.finish()?;
                if replace {
                    if let Some(temp) = temp_bpath {
                        self.rename(&temp, &full, RenameFlags { no_replace: false }, cx)?;
                    }
                }
                Ok(())
            }
            other => Err(FsError::with_message(
                FsErrorKind::NotSupported,
                format!("cannot create a {other:?}"),
            )),
        }
    }

    fn last_used(&self) -> Option<Instant> {
        *self.last_used.lock().unwrap_or_else(|e| e.into_inner())
    }
}

fn cx_check_nanos() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Handles

struct RootRead {
    conn: Arc<Mutex<Conn>>,
    pending: Arc<Mutex<Vec<Pending>>>,
    /// S2: a chunk read is activity like any other request.
    in_flight: Arc<AtomicUsize>,
    last_used: Arc<Mutex<Option<Instant>>>,
    handle: u32,
    generation: u64,
    size: Option<u64>,
    seq: u64,
    /// The job's own token, so a chunk read obeys Cancel (review N8).
    cancel: CancelToken,
}

impl RootRead {
    fn request_at(&mut self, offset: u64, len: usize) -> Result<Vec<u8>, FsError> {
        let _busy = Activity::begin(&self.in_flight, &self.last_used);
        if self.cancel.is_cancelled() {
            return Err(FsError::interrupted());
        }
        let mut body = Vec::with_capacity(16);
        put_u32(&mut body, self.handle);
        put_u64(&mut body, offset);
        put_u32(&mut body, len as u32);
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let (id, rx) = {
            let mut st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            if st.generation != self.generation || !st.alive() {
                return Err(session_changed());
            }
            flush_pending(&self.pending, &mut st);
            let (id, rx) = register(&mut st, OP_READ)?;
            if !send_frame(&mut st, id, OP_READ, &body) {
                teardown_locked(&mut st, "read write");
                return Err(died("write failed"));
            }
            (id, rx)
        };
        let cx = OpCtx::new(&self.cancel);
        match wait_frame(&rx, &cx, deadline) {
            Ok(frame) if frame[0] == OP_ERROR => {
                // Not a dead session: the handle is bad, and the caller learns
                // which way it failed.
                Err(decode_error(&frame))
            }
            Ok(frame) => Ok(frame[5..].to_vec()),
            Err(e) => {
                // Abandon only this chunk: the session and every other root
                // job survive a stuck read (N8).
                let mut st = self.conn.lock().unwrap_or_else(|g| g.into_inner());
                if st.generation == self.generation {
                    abandon_locked(&mut st, id);
                }
                Err(e)
            }
        }
    }
}

impl Read for RootRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let want = buf.len().min(CHUNK);
        let out = self
            .request_at(self.seq, want)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        let n = out.len().min(buf.len());
        buf[..n].copy_from_slice(&out[..n]);
        self.seq += n as u64;
        Ok(n)
    }
}

impl ReadHandle for RootRead {
    fn size(&self) -> Option<u64> {
        self.size
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let want = buf.len().min(CHUNK);
        let out = self
            .request_at(offset, want)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
        let n = out.len().min(buf.len());
        buf[..n].copy_from_slice(&out[..n]);
        Ok(n)
    }
}

impl Drop for RootRead {
    fn drop(&mut self) {
        // N3: the CLOSE is queued, never skipped.  If the connection is busy
        // the close waits for the next request instead of leaking the handle
        // into the daemon's table.
        {
            let mut q = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            q.push(Pending {
                generation: self.generation,
                op: OP_CLOSE_READ,
                body: close_body(self.handle),
            });
        }
        if let Ok(mut st) = self.conn.try_lock() {
            flush_pending(&self.pending, &mut st);
        }
    }
}

struct RootWrite {
    conn: Arc<Mutex<Conn>>,
    pending: Arc<Mutex<Vec<Pending>>>,
    /// S2: a chunk write is activity like any other request.
    in_flight: Arc<AtomicUsize>,
    last_used: Arc<Mutex<Option<Instant>>>,
    handle: u32,
    generation: u64,
    path: BPath,
    /// Opened with `O_APPEND` in the daemon.  Linux `pwrite` appends on such
    /// a file regardless of the offset, so a positional write cannot be honest.
    append: bool,
    /// The target existed before this handle and is modified in place.  An
    /// unfinished handle must then only close, never remove (see
    /// [`WriteOpts::in_place`] and `Drop` below).
    in_place: bool,
    written: u64,
    hash: blake3::Hasher,
    finished: bool,
    /// The job's own token, so a chunk write obeys Cancel (review N8).
    cancel: CancelToken,
}

impl RootWrite {
    /// One chunk over the wire.  `offset` selects `OP_WRITE_AT` (positional,
    /// the daemon's sequential cursor is untouched); `None` is `OP_WRITE`,
    /// which writes at that cursor.  The reply is checked only for an error;
    /// the accepted count is the number of bytes sent, because the daemon
    /// writes all of them or fails.
    fn send_chunk(&mut self, op: u8, offset: Option<u64>, buf: &[u8]) -> std::io::Result<usize> {
        let _busy = Activity::begin(&self.in_flight, &self.last_used);
        if self.cancel.is_cancelled() {
            return Err(cancelled_io());
        }
        let n = buf.len().min(CHUNK);
        let mut body = Vec::with_capacity(4 + 8 + n);
        put_u32(&mut body, self.handle);
        if let Some(off) = offset {
            put_u64(&mut body, off);
        }
        body.extend_from_slice(&buf[..n]);
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let (id, rx) = {
            let mut st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            if st.generation != self.generation || !st.alive() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::BrokenPipe,
                    "the root daemon was restarted; this write handle is from the old session",
                ));
            }
            flush_pending(&self.pending, &mut st);
            let (id, rx) = register(&mut st, op)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e.to_string()))?;
            if !send_frame(&mut st, id, op, &body) {
                teardown_locked(&mut st, "write write");
                return Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "write failed"));
            }
            (id, rx)
        };
        let cx = OpCtx::new(&self.cancel);
        match wait_frame(&rx, &cx, deadline) {
            Ok(frame) if frame[0] == OP_ERROR => {
                let e = decode_error(&frame);
                return Err(std::io::Error::new(std::io::ErrorKind::Other, e.to_string()));
            }
            Ok(_) => {}
            Err(e) => {
                let mut st = self.conn.lock().unwrap_or_else(|g| g.into_inner());
                if st.generation == self.generation {
                    abandon_locked(&mut st, id);
                }
                return Err(std::io::Error::new(std::io::ErrorKind::Other, e.to_string()));
            }
        }
        self.hash.update(&buf[..n]);
        self.written += n as u64;
        Ok(n)
    }
}

impl Write for RootWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.send_chunk(OP_WRITE, None, buf)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl WriteHandle for RootWrite {
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> std::io::Result<usize> {
        if self.append {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Unsupported,
                "positional write on an O_APPEND handle",
            ));
        }
        self.send_chunk(OP_WRITE_AT, Some(offset), buf)
    }

    fn finish(mut self: Box<Self>) -> Result<(), FsError> {
        let _busy = Activity::begin(&self.in_flight, &self.last_used);
        let mut body = Vec::new();
        put_u32(&mut body, self.handle);
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let (id, rx) = {
            let mut st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            if st.generation != self.generation || !st.alive() {
                return Err(session_changed());
            }
            flush_pending(&self.pending, &mut st);
            // The path leaves the crash-recovery list *before* the frame goes
            // out: a concurrent teardown must never make the next session
            // delete a file this one published.  The safe direction is a
            // leftover temp, not a lost file.
            if let Some(pos) = st.unfinished.iter().position(|p| p == &self.path) {
                st.unfinished.remove(pos);
            }
            let (id, rx) = register(&mut st, OP_FINISH)?;
            if !send_frame(&mut st, id, OP_FINISH, &body) {
                teardown_locked(&mut st, "finish write");
                return Err(died("write failed"));
            }
            (id, rx)
        };
        let cx = OpCtx::new(&self.cancel);
        let frame = match wait_frame(&rx, &cx, deadline) {
            Ok(frame) if frame[0] == OP_ERROR => return Err(decode_error(&frame)),
            Ok(frame) => frame,
            Err(e) => {
                let mut st = self.conn.lock().unwrap_or_else(|g| g.into_inner());
                if st.generation == self.generation {
                    abandon_locked(&mut st, id);
                }
                return Err(e);
            }
        };
        let mut b = Body::new(&frame[5..]);
        let size = b.u64().unwrap_or(u64::MAX);
        let hash = b.take(32).map(|s| s.to_vec()).unwrap_or_default();
        self.finished = true;
        let mine = self.hash.clone().finalize();
        if size != self.written || hash != mine.as_bytes() {
            return Err(FsError::with_message(
                FsErrorKind::Protocol(format!(
                    "the daemon wrote {size} bytes (hash {}) but {} were sent (hash {})",
                    hex(&hash),
                    self.written,
                    hex(mine.as_bytes())
                )),
                "destination verification failed",
            ));
        }
        Ok(())
    }

    fn sync(&mut self) -> Result<(), FsError> {
        let _busy = Activity::begin(&self.in_flight, &self.last_used);
        if self.cancel.is_cancelled() {
            return Err(FsError::interrupted());
        }
        let mut body = Vec::new();
        put_u32(&mut body, self.handle);
        let deadline = Instant::now() + REQUEST_TIMEOUT;
        let (id, rx) = {
            let mut st = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            if st.generation != self.generation || !st.alive() {
                return Err(session_changed());
            }
            flush_pending(&self.pending, &mut st);
            let (id, rx) = register(&mut st, OP_SYNC)?;
            if !send_frame(&mut st, id, OP_SYNC, &body) {
                teardown_locked(&mut st, "sync write");
                return Err(died("write failed"));
            }
            (id, rx)
        };
        let cx = OpCtx::new(&self.cancel);
        match wait_frame(&rx, &cx, deadline) {
            Ok(frame) if frame[0] == OP_ERROR => Err(decode_error(&frame)),
            Ok(_) => Ok(()),
            Err(e) => {
                let mut st = self.conn.lock().unwrap_or_else(|g| g.into_inner());
                if st.generation == self.generation {
                    abandon_locked(&mut st, id);
                }
                Err(e)
            }
        }
    }
}

impl Drop for RootWrite {
    fn drop(&mut self) {
        {
            let mut q = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            q.push(Pending {
                generation: self.generation,
                op: OP_CLOSE_WRITE,
                body: close_body(self.handle),
            });
            if !self.finished && !self.in_place {
                // R22: an aborted *new* target leaves no partial file behind.
                // The remove is queued with the close, so a busy daemon cannot
                // make us skip either of them (N3).
                //
                // An in-place handle is the exception: `self.path` is a file the
                // caller already had, and dropping the handle (or failing to
                // finish) must never delete it.  Provider write modes set
                // `WriteOpts::in_place` for exactly this.
                let mut body = Vec::new();
                put_blob(&mut body, &self.path.to_bytes());
                put_u8(&mut body, 0);
                q.push(Pending { generation: self.generation, op: OP_REMOVE, body });
            }
        }
        if let Ok(mut st) = self.conn.try_lock() {
            flush_pending(&self.pending, &mut st);
        }
    }
}

/// A cancelled handle operation.  Never `ErrorKind::Interrupted`: `write_all`
/// retries that kind without end (fs-backend's H1 rule), so a cancel there
/// would spin forever.  The engine maps this marker to `Interrupted`.
fn cancelled_io() -> std::io::Error {
    std::io::Error::other("blazer-cancelled")
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes.iter().take(8) {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

/// The recursive delete: one `OP_REMOVE_TREE` whose progress is streamed.
/// Failed entries are handed to the caller's `on_error`, and a `Retry` answer
/// is honoured by walking that path again once the stream is closed (a nested
/// request must not be issued while the daemon is still sending this one —
/// review N14).
fn remove_tree_inner(
    be: &RootBackend,
    p: &BPath,
    cx: &OpCtx<'_>,
    on_error: &mut dyn FnMut(&BPath, &FsError) -> TreeErrorAction,
    on_removed: &mut dyn FnMut(&BPath),
    retries_left: usize,
) -> Result<(), FsError> {
        let _busy = be.activity();
        cx.check()?;
        let mut body = Vec::new();
        put_blob(&mut body, &p.to_bytes());
        let (id, rx, generation) = {
            let mut st = be.conn.lock().unwrap_or_else(|e| e.into_inner());
            let deadline = RootBackend::deadline(cx, LIST_TIMEOUT);
            be.ensure(&mut st, cx, deadline)?;
            flush_pending(&be.pending, &mut st);
            let generation = st.generation;
            let (id, rx) = register(&mut st, OP_REMOVE_TREE)?;
            if !send_frame(&mut st, id, OP_REMOVE_TREE, &body) {
                teardown_locked(&mut st, "remove_tree write");
                return Err(died("write failed"));
            }
            (id, rx, generation)
        };
        let mut result = Ok(());
        let mut abandon_id = false;
        let mut retry: Vec<BPath> = Vec::new();
        loop {
            let deadline = RootBackend::deadline(cx, LIST_TIMEOUT);
            let frame = match wait_frame(&rx, cx, deadline) {
                Ok(f) => f,
                Err(e) => {
                    result = Err(e);
                    abandon_id = true;
                    break;
                }
            };
            if frame[0] == OP_ERROR {
                result = Err(decode_error(&frame));
                break;
            }
            let mut b = Body::new(&frame[5..]);
            let more = b.u8().unwrap_or(0) != 0;
            let kind = b.u8().unwrap_or(0);
            let path = b.blob().and_then(|x| BPath::parse(x).ok());
            let msg = b
                .blob()
                .map(|s| String::from_utf8_lossy(s).into_owned())
                .unwrap_or_default();
            let code = b
                .u32()
                .map(|c| kind_from_code(c as i32))
                .unwrap_or(FsErrorKind::EntryUnreadable);
            match kind {
                // 1 = removed, 3 = removed because it was a file.
                1 | 3 => {
                    if let Some(path) = path {
                        on_removed(&path);
                    }
                }
                // 2 = this entry failed; the kind is the daemon's real error,
                // not a blanket EntryUnreadable (N14).
                2 => {
                    if let Some(path) = path {
                        let e = FsError::at(code, Some(path.clone())).message(msg);
                        if on_error(&path, &e) == TreeErrorAction::Retry {
                            retry.push(path);
                        }
                    }
                }
                _ => {}
            }
            if !more {
                break;
            }
        }
        if abandon_id {
            be.abandon_gen(id, generation);
        }
        if result.is_err() {
            return result;
        }
        if retries_left > 0 {
            for path in retry.into_iter().take(MAX_TREE_RETRIES) {
                cx.check()?;
                let _ = remove_tree_inner(be, &path, cx, on_error, on_removed, retries_left - 1);
            }
        }
    result
}

// ---------------------------------------------------------------------------
// Routing (R10)

#[cfg(test)]
mod tests {
    use super::*;

    fn p(path: &str) -> BPath {
        BPath::parse(path.as_bytes()).expect("path")
    }

    #[test]
    fn termux_home_is_local_only_when_the_probe_allows_it() {
        // The `system` flavour cannot read it, so every request must go to the
        // daemon: that is the phone defect (uid 10251, zygote mount namespace).
        for home in [
            "/data/data/com.termux/files/home",
            "/data/user/0/com.termux/files/home",
        ] {
            assert!(
                RootBackend::local_route_with(&p(home), true),
                "{home} is local for the dev flavour"
            );
            assert!(
                !RootBackend::local_route_with(&p(home), false),
                "{home} must go to the daemon where the app cannot read it"
            );
        }
    }

    #[test]
    fn termux_route_matches_on_a_segment_boundary() {
        // A sibling that only shares the leading bytes is not Termux home.
        assert!(!RootBackend::local_route_with(
            &p("/data/data/com.termux/files/homework"),
            true
        ));
        assert!(!RootBackend::local_route_with(
            &p("/data/data/com.termux/files/homework"),
            false
        ));
        // Anything below it follows the probe.
        assert!(RootBackend::local_route_with(
            &p("/data/data/com.termux/files/home/x"),
            true
        ));
        assert!(!RootBackend::local_route_with(
            &p("/data/data/com.termux/files/home/x"),
            false
        ));
        // The parent is not Termux home either.
        assert!(!RootBackend::local_route_with(
            &p("/data/data/com.termux/files"),
            true
        ));
        assert!(!RootBackend::local_route_with(
            &p("/data/data/com.termux"),
            true
        ));
    }

    #[test]
    fn shared_storage_routes_stay_local_whatever_the_probe_says() {
        for path in [
            "/storage",
            "/storage/self",
            "/storage/emulated/0",
            "/storage/emulated/0/DCIM/x.jpg",
            "/sdcard",
            "/sdcard/x",
            "/mnt/user/0/x",
            "/mnt/runtime/default/x",
        ] {
            assert!(RootBackend::local_route_with(&p(path), true), "{path}");
            assert!(RootBackend::local_route_with(&p(path), false), "{path}");
        }
    }

    #[test]
    fn shared_storage_is_not_matched_by_a_bare_byte_prefix() {
        // `/storageX` is a different path, and the daemon owns everything that
        // is not one of the app's own mounts.
        assert!(!RootBackend::local_route_with(&p("/storageX"), false));
        assert!(!RootBackend::local_route_with(&p("/storagex/0"), false));
        assert!(!RootBackend::local_route_with(&p("/sdcard0"), false));
        assert!(!RootBackend::local_route_with(&p("/mnt/user0"), false));
        assert!(!RootBackend::local_route_with(&p("/"), false));
        // Everything *under* a mount stays local, including a name that merely
        // looks like an extension of the mount point: `/storage` is the mount.
        assert!(RootBackend::local_route_with(&p("/storage/emulated/0xyz"), false));
    }

    #[test]
    fn the_probe_is_stable_and_the_default_is_off_outside_a_device() {
        // Twice, to exercise the `OnceLock` on a host where the path is absent
        // or unreadable: the answer must not flap, and a host cannot read it.
        assert_eq!(termux_home_is_readable(), termux_home_is_readable());
        if !std::path::Path::new("/data/data/com.termux/files/home").exists() {
            assert!(!termux_home_is_readable());
        }
    }
}
