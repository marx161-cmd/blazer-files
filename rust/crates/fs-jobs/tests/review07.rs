//! Review-07 regressions in the job engine: M4 (content identity), N10
//! (typed Rename + destination stat), N11 (Skip all), resolved Intent (H2),
//! and extract into a missing target directory.

use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use fs_archive::ArchiveFormat;
use fs_backend::{Backend, WriteOpts};
use fs_jobs::{Answer, JobEngine, JobSpec, RunEvent, RunItem, RunOp, RunSink, SortConflict};
use fs_local::LocalBackend;
use fs_types::wire::*;
use fs_types::{Location, RootSpec};

fn loc(p: &Path) -> Location {
    Location::local_bytes(p.to_string_lossy().as_bytes()).unwrap()
}

fn engine() -> JobEngine {
    let reg = fs_backend::Registry::new();
    reg.register(RootSpec::Local, Arc::new(LocalBackend::new()));
    JobEngine::new(Arc::new(reg), 2)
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

fn wait_question(engine: &JobEngine, id: u64, secs: u64) -> Option<u32> {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(secs) {
        if let Some(s) = engine.snapshot(id) {
            if s.question_id != 0 {
                return Some(s.question_id);
            }
        }
        if matches!(engine.state(id), Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)) {
            return None;
        }
        std::thread::sleep(Duration::from_millis(3));
    }
    None
}

fn zip_with(path: &Path, entries: &[(&str, &[u8])]) {
    let mut w = zip::ZipWriter::new(std::fs::File::create(path).unwrap());
    let o = zip::write::SimpleFileOptions::default();
    for (name, data) in entries {
        w.start_file(*name, o).unwrap();
        w.write_all(data).unwrap();
    }
    w.finish().unwrap();
}

fn tar_with(path: &Path, entries: &[(&str, &[u8])]) {
    let mut b = tar::Builder::new(std::fs::File::create(path).unwrap());
    for (name, data) in entries {
        let mut h = tar::Header::new_gnu();
        h.set_mode(0o644);
        h.set_entry_type(tar::EntryType::Regular);
        h.set_size(data.len() as u64);
        b.append_data(&mut h, name, *data).unwrap();
    }
    b.finish().unwrap();
}

/// M4: a byte-identical file at the destination is skipped even though its
/// inode differs.
#[test]
fn skip_if_identical_compares_content() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src.jpg");
    let dst = t.path().join("dst.jpg");
    std::fs::write(&src, b"identical bytes").unwrap();
    std::fs::write(&dst, b"identical bytes").unwrap();
    let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_700_000_000);
    for p in [&src, &dst] {
        std::fs::OpenOptions::new()
            .write(true)
            .open(p)
            .unwrap()
            .set_modified(when)
            .unwrap();
    }
    let engine = engine();
    let id = engine.submit(JobSpec::RunPlan {
        items: vec![RunItem {
            src: loc(&src),
            dst: loc(&dst),
            op: RunOp::Move,
            expected: None,
            conflict: SortConflict::SkipIfIdentical,
        }],
        sink: None,
    });
    assert_eq!(wait(&engine, id), STATE_DONE);
    assert!(src.exists(), "an identical file was moved instead of skipped");
    assert_eq!(std::fs::read(&dst).unwrap(), b"identical bytes");
    assert!(!t.path().join("dst (1).jpg").exists());
}

/// N10: Rename{mine.jpg} really uses the typed name, and the question carries
/// the existing file's stat.
#[test]
fn extract_rename_uses_the_typed_name() {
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
    let qid = wait_question(&engine, id, 10).expect("conflict question");
    let q = engine.question(id).expect("question bytes");
    let rec = fs_types::QuestionRecord::decode(q.as_slice()).unwrap();
    assert!(rec.dst.is_some(), "the question carries the existing stat");
    engine
        .answer(id, qid, Answer::Rename { name: b"mine.jpg".to_vec() })
        .unwrap();
    assert_eq!(wait(&engine, id), STATE_DONE);
    assert_eq!(std::fs::read(target.join("mine.jpg")).unwrap(), b"from archive");
    assert_eq!(std::fs::read(target.join("photo.jpg")).unwrap(), b"ORIGINAL");
}

/// N11: Skip all on an unsafe name stops the following questions.
#[test]
fn skip_all_for_unsafe_names_is_honoured() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("bad.zip");
    zip_with(
        &arch,
        &[
            ("../x1", b"1"),
            ("../x2", b"2"),
            ("../x3", b"3"),
            ("ok.txt", b"ok"),
        ],
    );
    let target = t.path().join("out");
    std::fs::create_dir_all(&target).unwrap();
    let engine = engine();
    let id = engine.submit(JobSpec::Extract {
        archives: vec![loc(&arch)],
        target_dir: loc(&target),
        password: None,
    });
    let qid = wait_question(&engine, id, 10).expect("a question");
    engine.answer(id, qid, Answer::Skip { all: true }).unwrap();
    // No second question may arrive; the job must finish.
    assert_eq!(wait(&engine, id), STATE_DONE);
    std::thread::sleep(Duration::from_millis(100));
    assert!(engine.snapshot(id).map(|s| s.question_id).unwrap_or(0) == 0);
    assert_eq!(std::fs::read(target.join("ok.txt")).unwrap(), b"ok");
    assert!(!t.path().join("x1").exists());
}

/// H2 engine part: the Intent carries the resolved target, same as Done.
#[test]
fn intent_records_the_resolved_destination() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("a.txt");
    std::fs::write(&src, b"x").unwrap();
    let dst = t.path().join("b.txt");
    std::fs::write(&dst, b"occupied").unwrap();
    let seen: Arc<Mutex<(Option<String>, Option<String>)>> = Arc::new(Mutex::new((None, None)));
    let s2 = Arc::clone(&seen);
    let sink = RunSink(Arc::new(move |ev| {
        match ev {
            RunEvent::Intent(i) => s2.lock().unwrap().0 = Some(i.dst.path.display_lossy()),
            RunEvent::Done(d) => {
                s2.lock().unwrap().1 = d.dst.as_ref().map(|x| x.path.display_lossy())
            }
            RunEvent::CreatedDir { .. } => {}
        }
        Ok(())
    }));
    let engine = engine();
    let id = engine.submit(JobSpec::RunPlan {
        items: vec![RunItem {
            src: loc(&src),
            dst: loc(&dst),
            op: RunOp::Move,
            expected: None,
            conflict: SortConflict::RenameSuffix,
        }],
        sink: Some(sink),
    });
    assert_eq!(wait(&engine, id), STATE_DONE);
    let (intent, done) = seen.lock().unwrap().clone();
    assert_eq!(intent, done);
    let name = intent.unwrap();
    assert!(name.ends_with("b (1).txt"), "{name}");
    assert_eq!(std::fs::read(&dst).unwrap(), b"occupied");
}

/// Nit: extract creates the target directory when it does not exist.
#[test]
fn extract_creates_the_target_directory() {
    let t = tempfile::tempdir().unwrap();
    let arch = t.path().join("a.tar");
    tar_with(&arch, &[("a.txt", b"a")]);
    let target = t.path().join("new/nested/dir");
    let engine = engine();
    let id = engine.submit(JobSpec::Extract {
        archives: vec![loc(&arch)],
        target_dir: loc(&target),
        password: None,
    });
    assert_eq!(wait(&engine, id), STATE_DONE);
    assert_eq!(std::fs::read(target.join("a.txt")).unwrap(), b"a");
}

#[allow(dead_code)]
fn _unused(_: &dyn Backend, _: WriteOpts, _: ArchiveFormat) {}
