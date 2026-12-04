//! Step 5: Delete rules move into a trash folder (never a hard delete), are
//! journaled as op `trash` and undo puts the files back; the on-arrival
//! watcher does the same and stops at once.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use fs_backend::{CancelToken, OpCtx};
use fs_jobs::JobEngine;
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::*;

fn engine() -> JobEngine {
    JobEngine::new(Arc::new(local_registry()), 2)
}

fn wait(engine: &JobEngine, id: u64) -> u8 {
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(30) {
        if let Some(st) = engine.state(id) {
            if matches!(st, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
                return st;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("job hung");
}

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn names(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(d)
        .map(|r| r.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default();
    v.sort();
    v
}

fn delete_rule(src: &str, recursive: bool) -> SortRule {
    SortRule {
        id: 7,
        name: "old logs".into(),
        enabled: true,
        sources: vec![SourceSpec { path: src.into(), recursive, max_depth: 32 }],
        action: Action::Delete,
        matcher: Matcher {
            extensions: ExtSet::Set(["log".to_string()].into_iter().collect()),
            ..Matcher::default()
        },
        conflict: ConflictPolicy::Skip,
        triggers: Triggers::default(),
        schema_version: 1,
    }
}

fn listing(r: &SortRule) -> Vec<ListedFile> {
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    list_rule_files(&backend, r, SystemTime::now(), &OpCtx::new(&token)).unwrap()
}

#[test]
fn a_delete_rule_moves_into_the_trash_and_undo_restores_it() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("inbox");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("a.log"), b"aaa").unwrap();
    std::fs::write(src.join("sub/b.log"), b"bbbb").unwrap();
    std::fs::write(src.join("keep.txt"), b"keep").unwrap();
    let trash_root = t.path().join("app/trash");
    let journal = t.path().join("journal.jsonl");
    let r = delete_rule(&s(&src), true);
    let eng = engine();

    let run_id = allocate_run_id(&journal);
    let trash = trash_root.join(run_id.to_string());
    let p = plan_to_trash(&r, &listing(&r), &DiskDestView, SystemTime::now(), &s(&trash)).unwrap();
    assert_eq!(p.items.len(), 2);
    assert_eq!(p.trash.as_deref(), Some(s(&trash).as_str()));
    let dsts: Vec<&str> = p.items.iter().map(|i| i.dst.as_str()).collect();
    assert_eq!(
        dsts,
        [s(&trash.join("inbox/a.log")), s(&trash.join("inbox/sub/b.log"))]
    );
    // A plain plan of the same rule is still the engine's hard delete (the
    // app never runs that; it always passes a trash folder).
    assert!(plan(&r, &listing(&r), &DiskDestView, SystemTime::now()).unwrap().trash.is_none());

    let job = execute(&eng, &r, &p, &journal, run_id).unwrap();
    assert_eq!(wait(&eng, job), STATE_DONE);
    assert_eq!(names(&src), ["keep.txt", "sub"]);
    assert!(names(&src.join("sub")).is_empty());
    assert_eq!(std::fs::read(trash.join("inbox/a.log")).unwrap(), b"aaa");
    assert_eq!(std::fs::read(trash.join("inbox/sub/b.log")).unwrap(), b"bbbb");

    let runs = journal_runs(&journal).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].op, "trash");
    assert_eq!(runs[0].done, 2);

    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), run_id).unwrap();
    assert_eq!(rep.restored, 2, "{rep:?}");
    assert_eq!(rep.failed, 0, "{rep:?}");
    assert_eq!(std::fs::read(src.join("a.log")).unwrap(), b"aaa");
    assert_eq!(std::fs::read(src.join("sub/b.log")).unwrap(), b"bbbb");
    // The run's own trash folders are gone again; the trash root stays.
    assert!(!trash.exists(), "trash run folder left: {:?}", names(&trash));
    // A second undo is a no-op.
    let rep = undo(&journal, &backend, &OpCtx::new(&token), run_id).unwrap();
    assert_eq!((rep.restored, rep.failed), (0, 0));
}

