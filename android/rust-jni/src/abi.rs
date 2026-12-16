//! Plain `extern "C"` surface.  The JNI layer is a thin translation of these
//! calls, and the host tests call them directly, so the whole bridge is
//! exercised without a JVM.
//!
//! Conventions:
//! - Every data call returns `*mut Blob` (never null for a non-panic); a
//!   negative `code` means failure and `data` is empty.
//! - Scalar calls return the value, or `-code` (always negative) on failure.
//! - The thread-local error text is set on every failure, so Kotlin can show a
//!   message and the host test can assert on it.
//! - Handles (`*mut Ctx`, `*mut WatchSession`, ...) are owned by the caller and
//!   freed with the matching `_free`.

use std::any::Any;
use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};

use fs_backend::Preserve;
use fs_jobs::{Answer, JobSpec};
use fs_types::wire::{A_CANCEL, A_KEEP_BOTH, A_MERGE, A_RENAME, A_REPLACE, A_SKIP};
use fs_types::{FsError, FsErrorKind, Location};

use crate::ctx::{decode_location, sort_spec, Ctx};
use crate::listing;
use crate::props;
use crate::search::{self, SearchSession};
use crate::handles;
use crate::watch::{self, WatchSession};

// ---------------------------------------------------------------------------
// Error channel

thread_local! {
    static LAST_ERROR: RefCell<(i32, String)> = const { RefCell::new((0, String::new())) };
}

fn set_last_error(code: i32, msg: impl Into<String>) {
    LAST_ERROR.with(|e| *e.borrow_mut() = (code, msg.into()));
}

fn clear_last_error() {
    LAST_ERROR.with(|e| *e.borrow_mut() = (0, String::new()));
}

fn set_fs_error(e: &FsError) {
    set_last_error(e.kind.code(), e.to_string());
}

fn panic_text(p: Box<dyn Any + Send>) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        format!("panic: {s}")
    } else if let Some(s) = p.downcast_ref::<String>() {
        format!("panic: {s}")
    } else {
        "panic: unknown".to_string()
    }
}

/// Resolve a context handle.  Handles are ids from [`crate::handles::contexts`],
/// never raw pointers: a stale or duplicate handle is a typed error, and is
/// never dereferenced (review F1/F2).
pub fn context_of(id: *mut Ctx) -> Option<std::sync::Arc<Ctx>> {
    let key = id as u64;
    if key == 0 {
        return None;
    }
    crate::handles::contexts().get(key)
}

macro_rules! ctx_of {
    ($ptr:expr) => {
        match context_of($ptr) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        }
    };
    ($ptr:expr, $default:expr) => {
        match context_of($ptr) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return $default;
            }
        }
    };
}

/// Copy the thread-local error text into `buf` (UTF-8, not NUL-terminated).
/// Returns the full length so the caller can size a second call.
#[no_mangle]
pub extern "C" fn blazer_last_error(buf: *mut u8, cap: usize) -> usize {
    LAST_ERROR.with(|e| {
        let e = e.borrow();
        let bytes = e.1.as_bytes();
        if !buf.is_null() && cap > 0 {
            let n = bytes.len().min(cap);
            unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), buf, n) };
        }
        bytes.len()
    })
}

/// Used by the JNI glue when its own translation fails (a Java exception, a
/// wrong handle): the thread-local error must never be stale.
pub fn set_glue_error(code: i32, msg: impl Into<String>) {
    set_last_error(code, msg)
}

#[no_mangle]
pub extern "C" fn blazer_last_error_code() -> i32 {
    LAST_ERROR.with(|e| e.borrow().0)
}

// ---------------------------------------------------------------------------
// Blob

#[repr(C)]
pub struct Blob {
    pub code: i32,
    pub data: Vec<u8>,
}

fn blob_ok(data: Vec<u8>) -> *mut Blob {
    Box::into_raw(Box::new(Blob { code: 0, data }))
}

fn blob_err(e: &FsError) -> *mut Blob {
    set_fs_error(e);
    Box::into_raw(Box::new(Blob { code: e.kind.code(), data: Vec::new() }))
}

fn blob_msg(code: i32, msg: impl Into<String>) -> *mut Blob {
    set_last_error(code, msg);
    Box::into_raw(Box::new(Blob { code, data: Vec::new() }))
}

#[no_mangle]
pub extern "C" fn blazer_blob_code(b: *mut Blob) -> i32 {
    if b.is_null() {
        return FsErrorKind::Internal.code();
    }
    unsafe { (*b).code }
}

#[no_mangle]
pub extern "C" fn blazer_blob_len(b: *mut Blob) -> usize {
    if b.is_null() {
        return 0;
    }
    unsafe { (*b).data.len() }
}

#[no_mangle]
pub extern "C" fn blazer_blob_ptr(b: *mut Blob) -> *const u8 {
    if b.is_null() {
        return std::ptr::null();
    }
    unsafe { (*b).data.as_ptr() }
}

#[no_mangle]
pub extern "C" fn blazer_blob_free(b: *mut Blob) {
    if !b.is_null() {
        drop(unsafe { Box::from_raw(b) });
    }
}

macro_rules! guarded {
    ($default:expr, $body:block) => {
        match catch_unwind(AssertUnwindSafe(|| $body)) {
            Ok(v) => v,
            Err(p) => {
                set_last_error(FsErrorKind::Internal.code(), panic_text(p));
                $default
            }
        }
    };
}

fn bytes_in<'a>(ptr: *const u8, len: usize) -> &'a [u8] {
    if ptr.is_null() || len == 0 {
        return &[];
    }
    unsafe { std::slice::from_raw_parts(ptr, len) }
}

/// The mutable twin of [`bytes_in`], for a caller-owned output buffer.
fn bytes_out<'a>(ptr: *mut u8, len: usize) -> &'a mut [u8] {
    if ptr.is_null() || len == 0 {
        return &mut [];
    }
    unsafe { std::slice::from_raw_parts_mut(ptr, len) }
}

// ---------------------------------------------------------------------------
// Context

#[no_mangle]
pub extern "C" fn blazer_abi_version() -> i32 {
    1
}

#[no_mangle]
pub extern "C" fn blazer_ctx_new(workers: i32) -> *mut Ctx {
    guarded!(std::ptr::null_mut(), {
        clear_last_error();
        let id = crate::handles::contexts().insert(std::sync::Arc::new(Ctx::new(workers.max(1) as usize)));
        id as *mut Ctx
    })
}

/// Drops the context if it is still live.  A second call for the same handle is
/// a no-op typed error, never a double free.
#[no_mangle]
pub extern "C" fn blazer_ctx_free(ctx: *mut Ctx) {
    if ctx.is_null() {
        return;
    }
    if crate::handles::contexts().take(ctx as u64).is_none() {
        set_last_error(FsErrorKind::NotFound.code(), "context is closed");
    }
}

// ---------------------------------------------------------------------------
// Listings

