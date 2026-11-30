//! The served filesystem: strict, fd-relative operations behind the pipe
//! protocol.  Nothing here re-resolves a full path, so no component can be
//! swapped for a symlink and followed as uid 0 (review R2).
//!
//! Requests are read on their own thread so that `OP_CANCEL` is seen *while* a
//! long operation runs, and so that a closed stdin (the parent app died) stops
//! the operation instead of leaving an orphan that finishes a delete nobody
//! wants any more (review N1).
//!
//! The reader thread **never blocks on the work queue** (review 14, M2): work
//! frames go to an unbounded channel whose length the reader caps itself, and
//! a frame beyond the cap is answered `Busy` instead of holding the reader.  A
//! full queue therefore can no longer hide `OP_CANCEL` or the EOF that means
//! "the app is gone".
//!
//! Cancellation is a **set** of request ids (review 14, M1), not one slot: two
//! cancelled requests, or a cancel plus any other request that times out
//! meanwhile, can no longer overwrite each other.  The set is checked when a
//! queued request is dequeued (such a request is never started) and between
//! entries/chunks of a running one.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::fs::FileExt;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};

use fs_backend::DirEntry;
use fs_types::{BPath, FileKey, FsError, FsErrorKind};

use crate::proto::*;
use crate::strict;

/// Review R14: a client that leaks handles must not exhaust root's fds.
pub const MAX_HANDLES: usize = 256;

/// How many work frames may wait for the worker.  The reader keeps reading
/// past this (that is the point: control frames must always be seen); a work
/// frame above the cap is answered `Busy` at once and never queued.  A client
/// that pipelines (it may, replies are routed by id) is held back here, but is
/// never able to stop the daemon from reading `OP_CANCEL` or EOF.
const WORK_QUEUE_CAP: usize = 1024;

/// How many cancelled request ids are remembered.  Requests are answered in
/// order, so this only has to cover the ids that are still queued or running;
/// the oldest entry is forgotten first.
const CANCEL_SET_CAP: usize = 1024;

/// How many `Busy` ids wait to be answered when the queue is over its cap.
/// Beyond this the reader simply reads on: the client learns about it through
/// its own deadline anyway.
const BUSY_REPLY_CAP: usize = 4096;

struct ReadH {
    file: std::fs::File,
}

struct WriteH {
    file: std::fs::File,
    written: u64,
    hash: blake3::Hasher,
}

struct Server {
    reads: HashMap<u32, ReadH>,
    writes: HashMap<u32, WriteH>,
    next_handle: u32,
    hello: bool,
}

/// What the input thread and the worker thread share: which requests the
/// client asked to abandon, and whether the pipe is gone.
pub struct Control {
    /// Ids of the requests the client cancelled, with the oldest forgotten
    /// first.  A set, not a slot: several requests can be cancelled at once,
    /// and an unrelated request timing out must not erase somebody else's
    /// cancel (review 14, M1).
    cancelled: Mutex<CancelSet>,
    /// Requests the reader refused because the work queue was over its cap;
    /// the worker answers them `Busy` as soon as it is free.
    busy: Mutex<VecDeque<u32>>,
    /// Work frames the reader has queued and the worker has not taken yet.
    queued: AtomicUsize,
    /// Set when stdin reached EOF (or broke): finish the current step, then
    /// stop.  Nothing may keep deleting after the parent is gone.
    hard_stop: AtomicBool,
    /// Set when the input was not a clean EOF but a broken frame.
    bad_input: AtomicBool,
}

/// The cancelled ids: a `VecDeque` for the eviction order and a `HashSet` for
/// the lookup that runs between every entry of a walk.
#[derive(Default)]
struct CancelSet {
    order: VecDeque<u32>,
    ids: HashSet<u32>,
}

impl CancelSet {
    fn insert(&mut self, id: u32) {
        if self.ids.insert(id) {
            self.order.push_back(id);
        }
        while self.order.len() > CANCEL_SET_CAP {
            if let Some(old) = self.order.pop_front() {
                self.ids.remove(&old);
            }
        }
    }

    fn contains(&self, id: u32) -> bool {
        self.ids.contains(&id)
    }

    fn remove(&mut self, id: u32) {
        self.ids.remove(&id);
    }
}

impl Control {
    fn new() -> Arc<Self> {
        Arc::new(Control {
            cancelled: Mutex::new(CancelSet::default()),
            busy: Mutex::new(VecDeque::new()),
            queued: AtomicUsize::new(0),
            hard_stop: AtomicBool::new(false),
            bad_input: AtomicBool::new(false),
        })
    }

    fn with_cancelled<T>(&self, f: impl FnOnce(&mut CancelSet) -> T) -> T {
        let mut set = self.cancelled.lock().unwrap_or_else(|e| e.into_inner());
        f(&mut set)
    }

