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
