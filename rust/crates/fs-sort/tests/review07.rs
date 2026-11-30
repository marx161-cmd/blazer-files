//! Review-07 regressions in fs-sort: H2 (undo target), M3 (shared journal),
//! M6 (same name twice), and the W5 path-component nit.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use fs_backend::{CancelToken, OpCtx};
use fs_jobs::JobEngine;
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::{STATE_CANCELLED, STATE_DONE, STATE_FAILED};

fn move_rule(id: u64, src: &str, dest: &str, policy: ConflictPolicy) -> SortRule {
    SortRule {
        id,
        name: format!("r{id}"),
        enabled: true,
        sources: vec![SourceSpec {
            path: src.into(),
            recursive: false,
            max_depth: 32,
        }],
        action: Action::Move {
            dest: DestSpec {
                root: dest.into(),
                template: String::new(),
                mirror_source_subdirs: false,
            },
        },
        matcher: Matcher::default(),
        conflict: policy,
        triggers: Triggers::default(),
        schema_version: 1,
    }
}

fn engine() -> JobEngine {
    JobEngine::new(Arc::new(local_registry()), 2)
}

fn wait(engine: &JobEngine, id: u64) -> u8 {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(60) {
        if let Some(st) = engine.state(id) {
            if matches!(st, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
                return st;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("job hung");
}

fn run_with(
    engine: &JobEngine,
    r: &SortRule,
    view: &dyn DestView,
    journal: &Path,
    run_id: u64,
) -> u8 {
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now() + Duration::from_secs(1);
    let listing = list_rule_files(&backend, r, now, &cx).unwrap();
    let p = plan(r, &listing, view, now).unwrap();
    let id = execute(engine, r, &p, journal, run_id).unwrap();
    wait(engine, id)
}

/// H2: after a runtime rename, undo moves the file the run actually wrote, not
/// the user's pre-existing file at the planned name.
#[test]
fn undo_uses_the_actual_destination() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Download");
    let dest = t.path().join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("IMG.jpg"), b"NEW photo from Download").unwrap();
    std::fs::write(dest.join("IMG.jpg"), b"user's OLD photo").unwrap();
    let journal = t.path().join("journal.jsonl");
    let r = move_rule(1, &src.to_string_lossy(), &dest.to_string_lossy(), ConflictPolicy::SkipIfIdentical);
    let engine = engine();
    assert_eq!(run_with(&engine, &r, &DiskDestView, &journal, 7), STATE_DONE);
    assert_eq!(std::fs::read(dest.join("IMG.jpg")).unwrap(), b"user's OLD photo");
    assert_eq!(std::fs::read(dest.join("IMG (1).jpg")).unwrap(), b"NEW photo from Download");

    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), 7).unwrap();
    assert_eq!(rep.restored, 1, "{rep:?}");
    assert_eq!(std::fs::read(src.join("IMG.jpg")).unwrap(), b"NEW photo from Download");
    assert_eq!(std::fs::read(dest.join("IMG.jpg")).unwrap(), b"user's OLD photo");
    assert!(!dest.join("IMG (1).jpg").exists());
}

/// H2b: the same with RenameSuffix and a stale (empty) destination view.
#[test]
fn undo_uses_the_actual_destination_with_a_stale_view() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Download");
    let dest = t.path().join("Docs");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("report.pdf"), b"sorted report").unwrap();
    std::fs::write(dest.join("report.pdf"), b"OTHER report").unwrap();
    let journal = t.path().join("journal.jsonl");
    let r = move_rule(1, &src.to_string_lossy(), &dest.to_string_lossy(), ConflictPolicy::RenameSuffix);
    let engine = engine();
    assert_eq!(
        run_with(
            &engine,
            &r,
            &FsDestView { paths: HashSet::new() },
            &journal,
            9
        ),
        STATE_DONE
    );
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), 9).unwrap();
    assert_eq!(rep.restored, 1, "{rep:?}");
    assert_eq!(std::fs::read(src.join("report.pdf")).unwrap(), b"sorted report");
    assert_eq!(std::fs::read(dest.join("report.pdf")).unwrap(), b"OTHER report");
}

