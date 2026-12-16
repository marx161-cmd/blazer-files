//! Checksums on demand for the Properties dialog (round 3).
//!
//! The algorithms are the ones `fs-query`'s `checksum.rs` offers — BLAKE3 and
//! SHA-256, fed from one read stream in 1 MiB chunks, cancellation checked
//! between chunks — computed here so the app can show progress for a big
//! file.  Any location the bridge decodes works (phone storage, the root
//! daemon, a network place, a file inside an open archive): the bytes come
//! from that location's own backend.
//!
//! One session per request, owned by an id in a handle table (never a
//! pointer): `start` spawns the reader thread, `poll` reads a small status
//! record, `cancel` stops the reader at the next chunk, `free` cancels and
//! forgets.  Nothing is written anywhere.

use std::io::Read;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use fs_backend::{CancelToken, OpCtx};
use fs_types::{FileKind, FsError, FsErrorKind, Location};
use jni::objects::{JByteArray, JObject};
use jni::sys::{jbyteArray, jint, jlong};
use jni::JNIEnv;
use sha2::Digest;

use crate::abi::{context_of, set_glue_error};
use crate::ctx::{decode_location, Ctx};
use crate::handles::HandleTable;

/// Request bits.
pub const ALGO_BLAKE3: u32 = 1;
pub const ALGO_SHA256: u32 = 2;

/// Session states in the status record.
pub const STATE_RUNNING: u8 = 0;
pub const STATE_DONE: u8 = 1;
pub const STATE_FAILED: u8 = 2;
pub const STATE_CANCELLED: u8 = 3;

const CHUNK: usize = 1024 * 1024;

enum Outcome {
    Done(String),
    Failed(i32, String),
    Cancelled,
}

pub struct HashSession {
    cancel: CancelToken,
    done: AtomicU64,
    total: AtomicU64,
    outcome: Mutex<Option<Outcome>>,
}

fn sessions() -> &'static HandleTable<HashSession> {
    static TABLE: OnceLock<HandleTable<HashSession>> = OnceLock::new();
    TABLE.get_or_init(HandleTable::new)
}

/// Starts hashing `loc` with the `algos` bits; returns the session id.
pub fn start(ctx: Arc<Ctx>, loc: Location, algos: u32) -> Result<u64, FsError> {
    if algos & (ALGO_BLAKE3 | ALGO_SHA256) == 0 {
        return Err(FsError::with_message(FsErrorKind::NotSupported, "no checksum algorithm asked for"));
    }
    let session = Arc::new(HashSession {
        cancel: CancelToken::new(),
        done: AtomicU64::new(0),
        total: AtomicU64::new(0),
        outcome: Mutex::new(None),
    });
    let id = sessions().insert(Arc::clone(&session));
    let worker = Arc::clone(&session);
    let spawned = std::thread::Builder::new().name("blazer-hash".into()).spawn(move || {
        let result = catch_unwind(AssertUnwindSafe(|| hash(&ctx, &loc, algos, &worker)));
        let outcome = match result {
            Ok(Ok(text)) => Outcome::Done(text),
            Ok(Err(e)) if e.is_interrupted() => Outcome::Cancelled,
            Ok(Err(e)) => Outcome::Failed(e.kind.code(), e.to_string()),
            Err(_) => Outcome::Failed(FsErrorKind::Internal.code(), "checksum thread panicked".into()),
        };
        *worker.outcome.lock().unwrap_or_else(|e| e.into_inner()) = Some(outcome);
    });
    if let Err(e) = spawned {
        sessions().take(id);
        return Err(FsError::with_message(FsErrorKind::Internal, format!("cannot start the checksum thread: {e}")));
    }
    Ok(id)
}

fn hash(ctx: &Ctx, loc: &Location, algos: u32, s: &HashSession) -> Result<String, FsError> {
    let (backend, path) = ctx.registry.resolve(loc)?;
    let cx = OpCtx::new(&s.cancel);
    // No-follow stat first: only a regular file is read.  A symlink is
    // refused rather than followed (it could point at a FIFO, which blocks
    // the reader forever, or a device node, which never ends).
    let st = backend.stat(path, false, &cx)?;
    refuse_non_regular(st.kind, path)?;
    s.total.store(st.size, Ordering::Relaxed);
    let want_b3 = algos & ALGO_BLAKE3 != 0;
    let want_sha = algos & ALGO_SHA256 != 0;
    let mut reader = backend.open_read(path, &cx)?;
    let mut b3 = blake3::Hasher::new();
    let mut sha = sha2::Sha256::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        cx.check()?;
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                // A cancelled network read surfaces as an I/O error: report the cancel.
                cx.check()?;
                return Err(FsError::from_io(&e, Some(path.clone())));
            }
        };
        if want_b3 {
            b3.update(&buf[..n]);
        }
        if want_sha {
            sha.update(&buf[..n]);
        }
        let done = s.done.fetch_add(n as u64, Ordering::Relaxed) + n as u64;
        // A file that grew while being read: keep the bar honest.
        if done > s.total.load(Ordering::Relaxed) {
            s.total.store(done, Ordering::Relaxed);
        }
    }
    let mut lines = Vec::new();
    if want_b3 {
        lines.push(format!("BLAKE3 {}", hex(b3.finalize().as_bytes())));
    }
    if want_sha {
        lines.push(format!("SHA-256 {}", hex(&sha.finalize())));
    }
    Ok(lines.join("\n"))
}

