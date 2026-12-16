//! Read-only extras over what a job already records (round 3, "Retry
//! these"): whether its changed-path list hit the core's cap.
//!
//! The app derives the unfinished items of a copy/move from the job's
//! changed paths (`blazer_job_results`).  The core keeps at most 10,000 of
//! them and sets a flag when it dropped more; with the flag set the list
//! cannot tell finished from unfinished items, so the app must not offer a
//! retry from it.  Nothing here changes a job.

use std::panic::{catch_unwind, AssertUnwindSafe};

use jni::objects::JObject;
use jni::sys::{jint, jlong};
use jni::JNIEnv;

use crate::abi::context_of;
use crate::ctx::Ctx;

/// 1 when the job's changed-path list was truncated, 0 when it is complete,
/// -1 when it cannot tell: a closed context or a job the engine does not
/// know (never submitted, or already forgotten).  An unknown job must never
/// read as "complete": its empty change list would mark every item as done
/// (copy) or as missing (move).
#[no_mangle]
pub extern "C" fn blazer_job_results_truncated(ctx: *mut Ctx, job: u64) -> i32 {
    catch_unwind(AssertUnwindSafe(|| match context_of(ctx) {
        Some(c) => {
            if c.engine.state(job).is_none() {
                return -1;
            }
            let truncated = c.engine.results_truncated(job);
            // Forgotten between the two calls: the flag read is meaningless.
            if c.engine.state(job).is_none() {
                return -1;
            }
            i32::from(truncated)
        }
        None => -1,
    }))
    .unwrap_or(-1)
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobResultsTruncated(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    job: jlong,
) -> jint {
    blazer_job_results_truncated(ctx as *mut Ctx, job as u64)
}

// ---------------------------------------------------------------------------
// Round 4: per-item outcomes, submit with a policy and exact targets, and the
// planned-size pre-scan of the copy confirm dialog.

use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use fs_backend::{CancelToken, Preserve};
use fs_jobs::{
    policy, ItemOutcome, ItemRecord, ItemReport, JobOptions, JobSpec, PrescanLimits,
    PrescanResult, TargetOverride,
};
use fs_types::wire::{JOB_COPY, JOB_MOVE, STATE_CANCELLED, STATE_DONE, STATE_FAILED};
use fs_types::{BPath, FsError, FsErrorKind, Location};
use jni::objects::{JBooleanArray, JByteArray, JObjectArray};
use jni::sys::{jboolean, jbyteArray, jobjectArray, jbooleanArray};

use crate::abi::{set_glue_error, Blob};
use crate::ctx::decode_location;
use crate::handles::HandleTable;

/// `'BLO1'`: the per-item outcome record (see [`encode_report`]).
pub const OUTCOMES_MAGIC: u32 = u32::from_le_bytes(*b"BLO1");

pub const REPORT_RECORDED: u8 = 1;
pub const REPORT_TRUNCATED: u8 = 2;
/// The job had finished when the report was read: it is final.
pub const REPORT_FINISHED: u8 = 4;

pub const ITEM_TOP_LEVEL: u8 = 1;
pub const ITEM_KIND_KNOWN: u8 = 2;
pub const ITEM_IS_DIR: u8 = 4;
pub const ITEM_COMPLETE: u8 = 8;
pub const ITEM_HAS_DST: u8 = 16;
/// A folder whose children were walked: its unfinished children carry
/// their own records (else the whole folder is unfinished).
pub const ITEM_CHILDREN_WALKED: u8 = 32;

fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}

fn put_blob(out: &mut Vec<u8>, b: &[u8]) {
    put_u32(out, b.len() as u32);
    out.extend_from_slice(b);
}