/// List one directory.  `out_id`, when non-null, receives the cache id used by
/// [`blazer_resort`].
/// Tells the core where the shipped `blazer-rootd` lives.  The app extracts it
/// from its own APK and calls this before the first root operation.
#[no_mangle]
pub extern "C" fn blazer_set_rootd_path(
    ctx: *mut Ctx,
    path: *const u8,
    path_len: usize,
) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return -FsErrorKind::NotFound.code();
            }
        };
        let bytes = bytes_in(path, path_len);
        if bytes.is_empty() {
            set_last_error(FsErrorKind::InvalidName.code(), "empty daemon path");
            return -FsErrorKind::InvalidName.code();
        }
        let text = match std::str::from_utf8(bytes) {
            Ok(t) => t,
            Err(_) => {
                set_last_error(FsErrorKind::InvalidName.code(), "daemon path is not UTF-8");
                return -FsErrorKind::InvalidName.code();
            }
        };
        ctx.set_rootd_path(std::path::PathBuf::from(text));
        0
    })
}

/// Tells the core the app's cache folder; Immich uploads are staged in
/// `<cache>/immich-staging`.  Called once after the context is made.
#[no_mangle]
pub extern "C" fn blazer_set_cache_dir(ctx: *mut Ctx, path: *const u8, path_len: usize) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(ctx) = context_of(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -FsErrorKind::NotFound.code();
        };
        match path_of(bytes_in(path, path_len)) {
            Ok(p) => {
                ctx.net.set_staging(p.join("immich-staging"));
                0
            }
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

/// The server's thumbnail of an Immich asset (location tag 3 with an
/// `immich://` spec): the image bytes (WebP small, JPEG `large`).
/// Blocking: off the main thread.
#[no_mangle]
pub extern "C" fn blazer_immich_thumb(ctx: *mut Ctx, loc: *const u8, loc_len: usize, large: bool) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let Some(ctx) = context_of(ctx) else {
            return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
        };
        let location = match decode_location(bytes_in(loc, loc_len)) {
            Ok(l) => l,
            Err(e) => return blob_err(&e),
        };
        if !matches!(location.root, fs_types::RootSpec::Immich { .. }) {
            return blob_msg(FsErrorKind::NotSupported.code(), "not an Immich location");
        }
        let Some(backend) = ctx.net.immich_backend(&ctx.registry, &location.root) else {
            return blob_msg(FsErrorKind::NotFound.code(), "no Immich place for this location");
        };
        let cancel = fs_backend::CancelToken::new();
        let cx = fs_backend::OpCtx::new(&cancel);
        match backend.thumbnail(&location.path, large, &cx) {
            Ok(bytes) => blob_ok(bytes),
            Err(e) => blob_err(&e),
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_list(
    ctx: *mut Ctx,
    loc: *const u8,
    loc_len: usize,
    sort: i32,
    reverse: bool,
    show_hidden: bool,
    out_id: *mut u64,
) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        };
        let location = match decode_location(bytes_in(loc, loc_len)) {
            Ok(l) => l,
            Err(e) => return blob_err(&e),
        };
        match listing::list_dir(&ctx, &location, sort_spec(sort, reverse), show_hidden) {
            Ok(res) => {
                if !out_id.is_null() {
                    unsafe { *out_id = res.id };
                }
                blob_ok(res.bytes)
            }
            Err(e) => blob_err(&e),
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_resort(
    ctx: *mut Ctx,
    listing_id: u64,
    sort: i32,
    reverse: bool,
    show_hidden: bool,
) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        };
        match listing::resort(&ctx, listing_id, sort_spec(sort, reverse), show_hidden) {
            Ok(order) => {
                let mut out = Vec::with_capacity(order.len() * 4);
                for idx in order {
                    out.extend_from_slice(&idx.to_le_bytes());
                }
                blob_ok(out)
            }
            Err(e) => blob_err(&e),
        }
    })
}

/// The encoded buffer of a cached listing (the same bytes the list call
/// produced), for the Kotlin side to keep in its model.
#[no_mangle]
pub extern "C" fn blazer_list_bytes(ctx: *mut Ctx, listing_id: u64) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        };
        match crate::listing::list_bytes(&ctx, listing_id) {
            Some(bytes) => blob_ok(bytes),
            None => blob_msg(FsErrorKind::NotFound.code(), "listing expired"),
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_list_free(ctx: *mut Ctx, listing_id: u64) -> i32 {
    let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return -FsErrorKind::Internal.code();
            }
        };
    if ctx.drop_listing(listing_id) {
        0
    } else {
        -FsErrorKind::NotFound.code()
    }
}

#[no_mangle]
pub extern "C" fn blazer_last_error_text_len() -> usize {
    LAST_ERROR.with(|e| e.borrow().1.len())
}

#[no_mangle]
pub extern "C" fn blazer_mime_table(ctx: *mut Ctx) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        };
        blob_ok(ctx.mime.to_wire())
    })
}

// ---------------------------------------------------------------------------
// Properties / capacity / caps

#[no_mangle]
pub extern "C" fn blazer_properties(
    ctx: *mut Ctx,
    loc: *const u8,
    loc_len: usize,
    recursive: bool,
) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        };
        let location = match decode_location(bytes_in(loc, loc_len)) {
            Ok(l) => l,
            Err(e) => return blob_err(&e),
        };
        match props::properties(&ctx, &location, recursive) {
            Ok(b) => blob_ok(b),
            Err(e) => blob_err(&e),
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_statfs(ctx: *mut Ctx, loc: *const u8, loc_len: usize) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        };
        let location = match decode_location(bytes_in(loc, loc_len)) {
            Ok(l) => l,
            Err(e) => return blob_err(&e),
        };
        match props::statfs(&ctx, &location) {
            Ok(b) => blob_ok(b),
            Err(e) => blob_err(&e),
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_caps(ctx: *mut Ctx, loc: *const u8, loc_len: usize) -> i64 {
    guarded!(-(FsErrorKind::Internal.code() as i64), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return -(FsErrorKind::Internal.code() as i64);
            }
        };
        let location = match decode_location(bytes_in(loc, loc_len)) {
            Ok(l) => l,
            Err(e) => {
                set_fs_error(&e);
                return -(e.kind.code() as i64);
            }
        };
        match props::caps(&ctx, &location) {
            Ok(c) => c as i64,
            Err(e) => {
                set_fs_error(&e);
                -(e.kind.code() as i64)
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Watches

#[no_mangle]
pub extern "C" fn blazer_watch_start(
    ctx: *mut Ctx,
    loc: *const u8,
    loc_len: usize,
) -> *mut WatchSession {
    guarded!(std::ptr::null_mut(), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return std::ptr::null_mut();
            }
        };
        let location = match decode_location(bytes_in(loc, loc_len)) {
            Ok(l) => l,
            Err(e) => {
                set_fs_error(&e);
                return std::ptr::null_mut();
            }
        };
        match watch::start(&ctx, &location) {
            Ok(s) => crate::handles::watches().insert(s) as *mut WatchSession,
            Err(e) => {
                set_fs_error(&e);
                std::ptr::null_mut()
            }
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_watch_poll(handle: *mut WatchSession) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        let Some(session) = handles::watches().get(handle as u64) else {
            return blob_msg(FsErrorKind::NotFound.code(), "watch handle is closed");
        };
        blob_ok(session.poll())
    })
}

#[no_mangle]
pub extern "C" fn blazer_watch_ended(handle: *mut WatchSession) -> bool {
    match handles::watches().get(handle as u64) {
        Some(session) => session.has_ended(),
        None => true,
    }
}

#[no_mangle]
pub extern "C" fn blazer_watch_stop(handle: *mut WatchSession) {
    if let Some(session) = handles::watches().get(handle as u64) {
        session.stop();
    }
}

/// Stops and removes the handle.  The second call for the same id is a typed
/// error, never a second free (review F2).
#[no_mangle]
pub extern "C" fn blazer_watch_free(handle: *mut WatchSession) {
    match handles::watches().take(handle as u64) {
        Some(session) => session.stop(),
        None => set_last_error(FsErrorKind::NotFound.code(), "watch handle is closed"),
    }
}

// ---------------------------------------------------------------------------
// Search

#[no_mangle]
pub extern "C" fn blazer_search_start(
    ctx: *mut Ctx,
    loc: *const u8,
    loc_len: usize,
    query: *const u8,
    query_len: usize,
    max_results: i32,
) -> *mut SearchSession {
    guarded!(std::ptr::null_mut(), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return std::ptr::null_mut();
            }
        };
        let location = match decode_location(bytes_in(loc, loc_len)) {
            Ok(l) => l,
            Err(e) => {
                set_fs_error(&e);
                return std::ptr::null_mut();
            }
        };
        let max = if max_results <= 0 { 5_000 } else { max_results as usize };
        match search::start(&ctx, &location, bytes_in(query, query_len), max) {
            Ok(s) => crate::handles::searches().insert(s) as *mut SearchSession,
            Err(e) => {
                set_fs_error(&e);
                std::ptr::null_mut()
            }
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_search_poll(ctx: *mut Ctx, handle: *mut SearchSession) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        let ctx = ctx_of!(ctx);
        let Some(session) = handles::searches().get(handle as u64) else {
            return blob_msg(FsErrorKind::NotFound.code(), "search handle is closed");
        };
        blob_ok(session.poll(&ctx))
    })
}