#[test]
fn the_trash_never_replaces_a_file_already_in_it() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("inbox");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.log"), b"new").unwrap();
    let trash = t.path().join("trash/1");
    std::fs::create_dir_all(trash.join("inbox")).unwrap();
    std::fs::write(trash.join("inbox/a.log"), b"old").unwrap();
    let journal = t.path().join("j.jsonl");
    let mut r = delete_rule(&s(&src), false);
    r.conflict = ConflictPolicy::Overwrite; // ignored for the trash
    let eng = engine();
    let p = plan_to_trash(&r, &listing(&r), &DiskDestView, SystemTime::now(), &s(&trash)).unwrap();
    assert_eq!(p.items.len(), 1);
    assert_ne!(p.items[0].dst, s(&trash.join("inbox/a.log")));
    let job = execute(&eng, &r, &p, &journal, allocate_run_id(&journal)).unwrap();
    assert_eq!(wait(&eng, job), STATE_DONE);
    assert_eq!(std::fs::read(trash.join("inbox/a.log")).unwrap(), b"old");
    assert_eq!(names(&trash.join("inbox")).len(), 2);
}

#[test]
fn a_trash_inside_or_around_a_source_is_refused() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("inbox");
    std::fs::create_dir_all(&src).unwrap();
    let r = delete_rule(&s(&src), false);
    for bad in [s(&src.join(".trash")), s(t.path()), "/".to_string(), String::new()] {
        assert!(
            plan_to_trash(&r, &[], &DiskDestView, SystemTime::now(), &bad).is_err(),
            "accepted trash {bad:?}"
        );
    }
}

#[test]
fn an_arrival_delete_rule_trashes_and_its_watcher_stops_at_once() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("inbox");
    std::fs::create_dir_all(&src).unwrap();
    let trash_root = t.path().join("trash");
    let journal = t.path().join("j.jsonl");
    let mut r = delete_rule(&s(&src), false);
    r.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 150, settle_checks: 2 });
    let w = watch_rule_opts(engine(), r, journal.clone(), Some(trash_root.clone())).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    std::fs::write(src.join("x.log"), b"arrived").unwrap();
    std::fs::write(src.join("y.txt"), b"not matched").unwrap();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(20) && names(&src) != ["y.txt"] {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(300));
    let t1 = Instant::now();
    drop(w);
    assert!(t1.elapsed() < Duration::from_millis(500), "stop took {:?}", t1.elapsed());
    assert_eq!(names(&src), ["y.txt"]);
    let runs = journal_runs(&journal).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].op, "trash");
    let run_dir = trash_root.join(runs[0].run_id.to_string());
    assert_eq!(std::fs::read(run_dir.join("inbox/x.log")).unwrap(), b"arrived");

    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), runs[0].run_id).unwrap();
    assert_eq!(rep.restored, 1, "{rep:?}");
    assert_eq!(names(&src), ["x.log", "y.txt"]);
}

/// An undo of an arrival rule's run is not undone again by its watcher.
#[test]
fn an_arrival_rule_leaves_a_file_an_undo_put_back() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("inbox");
    std::fs::create_dir_all(&src).unwrap();
    let trash_root = t.path().join("trash");
    let journal = t.path().join("j.jsonl");
    let mut r = delete_rule(&s(&src), false);
    r.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 150, settle_checks: 2 });
    let w = watch_rule_opts(engine(), r, journal.clone(), Some(trash_root)).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    std::fs::write(src.join("x.log"), b"arrived").unwrap();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(20) && !names(&src).is_empty() {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(300));
    let run = journal_runs(&journal).unwrap()[0].run_id;
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    assert_eq!(undo(&journal, &backend, &OpCtx::new(&token), run).unwrap().restored, 1);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(names(&src), ["x.log"], "the watcher sorted the restored file again");
    assert_eq!(journal_runs(&journal).unwrap().len(), 1);
    // Changed afterwards: an ordinary arrival again.
    std::fs::write(src.join("x.log"), b"edited later").unwrap();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(20) && !names(&src).is_empty() {
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(w);
    assert!(names(&src).is_empty());
}