/// The report as bytes, all little endian:
///
/// ```text
/// u32 magic 'BLO1' | u8 flags (REPORT_*) | u32 policy bits | u32 top count
/// | u32 descendant count | records: top-level ones in source order, then
///   the descendants
/// record: u32 top index | u8 outcome (0 done, 1 failed, 2 skipped,
///   3 cancelled, 4 not started, 5 copied with the source kept) | u8 skip why (0, 1 user, 2 conflict,
///   3 already there) | u8 resolution (0 planned, 1 new, 2 existing,
///   3 renamed) | u8 bits (ITEM_*) | u8 src state | u8 dst state
///   (0 unknown, 1 absent, 2 present) | i32 error code
///   | u64 unfinished descendants | u32 len + src path | u32 len + dst path
///   | u32 len + error text (UTF-8)
/// ```
pub fn encode_report(r: &ItemReport, finished: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(32 + (r.items.len() + r.descendants.len()) * 64);
    put_u32(&mut out, OUTCOMES_MAGIC);
    let mut flags = 0u8;
    if r.recorded {
        flags |= REPORT_RECORDED;
    }
    if r.truncated {
        flags |= REPORT_TRUNCATED;
    }
    if finished {
        flags |= REPORT_FINISHED;
    }
    out.push(flags);
    put_u32(&mut out, r.policy);
    put_u32(&mut out, r.items.len() as u32);
    put_u32(&mut out, r.descendants.len() as u32);
    for rec in r.items.iter().chain(r.descendants.iter()) {
        encode_record(&mut out, rec);
    }
    out
}

fn encode_record(out: &mut Vec<u8>, rec: &ItemRecord) {
    put_u32(out, rec.top);
    out.push(rec.outcome.code());
    let (why, code, msg): (u8, i32, &str) = match &rec.outcome {
        ItemOutcome::Skipped(w) => (*w as u8, 0, ""),
        ItemOutcome::Failed { code, message } => (0, *code, message.as_str()),
        ItemOutcome::CopiedSourceKept { code, message } => (0, *code, message.as_str()),
        _ => (0, 0, ""),
    };
    out.push(why);
    out.push(rec.resolution as u8);
    let mut bits = 0u8;
    if rec.top_level {
        bits |= ITEM_TOP_LEVEL;
    }
    if let Some(d) = rec.is_dir {
        bits |= ITEM_KIND_KNOWN;
        if d {
            bits |= ITEM_IS_DIR;
        }
    }
    if rec.complete {
        bits |= ITEM_COMPLETE;
    }
    if rec.dst.is_some() {
        bits |= ITEM_HAS_DST;
    }
    if rec.children_walked {
        bits |= ITEM_CHILDREN_WALKED;
    }
    out.push(bits);
    out.push(rec.src_state as u8);
    out.push(rec.dst_state as u8);
    out.extend_from_slice(&code.to_le_bytes());
    out.extend_from_slice(&rec.unfinished_descendants.to_le_bytes());
    put_blob(out, &rec.src.to_bytes());
    put_blob(out, &rec.dst.as_ref().map(|d| d.to_bytes()).unwrap_or_default());
    put_blob(out, msg.as_bytes());
}

fn blob_with(code: i32, data: Vec<u8>) -> *mut Blob {
    Box::into_raw(Box::new(Blob { code, data }))
}

fn blob_error(kind: FsErrorKind, msg: &str) -> *mut Blob {
    set_glue_error(kind.code(), msg);
    blob_with(kind.code(), Vec::new())
}

/// The per-item outcomes of copy/move `job` ([`encode_report`]).  A Blob
/// with code `NotFound` for a closed context or a job the engine does not
/// know (never submitted, or forgotten): "cannot tell", never "nothing
/// failed".  Read it after the job finished (`REPORT_FINISHED`).
#[no_mangle]
pub extern "C" fn blazer_job_outcomes(ctx: *mut Ctx, job: u64) -> *mut Blob {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(c) = context_of(ctx) else {
            return blob_error(FsErrorKind::NotFound, "context is closed");
        };
        let Some(state) = c.engine.state(job) else {
            return blob_error(FsErrorKind::NotFound, "no such job");
        };
        let Some(report) = c.engine.item_report(job) else {
            return blob_error(FsErrorKind::NotFound, "no such job");
        };
        let finished = matches!(state, STATE_DONE | STATE_FAILED | STATE_CANCELLED);
        blob_with(0, encode_report(&report, finished))
    }))
    .unwrap_or_else(|_| blob_error(FsErrorKind::Internal, "job outcomes panicked"))
}

fn slice_in<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