#[no_mangle]
pub extern "C" fn blazer_search_done(handle: *mut SearchSession) -> bool {
    match handles::searches().get(handle as u64) {
        Some(session) => session.is_done(),
        None => true,
    }
}

#[no_mangle]
pub extern "C" fn blazer_search_cancel(handle: *mut SearchSession) {
    if let Some(session) = handles::searches().get(handle as u64) {
        session.cancel();
    }
}

#[no_mangle]
pub extern "C" fn blazer_search_error(handle: *mut SearchSession) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        let Some(session) = handles::searches().get(handle as u64) else {
            return blob_ok(Vec::new());
        };
        match session.error_text() {
            Some(text) => {
                set_last_error(FsErrorKind::Internal.code(), &text);
                blob_ok(text.into_bytes())
            }
            None => blob_ok(Vec::new()),
        }
    })
}

/// Cancels and removes the handle.  The second call for the same id is a typed
/// error, never a second free (review F1).
#[no_mangle]
pub extern "C" fn blazer_search_free(handle: *mut SearchSession) {
    match handles::searches().take(handle as u64) {
        Some(session) => session.cancel(),
        None => set_last_error(FsErrorKind::NotFound.code(), "search handle is closed"),
    }
}

// ---------------------------------------------------------------------------
// Jobs

fn spec_from(
    kind: i32,
    target: &[u8],
    sources: &[Vec<u8>],
    extra: &[u8],
) -> Result<JobSpec, FsError> {
    use fs_types::wire::*;
    let target = decode_location(target)?;
    let mut locations: Vec<Location> = Vec::with_capacity(sources.len());
    for s in sources {
        locations.push(decode_location(s)?);
    }
    match kind as u8 {
        k if k == JOB_COPY => {
            if locations.is_empty() {
                return Err(FsError::invalid_name("copy with no sources"));
            }
            Ok(JobSpec::Copy {
            sources: locations,
            target_dir: target,
            preserve: if extra.first() == Some(&1) { Preserve::All } else { Preserve::Basic },
        })
        }
        k if k == JOB_MOVE => {
            if locations.is_empty() {
                return Err(FsError::invalid_name("move with no sources"));
            }
            Ok(JobSpec::Move { sources: locations, target_dir: target })
        }
        k if k == JOB_DELETE => {
            if locations.is_empty() {
                return Err(FsError::invalid_name("delete with no paths"));
            }
            Ok(JobSpec::Delete { paths: locations })
        }
        k if k == JOB_RENAME => {
            if extra.is_empty() {
                return Err(FsError::invalid_name("rename without a new name"));
            }
            // A name must be one path segment; validating here avoids a join
            // failure deep inside the engine.
            if extra.contains(&b'/') || extra.contains(&0) || extra == b"." || extra == b".." {
                return Err(FsError::invalid_name("invalid new name"));
            }
            Ok(JobSpec::Rename { path: target, new_name: extra.to_vec() })
        }
        k if k == JOB_MKDIR => Ok(JobSpec::Mkdir { path: target }),
        k if k == JOB_CREATE_FILE => Ok(JobSpec::CreateFile { path: target }),
        // Pack: `target` is the new archive file, `extra` is one format byte
        // (see `pack_format`) followed by an optional UTF-8 password.
        k if k == JOB_PACK => {
            if locations.is_empty() {
                return Err(FsError::invalid_name("pack with no sources"));
            }
            let (&code, pw) = extra
                .split_first()
                .ok_or_else(|| FsError::invalid_name("pack without a format"))?;
            let format = pack_format(code)?;
            Ok(JobSpec::Pack {
                sources: locations,
                output: target,
                format,
                password: password_of(pw)?,
            })
        }
        // Extract: `target` is the folder, the sources are archive files and
        // `extra` is an optional UTF-8 password (empty = none).
        k if k == JOB_EXTRACT => {
            if locations.is_empty() {
                return Err(FsError::invalid_name("extract with no archives"));
            }
            Ok(JobSpec::Extract {
                archives: locations,
                target_dir: target,
                password: password_of(extra)?,
            })
        }
        other => Err(FsError::with_message(
            FsErrorKind::NotSupported,
            format!("job kind {other} is not exposed yet"),
        )),
    }
}

/// The bridge's pack format byte.  Only the formats the core can **write**:
/// 1 zip, 2 tar, 3 tar.gz, 4 tar.zst.  A stable part of the Kotlin contract
/// (`logic/ArchiveFormats.kt`).
pub fn pack_format(code: u8) -> Result<fs_archive::ArchiveFormat, FsError> {
    use fs_archive::ArchiveFormat;
    match code {
        1 => Ok(ArchiveFormat::Zip),
        2 => Ok(ArchiveFormat::Tar),
        3 => Ok(ArchiveFormat::TarGz),
        4 => Ok(ArchiveFormat::TarZst),
        other => Err(FsError::with_message(
            FsErrorKind::NotSupported,
            format!("archive format {other} cannot be written"),
        )),
    }
}

