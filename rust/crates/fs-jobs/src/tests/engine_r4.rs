//! Round-4 engine pass (2026-12-16): E1 handle lifetime, S1 a source that
//! changes during a cross-volume move, M2 a no-replace publish after a
//! keep-aside.  Every test checks the files on disk.

use super::*;

/// Files in `dir` whose name starts with the engine's temp prefix.
fn temps_in(dir: &std::path::Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .filter(|n| n.starts_with(".blazer-tmp-"))
                .collect()
        })
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// E1

#[test]
fn e1_dropping_a_clone_leaves_running_jobs_alone() {
    let (t, engine) = faulty_env(Some(Duration::from_millis(15)), None);
    let src = t.path().join("big.bin");
    let data: Vec<u8> = (0..2 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    std::fs::write(&src, &data).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let id = engine.submit(JobSpec::Copy {
        sources: vec![faulty_source(&src)],
        target_dir: loc(&out),
        preserve: Preserve::Basic,
    });
    wait_state(&engine, id, |s| s == STATE_RUNNING, Duration::from_secs(10));
    let clone = engine.clone();
    drop(clone);
    assert!(!engine.is_shut_down());
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert_eq!(std::fs::read(out.join("big.bin")).unwrap(), data);
    // and the workers still take new jobs
    let id2 = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src)],
        target_dir: loc(&t.path().join("out")),
        preserve: Preserve::Basic,
    });
    let _ = wait_parked(&engine, id2); // the name is taken: a conflict question
    engine.cancel(id2);
    wait_finished(&engine, id2);
}

#[test]
fn e1_the_last_handle_or_shutdown_stops_the_engine() {
    let (t, engine) = faulty_env(Some(Duration::from_millis(15)), None);
    let src = t.path().join("big.bin");
    std::fs::write(&src, vec![3u8; 4 * 1024 * 1024]).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let id = engine.submit(JobSpec::Copy {
        sources: vec![faulty_source(&src)],
        target_dir: loc(&out),
        preserve: Preserve::Basic,
    });
    wait_state(&engine, id, |s| s == STATE_RUNNING, Duration::from_secs(10));
    let keep = engine.clone();
    // An explicit shutdown wins over other live handles.
    keep.shutdown();
    assert!(engine.is_shut_down());
    let st = engine.state(id).unwrap();
    assert!(matches!(st, STATE_CANCELLED | STATE_FAILED), "state {st}");
    assert!(!out.join("big.bin").exists(), "a cancelled copy publishes nothing");
    assert!(temps_in(&out).is_empty(), "no temp left: {:?}", temps_in(&out));
    let late = engine.submit(JobSpec::Mkdir { path: loc(&t.path().join("late")) });
    assert_eq!(wait_finished(&engine, late), STATE_FAILED);
    assert!(!t.path().join("late").exists());
    drop(keep);
    drop(engine);

    // Dropping every handle shuts a second engine down too.
    let (t2, engine2) = faulty_env(Some(Duration::from_millis(15)), None);
    let src2 = t2.path().join("big.bin");
    std::fs::write(&src2, vec![3u8; 4 * 1024 * 1024]).unwrap();
    let out2 = t2.path().join("out");
    std::fs::create_dir(&out2).unwrap();
    let id = engine2.submit(JobSpec::Copy {
        sources: vec![faulty_source(&src2)],
        target_dir: loc(&out2),
        preserve: Preserve::Basic,
    });
    wait_state(&engine2, id, |s| s == STATE_RUNNING, Duration::from_secs(10));
    let started = Instant::now();
    drop(engine2);
    assert!(started.elapsed() < Duration::from_secs(5), "drop returns once the workers stopped");
    assert!(!out2.join("big.bin").exists());
    assert!(temps_in(&out2).is_empty());
}

// ---------------------------------------------------------------------------
// S1: the source of a cross-volume move changes while it is copied