/// Builds the copy/move spec + options of [`blazer_job_submit_ex`].
pub fn spec_with_targets(
    kind: i32,
    target: &[u8],
    sources: &[Vec<u8>],
    targets: &[Vec<u8>],
    replace: &[bool],
    policy_bits: u32,
    extra: &[u8],
) -> Result<(JobSpec, JobOptions), FsError> {
    let target_dir = decode_location(target)?;
    if sources.is_empty() {
        return Err(FsError::invalid_name("copy/move with no sources"));
    }
    let mut locations: Vec<Location> = Vec::with_capacity(sources.len());
    for s in sources {
        locations.push(decode_location(s)?);
    }
    if policy_bits & !policy::ALL != 0 {
        return Err(FsError::with_message(FsErrorKind::NotSupported, "unknown policy bits"));
    }
    if !targets.is_empty() && targets.len() != sources.len() {
        return Err(FsError::invalid_name("one target per source (or none)"));
    }
    if !replace.is_empty() && replace.len() != targets.len() {
        return Err(FsError::invalid_name("one replace flag per target"));
    }
    let mut overrides: Vec<Option<TargetOverride>> = Vec::with_capacity(targets.len());
    for (i, t) in targets.iter().enumerate() {
        if t.is_empty() {
            overrides.push(None);
            continue;
        }
        let path = BPath::parse(t)?;
        if path.file_name().is_none() {
            return Err(FsError::invalid_name("a target must name an entry, not the root"));
        }
        overrides.push(Some(TargetOverride { path, replace: replace.get(i).copied().unwrap_or(false) }));
    }
    let spec = match kind as u8 {
        k if k == JOB_COPY => JobSpec::Copy {
            sources: locations,
            target_dir,
            preserve: if extra.first() == Some(&1) { Preserve::All } else { Preserve::Basic },
        },
        k if k == JOB_MOVE => JobSpec::Move { sources: locations, target_dir },
        other => {
            return Err(FsError::with_message(
                FsErrorKind::NotSupported,
                format!("job kind {other} takes no targets or policy"),
            ))
        }
    };
    Ok((spec, JobOptions { policy: policy_bits, targets: overrides, prune: Vec::new() }))
}

/// Adds [`JobOptions::prune`] (bridge locations of source folders to rmdir
/// when they are empty after a move retry) to a spec built by
/// [`spec_with_targets`].  Only a move takes them.
pub fn with_prune(spec: &JobSpec, mut options: JobOptions, prune: &[Vec<u8>]) -> Result<JobOptions, FsError> {
    if prune.is_empty() {
        return Ok(options);
    }
    if !matches!(spec, JobSpec::Move { .. }) {
        return Err(FsError::with_message(FsErrorKind::NotSupported, "only a move prunes source folders"));
    }
    for p in prune {
        options.prune.push(decode_location(p)?);
    }
    Ok(options)
}

/// A copy/move like `blazer_job_submit`, plus: `policy` ([`fs_jobs::policy`]
/// bits) the job starts with, and optionally one exact destination per
/// source: `dst_ptrs`/`dst_lens` (null = none; an empty entry = target folder
/// + the source's name) hold absolute paths on the target folder's backend,
/// `replace` (null = all false) one byte per target, 1 = the user already
/// answered Replace / Merge for it.  Returns the job id or a negative error
/// code (thread's last error set).
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn blazer_job_submit_ex(
    ctx: *mut Ctx,
    kind: i32,
    target: *const u8,
    target_len: usize,
    src_ptrs: *const *const u8,
    src_lens: *const usize,
    src_count: usize,
    dst_ptrs: *const *const u8,
    dst_lens: *const usize,
    replace: *const u8,
    policy_bits: u32,
    extra: *const u8,
    extra_len: usize,
) -> i64 {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(c) = context_of(ctx) else {
            set_glue_error(FsErrorKind::NotFound.code(), "context is closed");
            return -(FsErrorKind::NotFound.code() as i64);
        };
        let mut sources = Vec::with_capacity(src_count);
        let mut targets = Vec::new();
        let mut flags = Vec::new();
        for i in 0..src_count {
            let (ptr, len) = unsafe { (*src_ptrs.add(i), *src_lens.add(i)) };
            sources.push(slice_in(ptr, len).to_vec());
            if !dst_ptrs.is_null() && !dst_lens.is_null() {
                let (dp, dl) = unsafe { (*dst_ptrs.add(i), *dst_lens.add(i)) };
                targets.push(slice_in(dp, dl).to_vec());
                flags.push(!replace.is_null() && unsafe { *replace.add(i) } != 0);
            }
        }
        match spec_with_targets(kind, slice_in(target, target_len), &sources, &targets, &flags, policy_bits, slice_in(extra, extra_len)) {
            Ok((spec, options)) => c.engine.submit_with(spec, options) as i64,
            Err(e) => {
                set_glue_error(e.kind.code(), e.to_string());
                -(e.kind.code() as i64)
            }
        }
    }))
    .unwrap_or_else(|_| {
        set_glue_error(FsErrorKind::Internal.code(), "submit panicked");
        -(FsErrorKind::Internal.code() as i64)
    })
}