/// An optional password from the bridge: empty = none; bytes that are not
/// UTF-8 cannot be a password (never echoed into the error).
fn password_of(bytes: &[u8]) -> Result<Option<String>, FsError> {
    if bytes.is_empty() {
        return Ok(None);
    }
    match std::str::from_utf8(bytes) {
        Ok(s) => Ok(Some(s.to_string())),
        Err(_) => Err(FsError::invalid_name("the password is not UTF-8")),
    }
}

#[no_mangle]
pub extern "C" fn blazer_job_submit(
    ctx: *mut Ctx,
    kind: i32,
    target: *const u8,
    target_len: usize,
    src_ptrs: *const *const u8,
    src_lens: *const usize,
    src_count: usize,
    extra: *const u8,
    extra_len: usize,
) -> i64 {
    guarded!(-(FsErrorKind::Internal.code() as i64), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return -(FsErrorKind::Internal.code() as i64);
            }
        };
        let mut sources: Vec<Vec<u8>> = Vec::with_capacity(src_count);
        for i in 0..src_count {
            let ptr = unsafe { *src_ptrs.add(i) };
            let len = unsafe { *src_lens.add(i) };
            sources.push(bytes_in(ptr, len).to_vec());
        }
        let spec = match spec_from(kind, bytes_in(target, target_len), &sources, bytes_in(extra, extra_len)) {
            Ok(s) => s,
            Err(e) => {
                set_fs_error(&e);
                return -(e.kind.code() as i64);
            }
        };
        ctx.engine.submit(spec) as i64
    })
}

#[no_mangle]
pub extern "C" fn blazer_job_snapshot(ctx: *mut Ctx, job: u64) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        };
        match ctx.engine.snapshot(job) {
            Some(s) => blob_ok(s.encode().to_vec()),
            None => blob_msg(FsErrorKind::NotFound.code(), "no such job"),
        }
    })
}

/// All live jobs: a 16-byte header (`'BLJ2'`, record count, header length),
/// then the fixed 128-byte records, then the current-name arena the records
/// point into.  The count is explicit because the arena has no self-describing
/// length (review finding C2).
pub const SNAPSHOTS_MAGIC: u32 = u32::from_le_bytes(*b"BLJ2");
pub const SNAPSHOTS_HEADER: usize = 16;

#[no_mangle]
pub extern "C" fn blazer_job_snapshots(ctx: *mut Ctx) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        };
        let mut out = vec![0u8; SNAPSHOTS_HEADER];
        // snapshot_all writes offsets relative to the buffer, so the header
        // must already be there when it runs.
        ctx.engine.snapshot_all(&mut out);
        // The count is derived from the buffer itself: the arena starts right
        // after the last record and the first record's name offset points at
        // it, so no second view of the engine is needed (review F18).
        let count = if out.len() <= SNAPSHOTS_HEADER {
            0usize
        } else {
            let name_off = u32::from_le_bytes([
                out[16 + 88],
                out[16 + 89],
                out[16 + 90],
                out[16 + 91],
            ]) as usize;
            let derived = name_off
                .checked_sub(SNAPSHOTS_HEADER)
                .map(|d| d / fs_types::wire::SNAPSHOT_LEN)
                .unwrap_or(0);
            if SNAPSHOTS_HEADER + derived.saturating_mul(fs_types::wire::SNAPSHOT_LEN) <= out.len() {
                derived
            } else {
                ctx.engine.job_ids().len()
            }
        };
        out[0..4].copy_from_slice(&SNAPSHOTS_MAGIC.to_le_bytes());
        out[4..8].copy_from_slice(&(count as u32).to_le_bytes());
        out[8..12].copy_from_slice(&(SNAPSHOTS_HEADER as u32).to_le_bytes());
        out[12..16].copy_from_slice(&0u32.to_le_bytes());
        blob_ok(out)
    })
}

#[no_mangle]
pub extern "C" fn blazer_job_question(ctx: *mut Ctx, job: u64) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        };
        match ctx.engine.question(job) {
            Some(q) => blob_ok(q.bytes.clone()),
            None => blob_ok(Vec::new()),
        }
    })
}

/// `bit` is the `A_*` answer bit; `all` sets the sticky "apply to all" flag
/// where the answer supports it; `name` is only used for `A_RENAME`.
#[no_mangle]
pub extern "C" fn blazer_job_answer(
    ctx: *mut Ctx,
    job: u64,
    question_id: u32,
    bit: u16,
    all: bool,
    name: *const u8,
    name_len: usize,
) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return -FsErrorKind::Internal.code();
            }
        };
        let answer = match answer_from(bit, all, bytes_in(name, name_len)) {
            Ok(a) => a,
            Err(e) => {
                set_fs_error(&e);
                return -e.kind.code();
            }
        };
        match ctx.engine.answer(job, question_id, answer) {
            Ok(()) => 0,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

fn answer_from(bit: u16, all: bool, name: &[u8]) -> Result<Answer, FsError> {
    Ok(match bit {
        b if b == A_REPLACE => Answer::Replace { all },
        b if b == A_MERGE => Answer::Merge { all },
        b if b == A_SKIP => Answer::Skip { all },
        b if b == A_KEEP_BOTH => Answer::KeepBoth { all },
        b if b == A_RENAME => {
            if name.is_empty() {
                return Err(FsError::invalid_name("rename answer without a name"));
            }
            Answer::Rename { name: name.to_vec() }
        }
        b if b == fs_types::wire::A_RETRY => Answer::Retry,
        b if b == A_CANCEL => Answer::Cancel,
        b if b == fs_types::wire::A_REMOUNT => Answer::Remount,
        b if b == fs_types::wire::A_USER_ACTION_DONE => Answer::UserActionDone { ok: true },
        _ => {
            return Err(FsError::with_message(
                FsErrorKind::NotSupported,
                format!("unknown answer bit {bit}"),
            ))
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_job_pause(ctx: *mut Ctx, job: u64) -> i32 {
    let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return -FsErrorKind::Internal.code();
            }
        };
    ctx.engine.pause(job);
    0
}

#[no_mangle]
pub extern "C" fn blazer_job_resume(ctx: *mut Ctx, job: u64) -> i32 {
    let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return -FsErrorKind::Internal.code();
            }
        };
    ctx.engine.resume(job);
    0
}

#[no_mangle]
pub extern "C" fn blazer_job_cancel(ctx: *mut Ctx, job: u64) -> i32 {
    let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return -FsErrorKind::Internal.code();
            }
        };
    ctx.engine.cancel(job);
    0
}

#[no_mangle]
pub extern "C" fn blazer_job_results(ctx: *mut Ctx, job: u64) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        };
        let mut out = Vec::new();
        ctx.engine.take_results(job, &mut out);
        blob_ok(out)
    })
}

/// Up to three warning lines, plus a count of the rest; empty if none.
pub fn warning_summary(w: &[String]) -> String {
    let mut out = w.iter().take(3).cloned().collect::<Vec<_>>().join("\n");
    if w.len() > 3 {
        out.push_str(&format!("\n… and {} more", w.len() - 3));
    }
    out
}

