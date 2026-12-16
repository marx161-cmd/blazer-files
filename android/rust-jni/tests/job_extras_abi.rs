//! Host tests for `job_extras.rs` (round 3): the truncation flag of a job's
//! changed-path list, read without a JVM.

use std::fs;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use blazer_fs_core::abi::*;
use blazer_fs_core::ctx::{encode_local_location, Ctx};
use blazer_fs_core::job_extras::blazer_job_results_truncated;
use fs_types::wire::{JobSnapshot, JOB_COPY, JOB_MOVE, STATE_CANCELLED, STATE_DONE, STATE_FAILED};

fn test_root(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target/testdata").join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn loc(p: &std::path::Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    encode_local_location(p.as_os_str().as_bytes())
}

fn blob(b: *mut Blob) -> Vec<u8> {
    assert!(!b.is_null());
    let len = blazer_blob_len(b);
    let ptr = blazer_blob_ptr(b);
    let out = if len == 0 { Vec::new() } else { unsafe { std::slice::from_raw_parts(ptr, len).to_vec() } };
    blazer_blob_free(b);
    out
}

fn run(ctx: *mut Ctx, kind: u8, target: &[u8], sources: &[Vec<u8>]) -> (u64, u8) {
    let ptrs: Vec<*const u8> = sources.iter().map(|s| s.as_ptr()).collect();
    let lens: Vec<usize> = sources.iter().map(|s| s.len()).collect();
    let job = blazer_job_submit(
        ctx, kind as i32, target.as_ptr(), target.len(), ptrs.as_ptr(), lens.as_ptr(), sources.len(),
        std::ptr::null(), 0,
    );
    assert!(job > 0);
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(90) {
        let snap = JobSnapshot::decode(&blob(blazer_job_snapshot(ctx, job as u64))).expect("snapshot");
        if matches!(snap.state, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
            return (job as u64, snap.state);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("job did not finish");
}

#[test]
fn a_small_move_records_every_removed_source_untruncated() {
    let root = test_root("job_extras_small");
    let dest = root.join("dest");
    fs::create_dir_all(&dest).unwrap();
    fs::write(root.join("a.txt"), b"a").unwrap();
    fs::create_dir_all(root.join("d")).unwrap();
    fs::write(root.join("d/b.txt"), b"b").unwrap();
    let ctx = blazer_ctx_new(2);
    let (job, state) = run(ctx, JOB_MOVE, &loc(&dest), &[loc(&root.join("a.txt")), loc(&root.join("d"))]);
    assert_eq!(state, STATE_DONE);
    assert_eq!(blazer_job_results_truncated(ctx, job), 0);
    // The changed paths name both sources as removed: what "Retry these" reads.
    let res = blob(blazer_job_results(ctx, job));
    let text = String::from_utf8_lossy(&res);
    assert!(text.contains(&*root.join("a.txt").to_string_lossy()));
    assert!(text.contains(&*root.join("d").to_string_lossy()));
    // Once forgotten the job is unknown: "cannot tell", never "complete".
    blazer_job_forget(ctx, job);
    assert_eq!(blazer_job_results_truncated(ctx, job), -1);
    blazer_ctx_free(ctx);
}

#[test]
fn a_copy_over_the_cap_reports_truncation() {
    let root = test_root("job_extras_cap");
    let src = root.join("many");
    fs::create_dir_all(&src).unwrap();
    for i in 0..10_050 {
        fs::write(src.join(format!("f{i}")), b"").unwrap();
    }
    let dest = root.join("dest");
    fs::create_dir_all(&dest).unwrap();
    let ctx = blazer_ctx_new(2);
    let (job, state) = run(ctx, JOB_COPY, &loc(&dest), &[loc(&src)]);
    assert_eq!(state, STATE_DONE);
    assert_eq!(blazer_job_results_truncated(ctx, job), 1);
    blazer_ctx_free(ctx);
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn closed_context_and_unknown_job() {
    let ctx = blazer_ctx_new(1);
    // An unknown job cannot tell: never 0 ("complete").
    assert_eq!(blazer_job_results_truncated(ctx, 987_654), -1);
    blazer_ctx_free(ctx);
    assert_eq!(blazer_job_results_truncated(std::ptr::null_mut(), 1), -1);
}