// -- pre-scan sessions -------------------------------------------------------

pub const PRESCAN_RUNNING: u8 = 0;
pub const PRESCAN_DONE: u8 = 1;
pub const PRESCAN_FAILED: u8 = 2;
pub const PRESCAN_CANCELLED: u8 = 3;

pub struct PrescanSession {
    cancel: CancelToken,
    state: AtomicU8,
    latest: Mutex<PrescanResult>,
}

/// The most pre-scan threads alive at once.  A backend call that hangs
/// without looking at the cancel token cannot be interrupted, so a freed
/// session's thread may live on; past this many the confirm dialog shows
/// "size unknown" instead of starting more.
pub const PRESCAN_MAX_THREADS: usize = 3;

static PRESCAN_THREADS: AtomicUsize = AtomicUsize::new(0);

/// One live pre-scan thread; the slot is given back on drop (also on a panic).
pub struct PrescanSlot(());

impl Drop for PrescanSlot {
    fn drop(&mut self) {
        PRESCAN_THREADS.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Takes a thread slot, or `None` when [`PRESCAN_MAX_THREADS`] are alive.
pub fn prescan_slot() -> Option<PrescanSlot> {
    let mut cur = PRESCAN_THREADS.load(Ordering::SeqCst);
    loop {
        if cur >= PRESCAN_MAX_THREADS {
            return None;
        }
        match PRESCAN_THREADS.compare_exchange(cur, cur + 1, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return Some(PrescanSlot(())),
            Err(now) => cur = now,
        }
    }
}

/// Pre-scan threads alive now (tests).
pub fn live_prescan_threads() -> usize {
    PRESCAN_THREADS.load(Ordering::SeqCst)
}

fn prescans() -> &'static HandleTable<PrescanSession> {
    static TABLE: OnceLock<HandleTable<PrescanSession>> = OnceLock::new();
    TABLE.get_or_init(HandleTable::new)
}

/// Starts counting `sources` on its own thread; returns the session id.
/// `max_entries` / `max_ms` of 0 take the defaults (50,000 / 2,000 ms).
/// `Busy` when [`PRESCAN_MAX_THREADS`] counts are still alive (stuck in a
/// backend call): the caller shows "size unknown".
pub fn prescan_start(ctx: Arc<Ctx>, sources: Vec<Location>, max_entries: u64, max_ms: u64) -> Result<u64, FsError> {
    let Some(slot) = prescan_slot() else {
        return Err(FsError::with_message(FsErrorKind::Busy, "too many size counts are still running"));
    };
    let defaults = PrescanLimits::default();
    let limits = PrescanLimits {
        max_entries: if max_entries == 0 { defaults.max_entries } else { max_entries },
        max_time: if max_ms == 0 { defaults.max_time } else { Duration::from_millis(max_ms) },
    };
    let session = Arc::new(PrescanSession {
        cancel: CancelToken::new(),
        state: AtomicU8::new(PRESCAN_RUNNING),
        latest: Mutex::new(PrescanResult::default()),
    });
    let id = prescans().insert(Arc::clone(&session));
    let worker = Arc::clone(&session);
    let spawned = std::thread::Builder::new().name("blazer-prescan".into()).spawn(move || {
        let _slot = slot;
        let result = catch_unwind(AssertUnwindSafe(|| {
            let mut progress = |r: &PrescanResult| {
                *worker.latest.lock().unwrap_or_else(|e| e.into_inner()) = *r;
            };
            fs_jobs::prescan(&ctx.registry, &sources, limits, &worker.cancel, &mut progress)
        }));
        let state = match result {
            Ok(Ok(r)) => {
                *worker.latest.lock().unwrap_or_else(|e| e.into_inner()) = r;
                PRESCAN_DONE
            }
            Ok(Err(e)) if e.is_interrupted() => PRESCAN_CANCELLED,
            _ => PRESCAN_FAILED,
        };
        worker.state.store(state, Ordering::SeqCst);
    });
    if let Err(e) = spawned {
        prescans().take(id);
        return Err(FsError::with_message(FsErrorKind::Internal, format!("cannot start the pre-scan: {e}")));
    }
    Ok(id)
}

/// `state u8 | complete u8 | files u64 | dirs u64 | bytes u64 | unreadable
/// u64` (LE, 34 bytes); `None` for an unknown or freed id.  While running the
/// numbers are the latest progress (`complete` is 0).
pub fn prescan_poll(id: u64) -> Option<Vec<u8>> {
    let s = prescans().get(id)?;
    let state = s.state.load(Ordering::SeqCst);
    let r = *s.latest.lock().unwrap_or_else(|e| e.into_inner());
    let mut out = Vec::with_capacity(34);
    out.push(state);
    out.push(u8::from(state == PRESCAN_DONE && r.complete));
    out.extend_from_slice(&r.files.to_le_bytes());
    out.extend_from_slice(&r.dirs.to_le_bytes());
    out.extend_from_slice(&r.bytes.to_le_bytes());
    out.extend_from_slice(&r.unreadable.to_le_bytes());
    Some(out)
}

/// Cancels and forgets the session; a second call is a no-op (false).
pub fn prescan_free(id: u64) -> bool {
    match prescans().take(id) {
        Some(s) => {
            s.cancel.cancel();
            true
        }
        None => false,
    }
}

/// Live sessions (tests: a freed session must be gone).
pub fn live_prescans() -> usize {
    prescans().len()
}

// -- JNI ---------------------------------------------------------------------

fn read_bytes(env: &JNIEnv<'_>, arr: jbyteArray) -> Option<Vec<u8>> {
    if arr.is_null() {
        return Some(Vec::new());
    }
    env.convert_byte_array(unsafe { JByteArray::from_raw(arr) }).ok()
}

fn read_bytes_array(env: &mut JNIEnv<'_>, arr: jobjectArray) -> Option<Vec<Vec<u8>>> {
    if arr.is_null() {
        return Some(Vec::new());
    }
    let array = unsafe { JObjectArray::from_raw(arr) };
    let len = env.get_array_length(&array).ok()?;
    let mut out = Vec::with_capacity(len as usize);
    for i in 0..len {
        let item = env.get_object_array_element(&array, i).ok()?;
        if item.is_null() {
            out.push(Vec::new());
            continue;
        }
        let raw = item.into_raw();
        let bytes = env.convert_byte_array(unsafe { JByteArray::from_raw(raw) });
        let _ = env.delete_local_ref(unsafe { JObject::from_raw(raw) });
        out.push(bytes.ok()?);
    }
    Some(out)
}

fn read_booleans(env: &JNIEnv<'_>, arr: jbooleanArray) -> Option<Vec<bool>> {
    if arr.is_null() {
        return Some(Vec::new());
    }
    let array = unsafe { JBooleanArray::from_raw(arr) };
    let len = env.get_array_length(&array).ok()? as usize;
    let mut buf: Vec<jboolean> = vec![0; len];
    env.get_boolean_array_region(&array, 0, &mut buf).ok()?;
    Some(buf.into_iter().map(|b| b != 0).collect())
}

fn to_java(env: &JNIEnv<'_>, bytes: &[u8]) -> jbyteArray {
    env.byte_array_from_slice(bytes)
        .map(|a| a.into_raw())
        .unwrap_or(std::ptr::null_mut())
}

/// The outcome record ([`encode_report`]), or null for an unknown job / a
/// closed context.
#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobOutcomes(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    job: jlong,
) -> jbyteArray {
    catch_unwind(AssertUnwindSafe(|| {
        let b = blazer_job_outcomes(ctx as *mut Ctx, job as u64);
        // SAFETY: `b` comes from Box::into_raw just above.
        let blob = unsafe { Box::from_raw(b) };
        if blob.code != 0 {
            return std::ptr::null_mut();
        }
        to_java(&env, &blob.data)
    }))
    .unwrap_or(std::ptr::null_mut())
}