#[no_mangle]
pub extern "C" fn blazer_job_error(ctx: *mut Ctx, job: u64) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
            }
        };
        match ctx.engine.job_error(job) {
            Some(e) => blob_ok(e.to_string().into_bytes()),
            // A job that finished without a fatal error may still have left
            // things out (B6 refused entries, R19-9 names, M2 changed files):
            // hand back the first warning texts so the UI can say so.
            None => blob_ok(warning_summary(&ctx.engine.warnings(job)).into_bytes()),
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_job_forget(ctx: *mut Ctx, job: u64) -> i32 {
    let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return -FsErrorKind::Internal.code();
            }
        };
    if ctx.engine.forget(job) {
        0
    } else {
        -FsErrorKind::Busy.code()
    }
}

// ---------------------------------------------------------------------------
// Document handles (provider IO).  A proxy file descriptor needs random access,
// so these are positional: `blazer_doc_read`/`blazer_doc_write` never move a
// cursor.  Phase 2a was read-only; phase 3b adds writable handles for the local
// and root backends (network places are refused in `doc.rs`, review 3a F1).

/// `blazer_doc_open` mode codes.  Part of the Kotlin contract (`OpenMode`).
/// `DOC_MODE_READ_WRITE_TRUNCATE` extends the four modes phase 3b's interface
/// note lists, because `rwt` is read+write *and* truncating and neither `1`
/// (write+truncate, no read) nor `2` (read+write, no truncate) can express it.
pub const DOC_MODE_READ: i32 = 0;
/// Write, truncating the file at open (`w`, `wt`).
pub const DOC_MODE_WRITE: i32 = 1;
/// Read and write, keeping the content (`rw`).
pub const DOC_MODE_READ_WRITE: i32 = 2;
/// Write at the end, keeping the content (`wa`).
pub const DOC_MODE_APPEND: i32 = 3;
/// Read and write, truncating the file at open (`rwt`).
pub const DOC_MODE_READ_WRITE_TRUNCATE: i32 = 4;

#[no_mangle]
/// Open one location.  `mode` is one of the `DOC_MODE_*` codes.  Returns the
/// handle id (> 0), or `-code`.  Creating a document is not part of an open: a
/// write mode on a missing document is `NotFound`.
pub extern "C" fn blazer_doc_open(
    ctx: *mut Ctx,
    loc: *const u8,
    loc_len: usize,
    mode: i32,
) -> i64 {
    guarded!(-(FsErrorKind::Internal.code() as i64), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return -(FsErrorKind::NotFound.code() as i64);
            }
        };
        let mode = match crate::doc::DocMode::from_code(mode) {
            Ok(m) => m,
            Err(e) => {
                set_fs_error(&e);
                return -(e.kind.code() as i64);
            }
        };
        let location = match decode_location(bytes_in(loc, loc_len)) {
            Ok(l) => l,
            Err(e) => {
                set_fs_error(&e);
                return -(e.kind.code() as i64);
            }
        };
        match crate::doc::DocHandle::open(&ctx, &location, mode) {
            Ok(handle) => crate::handles::docs().insert(std::sync::Arc::new(handle)) as i64,
            Err(e) => {
                set_fs_error(&e);
                -(e.kind.code() as i64)
            }
        }
    })
}

#[no_mangle]
/// Read at `offset` into `buf`.  Bytes read (0 at EOF), or `-code`.
pub extern "C" fn blazer_doc_read(handle: i64, offset: i64, buf: *mut u8, cap: usize) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(doc) = handles::docs().get(handle as u64) else {
            set_last_error(FsErrorKind::NotFound.code(), "document handle is closed");
            return -FsErrorKind::NotFound.code();
        };
        if offset < 0 {
            set_last_error(FsErrorKind::InvalidName.code(), "negative read offset");
            return -FsErrorKind::InvalidName.code();
        }
        let out = bytes_out(buf, cap);
        match doc.read_at(offset as u64, out) {
            Ok(n) => n as i32,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

#[no_mangle]
/// Write `buf` at `offset`.  Bytes written (the whole buffer), or `-code`.
pub extern "C" fn blazer_doc_write(handle: i64, offset: i64, buf: *const u8, cap: usize) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(doc) = handles::docs().get(handle as u64) else {
            set_last_error(FsErrorKind::NotFound.code(), "document handle is closed");
            return -FsErrorKind::NotFound.code();
        };
        if offset < 0 {
            set_last_error(FsErrorKind::InvalidName.code(), "negative write offset");
            return -FsErrorKind::InvalidName.code();
        }
        match doc.write_at(offset as u64, bytes_in(buf, cap)) {
            Ok(n) => n as i32,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

#[no_mangle]
/// Flush a writable handle without closing it.  0, or `-code`.
pub extern "C" fn blazer_doc_fsync(handle: i64) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(doc) = handles::docs().get(handle as u64) else {
            set_last_error(FsErrorKind::NotFound.code(), "document handle is closed");
            return -FsErrorKind::NotFound.code();
        };
        match doc.sync() {
            Ok(()) => 0,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

#[no_mangle]
/// Truncate one writable handle's document to 0 bytes.  0, or `-code`.
///
/// Separate from `blazer_doc_open` on purpose (fix round 1 of task 3c): the
/// provider creates the proxy fd first and truncates **last**, so a failure
/// anywhere before this call — including the fd creation — leaves the file
/// exactly as it was.  A read-only handle is `NotSupported`.
pub extern "C" fn blazer_doc_truncate(handle: i64) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(doc) = handles::docs().get(handle as u64) else {
            set_last_error(FsErrorKind::NotFound.code(), "document handle is closed");
            return -FsErrorKind::NotFound.code();
        };
        match doc.truncate() {
            Ok(()) => 0,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

#[no_mangle]
/// Size the proxy fd reports, or -1 when it is unknown.  A failure is `-code`;
/// `NotFound` (code 1) is therefore also -1, and the error channel
/// (`blazer_last_error_code`) is what tells the two apart.  For a writable
/// handle this is the size *at open* (the provider reports 0 at handoff for a
/// mode it is about to truncate), lowered to 0 by a successful
/// `blazer_doc_truncate`; growth is the provider's high-water mark.
pub extern "C" fn blazer_doc_size(handle: i64) -> i64 {
    guarded!(-(FsErrorKind::Internal.code() as i64), {
        clear_last_error();
        let Some(doc) = handles::docs().get(handle as u64) else {
            set_last_error(FsErrorKind::NotFound.code(), "document handle is closed");
            return -(FsErrorKind::NotFound.code() as i64);
        };
        // -1 is the unknown sentinel, so a size that cannot be represented is
        // reported as unknown instead of wrapping negative.
        match doc.size() {
            Some(size) => i64::try_from(size).unwrap_or(-1),
            None => -1,
        }
    })
}

#[no_mangle]
/// Close one handle: a write handle is finished (`finish`, the "content is
/// complete" contract) and the read handle is dropped.  The second call is a
/// typed error, never a second free.  A failed `finish` is `-code`.
pub extern "C" fn blazer_doc_close(handle: i64) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        match handles::docs().take(handle as u64) {
            Some(doc) => match doc.close() {
                Ok(()) => {
                    clear_last_error();
                    0
                }
                Err(e) => {
                    set_fs_error(&e);
                    -e.kind.code()
                }
            },
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "document handle is closed");
                -FsErrorKind::NotFound.code()
            }
        }
    })
}