    /// Obey a cancel for `id`.  Id 0 is fire-and-forget (a close), never a
    /// request the client waits for, so it is not tracked.
    fn cancel(&self, id: u32) {
        if id != 0 {
            self.with_cancelled(|s| s.insert(id));
        }
    }

    fn is_cancelled(&self, id: u32) -> bool {
        id != 0 && self.with_cancelled(|s| s.contains(id))
    }

    /// Takes the cancel for `id` if there is one: the request must not run.
    fn take_cancelled(&self, id: u32) -> bool {
        self.with_cancelled(|s| {
            let had = s.contains(id);
            s.remove(id);
            had
        })
    }

    /// The request finished on its own: its cancel, if any arrived late, is
    /// done with.
    fn clear_cancel(&self, id: u32) {
        self.with_cancelled(|s| s.remove(id));
    }

    fn stop_requested(&self, id: u32) -> bool {
        self.hard_stop.load(Ordering::Relaxed) || self.is_cancelled(id)
    }

    /// True once stdin is closed: the app that asked for the work is gone, so
    /// no new request that changes the filesystem may start.
    pub fn hard_stopped(&self) -> bool {
        self.hard_stop.load(Ordering::Relaxed)
    }

    /// Reserves one place in the work queue, or refuses when it is full.  The
    /// reader never waits here: that is what let a full queue hide a cancel
    /// (review 14, M2).
    fn reserve_slot(&self) -> bool {
        // The only other writer is the worker, which decrements; a relaxed
        // add is enough for a cap that only has to be roughly right.
        self.queued.fetch_add(1, Ordering::Relaxed) < WORK_QUEUE_CAP
    }

    fn release_slot(&self) {
        self.queued.fetch_sub(1, Ordering::Relaxed);
    }

    fn note_busy(&self, id: u32) {
        let mut q = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        if q.len() < BUSY_REPLY_CAP {
            q.push_back(id);
        }
    }

    fn take_busy(&self) -> Vec<u32> {
        let mut q = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        q.drain(..).collect()
    }
}

/// What the reader hands the worker: one work frame, or the marker that says
/// "stdin ended" (everything that was read before it is still processed in
/// order, nothing after it can exist).
enum InFrame {
    Work(Vec<u8>),
    Stop,
}

/// Serves requests until `reader` reaches EOF.  Never panics on bad input: a
/// malformed frame is a protocol error and closes the connection.
pub fn serve<R: Read + Send + 'static, W: Write>(reader: R, writer: &mut W) -> io::Result<()> {
    // Handles are unique per daemon instance, so a stale id from an older
    // process is not accepted by a new one even before the client's own
    // generation check (review R1, defence in depth).
    let pid = std::process::id();
    let mut server = Server {
        reads: HashMap::new(),
        writes: HashMap::new(),
        next_handle: (pid.wrapping_mul(1_000_003)) | 1,
        hello: false,
    };
    let control = Control::new();
    let (tx, rx) = channel::<InFrame>();
    {
        let ctl = Arc::clone(&control);
        std::thread::Builder::new()
            .name("blazer-rootd-in".into())
            .spawn(move || input_loop(reader, tx, ctl))?;
    }
    let mut failure: Option<io::Error> = None;
    while let Ok(in_frame) = rx.recv() {
        let frame = match in_frame {
            // Everything the reader saw before the EOF was read before the
            // app died; it is answered in order.  Nothing can follow the
            // marker, so the session ends here.
            InFrame::Stop => break,
            InFrame::Work(frame) => frame,
        };
        control.release_slot();
        // Requests the reader refused while the queue was full.
        for id in control.take_busy() {
            let e = FsError::with_message(
                FsErrorKind::Busy,
                "the root daemon's input queue is full; try again",
            );
            if let Err(e) = server.reply_error(writer, id, &e) {
                failure = Some(e);
                break;
            }
        }
        if failure.is_some() {
            break;
        }
        if frame.len() < 5 {
            failure = Some(io::Error::new(io::ErrorKind::InvalidData, "short frame"));
            break;
        }
        let op = frame[0];
        let id = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
        // Once stdin is closed the app that asked for this is gone.  A queued
        // request that changes the filesystem is not started: nobody can see
        // the result, and a buffered pipe can hide the failed reply that
        // otherwise stops it (review 14, M2; cf. round 13's B3).
        if control.hard_stopped() && changes_the_filesystem(op) {
            continue;
        }
        // A request cancelled while it waited is never started (review 14,
        // M1: the cancel is remembered per id, not in one slot).
        if op != OP_HELLO && control.take_cancelled(id) {
            if let Err(e) = server.reply_error(writer, id, &FsError::interrupted()) {
                failure = Some(e);
                break;
            }
            continue;
        }
        let mut body = Body::new(&frame[5..]);
        let goodbye = op == OP_BYE;
        if let Err(e) = server.dispatch(op, id, &mut body, writer, &control) {
            failure = Some(e);
            break;
        }
        control.clear_cancel(id);
        if goodbye {
            break;
        }
    }
    // The input thread may still be blocked in `read(2)` on a live stdin; it
    // dies with the process, which is what "the parent is gone" means.
    if let Some(e) = failure {
        return Err(e);
    }
    if control.bad_input.load(Ordering::Relaxed) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "broken frame"));
    }
    Ok(())
}