#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobSubmitEx(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    kind: jint,
    target: jbyteArray,
    sources: jobjectArray,
    targets: jobjectArray,
    replace: jbooleanArray,
    policy_bits: jint,
    prune: jobjectArray,
    extra: jbyteArray,
) -> jlong {
    catch_unwind(AssertUnwindSafe(|| {
        // Read every array before submitting: a pending Java exception must
        // not leave a job running that the caller cannot describe.
        let (Some(target), Some(extra)) = (read_bytes(&env, target), read_bytes(&env, extra)) else {
            set_glue_error(22, "could not read the target / extra bytes");
            return -22;
        };
        let Some(sources) = read_bytes_array(&mut env, sources) else {
            set_glue_error(22, "could not read the source array");
            return -22;
        };
        let Some(targets) = read_bytes_array(&mut env, targets) else {
            set_glue_error(22, "could not read the target array");
            return -22;
        };
        let Some(flags) = read_booleans(&env, replace) else {
            set_glue_error(22, "could not read the replace flags");
            return -22;
        };
        let Some(prune) = read_bytes_array(&mut env, prune) else {
            set_glue_error(22, "could not read the prune array");
            return -22;
        };
        let Some(c) = context_of(ctx as *mut Ctx) else {
            set_glue_error(FsErrorKind::NotFound.code(), "context is closed");
            return -(FsErrorKind::NotFound.code() as jlong);
        };
        let built = spec_with_targets(kind, &target, &sources, &targets, &flags, policy_bits as u32, &extra)
            .and_then(|(spec, options)| with_prune(&spec, options, &prune).map(|o| (spec, o)));
        match built {
            Ok((spec, options)) => c.engine.submit_with(spec, options) as jlong,
            Err(e) => {
                set_glue_error(e.kind.code(), e.to_string());
                -(e.kind.code() as jlong)
            }
        }
    }))
    .unwrap_or_else(|_| {
        set_glue_error(22, "submit panicked");
        -22
    })
}

