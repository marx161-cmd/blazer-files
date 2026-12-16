//! Review-10 regressions for fs-sort: a torn journal line must not block undo,
//! and a sort-on-arrival Copy rule must not copy again on a chmod (NEW-7).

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

fn run(engine: &JobEngine, r: &SortRule, journal: &Path, run_id: u64) -> u8 {
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now() + Duration::from_secs(1);
    let listing = list_rule_files(&backend, r, now, &cx).unwrap();
    let p = plan(r, &listing, &FsDestView { paths: HashSet::new() }, now).unwrap();
    let id = execute(engine, r, &p, journal, run_id).unwrap();
    wait(engine, id)
}

/// NEW-2: an unparsable line is skipped and reported; complete runs before and
/// after it are still undone.
#[test]
fn torn_journal_line_does_not_block_other_runs() {
    let t = tempfile::tempdir().unwrap();
    let journal = t.path().join("journal.jsonl");
    let engine = engine();
    let mk = |k: u32| {
        let src = t.path().join(format!("Download{k}"));
        let dest = t.path().join(format!("Sorted{k}"));
        std::fs::create_dir_all(&src).unwrap();
        for i in 0..3 {
            std::fs::write(src.join(format!("doc{k}_{i}.pdf")), b"pdf").unwrap();
        }
        (src, dest)
    };
    let (s1, d1) = mk(1);
    let r1 = move_rule(1, &s1.to_string_lossy(), &d1.to_string_lossy(), ConflictPolicy::RenameSuffix);
    assert_eq!(run(&engine, &r1, &journal, 1), STATE_DONE);

    // A short write left half a line; the next run appends after it.
    let mut text = std::fs::read_to_string(&journal).unwrap();
    text.push_str("{\"Start\":{\"run_id\":999,\"rule_id\":9,\"rule_name\":\"tor");
    text.push('\n');
    std::fs::write(&journal, text).unwrap();

    let (s3, d3) = mk(3);
    let r3 = move_rule(3, &s3.to_string_lossy(), &d3.to_string_lossy(), ConflictPolicy::RenameSuffix);
    assert_eq!(run(&engine, &r3, &journal, 3), STATE_DONE);

    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let u1 = undo(&journal, &backend, &cx, 1).unwrap();
    let u3 = undo(&journal, &backend, &cx, 3).unwrap();
    eprintln!("undo 1: {u1:?}; undo 3: {u3:?}");
    assert_eq!(u1.restored, 3, "{u1:?}");
    assert_eq!(u3.restored, 3, "{u3:?}");
    assert!(u1.unparsable >= 1 && u3.unparsable >= 1, "the torn line was not reported");
    assert!(s1.join("doc1_0.pdf").exists());
    assert!(s3.join("doc3_0.pdf").exists());
}

/// NEW-2 follow-up: a run whose Intent line is torn but whose Done lines are
/// complete is undone from the Done records.
#[test]
fn torn_intent_is_recovered_from_done_lines() {
    let t = tempfile::tempdir().unwrap();
    let journal = t.path().join("j.jsonl");
    let src = t.path().join("Download");
    let dest = t.path().join("Sorted");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), b"a").unwrap();
    std::fs::write(src.join("b.txt"), b"b").unwrap();
    let r = move_rule(1, &src.to_string_lossy(), &dest.to_string_lossy(), ConflictPolicy::Skip);
    let engine = engine();
    assert_eq!(run(&engine, &r, &journal, 1), STATE_DONE);
    // Drop every Intent line, leaving a complete Done for each item.
    let text = std::fs::read_to_string(&journal).unwrap();
    let kept: String = text
        .lines()
        .filter(|l| !l.starts_with("{\"Intent\""))
        .map(|l| format!("{l}\n"))
        .collect();
    std::fs::write(&journal, kept).unwrap();
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), 1).unwrap();
    eprintln!("intent-less undo: {rep:?}");
    assert_eq!(rep.restored, 2, "{rep:?}");
    assert!(src.join("a.txt").exists() && src.join("b.txt").exists());
}

