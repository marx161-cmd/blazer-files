//! Regression tests for step-2 review findings in the job engine:
//! D7/X2 (pack output + password), D3/B5 (extract conflict questions and
//! pause), C1/B5 (cancel/pause), W2 (intent journal before the operation).

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fs_archive::ArchiveFormat;
use fs_jobs::{
    Answer, JobEngine, JobSpec, RunEvent, RunItem, RunOp, RunSink, SortConflict,
};
use fs_local::LocalBackend;
use fs_types::wire::*;
use fs_types::{Location, RootSpec};

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn engine() -> JobEngine {
    let reg = fs_sort_like_registry();
    JobEngine::new(Arc::new(reg), 2)
}

fn fs_sort_like_registry() -> fs_backend::Registry {
    let reg = fs_backend::Registry::new();
    reg.register(RootSpec::Local, Arc::new(LocalBackend::new()));
    reg
}

fn loc(p: &Path) -> Location {
    Location::local_bytes(s(p).as_bytes()).unwrap()
}

fn wait(engine: &JobEngine, id: u64) -> u8 {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(60) {
        if let Some(st) = engine.state(id) {
            if matches!(st, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
                return st;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("job hung");
}

fn wait_question(engine: &JobEngine, id: u64) -> u32 {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(20) {
        if let Some(snap) = engine.snapshot(id) {
            if snap.question_id != 0 {
                return snap.question_id;
            }
        }
        if matches!(engine.state(id), Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no question was asked");
}

fn tar_with(path: &Path, entries: &[(&str, &[u8])]) {
    let f = std::fs::File::create(path).unwrap();
    let mut b = tar::Builder::new(f);
    for (name, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_mode(0o644);
        h.set_entry_type(tar::EntryType::Regular);
        h.set_size(data.len() as u64);
        b.append_data(&mut h, name, *data).unwrap();
    }
    b.finish().unwrap();
}

/// D3/A2b: an Extract job asks before replacing an existing file; Skip keeps
/// the user's file, Replace replaces it.
#[test]
fn extract_job_asks_before_overwriting() {
    let t = tempfile::tempdir().unwrap();
    let target = t.path().join("Download");
    std::fs::create_dir_all(&target).unwrap();
    std::fs::write(target.join("photo.jpg"), b"ORIGINAL").unwrap();
    let arch = t.path().join("a.tar");
    tar_with(&arch, &[("photo.jpg", b"from archive")]);
    let engine = engine();

    let id = engine.submit(JobSpec::Extract {
        archives: vec![loc(&arch)],
        target_dir: loc(&target),
        password: None,
    });
    let qid = wait_question(&engine, id);
    engine.answer(id, qid, Answer::Skip { all: false }).unwrap();
    assert_eq!(wait(&engine, id), STATE_DONE);
    assert_eq!(std::fs::read(target.join("photo.jpg")).unwrap(), b"ORIGINAL");

    let id = engine.submit(JobSpec::Extract {
        archives: vec![loc(&arch)],
        target_dir: loc(&target),
        password: None,
    });
    let qid = wait_question(&engine, id);
    engine.answer(id, qid, Answer::Replace { all: false }).unwrap();
    assert_eq!(wait(&engine, id), STATE_DONE);
    assert_eq!(
        std::fs::read(target.join("photo.jpg")).unwrap(),
        b"from archive"
    );
}

/// X2/A3: a password really encrypts a zip, and JobSpec Debug redacts it.
#[test]
fn pack_password_encrypts_and_debug_redacts() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("secret.txt"), b"bank PIN 1234").unwrap();
    let out = t.path().join("out.zip");
    let engine = engine();
    let id = engine.submit(JobSpec::Pack {
        sources: vec![loc(&t.path().join("secret.txt"))],
        output: loc(&out),
        format: ArchiveFormat::Zip,
        password: Some("hunter2".into()),
    });
    assert_eq!(wait(&engine, id), STATE_DONE);
    let mut z = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
    let f = z.by_index_raw(0).unwrap();
    assert!(f.encrypted(), "password was requested but the zip is plaintext");
    drop(f);
    let mut z = zip::ZipArchive::new(std::fs::File::open(&out).unwrap()).unwrap();
    let mut data = Vec::new();
    {
        use std::io::Read;
        let mut f = z.by_index_decrypt(0, b"hunter2").unwrap();
        f.read_to_end(&mut data).unwrap();
    }
    assert_eq!(data, b"bank PIN 1234");

    let spec = JobSpec::Extract {
        archives: vec![],
        target_dir: loc(&t.path().join("x")),
        password: Some("hunter2".into()),
    };
    assert!(!format!("{spec:?}").contains("hunter2"));
    assert!(format!("{spec:?}").contains("redacted"));
}

/// D7: an existing output archive is not truncated; the user is asked and the
/// original survives a Skip.
#[test]
fn pack_asks_before_replacing_the_output() {
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("a.txt"), b"alpha").unwrap();
    let out = t.path().join("out.zip");
    std::fs::write(&out, b"user's existing archive").unwrap();
    let engine = engine();
    let id = engine.submit(JobSpec::Pack {
        sources: vec![loc(&t.path().join("a.txt"))],
        output: loc(&out),
        format: ArchiveFormat::Zip,
        password: None,
    });
    let qid = wait_question(&engine, id);
    engine.answer(id, qid, Answer::Skip { all: false }).unwrap();
    assert_eq!(wait(&engine, id), STATE_DONE);
    assert_eq!(std::fs::read(&out).unwrap(), b"user's existing archive");
    assert!(
        !std::fs::read_dir(t.path())
            .unwrap()
            .any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".blazer-pack-")),
        "pack temp was left behind"
    );
}