/// Reads frames and hands the work to the worker.  `OP_CANCEL` is consumed here,
/// which is the whole point: the worker may be inside a long delete or a big
/// listing and would never see the cancel on its own.
///
/// Nothing here waits for the worker (review 14, M2): a full queue only stops
/// *work* frames from being queued (they are answered `Busy`), never the
/// reading of control frames.
fn input_loop<R: Read>(reader: R, tx: Sender<InFrame>, control: Arc<Control>) {
    let mut reader = BufReader::with_capacity(CHUNK, reader);
    loop {
        let frame = match read_frame(&mut reader) {
            Ok(f) => f,
            Err(e) => {
                if e.kind() != io::ErrorKind::UnexpectedEof {
                    control.bad_input.store(true, Ordering::Relaxed);
                }
                break;
            }
        };
        if frame.len() < 5 {
            control.bad_input.store(true, Ordering::Relaxed);
            break;
        }
        let id = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
        if frame[0] == OP_CANCEL {
            // The target request id is in the body: the frame's own id is 0
            // (OP_CANCEL is never answered).
            if frame.len() >= 9 {
                let target = u32::from_le_bytes([frame[5], frame[6], frame[7], frame[8]]);
                control.cancel(target);
            }
            continue;
        }
        // A request cancelled before it was even queued is not queued at all.
        if control.is_cancelled(id) {
            continue;
        }
        if !control.reserve_slot() {
            control.release_slot();
            control.note_busy(id);
            continue;
        }
        if tx.send(InFrame::Work(frame)).is_err() {
            control.release_slot();
            break;
        }
    }
    // The flag is what a running delete or listing polls between entries; the
    // marker is what tells the worker that the queue ends here.
    control.hard_stop.store(true, Ordering::Relaxed);
    let _ = tx.send(InFrame::Stop);
}

impl Server {
    fn reply(&self, w: &mut impl Write, id: u32, op: u8, body: &[u8]) -> io::Result<()> {
        let mut out = Vec::with_capacity(5 + body.len());
        put_u8(&mut out, op | 0x80);
        put_u32(&mut out, id);
        out.extend_from_slice(body);
        write_frame(w, &out)
    }

    fn reply_error(&self, w: &mut impl Write, id: u32, e: &FsError) -> io::Result<()> {
        let mut out = Vec::new();
        put_u8(&mut out, OP_ERROR);
        put_u32(&mut out, id);
        encode_error(&mut out, e);
        write_frame(w, &out)
    }

    fn handle_id(&mut self) -> u32 {
        let id = self.next_handle;
        self.next_handle = self.next_handle.wrapping_add(1);
        if self.next_handle == 0 {
            self.next_handle = 1;
        }
        id
    }

    fn handles_full(&self) -> bool {
        self.reads.len() + self.writes.len() >= MAX_HANDLES
    }