// ---------------------------------------------------------------------------
// One-shot filesystem operations (provider create / delete / rename)

/// `blazer_fs_op` op numbers.  Part of the Kotlin contract (`DocumentOps`).
///
/// - `1` mkdir,
/// - `2` create one empty file, exclusively (`Exists` if the name is taken),
/// - `3` remove one file/symlink or one **empty** directory,
/// - `4` rename/move `loc` to `other` inside one backend, never replacing.
pub use crate::fsop::{FS_OP_CREATE_FILE, FS_OP_MKDIR, FS_OP_REMOVE, FS_OP_RENAME};

#[no_mangle]
/// One filesystem operation.  `mode` is creation mode bits (`0` = default) for
/// mkdir/create and is ignored by remove/rename; `other` is required by rename
/// and must be empty otherwise.  Returns `0`, or `-code`.
///
/// Refusals are typed and happen before anything is touched: a network place
/// never opens a connection, and an unknown op is `NotSupported`.
pub extern "C" fn blazer_fs_op(
    ctx: *mut Ctx,
    op: i32,
    loc: *const u8,
    loc_len: usize,
    other: *const u8,
    other_len: usize,
    mode: i32,
) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let ctx = match context_of(ctx) {
            Some(c) => c,
            None => {
                set_last_error(FsErrorKind::NotFound.code(), "context is closed");
                return -FsErrorKind::NotFound.code();
            }
        };
        let location = match decode_location(bytes_in(loc, loc_len)) {
            Ok(l) => l,
            Err(e) => {
                set_fs_error(&e);
                return -e.kind.code();
            }
        };
        let other_bytes = bytes_in(other, other_len);
        let other = if other_bytes.is_empty() {
            None
        } else {
            match decode_location(other_bytes) {
                Ok(l) => Some(l),
                Err(e) => {
                    set_fs_error(&e);
                    return -e.kind.code();
                }
            }
        };
        match crate::fsop::fs_op(&ctx, op, &location, other.as_ref(), mode) {
            Ok(()) => 0,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Network places (SFTP).  Additive: nothing above calls into these.

fn ctx_net(ctx: *mut Ctx) -> Option<std::sync::Arc<Ctx>> {
    context_of(ctx)
}

#[no_mangle]
pub extern "C" fn blazer_net_place_set(
    ctx: *mut Ctx,
    id: u32,
    spec: *const u8,
    spec_len: usize,
    identity: *const u8,
    identity_len: usize,
    known_hosts: *const u8,
    known_hosts_len: usize,
    secret: *const u8,
    secret_len: usize,
) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(ctx) = ctx_net(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -FsErrorKind::NotFound.code();
        };
        let spec = match std::str::from_utf8(bytes_in(spec, spec_len)) {
            Ok(s) => s,
            Err(_) => {
                set_last_error(FsErrorKind::InvalidName.code(), "the place spec is not UTF-8");
                return -FsErrorKind::InvalidName.code();
            }
        };
        let identity = std::str::from_utf8(bytes_in(identity, identity_len)).ok();
        let known = std::str::from_utf8(bytes_in(known_hosts, known_hosts_len)).ok();
        // A secret is never echoed into an error.  An empty buffer means
        // "none"; bytes that are not UTF-8 cannot be a password, and quietly
        // dropping them would register a place whose login can never work.
        let secret_bytes = bytes_in(secret, secret_len);
        let secret = if secret_bytes.is_empty() {
            None
        } else {
            match std::str::from_utf8(secret_bytes) {
                Ok(s) => Some(s),
                Err(_) => {
                    set_last_error(FsErrorKind::InvalidName.code(), "the place secret is not UTF-8");
                    return -FsErrorKind::InvalidName.code();
                }
            }
        };
        match ctx.net.configure(id, spec, identity, None, known, secret) {
            Ok(()) => 0,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_net_place_clear(ctx: *mut Ctx, id: u32) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(ctx) = ctx_net(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -FsErrorKind::NotFound.code();
        };
        if ctx.net.forget(id) {
            0
        } else {
            -FsErrorKind::NotFound.code()
        }
    })
}

/// 1 = something is listening, 0 = not, negative = a typed error.
#[no_mangle]
pub extern "C" fn blazer_net_probe(ctx: *mut Ctx, id: u32, timeout_ms: i64) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(ctx) = ctx_net(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -FsErrorKind::NotFound.code();
        };
        let timeout = std::time::Duration::from_millis(timeout_ms.clamp(50, 10_000) as u64);
        match ctx.net.probe(id, timeout) {
            Ok(true) => 1,
            Ok(false) => 0,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

/// `[present u8][changed u8][revoked u8][fp_len u16][alg_len u16][fp][alg]`
#[no_mangle]
pub extern "C" fn blazer_net_host_key_offer(ctx: *mut Ctx, id: u32) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let Some(ctx) = ctx_net(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
        };
        match ctx.net.offer(id) {
            Ok(b) => blob_ok(b),
            Err(e) => blob_err(&e),
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_net_host_key_accept(
    ctx: *mut Ctx,
    id: u32,
    fingerprint: *const u8,
    fp_len: usize,
) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(ctx) = ctx_net(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -FsErrorKind::NotFound.code();
        };
        let fp = String::from_utf8_lossy(bytes_in(fingerprint, fp_len)).into_owned();
        match ctx.net.accept_key(&ctx.registry, id, &fp) {
            Ok(()) => 0,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_net_host_key_replace(
    ctx: *mut Ctx,
    id: u32,
    fingerprint: *const u8,
    fp_len: usize,
) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(ctx) = ctx_net(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -FsErrorKind::NotFound.code();
        };
        let fp = String::from_utf8_lossy(bytes_in(fingerprint, fp_len)).into_owned();
        match ctx.net.replace_key(&ctx.registry, id, &fp) {
            Ok(()) => 0,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

#[no_mangle]
pub extern "C" fn blazer_net_disconnect(ctx: *mut Ctx, id: u32) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(ctx) = ctx_net(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -FsErrorKind::NotFound.code();
        };
        match ctx.net.disconnect(id) {
            Ok(()) => 0,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

// ---------------------------------------------------------------------------
// Archives as folders (location tag 4).  Additive.

/// The archive a tag-4 location points into, created if needed.
fn archive_outer(ctx: &Ctx, loc: &[u8]) -> Result<Location, FsError> {
    let loc = decode_location(loc)?;
    let fs_types::RootSpec::Archive { outer } = &loc.root else {
        return Err(FsError::invalid_name("not an archive location"));
    };
    // Make sure the backend exists (the factory records it in the table).
    ctx.registry.require(&loc.root)?;
    Ok((**outer).clone())
}

/// Give an open archive a password (empty = clear it).  `loc` is any tag-4
/// location inside it.  0, or a negative typed code.
#[no_mangle]
pub extern "C" fn blazer_archive_password(
    ctx: *mut Ctx,
    loc: *const u8,
    loc_len: usize,
    password: *const u8,
    password_len: usize,
) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(ctx) = context_of(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -FsErrorKind::NotFound.code();
        };
        let result = archive_outer(&ctx, bytes_in(loc, loc_len)).and_then(|outer| {
            let pw = password_of(bytes_in(password, password_len))?;
            ctx.archives.set_password(&outer, pw)
        });
        match result {
            Ok(()) => 0,
            Err(e) => {
                set_fs_error(&e);
                -e.kind.code()
            }
        }
    })
}

/// Close an archive the pane no longer shows (index + password dropped).
/// 1 when it was open, 0 when not, negative on a bad location.
#[no_mangle]
pub extern "C" fn blazer_archive_forget(ctx: *mut Ctx, loc: *const u8, loc_len: usize) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        let Some(ctx) = context_of(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -FsErrorKind::NotFound.code();
        };
        let loc = match decode_location(bytes_in(loc, loc_len)) {
            Ok(l) => l,
            Err(e) => {
                set_fs_error(&e);
                return -e.kind.code();
            }
        };
        let fs_types::RootSpec::Archive { outer } = &loc.root else {
            set_last_error(FsErrorKind::InvalidName.code(), "not an archive location");
            return -FsErrorKind::InvalidName.code();
        };
        i32::from(ctx.archives.forget(&ctx.registry, outer))
    })
}