/// Session id (> 0), or a negative error code with the thread's last error set.
#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativePrescanStart(
    mut env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    sources: jobjectArray,
    max_entries: jlong,
    max_ms: jlong,
) -> jlong {
    catch_unwind(AssertUnwindSafe(|| {
        let Some(c) = context_of(ctx as *mut Ctx) else {
            set_glue_error(FsErrorKind::NotFound.code(), "context is closed");
            return -(FsErrorKind::NotFound.code() as jlong);
        };
        let Some(raw) = read_bytes_array(&mut env, sources) else {
            set_glue_error(22, "could not read the source array");
            return -22;
        };
        let mut locs = Vec::with_capacity(raw.len());
        for r in &raw {
            match decode_location(r) {
                Ok(l) => locs.push(l),
                Err(e) => {
                    set_glue_error(e.kind.code(), e.to_string());
                    return -(e.kind.code() as jlong);
                }
            }
        }
        match prescan_start(c, locs, max_entries.max(0) as u64, max_ms.max(0) as u64) {
            Ok(id) => id as jlong,
            Err(e) => {
                set_glue_error(e.kind.code(), e.to_string());
                -(e.kind.code() as jlong)
            }
        }
    }))
    .unwrap_or_else(|_| {
        set_glue_error(22, "pre-scan start panicked");
        -22
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativePrescanPoll(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    id: jlong,
) -> jbyteArray {
    catch_unwind(AssertUnwindSafe(|| match prescan_poll(id as u64) {
        Some(bytes) => to_java(&env, &bytes),
        None => std::ptr::null_mut(),
    }))
    .unwrap_or(std::ptr::null_mut())
}

/// Cancels and forgets the session.
#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativePrescanFree(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    id: jlong,
) {
    let _ = catch_unwind(|| prescan_free(id as u64));
}

#[cfg(test)]
mod tests {
    use fs_jobs::SkipWhy;

    #[test]
    fn prescan_threads_are_capped_and_slots_come_back() {
        use super::{live_prescan_threads, prescan_slot, PRESCAN_MAX_THREADS};
        assert_eq!(live_prescan_threads(), 0);
        let held: Vec<_> = (0..PRESCAN_MAX_THREADS).map(|_| prescan_slot().expect("slot")).collect();
        assert!(prescan_slot().is_none(), "no thread past the cap");
        drop(held);
        assert_eq!(live_prescan_threads(), 0);
        assert!(prescan_slot().is_some());
        assert_eq!(live_prescan_threads(), 0);
    }

    #[test]
    fn skip_why_codes_are_stable() {
        assert_eq!(SkipWhy::User as u8, 1);
        assert_eq!(SkipWhy::Conflict as u8, 2);
        assert_eq!(SkipWhy::AlreadyThere as u8, 3);
    }
}
