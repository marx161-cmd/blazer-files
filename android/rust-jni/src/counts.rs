//! "12 items" under a folder row (round 4 fix): count a directory's entries
//! without building a listing.
//!
//! The first version ran a whole `nativeList` (every entry stat'ed, sorted,
//! encoded, decoded in Kotlin) to read one number, with no cap and no way to
//! stop it.  This counts names only, stops past a cap (the row then says
//! "10,000+"), and checks a cancel token between entries.
//!
//! Where it counts:
//! - phone storage (`Local`): `readdir` directly, no `stat` per entry;
//! - the root daemon (`Root`): only through a backend instance that already
//!   exists — a count never creates one, so it never starts `su` (the app
//!   checks that root is configured before it asks, too);
//! - nothing else (network places, archives, SAF trees): `NotSupported`.
//!
//! Hidden entries are the dot-names, as in the listing's own filter.
//!
//! A cancel token is a handle id (never a pointer): `token` makes one,
//! `cancel` sets it (a running count stops at its next entry), `free` drops
//! it.  A syscall that hangs (a stuck FUSE folder) cannot be interrupted from
//! here: the app abandons such a count after a time limit
//! (`ui/FolderCounts.kt`).

use std::ops::ControlFlow;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, OnceLock};

use fs_backend::{CancelToken, OpCtx};
use fs_types::{FsError, FsErrorKind, Location, RootSpec};
use jni::objects::{JByteArray, JObject};
use jni::sys::{jboolean, jbyteArray, jlong};
use jni::JNIEnv;

use crate::abi::{context_of, set_glue_error};
use crate::ctx::{decode_location, Ctx};
use crate::handles::HandleTable;

/// The largest cap a caller may ask for.
pub const MAX_CAP: u64 = 1_000_000;

fn tokens() -> &'static HandleTable<CancelToken> {
    static TABLE: OnceLock<HandleTable<CancelToken>> = OnceLock::new();
    TABLE.get_or_init(HandleTable::new)
}

/// A new cancel token's id (> 0).
pub fn token() -> u64 {
    tokens().insert(Arc::new(CancelToken::new()))
}

/// Cancels the token; false for an unknown or freed id.
pub fn cancel(id: u64) -> bool {
    match tokens().get(id) {
        Some(t) => {
            t.cancel();
            true
        }
        None => false,
    }
}

/// Cancels and forgets the token; a second call is a no-op (false).
pub fn free(id: u64) -> bool {
    match tokens().take(id) {
        Some(t) => {
            t.cancel();
            true
        }
        None => false,
    }
}

/// Live tokens (tests: a freed token must be gone).
pub fn live_tokens() -> usize {
    tokens().len()
}

/// The entries of the directory at `loc` (dot-names only when `show_hidden`),
/// counting stops at `cap + 1`: a result above `cap` means "more than cap".
pub fn count(ctx: &Ctx, loc: &Location, show_hidden: bool, cap: u64, cancel: &CancelToken) -> Result<u64, FsError> {
    let cap = cap.clamp(1, MAX_CAP);
    let wanted = |name: &[u8]| show_hidden || name.first() != Some(&b'.');
    match &loc.root {
        RootSpec::Local => {
            use std::os::unix::ffi::OsStrExt;
            let bytes = loc.path.to_bytes();
            let path = std::path::Path::new(std::ffi::OsStr::from_bytes(&bytes));
            let dir = std::fs::read_dir(path).map_err(|e| FsError::from_io(&e, Some(loc.path.clone())))?;
            let mut n = 0u64;
            for entry in dir {
                if cancel.is_cancelled() {
                    return Err(FsError::interrupted());
                }
                // A per-entry error still names an entry the listing would show.
                let counted = match &entry {
                    Ok(e) => wanted(e.file_name().as_bytes()),
                    Err(_) => true,
                };
                if counted {
                    n += 1;
                    if n > cap {
                        break;
                    }
                }
            }
            Ok(n)
        }
        RootSpec::Root => {
            // Never through the factory: an absent instance means the daemon
            // was never started in this context, and a count must not start it.
            if !ctx.registry.root_specs().contains(&RootSpec::Root) {
                return Err(FsError::with_message(FsErrorKind::NotSupported, "root daemon not running"));
            }
            let backend = ctx.registry.require(&RootSpec::Root)?;
            let cx = OpCtx::new(cancel);
            let mut n = 0u64;
            backend.list(&loc.path, &cx, &mut |e| {
                if cancel.is_cancelled() {
                    return ControlFlow::Break(());
                }
                if wanted(&e.name) {
                    n += 1;
                    if n > cap {
                        return ControlFlow::Break(());
                    }
                }
                ControlFlow::Continue(())
            })?;
            if cancel.is_cancelled() {
                return Err(FsError::interrupted());
            }
            Ok(n)
        }
        _ => Err(FsError::with_message(FsErrorKind::NotSupported, "folder counts: phone storage and root only")),
    }
}

/// [`count`] for a JNI-style call: the count, or `-code` with the error set.
pub fn count_call(ctx_id: jlong, token_id: u64, location: &[u8], show_hidden: bool, cap: i64) -> i64 {
    let Some(c) = context_of(ctx_id as *mut Ctx) else {
        set_glue_error(FsErrorKind::NotFound.code(), "context is closed");
        return -(FsErrorKind::NotFound.code() as i64);
    };
    let Some(token) = tokens().get(token_id) else {
        set_glue_error(FsErrorKind::NotFound.code(), "count token is freed");
        return -(FsErrorKind::NotFound.code() as i64);
    };
    let result = decode_location(location).and_then(|loc| count(&c, &loc, show_hidden, cap.max(1) as u64, &token));
    match result {
        Ok(n) => n as i64,
        Err(e) => {
            set_glue_error(e.kind.code(), e.to_string());
            -(e.kind.code() as i64)
        }
    }
}

// ---------------------------------------------------------------------------
// JNI

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeCountToken(_env: JNIEnv<'_>, _this: JObject<'_>) -> jlong {
    catch_unwind(token).map(|id| id as jlong).unwrap_or(-22)
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeCountCancel(_env: JNIEnv<'_>, _this: JObject<'_>, id: jlong) {
    let _ = catch_unwind(|| cancel(id as u64));
}

#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeCountFree(_env: JNIEnv<'_>, _this: JObject<'_>, id: jlong) {
    let _ = catch_unwind(|| free(id as u64));
}

/// The entry count (above `cap` = more than cap), or a negative code.
#[no_mangle]
pub extern "system" fn Java_dev_blazer_files_NativeBridge_nativeCountEntries(
    env: JNIEnv<'_>,
    _this: JObject<'_>,
    ctx: jlong,
    token: jlong,
    location: jbyteArray,
    show_hidden: jboolean,
    cap: jlong,
) -> jlong {
    catch_unwind(AssertUnwindSafe(|| {
        if location.is_null() {
            set_glue_error(22, "no location");
            return -22;
        }
        let Ok(bytes) = env.convert_byte_array(unsafe { JByteArray::from_raw(location) }) else {
            set_glue_error(22, "could not read the location");
            return -22;
        };
        count_call(ctx, token as u64, &bytes, show_hidden != 0, cap)
    }))
    .unwrap_or_else(|_| {
        set_glue_error(22, "folder count panicked");
        -22
    })
}