    fn dispatch(
        &mut self,
        op: u8,
        id: u32,
        body: &mut Body<'_>,
        w: &mut impl Write,
        control: &Control,
    ) -> io::Result<()> {
        if op == OP_HELLO {
            let Some(version) = body.u16_le() else {
                return self.protocol_error(w, id, "hello body");
            };
            if version != PROTOCOL_VERSION {
                self.hello = false;
                let e = FsError::with_message(
                    FsErrorKind::Protocol(format!(
                        "protocol version {version} is not {PROTOCOL_VERSION}"
                    )),
                    "version mismatch",
                );
                return self.reply_error(w, id, &e);
            }
            self.hello = true;
            let mut out = Vec::new();
            put_u16(&mut out, PROTOCOL_VERSION);
            put_u32(&mut out, CHUNK as u32);
            return self.reply(w, id, OP_HELLO, &out);
        }
        if !self.hello {
            let e = FsError::with_message(FsErrorKind::Protocol("hello first".into()), "hello first");
            return self.reply_error(w, id, &e);
        }
        if op == OP_PING {
            // The handle count is how a client proves that its closes arrived
            // (review N3) and how the tests see a leak.
            let mut out = Vec::new();
            put_u32(&mut out, (self.reads.len() + self.writes.len()) as u32);
            return self.reply(w, id, OP_PING, &out);
        }
        if op == OP_BYE {
            return self.reply(w, id, OP_BYE, &[]);
        }

        let result: Result<Vec<u8>, FsError> = match op {
            OP_STAT => self.op_stat(body),
            OP_LIST => {
                let Some(dir) = bpath(body) else {
                    return self.protocol_error(w, id, "list path");
                };
                let mut batch = Vec::new();
                let mut count = 0usize;
                let mut stopped = false;
                let send = |w: &mut dyn Write, batch: &mut Vec<u8>, count: usize, more: bool| -> Result<(), FsError> {
                    send_list_frame(w, id, batch, count, more)
                };
                let mut send_err: Option<FsError> = None;
                {
                    let mut sink = |entry: DirEntry| {
                        // N1: a cancel or a closed stdin ends the listing
                        // between two entries, not after the whole directory.
                        if control.stop_requested(id) {
                            stopped = true;
                            return std::ops::ControlFlow::Break(());
                        }
                        encode_entry(&mut batch, &entry);
                        count += 1;
                        if count >= LIST_BATCH {
                            if let Err(e) = send(w, &mut batch, count, true) {
                                send_err = Some(e);
                                return std::ops::ControlFlow::Break(());
                            }
                            count = 0;
                        }
                        std::ops::ControlFlow::Continue(())
                    };
                    if let Err(e) = strict::list_strict(&dir, &mut sink) {
                        if let Some(e2) = send_err.take() {
                            return self.reply_error(w, id, &e2);
                        }
                        return self.reply_error(w, id, &e);
                    }
                }
                if let Some(e) = send_err {
                    return self.reply_error(w, id, &e);
                }
                if stopped {
                    return self.reply_error(w, id, &FsError::interrupted());
                }
                if let Err(e) = send(w, &mut batch, count, false) {
                    return self.reply_error(w, id, &e);
                }
                return Ok(());
            }
            OP_READLINK => {
                let r = bpath(body)
                    .ok_or(protocol("readlink path"))
                    .and_then(|p| strict::read_link_strict(&p));
                r.map(|target| {
                    let mut out = Vec::new();
                    put_blob(&mut out, &target);
                    out
                })
            }
            OP_OPEN_READ => {
                if self.handles_full() {
                    return self.reply_error(
                        w,
                        id,
                        &FsError::with_message(FsErrorKind::Busy, "too many open handles"),
                    );
                }
                bpath(body)
                    .ok_or(protocol("open_read path"))
                    .and_then(|p| {
                        let fd = strict::open_read_strict(&p)?;
                        Ok(fd)
                    })
                    .map(|fd| {
                        let handle = self.handle_id();
                        self.reads.insert(handle, ReadH { file: std::fs::File::from(fd) });
                        let mut out = Vec::new();
                        put_u32(&mut out, handle);
                        out
                    })
            }
            OP_READ => self.op_read(body),
            OP_CLOSE_READ => {
                if let Some(h) = body.u32() {
                    self.reads.remove(&h);
                    Ok(Vec::new())
                } else {
                    Err(protocol("close_read handle"))
                }
            }
            OP_OPEN_WRITE => {
                if self.handles_full() {
                    return self.reply_error(
                        w,
                        id,
                        &FsError::with_message(FsErrorKind::Busy, "too many open handles"),
                    );
                }
                self.op_open_write(body)
            }
            OP_WRITE => self.op_write(body),
            OP_WRITE_AT => self.op_write_at(body),
            OP_SYNC => match body.u32().and_then(|h| self.writes.get_mut(&h)) {
                Some(h) => h
                    .file
                    .sync_all()
                    .map(|_| Vec::new())
                    .map_err(|e| FsError::with_message(FsErrorKind::Io { errno: e.raw_os_error().unwrap_or(0) }, e.to_string())),
                None => Err(FsError::with_message(FsErrorKind::NotFound, "no write handle")),
            },
            OP_FINISH => {
                let Some(handle) = body.u32() else {
                    return self.protocol_error(w, id, "finish handle");
                };
                match self.writes.remove(&handle) {
                    Some(h) => match h.file.sync_all() {
                        Ok(()) => {
                            let size = h.written;
                            let hash = h.hash.finalize();
                            let mut out = Vec::with_capacity(40);
                            put_u64(&mut out, size);
                            out.extend_from_slice(hash.as_bytes());
                            Ok(out)
                        }
                        Err(e) => Err(FsError::with_message(
                            FsErrorKind::Io { errno: e.raw_os_error().unwrap_or(0) },
                            e.to_string(),
                        )),
                    },
                    None => Err(FsError::with_message(FsErrorKind::NotFound, "no write handle")),
                }
            }
            OP_CLOSE_WRITE => {
                if let Some(h) = body.u32() {
                    self.writes.remove(&h);
                    Ok(Vec::new())
                } else {
                    Err(protocol("close_write handle"))
                }
            }
            OP_MKDIR => {
                let Some(p) = bpath(body) else {
                    return self.protocol_error(w, id, "mkdir path");
                };
                // N14: the mode field is mandatory (a corrupt frame must not
                // get a permissive 0777); `u32::MAX` still means "default".
                let Some(mode) = body.u32() else {
                    return self.protocol_error(w, id, "mkdir mode");
                };
                strict::make_dir_strict(&p, (mode != u32::MAX).then_some(mode)).map(|_| Vec::new())
            }
            OP_REMOVE => {
                let Some(p) = bpath(body) else {
                    return self.protocol_error(w, id, "remove path");
                };
                let Some(is_dir) = body.u8() else {
                    return self.protocol_error(w, id, "remove is_dir");
                };
                strict::remove_strict(&p, is_dir != 0).map(|_| Vec::new())
            }
            OP_REMOVE_DIR_CHECKED => {
                let Some(p) = bpath(body) else {
                    return self.protocol_error(w, id, "rmdir path");
                };
                let Some(kind) = body.u8() else {
                    return self.protocol_error(w, id, "rmdir has key");
                };
                if kind == 0 {
                    strict::remove_dir_checked_strict(&p, None).map(|_| Vec::new())
                } else {
                    let (Some(a), Some(b)) = (body.u64(), body.u64()) else {
                        return self.protocol_error(w, id, "rmdir key");
                    };
                    strict::remove_dir_checked_strict(&p, Some(FileKey::new(a, b))).map(|_| Vec::new())
                }
            }
            OP_REMOVE_TREE => {
                let Some(p) = bpath(body) else {
                    return self.protocol_error(w, id, "remove_tree path");
                };
                let stop = std::sync::atomic::AtomicBool::new(false);
                let mut send_err: Option<FsError> = None;
                let mut event = |step: strict::Step| {
                    if stop.load(std::sync::atomic::Ordering::Relaxed) {
                        return;
                    }
                    let mut body = Vec::new();
                    match step {
                        strict::Step::Removed(path) => {
                            put_u8(&mut body, 1);
                            put_blob(&mut body, &path.to_bytes());
                            put_blob(&mut body, &[]);
                        }
                        strict::Step::Error(p, e) => {
                            put_u8(&mut body, 2);
                            put_blob(&mut body, &p.to_bytes());
                            // Only the message: the path and the kind travel
                            // beside it, so the text does not repeat them
                            // (review N14).
                            put_blob(&mut body, error_text(&e).as_bytes());
                            // The real kind, so the client does not report every
                            // failure as "entry unreadable" (review N14).
                            put_u32(&mut body, e.kind.code() as u32);
                        }
                    }
                    let mut out = Vec::with_capacity(5 + 4 + body.len());
                    put_u8(&mut out, OP_REMOVE_TREE | 0x80);
                    put_u32(&mut out, id);
                    put_u8(&mut out, 1); // more
                    out.extend_from_slice(&body);
                    if let Err(e) = write_frame(w, &out) {
                        stop.store(true, std::sync::atomic::Ordering::Relaxed);
                        send_err = Some(FsError::with_message(
                            FsErrorKind::Io { errno: 0 },
                            e.to_string(),
                        ));
                    }
                };
                let res = strict::remove_tree_strict(&p, &mut event, &|| control.stop_requested(id));
                if let Some(e) = send_err {
                    return self.reply_error(w, id, &e);
                }
                if let Err(e) = res {
                    // N1: the walk stops where the cancel found it.  The
                    // remaining tree is reported as an interrupted job, not
                    // deleted afterwards by an orphan.
                    return self.reply_error(w, id, &e);
                }
                // The tree itself: only a directory needs the final rmdir; a
                // file was already removed by the walk (a second unlinkat would
                // report a spurious ENOTDIR error to the job).
                let was_dir = strict::stat_strict(&p, false)
                    .map(|s| s.kind.is_dir())
                    .unwrap_or(false);
                let mut body = Vec::new();
                if !was_dir {
                    put_u8(&mut body, 3);
                    put_blob(&mut body, &p.to_bytes());
                    put_blob(&mut body, &[]);
                } else {
                    match strict::remove_strict(&p, true) {
                        Ok(()) => {
                            put_u8(&mut body, 1);
                            put_blob(&mut body, &p.to_bytes());
                            put_blob(&mut body, &[]);
                        }
                        Err(e) => {
                            put_u8(&mut body, 2);
                            put_blob(&mut body, &p.to_bytes());
                            put_blob(&mut body, error_text(&e).as_bytes());
                            put_u32(&mut body, e.kind.code() as u32);
                        }
                    }
                }
                let mut out = Vec::with_capacity(5 + 4 + body.len());
                put_u8(&mut out, OP_REMOVE_TREE | 0x80);
                put_u32(&mut out, id);
                put_u8(&mut out, 0); // last
                out.extend_from_slice(&body);
                if let Err(e) = write_frame(w, &out) {
                    return Err(e);
                }
                return Ok(());
            }
            OP_RENAME => {
                let Some(from) = bpath(body) else {
                    return self.protocol_error(w, id, "rename from");
                };
                let Some(to) = bpath(body) else {
                    return self.protocol_error(w, id, "rename to");
                };
                let Some(no_replace) = body.u8() else {
                    return self.protocol_error(w, id, "rename no_replace");
                };
                strict::rename_strict(&from, &to, no_replace != 0).map(|_| Vec::new())
            }
            OP_SETATTRS => {
                let Some(p) = bpath(body) else {
                    return self.protocol_error(w, id, "setattrs path");
                };
                let Some(follow) = body.u8() else {
                    return self.protocol_error(w, id, "setattrs follow");
                };
                let Some(mut attrs) = decode_attrs(body) else {
                    return self.protocol_error(w, id, "setattrs body");
                };
                // R19: never propagate setuid/setgid when ownership is not kept.
                if attrs.uid.is_none() {
                    if let Some(m) = attrs.mode {
                        attrs.mode = Some(strict::strip_suid(m));
                    }
                }
                strict::set_attrs_strict(&p, &attrs, follow != 0).map(|_| Vec::new())
            }
            OP_STATFS => bpath(body)
                .ok_or(protocol("statfs path"))
                .and_then(|p| strict::statfs_strict(&p))
                .map(|info| {
                    let mut out = Vec::with_capacity(49);
                    put_u64(&mut out, info.block_size);
                    put_u64(&mut out, info.total_bytes);
                    put_u64(&mut out, info.free_bytes);
                    put_u64(&mut out, info.available_bytes);
                    put_u64(&mut out, info.total_inodes);
                    put_u64(&mut out, info.free_inodes);
                    put_u8(&mut out, info.read_only as u8);
                    out
                }),
            OP_SYNC_DIR => bpath(body)
                .ok_or(protocol("sync_dir path"))
                .and_then(|p| strict::sync_dir_strict(&p))
                .map(|_| Vec::new()),
            OP_SYMLINK => {
                let Some(target) = body.blob().map(|b| b.to_vec()) else {
                    return self.protocol_error(w, id, "symlink target");
                };
                let Some(link) = bpath(body) else {
                    return self.protocol_error(w, id, "symlink path");
                };
                strict::symlink_strict(&target, &link).map(|_| Vec::new())
            }
            OP_LINK => {
                let Some(existing) = bpath(body) else {
                    return self.protocol_error(w, id, "link existing");
                };
                let Some(link) = bpath(body) else {
                    return self.protocol_error(w, id, "link path");
                };
                strict::hard_link_strict(&existing, &link).map(|_| Vec::new())
            }
            OP_MKDIR_BENEATH => {
                let Some(root) = bpath(body) else {
                    return self.protocol_error(w, id, "mkdir_beneath root");
                };
                let Some(segments) = segments(body) else {
                    return self.protocol_error(w, id, "mkdir_beneath segments");
                };
                let Some(mode) = body.u32() else {
                    return self.protocol_error(w, id, "mkdir_beneath mode");
                };
                let mode = (mode != u32::MAX).then_some(mode);
                (|| -> Result<Vec<u8>, FsError> {
                    let dir = strict::mkdir_beneath(&root, &segments, mode)?;
                    // The last segment is the node to create.
                    if dir == root {
                        return Ok(Vec::new());
                    }
                    strict::make_dir_strict(&dir, mode)?;
                    Ok(Vec::new())
                })()
            }
            OP_SYMLINK_BENEATH => {
                let Some(root) = bpath(body) else {
                    return self.protocol_error(w, id, "symlink_beneath root");
                };
                let Some(segments) = segments(body) else {
                    return self.protocol_error(w, id, "symlink_beneath segments");
                };
                let Some(target) = body.blob().map(|b| b.to_vec()) else {
                    return self.protocol_error(w, id, "symlink_beneath target");
                };
                let Some(replace) = body.u8() else {
                    return self.protocol_error(w, id, "symlink_beneath replace");
                };
                let Some((last, dirs)) = segments.split_last() else {
                    return self.protocol_error(w, id, "symlink_beneath empty");
                };
                (|| -> Result<Vec<u8>, FsError> {
                    let dir = strict::mkdir_beneath(&root, dirs, None)?;
                    let link = dir.join(last)?;
                    if replace == 0 && strict::stat_strict(&link, false).is_ok() {
                        return Err(FsError::at(FsErrorKind::Exists, Some(link)));
                    }
                    if replace != 0 {
                        let _ = strict::remove_strict(&link, false);
                    }
                    strict::symlink_strict(&target, &link).map(|_| Vec::new())
                })()
            }
            other => Err(FsError::with_message(
                FsErrorKind::Protocol(format!("unknown op {other:#x}")),
                "unknown op",
            )),
        };

        match result {
            Ok(out) => self.reply(w, id, op, &out),
            Err(e) => self.reply_error(w, id, &e),
        }
    }

