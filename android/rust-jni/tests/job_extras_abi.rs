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

// ---------------------------------------------------------------------------
// Round 4: per-item outcomes, submit with policy + targets, pre-scan.

mod round4 {
    use super::*;
    use blazer_fs_core::job_extras::*;
    use fs_types::wire::{A_KEEP_BOTH, A_SKIP, Q_CONFLICT, Q_ERROR};
    use fs_types::QuestionRecord;

    #[derive(Debug)]
    struct Rec {
        top: u32,
        outcome: u8,
        why: u8,
        resolution: u8,
        bits: u8,
        src_state: u8,
        dst_state: u8,
        unfinished: u64,
        src: Vec<u8>,
        dst: Vec<u8>,
    }

    struct Report {
        flags: u8,
        policy: u32,
        top: Vec<Rec>,
        desc: Vec<Rec>,
    }

    fn u32_at(b: &[u8], o: &mut usize) -> u32 {
        let v = u32::from_le_bytes(b[*o..*o + 4].try_into().unwrap());
        *o += 4;
        v
    }

    fn bytes_at(b: &[u8], o: &mut usize) -> Vec<u8> {
        let n = u32_at(b, o) as usize;
        let v = b[*o..*o + n].to_vec();
        *o += n;
        v
    }

    fn decode(b: &[u8]) -> Report {
        let mut o = 0;
        assert_eq!(u32_at(b, &mut o), OUTCOMES_MAGIC);
        let flags = b[o];
        o += 1;
        let policy = u32_at(b, &mut o);
        let nt = u32_at(b, &mut o) as usize;
        let nd = u32_at(b, &mut o) as usize;
        let mut all = Vec::new();
        for _ in 0..nt + nd {
            let top = u32_at(b, &mut o);
            let (outcome, why, resolution, bits, src_state, dst_state) = (b[o], b[o + 1], b[o + 2], b[o + 3], b[o + 4], b[o + 5]);
            o += 6;
            o += 4; // error code
            let unfinished = u64::from_le_bytes(b[o..o + 8].try_into().unwrap());
            o += 8;
            let src = bytes_at(b, &mut o);
            let dst = bytes_at(b, &mut o);
            let _msg = bytes_at(b, &mut o);
            all.push(Rec { top, outcome, why, resolution, bits, src_state, dst_state, unfinished, src, dst });
        }
        assert_eq!(o, b.len(), "no trailing bytes");
        let desc = all.split_off(nt);
        Report { flags, policy, top: all, desc }
    }

    fn outcomes(ctx: *mut Ctx, job: u64) -> Report {
        let b = blazer_job_outcomes(ctx, job);
        assert_eq!(blazer_blob_code(b), 0);
        decode(&blob(b))
    }

    fn submit_ex(
        ctx: *mut Ctx,
        kind: u8,
        target: &[u8],
        sources: &[Vec<u8>],
        targets: &[Vec<u8>],
        replace: &[u8],
        policy: u32,
    ) -> i64 {
        let sp: Vec<*const u8> = sources.iter().map(|s| s.as_ptr()).collect();
        let sl: Vec<usize> = sources.iter().map(|s| s.len()).collect();
        let dp: Vec<*const u8> = targets.iter().map(|s| s.as_ptr()).collect();
        let dl: Vec<usize> = targets.iter().map(|s| s.len()).collect();
        blazer_job_submit_ex(
            ctx,
            kind as i32,
            target.as_ptr(),
            target.len(),
            sp.as_ptr(),
            sl.as_ptr(),
            sources.len(),
            if targets.is_empty() { std::ptr::null() } else { dp.as_ptr() },
            if targets.is_empty() { std::ptr::null() } else { dl.as_ptr() },
            if replace.is_empty() { std::ptr::null() } else { replace.as_ptr() },
            policy,
            std::ptr::null(),
            0,
        )
    }