/// Source backend on `Host{1}`, destination backend on `Host{2}` (two
/// backends: a move between them is copy + delete, like two volumes).
fn two_env() -> (tempfile::TempDir, Arc<TestBackend>, Arc<TestBackend>, JobEngine) {
    let dir = tmp();
    let a = Arc::new(TestBackend::new(None, None));
    let b = Arc::new(TestBackend::new(None, None));
    let registry = Arc::new(Registry::new());
    registry.register(RootSpec::Local, Arc::new(LocalBackend::new()));
    registry.register(RootSpec::Host { tree: 1 }, Arc::clone(&a) as Arc<dyn Backend>);
    registry.register(RootSpec::Host { tree: 2 }, Arc::clone(&b) as Arc<dyn Backend>);
    (dir, a, b, JobEngine::new(registry, 1))
}

fn on(tree: u32, p: &std::path::Path) -> Location {
    Location::new(RootSpec::Host { tree }, bp(p))
}

fn payload(n: usize) -> Vec<u8> {
    (0..n).map(|i| (i % 253) as u8).collect()
}

fn with(mut v: Vec<u8>, tail: &[u8]) -> Vec<u8> {
    v.extend_from_slice(tail);
    v
}

/// Answers every error question with Skip; returns the error texts asked.
fn skip_errors(engine: &JobEngine, id: JobId) -> Vec<String> {
    let mut seen = Vec::new();
    let mut prev = None;
    loop {
        let start = Instant::now();
        let mut q = None;
        while start.elapsed() < Duration::from_secs(20) {
            if let Some(b) = engine.question(id) {
                let rec = QuestionRecord::decode(b.as_slice()).unwrap();
                if Some(rec.question_id) != prev {
                    q = Some(rec);
                    break;
                }
            }
            if matches!(engine.state(id), Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)) {
                return seen;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        let rec = q.expect("question or end");
        assert_eq!(rec.kind, Q_ERROR);
        seen.push(String::from_utf8_lossy(&rec.error_message).into_owned());
        prev = Some(rec.question_id);
        answer_job(engine, id, rec.question_id, Answer::Skip { all: false });
    }
}

#[test]
fn s1_a_source_that_grew_during_the_copy_is_copied_again() {
    let (t, a, _b, engine) = two_env();
    let src = t.path().join("a.bin");
    let data = payload(300 * 1024);
    std::fs::write(&src, &data).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    *a.append_on_eof.lock().unwrap() = Some((bp(&src), 1));
    let id = engine.submit(JobSpec::Move { sources: vec![on(1, &src)], target_dir: on(2, &out) });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert_eq!(std::fs::read(out.join("a.bin")).unwrap(), with(data.clone(), b"+MORE"), "the whole file arrived");
    let snap = engine.snapshot(id).unwrap();
    assert_eq!(snap.bytes_done, data.len() as u64 + 5, "the re-copy is not counted twice");
    assert!(!src.exists(), "a complete copy, then the source goes");
    assert!(temps_in(&out).is_empty());
}

#[test]
fn s1_a_source_that_keeps_changing_is_kept_and_nothing_is_published() {
    let (t, a, _b, engine) = two_env();
    let src = t.path().join("a.bin");
    let data = payload(300 * 1024);
    std::fs::write(&src, &data).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    *a.append_on_eof.lock().unwrap() = Some((bp(&src), 10));
    let id = engine.submit(JobSpec::Move { sources: vec![on(1, &src)], target_dir: on(2, &out) });
    let asked = skip_errors(&engine, id);
    wait_finished(&engine, id);
    assert!(asked.iter().any(|m| m.contains("source changed during the move")), "{asked:?}");
    assert_eq!(std::fs::read(&src).unwrap(), with(with(data, b"+MORE"), b"+MORE"), "source intact");
    assert!(!out.join("a.bin").exists(), "a short copy is never published");
    assert!(temps_in(&out).is_empty(), "{:?}", temps_in(&out));
}

#[test]
fn s1_folder_move_checks_each_file() {
    let (t, a, _b, engine) = two_env();
    let d = t.path().join("d");
    std::fs::create_dir(&d).unwrap();
    let data = payload(100 * 1024);
    std::fs::write(d.join("growing.bin"), &data).unwrap();
    std::fs::write(d.join("ok.bin"), b"steady").unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    *a.append_on_eof.lock().unwrap() = Some((bp(&d.join("growing.bin")), 10));
    let id = engine.submit(JobSpec::Move { sources: vec![on(1, &d)], target_dir: on(2, &out) });
    let asked = skip_errors(&engine, id);
    wait_finished(&engine, id);
    assert!(asked.iter().any(|m| m.contains("source changed during the move")), "{asked:?}");
    assert_eq!(std::fs::read(out.join("d/ok.bin")).unwrap(), b"steady");
    assert!(!d.join("ok.bin").exists());
    assert!(std::fs::read(d.join("growing.bin")).unwrap().starts_with(&data));
    assert!(!out.join("d/growing.bin").exists());
    assert!(temps_in(&out.join("d")).is_empty());
}

#[test]
fn s1_a_change_after_the_publish_keeps_both() {
    let (t, _a, b, engine) = two_env();
    let src = t.path().join("late.bin");
    let data = payload(64 * 1024);
    std::fs::write(&src, &data).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let src2 = src.clone();
    *b.after_rename.lock().unwrap() = Some(Box::new(move |_from, to| {
        if to.file_name() == Some(&b"late.bin"[..]) {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().append(true).open(&src2).unwrap();
            f.write_all(b"+LATE").unwrap();
        }
    }));
    let id = engine.submit(JobSpec::Move { sources: vec![on(1, &src)], target_dir: on(2, &out) });
    let asked = skip_errors(&engine, id);
    wait_finished(&engine, id);
    assert!(asked.is_empty(), "no Retry question for a complete copy: {asked:?}");
    let top = &engine.item_report(id).unwrap().items[0];
    assert!(
        matches!(&top.outcome, crate::ItemOutcome::CopiedSourceKept { message, .. } if message.contains("both the source and the copy were kept")),
        "{top:?}"
    );
    assert_eq!(top.dst.as_ref().map(|d| d.to_bytes()), Some(bp(&out.join("late.bin")).to_bytes()));
    assert_eq!(engine.snapshot(id).unwrap().errors, 1);
    assert_eq!(std::fs::read(out.join("late.bin")).unwrap(), data, "the copy is the file as it was copied");
    assert_eq!(std::fs::read(&src).unwrap(), with(data, b"+LATE"), "the source keeps what came after");
}

#[test]
fn s1_a_stat_error_before_the_publish_is_that_error_not_a_change() {
    let (t, a, _b, engine) = two_env();
    let src = t.path().join("blip.bin");
    let data = payload(300 * 1024);
    std::fs::write(&src, &data).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    // The re-check right after the copy fails once (not transient).
    *a.stat_fail_on_eof.lock().unwrap() = Some((bp(&src), 1, FsErrorKind::AccessDenied));
    let id = engine.submit(JobSpec::Move { sources: vec![on(1, &src)], target_dir: on(2, &out) });
    let asked = skip_errors(&engine, id);
    wait_finished(&engine, id);
    assert_eq!(asked.len(), 1, "{asked:?}");
    assert!(asked[0].contains("access-denied") && !asked[0].contains("source changed"), "{asked:?}");
    assert_eq!(std::fs::read(&src).unwrap(), data, "source untouched");
    assert!(!out.join("blip.bin").exists(), "nothing published");
    assert!(temps_in(&out).is_empty(), "temp removed");
}

#[test]
fn s1_a_transient_stat_error_before_the_publish_is_retried_and_counted_once() {
    let (t, a, _b, engine) = two_env();
    let src = t.path().join("blip.bin");
    let data = payload(300 * 1024);
    std::fs::write(&src, &data).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    *a.stat_fail_on_eof.lock().unwrap() = Some((bp(&src), 2, FsErrorKind::Timeout));
    let id = engine.submit(JobSpec::Move { sources: vec![on(1, &src)], target_dir: on(2, &out) });
    assert_eq!(wait_finished(&engine, id), STATE_DONE, "{:?}", engine.job_error(id));
    assert_eq!(std::fs::read(out.join("blip.bin")).unwrap(), data);
    assert!(!src.exists());
    let snap = engine.snapshot(id).unwrap();
    assert_eq!(snap.bytes_done, data.len() as u64, "copied once");
}

#[test]
fn s1_a_stat_error_after_the_publish_says_copied_and_keeps_both() {
    let (t, a, b, engine) = two_env();
    let src = t.path().join("smb.bin");
    let data = payload(200 * 1024);
    std::fs::write(&src, &data).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let fail = Arc::clone(&a.stat_fail);
    let srcb = bp(&src);
    *b.after_rename.lock().unwrap() = Some(Box::new(move |_from, to| {
        if to.file_name() == Some(&b"smb.bin"[..]) {
            *fail.lock().unwrap() = Some((srcb.clone(), 0, usize::MAX, FsErrorKind::Timeout));
        }
    }));
    let id = engine.submit(JobSpec::Move { sources: vec![on(1, &src)], target_dir: on(2, &out) });
    let asked = skip_errors(&engine, id);
    wait_finished(&engine, id);
    assert!(asked.is_empty(), "{asked:?}");
    let top = &engine.item_report(id).unwrap().items[0];
    match &top.outcome {
        crate::ItemOutcome::CopiedSourceKept { code, message } => {
            assert_eq!(*code, FsErrorKind::Timeout.code());
            assert!(message.contains("copied, source not deleted"), "{message}");
        }
        o => panic!("{o:?}"),
    }
    assert_eq!(top.dst_state, crate::Presence::Present);
    assert!(engine.warnings(id).iter().any(|w| w.contains("copied, source not deleted")));
    assert_eq!(std::fs::read(out.join("smb.bin")).unwrap(), data, "copy kept");
    assert_eq!(std::fs::read(&src).unwrap(), data, "source kept");
    assert_eq!(engine.snapshot(id).unwrap().bytes_done, data.len() as u64);
}

#[test]
fn s1_run_plan_copied_source_kept_is_its_own_outcome() {
    use crate::{RunItem, RunOp, RunOutcome, RunSink, SortConflict, RunEvent};
    let (t, a, b, engine) = two_env();
    let src = t.path().join("cam2.jpg");
    let data = payload(100 * 1024);
    std::fs::write(&src, &data).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let fail = Arc::clone(&a.stat_fail);
    let srcb = bp(&src);
    *b.after_rename.lock().unwrap() = Some(Box::new(move |_from, to| {
        if to.file_name() == Some(&b"cam2.jpg"[..]) {
            *fail.lock().unwrap() = Some((srcb.clone(), 0, usize::MAX, FsErrorKind::Disconnected));
        }
    }));
    let done: Arc<std::sync::Mutex<Vec<(RunOutcome, Option<String>)>>> = Arc::default();
    let d2 = Arc::clone(&done);
    let sink = RunSink(Arc::new(move |ev| {
        if let RunEvent::Done(r) = ev {
            d2.lock().unwrap().push((r.outcome, r.error));
        }
        Ok(())
    }));
    let id = engine.submit(JobSpec::RunPlan {
        items: vec![RunItem {
            src: on(1, &src),
            dst: on(2, &out.join("cam2.jpg")),
            op: RunOp::Move,
            expected: None,
            conflict: SortConflict::Skip,
        }],
        sink: Some(sink),
    });
    wait_finished(&engine, id);
    let done = done.lock().unwrap().clone();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].0, RunOutcome::CopiedSourceKept, "{done:?}");
    assert!(done[0].1.as_deref().unwrap_or("").contains("copied, source not deleted"), "{done:?}");
    assert_eq!(std::fs::read(&src).unwrap(), data);
    assert_eq!(std::fs::read(out.join("cam2.jpg")).unwrap(), data);
}