/// NEW-7: a chmod changes the watcher fingerprint but not the content; a Copy
/// rule must not copy again.
#[test]
fn watch_copy_rule_ignores_a_chmod() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Download");
    let dest = t.path().join("Backup");
    std::fs::create_dir_all(&src).unwrap();
    let mut r = move_rule(1, &src.to_string_lossy(), &dest.to_string_lossy(), ConflictPolicy::RenameSuffix);
    r.action = Action::Copy {
        dest: DestSpec {
            root: dest.to_string_lossy().into_owned(),
            template: String::new(),
            mirror_source_subdirs: false,
        },
    };
    r.triggers.on_arrival = Some(ArrivalCfg {
        quiet_ms: 150,
        settle_checks: 2,
    });
    let guard = watch_rule(engine(), r, t.path().join("j.jsonl")).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let wait_for = |p: &Path, secs: u64| {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(secs) {
            if p.exists() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    };
    std::fs::write(src.join("report.pdf"), b"report").unwrap();
    assert!(wait_for(&dest.join("report.pdf"), 10), "first copy");
    std::thread::sleep(Duration::from_millis(400));
    std::fs::set_permissions(src.join("report.pdf"), std::fs::Permissions::from_mode(0o600)).unwrap();
    let again = wait_for(&dest.join("report (1).pdf"), 3);
    drop(guard);
    let names: Vec<String> = std::fs::read_dir(&dest)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    eprintln!("after chmod: Backup = {names:?}");
    assert!(!again && names == vec!["report.pdf".to_string()], "copied again after a chmod");
}

/// NEW-7: a real content change is still copied.
#[test]
fn watch_copy_rule_copies_after_a_content_change() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Download");
    let dest = t.path().join("Backup");
    std::fs::create_dir_all(&src).unwrap();
    let mut r = move_rule(1, &src.to_string_lossy(), &dest.to_string_lossy(), ConflictPolicy::RenameSuffix);
    r.action = Action::Copy {
        dest: DestSpec {
            root: dest.to_string_lossy().into_owned(),
            template: String::new(),
            mirror_source_subdirs: false,
        },
    };
    r.triggers.on_arrival = Some(ArrivalCfg {
        quiet_ms: 150,
        settle_checks: 2,
    });
    let guard = watch_rule(engine(), r, t.path().join("j.jsonl")).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    let wait_for = |p: &Path, secs: u64| {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(secs) {
            if p.exists() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    };
    std::fs::write(src.join("report.pdf"), b"first").unwrap();
    assert!(wait_for(&dest.join("report.pdf"), 10), "first copy");
    std::thread::sleep(Duration::from_millis(400));
    std::fs::write(src.join("report.pdf"), b"second content").unwrap();
    assert!(wait_for(&dest.join("report (1).pdf"), 10), "second content not copied");
    drop(guard);
}

/// Review 5 item 5: once the app's engine is shut down (its context freed),
/// an arrival starts no run: no journal run that could only fail as
/// "Disconnected", and the watcher ends quietly.
#[test]
fn arrivals_after_the_engine_shut_down_start_no_run() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Download");
    let dest = t.path().join("Sorted");
    std::fs::create_dir_all(&src).unwrap();
    let mut r = move_rule(1, &src.to_string_lossy(), &dest.to_string_lossy(), ConflictPolicy::RenameSuffix);
    r.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 100, settle_checks: 2 });
    let journal = t.path().join("j.jsonl");
    let e = engine();
    let guard = watch_rule(e.clone(), r, journal.clone()).unwrap();
    std::thread::sleep(Duration::from_millis(250));
    e.shutdown();
    std::fs::write(src.join("late.pdf"), b"late").unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    drop(guard);
    let text = std::fs::read_to_string(&journal).unwrap_or_default();
    assert!(!text.contains("\"Start\""), "no run after shutdown: {text}");
    assert!(src.join("late.pdf").exists());
    // a direct run is refused the same way, before any journal line
    let r2 = move_rule(2, &src.to_string_lossy(), &dest.to_string_lossy(), ConflictPolicy::RenameSuffix);
    let backend = fs_local::LocalBackend::new();
    let token = fs_backend::CancelToken::new();
    let listing = list_rule_files(&backend, &r2, SystemTime::now(), &fs_backend::OpCtx::new(&token)).unwrap();
    let p = plan(&r2, &listing, &DiskDestView, SystemTime::now()).unwrap();
    let err = execute(&e, &r2, &p, &journal, 5).unwrap_err();
    assert!(matches!(err.kind, fs_types::FsErrorKind::Disconnected), "{err}");
    assert!(!std::fs::read_to_string(&journal).unwrap_or_default().contains("\"Start\""));
}
