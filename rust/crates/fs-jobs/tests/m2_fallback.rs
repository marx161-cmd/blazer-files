//! M2 (2026-12-16): the no-replace publish holds on every fallback tier of
//! the local backend — renameat2(NOREPLACE), link + unlink (FUSE without
//! rename flags), check + rename (no hard links: FAT/exFAT via FUSE).  The
//! tier switch is process-global, so this file is its own test binary and
//! runs the tiers one after the other in ONE test.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use fs_backend::Registry;
use fs_jobs::{JobEngine, JobSpec, RunEvent, RunItem, RunOp, RunOutcome, RunSink, SortConflict, NAME_TAKEN_AGAIN};
use fs_local::LocalBackend;
use fs_types::wire::{STATE_CANCELLED, STATE_DONE, STATE_FAILED};
use fs_types::{BPath, Location, RootSpec};

fn loc(p: &Path) -> Location {
    Location::local(BPath::parse(p.to_str().unwrap().as_bytes()).unwrap())
}

fn run(op: RunOp, arrive: bool) -> (Vec<u8>, Vec<u8>, Vec<u8>, RunOutcome, Option<String>, Vec<String>) {
    let t = tempfile::tempdir().unwrap();
    let registry = Arc::new(Registry::new());
    registry.register(RootSpec::Local, Arc::new(LocalBackend::new()));
    let engine = JobEngine::new(registry, 1);
    let src = t.path().join("src.jpg");
    std::fs::write(&src, b"SOURCE").unwrap();
    let out = t.path().join("out");
    std::fs::create_dir(&out).unwrap();
    let dst = out.join("photo.jpg");
    std::fs::write(&dst, b"OLD").unwrap();
    let aside = t.path().join("aside.jpg");
    let done: Arc<Mutex<Vec<(RunOutcome, Option<String>)>>> = Arc::default();
    let (d2, aside2) = (Arc::clone(&done), aside.clone());
    let sink = RunSink(Arc::new(move |ev| {
        match ev {
            RunEvent::Intent(item) => {
                let d = std::path::PathBuf::from(item.dst.path.display_lossy());
                std::fs::rename(&d, &aside2).unwrap();
                if arrive {
                    std::fs::write(&d, b"ARRIVED").unwrap();
                }
            }
            RunEvent::Done(r) => d2.lock().unwrap().push((r.outcome, r.error)),
            _ => {}
        }
        Ok(())
    }));
    let id = engine.submit(JobSpec::RunPlan {
        items: vec![RunItem { src: loc(&src), dst: loc(&dst), op, expected: None, conflict: SortConflict::ReplaceKeptAside }],
        sink: Some(sink),
    });
    let t0 = Instant::now();
    while !matches!(engine.state(id), Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)) {
        assert!(t0.elapsed() < Duration::from_secs(30));
        std::thread::sleep(Duration::from_millis(2));
    }
    let names: Vec<String> =
        std::fs::read_dir(&out).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
    let (o, e) = done.lock().unwrap()[0].clone();
    (
        std::fs::read(&dst).unwrap(),
        std::fs::read(&aside).unwrap(),
        std::fs::read(&src).unwrap_or_default(),
        o,
        e,
        names,
    )
}

#[test]
fn no_replace_publish_on_every_fallback_tier() {
    for tier in [0u8, 1, 2] {
        fs_local::local::force_noreplace_fallback(tier);
        for op in [RunOp::Copy, RunOp::Move] {
            let (dst, aside, src, outcome, err, names) = run(op, true);
            assert_eq!(dst, b"ARRIVED", "tier {tier} {op:?}: the arrival is never replaced");
            assert_eq!(aside, b"OLD");
            assert_eq!(src, b"SOURCE", "tier {tier} {op:?}: the source stays");
            assert_eq!(outcome, RunOutcome::Failed);
            assert!(err.unwrap().contains(NAME_TAKEN_AGAIN));
            assert_eq!(names, vec!["photo.jpg".to_string()], "tier {tier} {op:?}: no temp, no second name");

            let (dst, aside, src, outcome, _, names) = run(op, false);
            assert_eq!(dst, b"SOURCE", "tier {tier} {op:?}");
            assert_eq!(aside, b"OLD");
            assert_eq!(outcome, RunOutcome::Done);
            assert_eq!(src.is_empty(), op == RunOp::Move);
            assert_eq!(names, vec!["photo.jpg".to_string()], "tier {tier} {op:?}");
        }
    }
    fs_local::local::force_noreplace_fallback(0);
}