#[test]
fn s1_run_plan_item_fails_and_keeps_the_source() {
    use crate::{RunItem, RunOp, RunOutcome, RunSink, SortConflict, RunEvent};
    let (t, a, _b, engine) = two_env();
    let src = t.path().join("cam.jpg");
    let data = payload(200 * 1024);
    std::fs::write(&src, &data).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    *a.append_on_eof.lock().unwrap() = Some((bp(&src), 10));
    let done: Arc<std::sync::Mutex<Vec<(RunOutcome, Option<String>)>>> = Arc::default();
    let d2 = Arc::clone(&done);
    let sink = RunSink(Arc::new(move |ev| {
        if let RunEvent::Done(r) = ev {
            d2.lock().unwrap().push((r.outcome, r.error));
        }
        Ok(())
    }));
    let id = engine.submit(JobSpec::RunPlan {
        items: vec![RunItem {
            src: on(1, &src),
            dst: on(2, &out.join("cam.jpg")),
            op: RunOp::Move,
            expected: None,
            conflict: SortConflict::Skip,
        }],
        sink: Some(sink),
    });
    wait_finished(&engine, id);
    let done = done.lock().unwrap().clone();
    assert_eq!(done.len(), 1);
    assert_eq!(done[0].0, RunOutcome::Failed);
    assert!(done[0].1.as_deref().unwrap_or("").contains("source changed during the move"), "{done:?}");
    assert!(std::fs::read(&src).unwrap().starts_with(&data));
    assert!(!out.join("cam.jpg").exists());
    assert!(temps_in(&out).is_empty());
}