/// B5: cancelling a Pack stops it and removes the temp (no partial output).
#[test]
fn pack_cancel_stops_and_leaves_no_partial() {
    let t = tempfile::tempdir().unwrap();
    let big = t.path().join("big.bin");
    {
        let mut f = std::fs::File::create(&big).unwrap();
        let z = vec![0u8; 1 << 20];
        for _ in 0..256 {
            f.write_all(&z).unwrap();
        }
    }
    let out = t.path().join("out.tar.zst");
    let engine = engine();
    let id = engine.submit(JobSpec::Pack {
        sources: vec![loc(&big)],
        output: loc(&out),
        format: ArchiveFormat::TarZst,
        password: None,
    });
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(10)
        && !matches!(engine.state(id), Some(STATE_RUNNING))
    {
        std::thread::sleep(Duration::from_millis(5));
    }
    engine.cancel(id);
    let st = wait(&engine, id);
    assert_eq!(st, STATE_CANCELLED);
    assert!(!out.exists(), "a partial archive was published");
    assert!(
        !std::fs::read_dir(t.path())
            .unwrap()
            .any(|e| e.unwrap().file_name().to_string_lossy().starts_with(".blazer-pack-")),
        "pack temp was left behind"
    );
}

/// B5: pause really parks an Extract (progress stops), resume finishes it.
#[test]
fn extract_pause_parks_and_resume_finishes() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("big.zip");
    {
        let mut w = zip::ZipWriter::new(std::fs::File::create(&arch).unwrap());
        let o = zip::write::SimpleFileOptions::default().large_file(true);
        w.start_file("video.mp4", o).unwrap();
        let z = vec![0u8; 1 << 20];
        for _ in 0..192 {
            w.write_all(&z).unwrap();
        }
        w.finish().unwrap();
    }
    let out = t.path().join("out");
    std::fs::create_dir_all(&out).unwrap();
    let engine = engine();
    let id = engine.submit(JobSpec::Extract {
        archives: vec![loc(&arch)],
        target_dir: loc(&out),
        password: None,
    });
    // Let it start, then park it.
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(10)
        && engine.snapshot(id).map(|s| s.bytes_done).unwrap_or(0) == 0
    {
        std::thread::sleep(Duration::from_millis(2));
    }
    engine.pause(id);
    std::thread::sleep(Duration::from_millis(300));
    let a = engine.snapshot(id).unwrap().bytes_done;
    std::thread::sleep(Duration::from_millis(400));
    let b = engine.snapshot(id).unwrap().bytes_done;
    assert_eq!(a, b, "progress continued while paused");
    engine.resume(id);
    assert_eq!(wait(&engine, id), STATE_DONE);
    assert_eq!(
        std::fs::metadata(out.join("video.mp4")).unwrap().len(),
        192 << 20
    );
}

/// W2/S6: the sink sees an Intent before the file moves and a Done after.
#[test]
fn journal_intent_precedes_the_move() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a.txt");
    let b = t.path().join("b.txt");
    std::fs::write(&a, b"x").unwrap();
    let events = Arc::new(Mutex::new(Vec::<(&'static str, bool, bool)>::new()));
    let seen = Arc::clone(&events);
    let bb = b.clone();
    let aa = a.clone();
    let sink = RunSink(Arc::new(move |ev| {
        let (tag, dst_exists, src_exists) = match ev {
            RunEvent::Intent(_) => ("intent", bb.exists(), aa.exists()),
            RunEvent::Done(_) => ("done", bb.exists(), aa.exists()),
            RunEvent::CreatedDir { .. } => ("dir", bb.exists(), aa.exists()),
        };
        seen.lock().unwrap().push((tag, dst_exists, src_exists));
        Ok(())
    }));
    let engine = engine();
    let id = engine.submit(JobSpec::RunPlan {
        items: vec![RunItem {
            src: loc(&a),
            dst: loc(&b),
            op: RunOp::Move,
            expected: None,
            conflict: SortConflict::Skip,
        }],
        sink: Some(sink),
    });
    assert_eq!(wait(&engine, id), STATE_DONE);
    let ev = events.lock().unwrap();
    assert_eq!(ev[0], ("intent", false, true), "{ev:?}");
    assert_eq!(ev[1], ("done", true, false), "{ev:?}");
    drop(ev);
    assert!(b.exists() && !a.exists());
}

/// A sink error fails the run instead of being ignored.
#[test]
fn journal_write_failure_fails_the_run() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("a.txt");
    std::fs::write(&a, b"x").unwrap();
    let b = t.path().join("b.txt");
    let sink = RunSink(Arc::new(|_ev| {
        Err(fs_types::FsError::with_message(
            fs_types::FsErrorKind::NoSpace,
            "journal full",
        ))
    }));
    let engine = engine();
    let id = engine.submit(JobSpec::RunPlan {
        items: vec![RunItem {
            src: loc(&a),
            dst: loc(&b),
            op: RunOp::Move,
            expected: None,
            conflict: SortConflict::Skip,
        }],
        sink: Some(sink),
    });
    assert_eq!(wait(&engine, id), STATE_FAILED);
    // The intent failed before the move: nothing was moved.
    assert!(a.exists() && !b.exists());
}