    fn protocol_error(&self, w: &mut impl Write, id: u32, what: &str) -> io::Result<()> {
        let e = FsError::with_message(
            FsErrorKind::Protocol(format!("missing or invalid field: {what}")),
            what,
        );
        self.reply_error(w, id, &e)
    }

    fn op_stat(&self, body: &mut Body<'_>) -> Result<Vec<u8>, FsError> {
        let p = bpath(body).ok_or(protocol("stat path"))?;
        let follow = body.u8().ok_or(protocol("stat follow"))? != 0;
        let mut st = strict::stat_strict(&p, follow)?;
        // R18: /data/media/0 and /storage/emulated/0 are the same files on two
        // mounts.  Report the FUSE identity for the lower path too, so the
        // engine's (dev, ino) self-check recognises the same file.
        if let Some(rel) = media_mirror(&p) {
            if let Ok(fuse) = strict::stat_strict(&rel, follow) {
                if st.kind == fuse.kind && st.size == fuse.size {
                    st.key = fuse.key;
                }
            }
        }
        Ok(stat_record(&st).to_vec())
    }

    fn op_open_write(&mut self, body: &mut Body<'_>) -> Result<Vec<u8>, FsError> {
        let p = bpath(body).ok_or(protocol("open_write path"))?;
        let create = body.u8().ok_or(protocol("open_write create"))?;
        let truncate = body.u8().ok_or(protocol("open_write truncate"))? != 0;
        let append = body.u8().ok_or(protocol("open_write append"))? != 0;
        let mode = body.u32().ok_or(protocol("open_write mode"))?;
        let mode = if mode == u32::MAX { None } else { Some(mode) };
        let opened = strict::open_write_strict(&p, create, truncate, append, mode)?;
        // N9 (R10 is partial): a file the daemon just created takes the owner,
        // group and label of its destination folder, like a new directory does.
        // It is applied through the fd that was just opened, so nobody can swap
        // the name for another file in between.
        if opened.created {
            if let Some(inherit) = &opened.inherit {
                strict::apply_inherit_fd(&opened.fd, inherit);
            }
        }
        let handle = self.handle_id();
        self.writes.insert(
            handle,
            WriteH {
                file: std::fs::File::from(opened.fd),
                written: 0,
                hash: blake3::Hasher::new(),
            },
        );
        let mut out = Vec::new();
        put_u32(&mut out, handle);
        Ok(out)
    }