// ---------------------------------------------------------------------------
// M2: after a keep-aside the new file is published no-replace

/// A sink like the sorter's: at Intent the old destination file is renamed
/// to `aside`; then, when `arrive` is set, a NEW file lands at the
/// destination name (another rule, the camera, a download).
fn keep_aside_sink(
    aside: std::path::PathBuf,
    arrive: Option<&'static [u8]>,
    done: Arc<std::sync::Mutex<Vec<(crate::RunOutcome, Option<String>)>>>,
) -> crate::RunSink {
    crate::RunSink(Arc::new(move |ev| {
        match ev {
            crate::RunEvent::Intent(item) => {
                let d = std::path::PathBuf::from(item.dst.path.display_lossy());
                if d.exists() {
                    std::fs::rename(&d, &aside).unwrap();
                }
                if let Some(bytes) = arrive {
                    std::fs::write(&d, bytes).unwrap();
                }
            }
            crate::RunEvent::Done(r) => done.lock().unwrap().push((r.outcome, r.error)),
            _ => {}
        }
        Ok(())
    }))
}

fn m2_case(op: crate::RunOp, cross: bool, arrive: bool, conflict: crate::SortConflict) -> (String, Vec<(crate::RunOutcome, Option<String>)>) {
    let (t, _a, _b, engine) = two_env();
    let src = t.path().join("new.jpg");
    std::fs::write(&src, b"SOURCE").unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let dst = out.join("photo.jpg");
    std::fs::write(&dst, b"OLD").unwrap();
    let aside = t.path().join("aside.jpg");
    let done: Arc<std::sync::Mutex<Vec<_>>> = Arc::default();
    let sink = keep_aside_sink(aside.clone(), if arrive { Some(b"ARRIVED") } else { None }, Arc::clone(&done));
    let (sl, dl) = if cross { (on(1, &src), on(2, &dst)) } else { (loc(&src), loc(&dst)) };
    let id = engine.submit(JobSpec::RunPlan {
        items: vec![crate::RunItem { src: sl, dst: dl, op, expected: None, conflict }],
        sink: Some(sink),
    });
    wait_finished(&engine, id);
    assert_eq!(std::fs::read(&aside).unwrap(), b"OLD", "the old file is kept aside");
    assert!(temps_in(&out).is_empty(), "{:?}", temps_in(&out));
    let now = String::from_utf8(std::fs::read(&dst).unwrap()).unwrap();
    if arrive && conflict == crate::SortConflict::ReplaceKeptAside {
        assert_eq!(std::fs::read(&src).unwrap(), b"SOURCE", "a failed item keeps its source");
    }
    let d = done.lock().unwrap().clone();
    (now, d)
}