    fn wait_question(ctx: *mut Ctx, job: u64, prev: u32) -> QuestionRecord {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(20) {
            let b = blazer_job_question(ctx, job);
            let code = blazer_blob_code(b);
            let bytes = blob(b);
            if code == 0 && !bytes.is_empty() {
                let q = QuestionRecord::decode(&bytes).unwrap();
                if q.question_id != prev {
                    return q;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("no question");
    }

    fn wait_done(ctx: *mut Ctx, job: u64) -> u8 {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(60) {
            let snap = JobSnapshot::decode(&blob(blazer_job_snapshot(ctx, job))).unwrap();
            if matches!(snap.state, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
                return snap.state;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("job did not finish");
    }

    fn bytes_of(p: &std::path::Path) -> Vec<u8> {
        use std::os::unix::ffi::OsStrExt;
        p.as_os_str().as_bytes().to_vec()
    }

    fn is_root() -> bool {
        unsafe { libc::geteuid() == 0 }
    }

    #[test]
    fn keep_both_folder_with_an_unreadable_child_then_an_exact_retry() {
        use std::os::unix::fs::PermissionsExt;
        if is_root() {
            eprintln!("skipping: root reads a mode-000 file");
            return;
        }
        let root = test_root("r4_keep_both");
        let src = root.join("src/dir");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("ok.txt"), b"ok").unwrap();
        fs::write(src.join("locked.txt"), b"locked").unwrap();
        fs::set_permissions(src.join("locked.txt"), fs::Permissions::from_mode(0o000)).unwrap();
        let dest = root.join("dest");
        fs::create_dir_all(dest.join("dir")).unwrap();
        fs::write(dest.join("dir/own.txt"), b"mine").unwrap();
        let ctx = blazer_ctx_new(2);

        let job = submit_ex(ctx, JOB_COPY, &loc(&dest), &[loc(&src)], &[], &[], 0);
        assert!(job > 0);
        let job = job as u64;
        let q = wait_question(ctx, job, 0);
        assert_eq!(q.kind, Q_CONFLICT);
        assert_eq!(blazer_job_answer(ctx, job, q.question_id, A_KEEP_BOTH, true, std::ptr::null(), 0), 0);
        let q2 = wait_question(ctx, job, q.question_id);
        assert_eq!(q2.kind, Q_ERROR);
        assert_eq!(blazer_job_answer(ctx, job, q2.question_id, A_SKIP, true, std::ptr::null(), 0), 0);
        assert_eq!(wait_done(ctx, job), STATE_DONE);

        let r = outcomes(ctx, job);
        assert_eq!(r.flags & (REPORT_RECORDED | REPORT_FINISHED), REPORT_RECORDED | REPORT_FINISHED);
        assert_eq!(r.flags & REPORT_TRUNCATED, 0);
        assert_eq!(r.policy, fs_jobs::policy::KEEP_BOTH_ALL);
        assert_eq!(r.top.len(), 1);
        let top = &r.top[0];
        assert_eq!(top.outcome, 0, "the folder itself arrived");
        assert_eq!(top.resolution, 3, "renamed (keep both)");
        assert_eq!(top.bits & ITEM_TOP_LEVEL, ITEM_TOP_LEVEL);
        assert_eq!(top.bits & ITEM_COMPLETE, 0);
        assert_eq!(top.dst, bytes_of(&dest.join("dir (1)")));
        assert_eq!(top.unfinished, 1);
        assert_eq!(r.desc.len(), 1);
        let d = &r.desc[0];
        assert_eq!(d.top, 0);
        assert_eq!(d.outcome, 1);
        assert_eq!(d.why, 0);
        assert_eq!(d.src, bytes_of(&src.join("locked.txt")));
        assert_eq!(d.dst, bytes_of(&dest.join("dir (1)/locked.txt")));
        assert_eq!((d.src_state, d.dst_state), (2, 1));

        // Retry exactly that child into dir (1), with the job's policy.
        fs::set_permissions(src.join("locked.txt"), fs::Permissions::from_mode(0o644)).unwrap();
        let retry = submit_ex(ctx, JOB_COPY, &loc(&dest), &[loc(&src.join("locked.txt"))], &[d.dst.clone()], &[0], r.policy);
        assert!(retry > 0);
        assert_eq!(wait_done(ctx, retry as u64), STATE_DONE);
        assert_eq!(fs::read(dest.join("dir (1)/locked.txt")).unwrap(), b"locked");
        assert!(!dest.join("dir/locked.txt").exists(), "never into the user's own folder");
        assert!(!dest.join("locked.txt").exists());
        blazer_ctx_free(ctx);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn a_submitted_policy_answers_the_conflict_and_a_move_reports_per_source() {
        let root = test_root("r4_policy");
        let dest = root.join("dest");
        fs::create_dir_all(&dest).unwrap();
        fs::create_dir_all(root.join("A")).unwrap();
        fs::create_dir_all(root.join("B")).unwrap();
        fs::write(root.join("A/x.jpg"), b"A").unwrap();
        fs::write(root.join("B/x.jpg"), b"B").unwrap();
        fs::write(dest.join("x.jpg"), b"old").unwrap();
        let ctx = blazer_ctx_new(2);
        let job = submit_ex(
            ctx, JOB_MOVE, &loc(&dest), &[loc(&root.join("A/x.jpg")), loc(&root.join("B/x.jpg"))], &[], &[],
            fs_jobs::policy::KEEP_BOTH_ALL,
        );
        assert!(job > 0);
        assert_eq!(wait_done(ctx, job as u64), STATE_DONE);
        let r = outcomes(ctx, job as u64);
        assert_eq!(r.top.len(), 2);
        assert_eq!(r.top[0].src, bytes_of(&root.join("A/x.jpg")));
        assert_eq!(r.top[0].dst, bytes_of(&dest.join("x (1).jpg")));
        assert_eq!(r.top[1].src, bytes_of(&root.join("B/x.jpg")));
        assert_eq!(r.top[1].dst, bytes_of(&dest.join("x (2).jpg")));
        assert!(r.top.iter().all(|t| t.outcome == 0 && t.resolution == 3));
        assert_eq!(fs::read(dest.join("x.jpg")).unwrap(), b"old");
        blazer_ctx_free(ctx);
        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn bad_submissions_are_refused_and_unknown_jobs_cannot_tell() {
        let root = test_root("r4_bad");
        fs::write(root.join("a"), b"a").unwrap();
        let ctx = blazer_ctx_new(1);
        let a = loc(&root.join("a"));
        // Two targets for one source (the C ABI reads one per source; the
        // shared builder refuses a mismatch from the JNI path).
        assert!(spec_with_targets(JOB_COPY as i32, &loc(&root), &[a.clone()], &[b"/x".to_vec(), b"/y".to_vec()], &[], 0, &[]).is_err());
        // The root as a target.
        assert!(submit_ex(ctx, JOB_COPY, &loc(&root), &[a.clone()], &[b"/".to_vec()], &[], 0) < 0);
        // Unknown policy bits.
        assert!(submit_ex(ctx, JOB_COPY, &loc(&root), &[a.clone()], &[], &[], 1 << 20) < 0);
        // Not a copy/move.
        assert!(submit_ex(ctx, fs_types::wire::JOB_DELETE, &loc(&root), &[a.clone()], &[], &[], 0) < 0);
        // An unknown job: NotFound, never an empty report.
        let b = blazer_job_outcomes(ctx, 987_654);
        assert_ne!(blazer_blob_code(b), 0);
        blazer_blob_free(b);
        blazer_ctx_free(ctx);
        let b = blazer_job_outcomes(std::ptr::null_mut(), 1);
        assert_ne!(blazer_blob_code(b), 0);
        blazer_blob_free(b);
        assert!(spec_with_targets(JOB_COPY as i32, &loc(&root), &[a.clone()], &[b"/d/a".to_vec()], &[true, false], 0, &[]).is_err());
        let (_, opts) = spec_with_targets(JOB_MOVE as i32, &loc(&root), &[a], &[b"/d/a".to_vec()], &[true], 3, &[]).unwrap();
        assert_eq!(opts.policy, 3);
        assert!(opts.targets[0].as_ref().unwrap().replace);
        // Prune folders: a move only, decoded as locations.
        let (spec, opts) = spec_with_targets(JOB_MOVE as i32, &loc(&root), &[loc(&root.join("a"))], &[], &[], 0, &[]).unwrap();
        let opts = with_prune(&spec, opts, &[loc(&root)]).unwrap();
        assert_eq!(opts.prune.len(), 1);
        let (spec, opts) = spec_with_targets(JOB_COPY as i32, &loc(&root), &[loc(&root.join("a"))], &[], &[], 0, &[]).unwrap();
        assert!(with_prune(&spec, opts.clone(), &[loc(&root)]).is_err(), "a copy never removes source folders");
        assert!(with_prune(&spec, opts, &[]).is_ok());
    }

    #[test]
    fn prescan_counts_and_frees() {
        let root = test_root("r4_prescan");
        fs::create_dir_all(root.join("d/sub")).unwrap();
        fs::write(root.join("d/a"), vec![0u8; 1000]).unwrap();
        fs::write(root.join("d/sub/b"), vec![0u8; 24]).unwrap();
        let ctx = blazer_ctx_new(1);
        let c = blazer_fs_core::abi::context_of(ctx).unwrap();
        let src = blazer_fs_core::ctx::decode_location(&loc(&root.join("d"))).unwrap();
        let id = prescan_start(c, vec![src], 0, 0).unwrap();
        let start = Instant::now();
        let rec = loop {
            let r = prescan_poll(id).unwrap();
            if r[0] != PRESCAN_RUNNING {
                break r;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(rec.len(), 34);
        assert_eq!(rec[0], PRESCAN_DONE);
        assert_eq!(rec[1], 1, "complete");
        let n = |i: usize| u64::from_le_bytes(rec[2 + i * 8..10 + i * 8].try_into().unwrap());
        assert_eq!((n(0), n(1), n(2), n(3)), (2, 2, 1024, 0));
        assert!(prescan_free(id));
        assert!(!prescan_free(id));
        assert!(prescan_poll(id).is_none());

        // The entry cap: "more than N".
        let c = blazer_fs_core::abi::context_of(ctx).unwrap();
        let src = blazer_fs_core::ctx::decode_location(&loc(&root.join("d"))).unwrap();
        let id = prescan_start(c, vec![src], 2, 0).unwrap();
        let start = Instant::now();
        let rec = loop {
            let r = prescan_poll(id).unwrap();
            if r[0] != PRESCAN_RUNNING {
                break r;
            }
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(rec[0], PRESCAN_DONE);
        assert_eq!(rec[1], 0, "stopped at the cap");
        prescan_free(id);
        blazer_ctx_free(ctx);
        let _ = fs::remove_dir_all(&root);
    }
}