    fn op_write(&mut self, body: &mut Body<'_>) -> Result<Vec<u8>, FsError> {
        let handle = body.u32().ok_or_else(|| protocol("write handle"))?;
        let data = body.rest().to_vec();
        if data.len() > CHUNK {
            return Err(protocol("write len"));
        }
        let h = self
            .writes
            .get_mut(&handle)
            .ok_or_else(|| FsError::with_message(FsErrorKind::NotFound, "no write handle"))?;
        use std::io::Write as _;
        h.file
            .write_all(&data)
            .map_err(|e| FsError::with_message(FsErrorKind::Io { errno: e.raw_os_error().unwrap_or(0) }, e.to_string()))?;
        h.hash.update(&data);
        h.written = h.written.saturating_add(data.len() as u64);
        let mut out = Vec::new();
        put_u32(&mut out, data.len() as u32);
        Ok(out)
    }

    /// `OP_WRITE_AT`: same chunk limit and accounting as `OP_WRITE`, but the
    /// offset comes from the frame and the file's sequential cursor is not
    /// touched (`pwrite`).  `write_all_at` gives the same all-or-error
    /// behaviour as the `write_all` in `op_write`, so a short write never
    /// reaches the client as a silent truncation.
    fn op_write_at(&mut self, body: &mut Body<'_>) -> Result<Vec<u8>, FsError> {
        let handle = body.u32().ok_or_else(|| protocol("write_at handle"))?;
        let offset = body.u64().ok_or_else(|| protocol("write_at offset"))?;
        let data = body.rest().to_vec();
        if data.len() > CHUNK {
            return Err(protocol("write_at len"));
        }
        let h = self
            .writes
            .get_mut(&handle)
            .ok_or_else(|| FsError::with_message(FsErrorKind::NotFound, "no write handle"))?;
        h.file
            .write_all_at(&data, offset)
            .map_err(|e| FsError::with_message(FsErrorKind::Io { errno: e.raw_os_error().unwrap_or(0) }, e.to_string()))?;
        h.hash.update(&data);
        h.written = h.written.saturating_add(data.len() as u64);
        let mut out = Vec::new();
        put_u32(&mut out, data.len() as u32);
        Ok(out)
    }