#[test]
fn m2_a_file_arriving_after_the_keep_aside_is_never_replaced() {
    use crate::{RunOp, RunOutcome, SortConflict};
    for (op, cross) in [(RunOp::Move, false), (RunOp::Copy, false), (RunOp::Move, true), (RunOp::Copy, true)] {
        let (now, done) = m2_case(op, cross, true, SortConflict::ReplaceKeptAside);
        assert_eq!(now, "ARRIVED", "{op:?} cross={cross}: the arrival must stay");
        assert_eq!(done.len(), 1);
        assert_eq!(done[0].0, RunOutcome::Failed, "{op:?} cross={cross}");
        assert!(done[0].1.as_deref().unwrap().contains(crate::NAME_TAKEN_AGAIN), "{done:?}");
    }
}

#[test]
fn m2_without_an_arrival_the_replace_completes() {
    use crate::{RunOp, RunOutcome, SortConflict};
    for (op, cross) in [(RunOp::Move, false), (RunOp::Copy, false), (RunOp::Move, true), (RunOp::Copy, true)] {
        let (now, done) = m2_case(op, cross, false, SortConflict::ReplaceKeptAside);
        assert_eq!(now, "SOURCE", "{op:?} cross={cross}");
        assert_eq!(done[0].0, RunOutcome::Done);
    }
}