/// Only a regular file is hashed: a folder is `IsDir`, everything else
/// (symlink, FIFO, socket, device, unknown) is `NotSupported`.
pub fn refuse_non_regular(kind: FileKind, path: &fs_types::BPath) -> Result<(), FsError> {
    match kind {
        FileKind::File => Ok(()),
        FileKind::Dir => Err(FsError::at(FsErrorKind::IsDir, Some(path.clone()))),
        _ => Err(FsError::with_message(
            FsErrorKind::NotSupported,
            "not a regular file: checksums are read from regular files only",
        )),
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// The status record: `state u8 | code i32 LE | done u64 LE | total u64 LE |
/// text` (the result lines when done, the error text when failed).  `None`
/// for an unknown or freed id.
pub fn poll(id: u64) -> Option<Vec<u8>> {
    let s = sessions().get(id)?;
    let outcome = s.outcome.lock().unwrap_or_else(|e| e.into_inner());
    let (state, code, text) = match &*outcome {
        None => (STATE_RUNNING, 0, String::new()),
        Some(Outcome::Done(t)) => (STATE_DONE, 0, t.clone()),
        Some(Outcome::Failed(c, t)) => (STATE_FAILED, *c, t.clone()),
        Some(Outcome::Cancelled) => (STATE_CANCELLED, 0, String::new()),
    };
    let mut out = Vec::with_capacity(21 + text.len());
    out.push(state);
    out.extend_from_slice(&code.to_le_bytes());
    out.extend_from_slice(&s.done.load(Ordering::Relaxed).to_le_bytes());
    out.extend_from_slice(&s.total.load(Ordering::Relaxed).to_le_bytes());
    out.extend_from_slice(text.as_bytes());
    Some(out)
}

/// Stops the reader at its next chunk; the session stays until [`free`].
pub fn cancel(id: u64) -> bool {
    match sessions().get(id) {
        Some(s) => {
            s.cancel.cancel();
            true
        }
        None => false,
    }
}

/// Cancels and forgets the session; a second call is a no-op (false).
pub fn free(id: u64) -> bool {
    match sessions().take(id) {
        Some(s) => {
            s.cancel.cancel();
            true
        }
        None => false,
    }
}

/// Live sessions (tests: a freed session must be gone).
pub fn live_sessions() -> usize {
    sessions().len()
}

// ---------------------------------------------------------------------------
// JNI

/// Session id (> 0), or a negative error code with the thread's last error set.
#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeChecksumStart(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    location: jbyteArray,
    algos: jint,
) -> jlong {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(c) = context_of(ctx as *mut Ctx) else {
            set_glue_error(FsErrorKind::NotFound.code(), "context is closed");
            return -(FsErrorKind::NotFound.code() as jlong);
        };
        if location.is_null() {
            set_glue_error(22, "no location");
            return -22;
        }
        let Ok(bytes) = env.convert_byte_array(unsafe { JByteArray::from_raw(location) }) else {
            set_glue_error(22, "could not read the location");
            return -22;
        };
        let loc = match decode_location(&bytes) {
            Ok(l) => l,
            Err(e) => {
                set_glue_error(e.kind.code(), e.to_string());
                return -(e.kind.code() as jlong);
            }
        };
        match start(c, loc, algos as u32) {
            Ok(id) => id as jlong,
            Err(e) => {
                set_glue_error(e.kind.code(), e.to_string());
                -(e.kind.code() as jlong)
            }
        }
    }))
    .unwrap_or_else(|_| {
        set_glue_error(22, "checksum start panicked");
        -22
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeChecksumPoll(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    id: jlong,
) -> jbyteArray {
    catch_unwind(AssertUnwindSafe(|| match poll(id as u64) {
        Some(bytes) => env
            .byte_array_from_slice(&bytes)
            .map(|a| a.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeChecksumCancel(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    id: jlong,
) {
    let _ = catch_unwind(|| cancel(id as u64));
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeChecksumFree(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    id: jlong,
) {
    let _ = catch_unwind(|| free(id as u64));
}