// ---------------------------------------------------------------------------
// The sorter (step 4).  Rule JSON in, JSON out; see `sorter.rs`.

fn path_of(bytes: &[u8]) -> Result<std::path::PathBuf, FsError> {
    use std::os::unix::ffi::OsStrExt;
    if bytes.is_empty() || bytes[0] != b'/' || bytes.contains(&0) {
        return Err(FsError::invalid_name("the journal path must be absolute"));
    }
    Ok(std::path::PathBuf::from(std::ffi::OsStr::from_bytes(bytes)))
}

fn json_blob(v: Result<serde_json::Value, FsError>) -> *mut Blob {
    match v {
        Ok(v) => blob_ok(v.to_string().into_bytes()),
        Err(e) => blob_err(&e),
    }
}

/// A dry run of one rule: JSON (see `sorter::plan_json`).  Lists the rule's
/// sources, so the caller is off the main thread.
#[no_mangle]
pub extern "C" fn blazer_sort_plan(
    ctx: *mut Ctx,
    rule: *const u8,
    rule_len: usize,
    trash: *const u8,
    trash_len: usize,
) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let Some(ctx) = context_of(ctx) else {
            return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
        };
        json_blob(crate::sorter::parse_rule(bytes_in(rule, rule_len)).and_then(|r| {
            let trash = opt_path_of(bytes_in(trash, trash_len))?;
            crate::sorter::plan_json(&ctx, &r, trash.as_deref())
        }))
    })
}

/// An optional absolute path: empty bytes = none.
fn opt_path_of(bytes: &[u8]) -> Result<Option<std::path::PathBuf>, FsError> {
    if bytes.is_empty() {
        Ok(None)
    } else {
        path_of(bytes).map(Some)
    }
}

/// Plan and start one run of a rule; the job id, or a negative typed code.
#[no_mangle]
pub extern "C" fn blazer_sort_run(
    ctx: *mut Ctx,
    rule: *const u8,
    rule_len: usize,
    journal: *const u8,
    journal_len: usize,
    trash: *const u8,
    trash_len: usize,
) -> i64 {
    guarded!(-(FsErrorKind::Internal.code() as i64), {
        clear_last_error();
        let Some(ctx) = context_of(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -(FsErrorKind::NotFound.code() as i64);
        };
        let result = crate::sorter::parse_rule(bytes_in(rule, rule_len)).and_then(|r| {
            let journal = path_of(bytes_in(journal, journal_len))?;
            let trash = opt_path_of(bytes_in(trash, trash_len))?;
            crate::sorter::run(&ctx, &r, &journal, trash.as_deref())
        });
        match result {
            Ok(job) => job as i64,
            Err(e) => {
                set_fs_error(&e);
                -(e.kind.code() as i64)
            }
        }
    })
}

/// The runs of a journal, newest first (JSON array).
#[no_mangle]
pub extern "C" fn blazer_sort_history(journal: *const u8, journal_len: usize) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        json_blob(path_of(bytes_in(journal, journal_len)).and_then(|j| crate::sorter::history_json(&j)))
    })
}

/// Undo one run; JSON report.  Synchronous.
#[no_mangle]
pub extern "C" fn blazer_sort_undo(
    ctx: *mut Ctx,
    journal: *const u8,
    journal_len: usize,
    run_id: u64,
) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let Some(ctx) = context_of(ctx) else {
            return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
        };
        json_blob(
            path_of(bytes_in(journal, journal_len))
                .and_then(|j| crate::sorter::undo_json(&ctx, &j, run_id)),
        )
    })
}

/// The disk shares of an SMB server (JSON array of `{name, remark}`), found
/// through our NDR32 srvsvc client.  `spec` is `smb://[domain\]user@host:port`,
/// `secret` the password for this one login.  Blocking: off the main thread.
#[no_mangle]
pub extern "C" fn blazer_smb_shares(
    spec: *const u8,
    spec_len: usize,
    secret: *const u8,
    secret_len: usize,
) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let (Ok(spec), Ok(secret)) = (
            std::str::from_utf8(bytes_in(spec, spec_len)),
            std::str::from_utf8(bytes_in(secret, secret_len)),
        ) else {
            return blob_msg(FsErrorKind::InvalidName.code(), "the address is not UTF-8");
        };
        json_blob(crate::net::smb_shares(spec, secret))
    })
}

/// Start a sort-on-arrival watcher for one rule: a watch id (> 0), or a
/// negative typed code.  `trash` (absolute, or empty) is required for a
/// Delete rule.
#[no_mangle]
pub extern "C" fn blazer_sort_watch_start(
    ctx: *mut Ctx,
    rule: *const u8,
    rule_len: usize,
    journal: *const u8,
    journal_len: usize,
    trash: *const u8,
    trash_len: usize,
) -> i64 {
    guarded!(-(FsErrorKind::Internal.code() as i64), {
        clear_last_error();
        let Some(ctx) = context_of(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -(FsErrorKind::NotFound.code() as i64);
        };
        let result = crate::sorter::parse_rule(bytes_in(rule, rule_len)).and_then(|r| {
            let journal = path_of(bytes_in(journal, journal_len))?;
            let trash = opt_path_of(bytes_in(trash, trash_len))?;
            crate::sorter::watch_start(&ctx, r, &journal, trash.as_deref())
        });
        match result {
            Ok(id) => id as i64,
            Err(e) => {
                set_fs_error(&e);
                -(e.kind.code() as i64)
            }
        }
    })
}

