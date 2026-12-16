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