/// H2 also refuses to move a destination that no longer matches the done line.
#[test]
fn undo_refuses_a_replaced_destination() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Download");
    let dest = t.path().join("Pictures");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("IMG.jpg"), b"new").unwrap();
    let journal = t.path().join("j.jsonl");
    let r = move_rule(1, &src.to_string_lossy(), &dest.to_string_lossy(), ConflictPolicy::Skip);
    let engine = engine();
    assert_eq!(run_with(&engine, &r, &DiskDestView, &journal, 1), STATE_DONE);
    // The user replaces the moved file before pressing undo.
    std::fs::remove_file(dest.join("IMG.jpg")).unwrap();
    std::fs::write(dest.join("IMG.jpg"), b"replaced by hand, different size").unwrap();
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), 1).unwrap();
    assert_eq!(rep.modified, 1, "{rep:?}");
    assert_eq!(rep.restored, 0);
    assert_eq!(
        std::fs::read(dest.join("IMG.jpg")).unwrap(),
        b"replaced by hand, different size"
    );
}

/// M3: two runs sharing a journal never interleave a line.
#[test]
fn concurrent_runs_share_a_journal_safely() {
    let t = tempfile::tempdir().unwrap();
    let journal = t.path().join("journal.jsonl");
    let engine = engine();
    let mut rules = Vec::new();
    for k in 0..2u64 {
        let src = t.path().join(format!("src{k}"));
        let dest = t.path().join(format!("dest{k}"));
        std::fs::create_dir_all(&src).unwrap();
        for i in 0..400 {
            std::fs::write(
                src.join(format!("file_with_a_longish_name_{k}_{i:04}.txt")),
                b"x",
            )
            .unwrap();
        }
        rules.push(move_rule(k + 1, &src.to_string_lossy(), &dest.to_string_lossy(), ConflictPolicy::Skip));
    }
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now() + Duration::from_secs(1);
    let plans: Vec<_> = rules
        .iter()
        .map(|r| {
            plan(
                r,
                &list_rule_files(&backend, r, now, &cx).unwrap(),
                &FsDestView { paths: HashSet::new() },
                now,
            )
            .unwrap()
        })
        .collect();
    let ids: Vec<_> = rules
        .iter()
        .zip(&plans)
        .enumerate()
        .map(|(k, (r, p))| execute(&engine, r, p, &journal, 100 + k as u64).unwrap())
        .collect();
    for id in &ids {
        assert_eq!(wait(&engine, *id), STATE_DONE);
    }
    let text = std::fs::read_to_string(&journal).unwrap();
    let bad = text
        .lines()
        .filter(|l| serde_json::from_str::<serde_json::Value>(l).is_err())
        .count();
    assert_eq!(bad, 0, "journal lines interleaved");
    let rep = undo(&journal, &backend, &cx, 100).unwrap();
    assert_eq!(rep.restored, 400, "{rep:?}");
    let rep = undo(&journal, &backend, &cx, 101).unwrap();
    assert_eq!(rep.restored, 400, "{rep:?}");
}

/// M6: watch_rule sorts a second arrival with the same name.
#[test]
fn watch_rule_sorts_the_same_name_twice() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Download");
    let dest = t.path().join("Sorted");
    std::fs::create_dir_all(&src).unwrap();
    let mut r = move_rule(1, &src.to_string_lossy(), &dest.to_string_lossy(), ConflictPolicy::RenameSuffix);
    r.triggers.on_arrival = Some(ArrivalCfg {
        quiet_ms: 150,
        settle_checks: 2,
    });
    let engine = engine();
    let journal = t.path().join("j.jsonl");
    let guard = watch_rule(engine, r, journal).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let wait_for = |p: &Path| {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(12) {
            if p.exists() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    };
    std::fs::write(src.join("report.pdf"), b"first").unwrap();
    assert!(wait_for(&dest.join("report.pdf")), "first arrival not sorted");
    std::thread::sleep(Duration::from_millis(250));
    std::fs::write(src.join("report.pdf"), b"second").unwrap();
    assert!(
        wait_for(&dest.join("report (1).pdf")),
        "second arrival was not sorted"
    );
    drop(guard);
}

/// W5 nit: a name such as `my..dir` is not a traversal.
#[test]
fn dotdot_substring_is_not_a_traversal() {
    let r = move_rule(
        1,
        "/sdcard/my..dir",
        "/sdcard/Sorted",
        ConflictPolicy::Skip,
    );
    assert!(validate(&r).is_empty(), "{:?}", validate(&r));
}
