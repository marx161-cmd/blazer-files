//! The `Java_dev_blazer_files_NativeBridge_*` functions.
//!
//! Every one is a translation of one [`crate::abi`] call: read `byte[]` /
//! `byte[][]`, call the C ABI, wrap the returned buffer as a fresh `byte[]`
//! (or `int[]` for the re-sort order).  `null` from a data call means the
//! thread-local error text explains why.

use std::panic::{catch_unwind, AssertUnwindSafe};

use jni::objects::{JByteArray, JObject, JObjectArray};
use jni::sys::{jboolean, jbyte, jbyteArray, jint, jintArray, jlong, jstring};
use jni::JNIEnv;

use crate::abi::*;
use crate::ctx::Ctx;
use crate::search::SearchSession;
use crate::watch::WatchSession;

// ---------------------------------------------------------------------------
// Helpers

fn last_error_text() -> String {
    let len = blazer_last_error_text_len();
    let mut buf = vec![0u8; len];
    let full = blazer_last_error(buf.as_mut_ptr(), buf.len());
    buf.truncate(full);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Free a blob and hand back its bytes, or `None` on a negative code.
fn blob_bytes(blob: *mut Blob) -> Option<Vec<u8>> {
    if blob.is_null() {
        return None;
    }
    let code = blazer_blob_code(blob);
    if code != 0 {
        blazer_blob_free(blob);
        return None;
    }
    let len = blazer_blob_len(blob);
    let ptr = blazer_blob_ptr(blob);
    let bytes = if len == 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(ptr, len).to_vec() }
    };
    blazer_blob_free(blob);
    Some(bytes)
}

fn to_jbytes(env: &JNIEnv<'_>, blob: *mut Blob) -> jbyteArray {
    match blob_bytes(blob) {
        Some(bytes) => env
            .byte_array_from_slice(&bytes)
            .map(|a| a.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        None => std::ptr::null_mut(),
    }
}

fn read_byte_array(env: &JNIEnv<'_>, arr: jbyteArray) -> Option<Vec<u8>> {
    if arr.is_null() {
        return Some(Vec::new());
    }
    env.convert_byte_array(unsafe { JByteArray::from_raw(arr) }).ok()
}

fn read_byte_array_array(env: &mut JNIEnv<'_>, arr: jbyteArray) -> Option<Vec<Vec<u8>>> {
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
        // Delete the local reference even when the conversion fails: the array
        // can be long, and every element is its own local reference.
        let _ = env.delete_local_ref(unsafe { JObject::from_raw(raw) });
        out.push(bytes.ok()?);
    }
    Some(out)
}

/// Run `body`, returning `default` if it panics (the C ABI is guarded too;
/// this covers the glue).
fn jguard<T>(default: T, body: impl FnOnce() -> T) -> T {
    match catch_unwind(AssertUnwindSafe(body)) {
        Ok(v) => v,
        Err(p) => {
            let msg = p
                .downcast_ref::<&str>()
                .map(|s| s.to_string())
                .or_else(|| p.downcast_ref::<String>().cloned())
                .unwrap_or_else(|| "unknown panic".to_string());
            set_glue_error(22, format!("JNI glue panic: {msg}"));
            default
        }
    }
}

/// Translation failure that is not a Rust panic (bad array, pending Java
/// exception): report it through the same thread-local channel.
fn glue_error<T>(default: T, msg: &str) -> T {
    set_glue_error(22, msg);
    default
}