    fn op_read(&mut self, body: &mut Body<'_>) -> Result<Vec<u8>, FsError> {
        let handle = body.u32().ok_or(protocol("read handle"))?;
        let offset = body.u64().ok_or(protocol("read offset"))?;
        let len = body.u32().ok_or(protocol("read len"))? as usize;
        if len > CHUNK {
            return Err(protocol("read len"));
        }
        let h = self
            .reads
            .get_mut(&handle)
            .ok_or_else(|| FsError::with_message(FsErrorKind::NotFound, "no read handle"))?;
        let mut buf = vec![0u8; len];
        let n = h
            .file
            .read_at(&mut buf[..], offset)
            .map_err(|e| FsError::with_message(FsErrorKind::Io { errno: e.raw_os_error().unwrap_or(0) }, e.to_string()))?;
        buf.truncate(n);
        Ok(buf)
    }
}

fn io_fs_error(e: rustix::io::Errno) -> FsError {
    FsError::with_message(FsErrorKind::Io { errno: e.raw_os_error() }, e.to_string())
}

/// The requests that can change what is on disk.  After the parent app died
/// (stdin closed) they are dropped instead of started.
fn changes_the_filesystem(op: u8) -> bool {
    matches!(
        op,
        OP_WRITE
            | OP_WRITE_AT
            | OP_MKDIR
            | OP_REMOVE
            | OP_RENAME
            | OP_SETATTRS
            | OP_REMOVE_TREE
            | OP_REMOVE_DIR_CHECKED
            | OP_MKDIR_BENEATH
            | OP_SYMLINK
            | OP_LINK
            | OP_SYMLINK_BENEATH
    )
}