/// Stop a watcher: 1 stopped, 0 unknown id.
#[no_mangle]
pub extern "C" fn blazer_sort_watch_stop(id: i64) -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        clear_last_error();
        i32::from(id > 0 && crate::sorter::watch_stop(id as u64))
    })
}

/// The sorter's trash: 0 usage, 1 empty (for good), 2 expire (> 30 days).
/// JSON `{files, bytes, removed, roots}`.  Blocking: off the main thread.
#[no_mangle]
pub extern "C" fn blazer_sort_trash(journal: *const u8, journal_len: usize, action: i32) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        json_blob(path_of(bytes_in(journal, journal_len)).and_then(|j| crate::sorter::trash_json(&j, action)))
    })
}

/// History's Restore (1) / Delete (2) of a file kept aside and left in the
/// trash (`sorter::kept_json`).  `as_name` empty = its own name.  Blocking.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn blazer_sort_kept(
    journal: *const u8,
    journal_len: usize,
    action: i32,
    run_id: u64,
    kept: *const u8,
    kept_len: usize,
    as_name: *const u8,
    as_name_len: usize,
) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let kept = String::from_utf8_lossy(bytes_in(kept, kept_len)).into_owned();
        let as_name = String::from_utf8_lossy(bytes_in(as_name, as_name_len)).into_owned();
        let as_name = (!as_name.is_empty()).then_some(as_name);
        json_blob(path_of(bytes_in(journal, journal_len)).and_then(|j| {
            crate::sorter::kept_json(&j, action, run_id, &kept, as_name.as_deref())
        }))
    })
}

/// Validation only, no listing: JSON `{"errors":[…]}` (empty = valid).
#[no_mangle]
pub extern "C" fn blazer_sort_validate(rule: *const u8, rule_len: usize) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        json_blob(crate::sorter::parse_rule(bytes_in(rule, rule_len)).map(|r| crate::sorter::validate_json(&r)))
    })
}

/// A preview that Run can execute as shown: JSON with every item and a
/// `plan_id` (see `sorter::preview_json`).  Lists files: off the main thread.
#[no_mangle]
pub extern "C" fn blazer_sort_preview(
    ctx: *mut Ctx,
    rule: *const u8,
    rule_len: usize,
    journal: *const u8,
    journal_len: usize,
    trash: *const u8,
    trash_len: usize,
) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let Some(ctx) = context_of(ctx) else {
            return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
        };
        json_blob(crate::sorter::parse_rule(bytes_in(rule, rule_len)).and_then(|r| {
            let journal = path_of(bytes_in(journal, journal_len))?;
            let trash = opt_path_of(bytes_in(trash, trash_len))?;
            crate::sorter::preview_json(&ctx, &r, &journal, trash.as_deref())
        }))
    })
}

/// Runs exactly a previewed plan: JSON `{job, stale_count, stale}` (see
/// `sorter::run_preview`); an error when the preview expired or the rule
/// changed since.
#[no_mangle]
pub extern "C" fn blazer_sort_run_preview(
    ctx: *mut Ctx,
    plan_id: u64,
    rule: *const u8,
    rule_len: usize,
    journal: *const u8,
    journal_len: usize,
) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        let Some(ctx) = context_of(ctx) else {
            return blob_msg(FsErrorKind::NotFound.code(), "context is closed");
        };
        json_blob(crate::sorter::parse_rule(bytes_in(rule, rule_len)).and_then(|r| {
            let journal = path_of(bytes_in(journal, journal_len))?;
            crate::sorter::run_preview(&ctx, plan_id, &r, &journal)
        }))
    })
}

/// Overlap warnings for a rule against other rules (JSON array): JSON
/// `[{rule_id, rule_name, kind, certain, why}]`.  No listing, no I/O beyond
/// resolving the folders' spellings.
#[no_mangle]
pub extern "C" fn blazer_sort_overlaps(rule: *const u8, rule_len: usize, others: *const u8, others_len: usize) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        json_blob(
            crate::sorter::parse_rule(bytes_in(rule, rule_len))
                .and_then(|r| crate::sorter::overlaps_json(&r, bytes_in(others, others_len))),
        )
    })
}

/// A background run (`trigger` 1 catch-up, 2 schedule): as
/// [`blazer_sort_run`], and its result is reported through
/// [`blazer_sort_events_wait`] once the job ends.
#[no_mangle]
#[allow(clippy::too_many_arguments)]
pub extern "C" fn blazer_sort_run_background(
    ctx: *mut Ctx,
    rule: *const u8,
    rule_len: usize,
    journal: *const u8,
    journal_len: usize,
    trash: *const u8,
    trash_len: usize,
    trigger: i32,
) -> i64 {
    guarded!(-(FsErrorKind::Internal.code() as i64), {
        clear_last_error();
        let Some(ctx) = context_of(ctx) else {
            set_last_error(FsErrorKind::NotFound.code(), "context is closed");
            return -(FsErrorKind::NotFound.code() as i64);
        };
        let result = crate::sorter::parse_rule(bytes_in(rule, rule_len)).and_then(|r| {
            let journal = path_of(bytes_in(journal, journal_len))?;
            let trash = opt_path_of(bytes_in(trash, trash_len))?;
            crate::sorter::run_reported(&ctx, &r, &journal, trash.as_deref(), trigger)
        });
        match result {
            Ok(job) => job as i64,
            Err(e) => {
                set_fs_error(&e);
                -(e.kind.code() as i64)
            }
        }
    })
}

/// Background runs finished since the last call: JSON array; blocks until
/// one finishes, `timeout_ms` passes (0 = no limit) or an interrupt.
#[no_mangle]
pub extern "C" fn blazer_sort_events_wait(timeout_ms: i64) -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        json_blob(Ok(crate::sorter::events_wait(timeout_ms.max(0) as u64)))
    })
}

/// Wakes every waiting [`blazer_sort_events_wait`].
#[no_mangle]
pub extern "C" fn blazer_sort_events_interrupt() -> i32 {
    guarded!(-FsErrorKind::Internal.code(), {
        crate::sorter::events_interrupt();
        0
    })
}

/// The running arrival watchers: JSON `[{id, folders, partial, ready}]`.
#[no_mangle]
pub extern "C" fn blazer_sort_watch_status() -> *mut Blob {
    guarded!(blob_msg(FsErrorKind::Internal.code(), "panic"), {
        clear_last_error();
        json_blob(Ok(crate::sorter::watch_status_json()))
    })
}

/// Drops journal runs older than 90 days: the number dropped, or a negative
/// typed code.
#[no_mangle]
pub extern "C" fn blazer_sort_prune(journal: *const u8, journal_len: usize) -> i64 {
    guarded!(-(FsErrorKind::Internal.code() as i64), {
        clear_last_error();
        match path_of(bytes_in(journal, journal_len)).and_then(|j| crate::sorter::prune(&j)) {
            Ok(n) => n as i64,
            Err(e) => {
                set_fs_error(&e);
                -(e.kind.code() as i64)
            }
        }
    })
}