// ---------------------------------------------------------------------------
// Context / diagnostics

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeAbiVersion(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
) -> jint {
    blazer_abi_version()
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeContextNew(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    workers: jint,
) -> jlong {
    jguard(0, || blazer_ctx_new(workers) as jlong)
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeContextFree(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
) {
    jguard((), || blazer_ctx_free(ctx as *mut Ctx));
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeLastError<'local>(
    env: JNIEnv<'local>,
    _this: JObject<'local>,
) -> jstring {
    jguard(std::ptr::null_mut(), || {
        let text = last_error_text();
        match env.new_string(text) {
            Ok(s) => s.into_raw(),
            Err(_) => std::ptr::null_mut(),
        }
    })
}

// ---------------------------------------------------------------------------
// Listings

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSetRootdPath(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    path: jbyteArray,
) -> jint {
    jguard(-22, || {
        let Some(p) = read_byte_array(&env, path) else {
            return glue_error(-22, "could not read the daemon path");
        };
        blazer_set_rootd_path(ctx as *mut Ctx, p.as_ptr(), p.len())
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSetCacheDir(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    path: jbyteArray,
) -> jint {
    jguard(-22, || {
        let Some(p) = read_byte_array(&env, path) else {
            return glue_error(-22, "could not read the cache path");
        };
        blazer_set_cache_dir(ctx as *mut Ctx, p.as_ptr(), p.len())
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeImmichThumb(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    location: jbyteArray,
    large: jboolean,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let Some(loc) = read_byte_array(&env, location) else {
            return glue_error(std::ptr::null_mut(), "could not read the location");
        };
        to_jbytes(&env, blazer_immich_thumb(ctx as *mut Ctx, loc.as_ptr(), loc.len(), large != 0))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeList(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    location: jbyteArray,
    sort: jint,
    reverse: jboolean,
    show_hidden: jboolean,
) -> jlong {
    jguard(-22, || {
        let Some(loc) = read_byte_array(&env, location) else {
            return -22;
        };
        let mut id = 0u64;
        let blob = blazer_list(
            ctx as *mut Ctx,
            loc.as_ptr(),
            loc.len(),
            sort,
            reverse != 0,
            show_hidden != 0,
            &mut id,
        );
        let code = blazer_blob_code(blob);
        blazer_blob_free(blob);
        if code != 0 {
            return -(code as jlong);
        }
        id as jlong
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeListBytes(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    listing: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        to_jbytes(&env, blazer_list_bytes(ctx as *mut Ctx, listing as u64))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeResort(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    listing: jlong,
    sort: jint,
    reverse: jboolean,
    show_hidden: jboolean,
) -> jintArray {
    jguard(std::ptr::null_mut(), || {
        let blob = blazer_resort(
            ctx as *mut Ctx,
            listing as u64,
            sort,
            reverse != 0,
            show_hidden != 0,
        );
        let Some(bytes) = blob_bytes(blob) else {
            return std::ptr::null_mut();
        };
        let order: Vec<jint> = bytes
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]) as jint)
            .collect();
        match env.new_int_array(order.len() as i32) {
            Ok(arr) => {
                if env.set_int_array_region(&arr, 0, &order).is_err() {
                    return std::ptr::null_mut();
                }
                arr.into_raw()
            }
            Err(_) => std::ptr::null_mut(),
        }
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeListFree(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    listing: jlong,
) -> jint {
    jguard(-22, || blazer_list_free(ctx as *mut Ctx, listing as u64))
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeMimeTable(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || to_jbytes(&env, blazer_mime_table(ctx as *mut Ctx)))
}

// ---------------------------------------------------------------------------
// Properties / capacity / caps

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeProperties(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    location: jbyteArray,
    recursive: jboolean,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let Some(loc) = read_byte_array(&env, location) else {
            return std::ptr::null_mut();
        };
        to_jbytes(
            &env,
            blazer_properties(ctx as *mut Ctx, loc.as_ptr(), loc.len(), recursive != 0),
        )
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeStatfs(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    location: jbyteArray,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let Some(loc) = read_byte_array(&env, location) else {
            return std::ptr::null_mut();
        };
        to_jbytes(&env, blazer_statfs(ctx as *mut Ctx, loc.as_ptr(), loc.len()))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeCaps(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    location: jbyteArray,
) -> jlong {
    jguard(-22, || {
        let Some(loc) = read_byte_array(&env, location) else {
            return -22;
        };
        blazer_caps(ctx as *mut Ctx, loc.as_ptr(), loc.len())
    })
}

// ---------------------------------------------------------------------------
// Watches

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeWatchStart(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    location: jbyteArray,
) -> jlong {
    jguard(0, || {
        let Some(loc) = read_byte_array(&env, location) else {
            return 0;
        };
        blazer_watch_start(ctx as *mut Ctx, loc.as_ptr(), loc.len()) as jlong
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeWatchPoll(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        to_jbytes(&env, blazer_watch_poll(handle as *mut WatchSession))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeWatchEnded(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jboolean {
    jguard(1, || blazer_watch_ended(handle as *mut WatchSession) as jboolean)
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeWatchStop(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) {
    jguard((), || blazer_watch_free(handle as *mut WatchSession));
}

// ---------------------------------------------------------------------------
// Search

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSearchStart(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    root: jbyteArray,
    query: jbyteArray,
    max_results: jint,
) -> jlong {
    jguard(0, || {
        let Some(loc) = read_byte_array(&env, root) else {
            return 0;
        };
        let Some(q) = read_byte_array(&env, query) else {
            return 0;
        };
        blazer_search_start(
            ctx as *mut Ctx,
            loc.as_ptr(),
            loc.len(),
            q.as_ptr(),
            q.len(),
            max_results,
        ) as jlong
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSearchPoll(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    handle: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        to_jbytes(
            &env,
            blazer_search_poll(ctx as *mut Ctx, handle as *mut SearchSession),
        )
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSearchDone(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jboolean {
    jguard(1, || blazer_search_done(handle as *mut SearchSession) as jboolean)
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSearchCancel(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) {
    jguard((), || blazer_search_cancel(handle as *mut SearchSession));
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSearchError(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        to_jbytes(&env, blazer_search_error(handle as *mut SearchSession))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSearchFree(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) {
    jguard((), || blazer_search_free(handle as *mut SearchSession));
}

// ---------------------------------------------------------------------------
// Jobs

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobSubmit(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    kind: jint,
    target: jbyteArray,
    sources: jbyteArray,
    extra: jbyteArray,
) -> jlong {
    jguard(-22, || {
        let Some(target) = read_byte_array(&env, target) else {
            return glue_error(-22, "could not read the target bytes");
        };
        let mut env2 = env;
        // Read every array before submitting: a pending Java exception must
        // not leave a job running that the caller cannot describe (R6).
        let extra = match read_byte_array(&env2, extra) {
            Some(e) => e,
            None => return glue_error(-22, "could not read the extra bytes"),
        };
        let Some(sources) = read_byte_array_array(&mut env2, sources) else {
            return glue_error(-22, "could not read the source array");
        };
        let ptrs: Vec<*const u8> = sources.iter().map(|s| s.as_ptr()).collect();
        let lens: Vec<usize> = sources.iter().map(|s| s.len()).collect();
        blazer_job_submit(
            ctx as *mut Ctx,
            kind,
            target.as_ptr(),
            target.len(),
            ptrs.as_ptr(),
            lens.as_ptr(),
            sources.len(),
            extra.as_ptr(),
            extra.len(),
        )
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobSnapshot(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    job: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        to_jbytes(&env, blazer_job_snapshot(ctx as *mut Ctx, job as u64))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobSnapshots(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        to_jbytes(&env, blazer_job_snapshots(ctx as *mut Ctx))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobQuestion(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    job: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        to_jbytes(&env, blazer_job_question(ctx as *mut Ctx, job as u64))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobAnswer(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    job: jlong,
    question_id: jint,
    bit: jint,
    all: jboolean,
    name: jbyteArray,
) -> jint {
    jguard(-22, || {
        let name = read_byte_array(&env, name).unwrap_or_default();
        blazer_job_answer(
            ctx as *mut Ctx,
            job as u64,
            question_id as u32,
            bit as u16,
            all != 0,
            name.as_ptr(),
            name.len(),
        )
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobPause(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    job: jlong,
) -> jint {
    jguard(-22, || blazer_job_pause(ctx as *mut Ctx, job as u64))
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobResume(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    job: jlong,
) -> jint {
    jguard(-22, || blazer_job_resume(ctx as *mut Ctx, job as u64))
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobCancel(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    job: jlong,
) -> jint {
    jguard(-22, || blazer_job_cancel(ctx as *mut Ctx, job as u64))
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobResults(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    job: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        to_jbytes(&env, blazer_job_results(ctx as *mut Ctx, job as u64))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobError(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    job: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        to_jbytes(&env, blazer_job_error(ctx as *mut Ctx, job as u64))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeJobForget(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    job: jlong,
) -> jint {
    jguard(-22, || blazer_job_forget(ctx as *mut Ctx, job as u64))
}

// ---------------------------------------------------------------------------
// Document handles (provider IO; see `doc.rs`)

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeDocOpen(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    location: jbyteArray,
    mode: jint,
) -> jlong {
    jguard(-22, || {
        let Some(loc) = read_byte_array(&env, location) else {
            return glue_error(-22, "could not read the document location");
        };
        blazer_doc_open(ctx as *mut Ctx, loc.as_ptr(), loc.len(), mode)
    })
}

/// Fills `buf` and returns the byte count (0 at EOF, negative on error).  The
/// core reads into a scratch buffer that is copied back, so a failed read never
/// leaves half-written bytes in the caller's array.
// The `jbyteArray` argument is a raw JNI pointer clippy cannot verify; the JVM
// guarantees it is a valid local reference for the duration of the call.
#[allow(clippy::not_unsafe_ptr_arg_deref)]
#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeDocRead(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    offset: jlong,
    buf: jbyteArray,
) -> jint {
    jguard(-22, || {
        if buf.is_null() {
            return glue_error(-22, "no read buffer");
        }
        let array = unsafe { JByteArray::from_raw(buf) };
        let cap = match env.get_array_length(&array) {
            Ok(len) if len > 0 => len as usize,
            Ok(_) => return 0,
            Err(_) => return glue_error(-22, "could not size the read buffer"),
        };
        let mut scratch = vec![0u8; cap];
        let n = blazer_doc_read(handle, offset, scratch.as_mut_ptr(), scratch.len());
        if n > 0 {
            let n = (n as usize).min(cap);
            // jbyte is i8: same size and layout as u8, so the slice can be
            // reinterpreted without a second copy.
            let region = unsafe { std::slice::from_raw_parts(scratch.as_ptr() as *const jbyte, n) };
            if env.set_byte_array_region(&array, 0, region).is_err() {
                return glue_error(-22, "could not write the read result");
            }
        }
        n
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeDocSize(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jlong {
    jguard(-22, || blazer_doc_size(handle))
}

/// Fills `buf` from `data`.  A short write is never reported as success: the
/// C ABI already loops over the backend's chunks, so the count is either the
/// whole array or negative.
#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeDocWrite(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
    offset: jlong,
    buf: jbyteArray,
) -> jint {
    jguard(-22, || {
        let Some(data) = read_byte_array(&env, buf) else {
            return glue_error(-22, "could not read the write buffer");
        };
        blazer_doc_write(handle, offset, data.as_ptr(), data.len())
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeDocFsync(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jint {
    jguard(-22, || blazer_doc_fsync(handle))
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeDocTruncate(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jint {
    jguard(-22, || blazer_doc_truncate(handle))
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeDocClose(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    handle: jlong,
) -> jint {
    jguard(-22, || blazer_doc_close(handle))
}

/// One provider filesystem operation (`DocumentOps.FS_OP_*`).  `other` is the
/// rename destination and is `null` for every other op.  0, or `-code`.
#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeFsOp(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    op: jint,
    location: jbyteArray,
    other: jbyteArray,
    mode: jint,
) -> jint {
    jguard(-22, || {
        let Some(loc) = read_byte_array(&env, location) else {
            return glue_error(-22, "could not read the document location");
        };
        // A missing `other` is an empty array, which the ABI reads as "none".
        let rest = read_byte_array(&env, other).unwrap_or_default();
        blazer_fs_op(
            ctx as *mut Ctx,
            op,
            loc.as_ptr(),
            loc.len(),
            rest.as_ptr(),
            rest.len(),
            mode,
        )
    })
}

// ---------------------------------------------------------------------------
// Network places (additive; nothing above calls into these)

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeNetPlaceSet(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    id: jint,
    spec: jbyteArray,
    identity: jbyteArray,
    known_hosts: jbyteArray,
    secret: jbyteArray,
) -> jint {
    jguard(-22, || {
        let Some(spec) = read_byte_array(&env, spec) else {
            return glue_error(-22, "place spec is not a byte array");
        };
        let identity = read_byte_array(&env, identity).unwrap_or_default();
        let known = read_byte_array(&env, known_hosts).unwrap_or_default();
        let secret = read_byte_array(&env, secret).unwrap_or_default();
        blazer_net_place_set(
            ctx as *mut Ctx,
            id as u32,
            spec.as_ptr(),
            spec.len(),
            identity.as_ptr(),
            identity.len(),
            known.as_ptr(),
            known.len(),
            secret.as_ptr(),
            secret.len(),
        )
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeNetPlaceClear(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    id: jint,
) -> jint {
    jguard(-22, || blazer_net_place_clear(ctx as *mut Ctx, id as u32))
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeNetProbe(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    id: jint,
    timeout_ms: jlong,
) -> jint {
    jguard(-22, || blazer_net_probe(ctx as *mut Ctx, id as u32, timeout_ms))
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeNetHostKeyOffer(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    id: jint,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        to_jbytes(&env, blazer_net_host_key_offer(ctx as *mut Ctx, id as u32))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeNetHostKeyAccept(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    id: jint,
    fingerprint: jbyteArray,
) -> jint {
    jguard(-22, || {
        let fp = read_byte_array(&env, fingerprint).unwrap_or_default();
        blazer_net_host_key_accept(ctx as *mut Ctx, id as u32, fp.as_ptr(), fp.len())
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeNetHostKeyReplace(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    id: jint,
    fingerprint: jbyteArray,
) -> jint {
    jguard(-22, || {
        let fp = read_byte_array(&env, fingerprint).unwrap_or_default();
        blazer_net_host_key_replace(ctx as *mut Ctx, id as u32, fp.as_ptr(), fp.len())
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeNetDisconnect(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    id: jint,
) -> jint {
    jguard(-22, || blazer_net_disconnect(ctx as *mut Ctx, id as u32))
}

/// The last error's typed code (1 not-found, 15 host-key-unknown,
/// 24 host-key-changed, 16 timeout, 18 disconnected, ...).  The UI needs the
/// number to tell "the desktop is off" from "the key changed".
#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeLastErrorCode(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
) -> jint {
    jguard(0, || blazer_last_error_code())
}

// ---------------------------------------------------------------------------
// Archives as folders (additive)

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeArchivePassword(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    location: jbyteArray,
    password: jbyteArray,
) -> jint {
    jguard(-22, || {
        let Some(loc) = read_byte_array(&env, location) else {
            return glue_error(-22, "could not read the archive location");
        };
        // A missing password is an empty array: "clear it".
        let pw = read_byte_array(&env, password).unwrap_or_default();
        blazer_archive_password(ctx as *mut Ctx, loc.as_ptr(), loc.len(), pw.as_ptr(), pw.len())
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeArchiveForget(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    location: jbyteArray,
) -> jint {
    jguard(-22, || {
        let Some(loc) = read_byte_array(&env, location) else {
            return glue_error(-22, "could not read the archive location");
        };
        blazer_archive_forget(ctx as *mut Ctx, loc.as_ptr(), loc.len())
    })
}

// ---------------------------------------------------------------------------
// The sorter (additive)

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortPlan(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    rule: jbyteArray,
    trash: jbyteArray,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let Some(rule) = read_byte_array(&env, rule) else {
            return glue_error(std::ptr::null_mut(), "could not read the rule");
        };
        let trash = read_byte_array(&env, trash).unwrap_or_default();
        to_jbytes(&env, blazer_sort_plan(ctx as *mut Ctx, rule.as_ptr(), rule.len(), trash.as_ptr(), trash.len()))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortRun(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    rule: jbyteArray,
    journal: jbyteArray,
    trash: jbyteArray,
) -> jlong {
    jguard(-22, || {
        let (Some(rule), Some(journal)) = (read_byte_array(&env, rule), read_byte_array(&env, journal)) else {
            return glue_error(-22, "could not read the rule or the journal path");
        };
        let trash = read_byte_array(&env, trash).unwrap_or_default();
        blazer_sort_run(
            ctx as *mut Ctx,
            rule.as_ptr(),
            rule.len(),
            journal.as_ptr(),
            journal.len(),
            trash.as_ptr(),
            trash.len(),
        )
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortHistory(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    journal: jbyteArray,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let Some(journal) = read_byte_array(&env, journal) else {
            return glue_error(std::ptr::null_mut(), "could not read the journal path");
        };
        to_jbytes(&env, blazer_sort_history(journal.as_ptr(), journal.len()))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortUndo(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    journal: jbyteArray,
    run_id: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let Some(journal) = read_byte_array(&env, journal) else {
            return glue_error(std::ptr::null_mut(), "could not read the journal path");
        };
        to_jbytes(&env, blazer_sort_undo(ctx as *mut Ctx, journal.as_ptr(), journal.len(), run_id as u64))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSmbShares(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    spec: jbyteArray,
    secret: jbyteArray,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let Some(spec) = read_byte_array(&env, spec) else {
            return glue_error(std::ptr::null_mut(), "could not read the address");
        };
        let secret = read_byte_array(&env, secret).unwrap_or_default();
        to_jbytes(&env, blazer_smb_shares(spec.as_ptr(), spec.len(), secret.as_ptr(), secret.len()))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortWatchStart(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    rule: jbyteArray,
    journal: jbyteArray,
    trash: jbyteArray,
) -> jlong {
    jguard(-22, || {
        let (Some(rule), Some(journal)) = (read_byte_array(&env, rule), read_byte_array(&env, journal)) else {
            return glue_error(-22, "could not read the rule or the journal path");
        };
        let trash = read_byte_array(&env, trash).unwrap_or_default();
        blazer_sort_watch_start(
            ctx as *mut Ctx,
            rule.as_ptr(),
            rule.len(),
            journal.as_ptr(),
            journal.len(),
            trash.as_ptr(),
            trash.len(),
        )
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortWatchStop(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
    id: jlong,
) -> jint {
    jguard(-22, || blazer_sort_watch_stop(id))
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortTrash(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    journal: jbyteArray,
    action: jint,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let Some(journal) = read_byte_array(&env, journal) else {
            return glue_error(std::ptr::null_mut(), "could not read the journal path");
        };
        to_jbytes(&env, blazer_sort_trash(journal.as_ptr(), journal.len(), action))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortKept(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    journal: jbyteArray,
    action: jint,
    run_id: jlong,
    kept: jbyteArray,
    as_name: jbyteArray,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let (Some(journal), Some(kept)) = (read_byte_array(&env, journal), read_byte_array(&env, kept)) else {
            return glue_error(std::ptr::null_mut(), "could not read the journal or the kept path");
        };
        let as_name = read_byte_array(&env, as_name).unwrap_or_default();
        to_jbytes(
            &env,
            blazer_sort_kept(
                journal.as_ptr(),
                journal.len(),
                action,
                run_id as u64,
                kept.as_ptr(),
                kept.len(),
                as_name.as_ptr(),
                as_name.len(),
            ),
        )
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortValidate(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    rule: jbyteArray,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let Some(rule) = read_byte_array(&env, rule) else {
            return glue_error(std::ptr::null_mut(), "could not read the rule");
        };
        to_jbytes(&env, blazer_sort_validate(rule.as_ptr(), rule.len()))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortPreview(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    rule: jbyteArray,
    journal: jbyteArray,
    trash: jbyteArray,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let (Some(rule), Some(journal)) = (read_byte_array(&env, rule), read_byte_array(&env, journal)) else {
            return glue_error(std::ptr::null_mut(), "could not read the rule or the journal path");
        };
        let trash = read_byte_array(&env, trash).unwrap_or_default();
        to_jbytes(
            &env,
            blazer_sort_preview(
                ctx as *mut Ctx,
                rule.as_ptr(),
                rule.len(),
                journal.as_ptr(),
                journal.len(),
                trash.as_ptr(),
                trash.len(),
            ),
        )
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortRunPreview(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    plan_id: jlong,
    rule: jbyteArray,
    journal: jbyteArray,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let (Some(rule), Some(journal)) = (read_byte_array(&env, rule), read_byte_array(&env, journal)) else {
            return glue_error(std::ptr::null_mut(), "could not read the rule or the journal path");
        };
        to_jbytes(
            &env,
            blazer_sort_run_preview(ctx as *mut Ctx, plan_id as u64, rule.as_ptr(), rule.len(), journal.as_ptr(), journal.len()),
        )
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortPrune(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    journal: jbyteArray,
) -> jlong {
    jguard(-22, || {
        let Some(journal) = read_byte_array(&env, journal) else {
            return glue_error(-22, "could not read the journal path");
        };
        blazer_sort_prune(journal.as_ptr(), journal.len())
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortWatchStatus(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || to_jbytes(&env, blazer_sort_watch_status()))
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortOverlaps(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    rule: jbyteArray,
    others: jbyteArray,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || {
        let (Some(rule), Some(others)) = (read_byte_array(&env, rule), read_byte_array(&env, others)) else {
            return glue_error(std::ptr::null_mut(), "could not read the rules");
        };
        to_jbytes(&env, blazer_sort_overlaps(rule.as_ptr(), rule.len(), others.as_ptr(), others.len()))
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortRunBackground(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    rule: jbyteArray,
    journal: jbyteArray,
    trash: jbyteArray,
    trigger: jint,
) -> jlong {
    jguard(-22, || {
        let (Some(rule), Some(journal)) = (read_byte_array(&env, rule), read_byte_array(&env, journal)) else {
            return glue_error(-22, "could not read the rule or the journal path");
        };
        let trash = read_byte_array(&env, trash).unwrap_or_default();
        blazer_sort_run_background(
            ctx as *mut Ctx,
            rule.as_ptr(),
            rule.len(),
            journal.as_ptr(),
            journal.len(),
            trash.as_ptr(),
            trash.len(),
            trigger,
        )
    })
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortEventsWait(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    timeout_ms: jlong,
) -> jbyteArray {
    jguard(std::ptr::null_mut(), || to_jbytes(&env, blazer_sort_events_wait(timeout_ms)))
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeSortEventsInterrupt(
    _env: JNIEnv<'_>,
    _this: JObject<'_>,
) -> jint {
    jguard(-22, || blazer_sort_events_interrupt())
}