#[allow(dead_code)]
fn unused_io_fs_error(e: rustix::io::Errno) -> FsError {
    io_fs_error(e)
}

fn protocol(what: &str) -> FsError {
    FsError::with_message(FsErrorKind::Protocol(what.into()), what)
}

/// The text of an error without repeating the path or the kind name (review
/// N14: "not-a-directory: X: not-a-directory: X").
pub fn error_text(e: &FsError) -> String {
    if !e.message.is_empty() {
        return e.message.clone();
    }
    match e.kind {
        FsErrorKind::Io { errno } if errno != 0 => format!("errno {errno}"),
        _ => String::new(),
    }
}

fn bpath(body: &mut Body<'_>) -> Option<BPath> {
    BPath::parse(body.blob()?).ok()
}

fn segments(body: &mut Body<'_>) -> Option<Vec<Vec<u8>>> {
    let n = body.u32()?;
    if n > 64 {
        return None;
    }
    let mut out = Vec::with_capacity(n as usize);
    for _ in 0..n {
        let blob = body.blob()?;
        if blob.is_empty() || blob == b"." || blob == b".." || blob.contains(&b'/') || blob.contains(&0) {
            return None;
        }
        out.push(blob.to_vec());
    }
    Some(out)
}

/// `/data/media/0/x` -> `/storage/emulated/0/x` (the FUSE view of the same
/// file), used only for the stat identity used by self-target checks.
fn media_mirror(p: &BPath) -> Option<BPath> {
    let b = p.to_bytes();
    let rest = b.strip_prefix(b"/data/media/0/")?;
    let mut out = b"/storage/emulated/0/".to_vec();
    out.extend_from_slice(rest);
    BPath::parse(&out).ok()
}

fn send_list_frame(
    w: &mut dyn Write,
    id: u32,
    batch: &mut Vec<u8>,
    count: usize,
    more: bool,
) -> Result<(), FsError> {
    let mut out = Vec::with_capacity(10 + batch.len());
    put_u8(&mut out, OP_LIST | 0x80);
    put_u32(&mut out, id);
    put_u8(&mut out, more as u8);
    put_u32(&mut out, count as u32);
    out.extend_from_slice(batch);
    write_frame(w, &out)
        .map_err(|e| FsError::with_message(FsErrorKind::Io { errno: 0 }, e.to_string()))?;
    batch.clear();
    Ok(())
}