/// The file manager's own Overwrite is unchanged: it replaces whatever
/// stands at the name when it publishes.
#[test]
fn m2_plain_overwrite_is_unchanged() {
    use crate::{RunOp, RunOutcome, SortConflict};
    let (now, done) = m2_case(RunOp::Copy, false, true, SortConflict::Overwrite);
    assert_eq!(now, "SOURCE");
    assert_eq!(done[0].0, RunOutcome::Done);
}

// ---------------------------------------------------------------------------
// Remount is offered only for a read-only filesystem

#[test]
fn remount_is_not_offered_for_a_special_file() {
    let (t, engine) = local_env();
    let src = t.path().join("s");
    std::fs::create_dir(&src).unwrap();
    let _sock = std::os::unix::net::UnixListener::bind(src.join("sock")).unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let id = engine.submit(JobSpec::Copy {
        sources: vec![loc(&src.join("sock"))],
        target_dir: loc(&out),
        preserve: Preserve::Basic,
    });
    let (qid, q) = wait_parked(&engine, id);
    assert_eq!(q.kind, Q_ERROR);
    assert!(String::from_utf8_lossy(&q.error_message).contains("special files are not copied"));
    assert_eq!(q.allowed_answers & A_REMOUNT, 0, "no Remount for a special file");
    assert_ne!(q.allowed_answers & A_RETRY, 0);
    assert_ne!(q.allowed_answers & A_SKIP, 0);
    answer_job(&engine, id, qid, Answer::Skip { all: false });
    wait_finished(&engine, id);
    assert!(!out.join("sock").exists());
}

#[test]
fn remount_is_offered_for_a_read_only_filesystem_only() {
    use crate::engine::error_answers;
    use fs_types::FsErrorKind;
    assert_ne!(error_answers(&FsError::new(FsErrorKind::ReadOnly)) & A_REMOUNT, 0);
    assert_ne!(error_answers(&FsError::from_errno(30, None)) & A_REMOUNT, 0);
    for k in [FsErrorKind::NotSupported, FsErrorKind::AccessDenied, FsErrorKind::NoSpace, FsErrorKind::Io { errno: 5 }] {
        assert_eq!(error_answers(&FsError::new(k.clone())) & A_REMOUNT, 0, "{k:?}");
    }
}
