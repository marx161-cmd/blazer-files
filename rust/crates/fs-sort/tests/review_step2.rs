//! Regression tests ported from the step-2 review proofs (S1-S9) plus the
//! writer/undo findings D1, D2, D6, W1-W7, W11 and the production `watch_rule`.

use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use fs_backend::{CancelToken, OpCtx};
use fs_jobs::JobEngine;
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::{STATE_CANCELLED, STATE_DONE, STATE_FAILED};

fn rule(src: &str, dest: &str, recursive: bool, policy: ConflictPolicy) -> SortRule {
    SortRule {
        id: 1,
        name: "r".into(),
        enabled: true,
        sources: vec![SourceSpec {
            path: src.into(),
            recursive,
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

fn run(
    r: &SortRule,
    journal: &Path,
    run_id: u64,
) -> (Plan, JobEngine, u64) {
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now() + Duration::from_secs(1);
    let listing = list_rule_files(&backend, r, now, &cx).unwrap();
    let p = plan(r, &listing, &FsDestView { paths: HashSet::new() }, now).unwrap();
    let engine = JobEngine::new(Arc::new(local_registry()), 1);
    let id = execute(&engine, r, &p, journal, run_id).unwrap();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(30) {
        if matches!(
            engine.state(id),
            Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED)
        ) {
            break;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    (p, engine, id)
}

fn wait_state(engine: &JobEngine, id: u64) -> u8 {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(30) {
        if let Some(st) = engine.state(id) {
            if matches!(st, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
                return st;
            }
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("job hung");
}

/// D1/S1: a second same-named file is renamed, not overwritten; both survive.
#[test]
fn in_plan_collision_never_overwrites() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(src.join("a")).unwrap();
    std::fs::create_dir_all(src.join("b")).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("a/IMG_0001.jpg"), b"TRIP A").unwrap();
    std::fs::write(src.join("b/IMG_0001.jpg"), b"TRIP B").unwrap();
    let r = rule(
        &src.to_string_lossy(),
        &dest.to_string_lossy(),
        true,
        ConflictPolicy::Overwrite,
    );
    let journal = t.path().join("j.jsonl");
    let (p, engine, id) = run(&r, &journal, 1);
    assert_eq!(wait_state(&engine, id), STATE_DONE);
    let mut found: Vec<Vec<u8>> = std::fs::read_dir(&dest)
        .unwrap()
        .map(|e| std::fs::read(e.unwrap().path()).unwrap())
        .collect();
    found.sort();
    assert_eq!(found, vec![b"TRIP A".to_vec(), b"TRIP B".to_vec()], "{:?}", p.items);
    assert!(!src.join("a/IMG_0001.jpg").exists());
    assert!(!src.join("b/IMG_0001.jpg").exists());
}

/// D1 also covers `IMG.JPG` vs `img.jpg` on casefolded storage.
#[test]
fn case_only_collision_is_reserved_case_insensitively() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(src.join("a")).unwrap();
    std::fs::create_dir_all(src.join("b")).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("a/IMG.JPG"), b"UPPER").unwrap();
    std::fs::write(src.join("b/img.jpg"), b"lower").unwrap();
    let r = rule(
        &src.to_string_lossy(),
        &dest.to_string_lossy(),
        true,
        ConflictPolicy::Overwrite,
    );
    let journal = t.path().join("j.jsonl");
    let (_, engine, id) = run(&r, &journal, 1);
    assert_eq!(wait_state(&engine, id), STATE_DONE);
    assert_eq!(std::fs::read_dir(&dest).unwrap().count(), 2);
}

/// D2/S3: undo of a copy deletes only the copy it wrote, and only once.
#[test]
fn undo_copy_checks_metadata_and_is_idempotent() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("report.txt"), b"v1").unwrap();
    let mut r = rule(
        &src.to_string_lossy(),
        &dest.to_string_lossy(),
        false,
        ConflictPolicy::Skip,
    );
    r.action = Action::Copy {
        dest: DestSpec {
            root: dest.to_string_lossy().into_owned(),
            template: String::new(),
            mirror_source_subdirs: false,
        },
    };
    let journal = t.path().join("j.jsonl");
    let (_, engine, id) = run(&r, &journal, 1);
    assert_eq!(wait_state(&engine, id), STATE_DONE);
    // The user edits the copy.
    std::fs::remove_file(dest.join("report.txt")).unwrap();
    std::fs::write(dest.join("report.txt"), b"edited by hand").unwrap();
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let rep = undo(&journal, &backend, &cx, 1).unwrap();
    assert_eq!(rep.modified, 1, "{rep:?}");
    assert_eq!(rep.deleted_copies, 0);
    assert_eq!(
        std::fs::read(dest.join("report.txt")).unwrap(),
        b"edited by hand"
    );
    // A second undo must not touch a brand-new unrelated file either.
    std::fs::remove_file(dest.join("report.txt")).unwrap();
    std::fs::write(dest.join("report.txt"), b"new unrelated").unwrap();
    let rep = undo(&journal, &backend, &cx, 1).unwrap();
    assert_eq!(rep.deleted_copies, 0);
    assert!(dest.join("report.txt").exists());

    // A normal, unmodified copy is deleted exactly once.
    std::fs::write(src.join("plain.txt"), b"plain").unwrap();
    let (_, engine, id) = run(&r, &journal, 2);
    assert_eq!(wait_state(&engine, id), STATE_DONE);
    let rep = undo(&journal, &backend, &cx, 2).unwrap();
    assert_eq!(rep.deleted_copies, 1, "{rep:?}");
    std::fs::write(dest.join("plain.txt"), b"recreated").unwrap();
    let rep = undo(&journal, &backend, &cx, 2).unwrap();
    assert_eq!(rep.deleted_copies, 0, "second undo must be a no-op");
    assert_eq!(std::fs::read(dest.join("plain.txt")).unwrap(), b"recreated");
}

/// D6/S4/S4b: symlinked directories are not followed; loops cannot multiply.
#[test]
fn recursion_does_not_follow_symlinked_dirs() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Download");
    let dcim = t.path().join("DCIM");
    let dest = t.path().join("Sorted");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dcim).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dcim.join("camera.jpg"), b"camera roll").unwrap();
    std::os::unix::fs::symlink(&dcim, src.join("shortcut")).unwrap();
    std::os::unix::fs::symlink(".", src.join("loop")).unwrap();
    std::fs::write(src.join("real.txt"), b"real").unwrap();
    let mut r = rule(
        &src.to_string_lossy(),
        &dest.to_string_lossy(),
        true,
        ConflictPolicy::Skip,
    );
    r.sources[0].max_depth = 8;
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let listing = list_rule_files(&backend, &r, SystemTime::now(), &cx).unwrap();
    let names: Vec<_> = listing.iter().map(|f| f.rel_path.clone()).collect();
    assert_eq!(names, vec!["real.txt".to_string()], "{names:?}");
    assert!(dcim.join("camera.jpg").exists());
}

/// W1/S2: a Delete rule really deletes; undo refuses DELETE.
#[test]
fn delete_rule_deletes_and_undo_refuses() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("old.tmp1"), b"x").unwrap();
    let mut r = rule(
        &src.to_string_lossy(),
        "/unused",
        false,
        ConflictPolicy::Skip,
    );
    r.action = Action::Delete;
    let journal = t.path().join("j.jsonl");
    let (p, engine, id) = run(&r, &journal, 1);
    assert_eq!(p.items.len(), 1);
    assert_eq!(wait_state(&engine, id), STATE_DONE);
    assert!(!src.join("old.tmp1").exists(), "delete did nothing");
    let text = std::fs::read_to_string(&journal).unwrap();
    assert!(text.contains("\"delete\""), "{text}");
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), 1).unwrap();
    assert_eq!(rep.failed, 1);
    assert!(!src.join("old.tmp1").exists());
}

/// W3/S7: undo only touches the requested run.
#[test]
fn undo_is_scoped_to_one_run() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    let journal = t.path().join("sorter.jsonl");
    let r = rule(
        &src.to_string_lossy(),
        &dest.to_string_lossy(),
        false,
        ConflictPolicy::Skip,
    );
    std::fs::write(src.join("monday.txt"), b"1").unwrap();
    let (_, engine, id) = run(&r, &journal, 10);
    assert_eq!(wait_state(&engine, id), STATE_DONE);
    std::fs::write(src.join("tuesday.txt"), b"2").unwrap();
    let (_, engine, id) = run(&r, &journal, 11);
    assert_eq!(wait_state(&engine, id), STATE_DONE);
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let rep = undo(&journal, &backend, &cx, 10).unwrap();
    assert_eq!(rep.restored, 1, "{rep:?}");
    assert!(src.join("monday.txt").exists());
    assert!(dest.join("tuesday.txt").exists());
    assert!(!src.join("tuesday.txt").exists());
}

/// W4/S8: undo never removes a directory the run did not create.
#[test]
fn undo_keeps_a_preexisting_empty_dir() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(dest.join("txt")).unwrap(); // user's own, empty
    std::fs::write(src.join("a.txt"), b"1").unwrap();
    let mut r = rule(
        &src.to_string_lossy(),
        &dest.to_string_lossy(),
        false,
        ConflictPolicy::Skip,
    );
    r.action = Action::Move {
        dest: DestSpec {
            root: dest.to_string_lossy().into_owned(),
            template: "{ext}".into(),
            mirror_source_subdirs: false,
        },
    };
    let journal = t.path().join("j.jsonl");
    let (_, engine, id) = run(&r, &journal, 1);
    assert_eq!(wait_state(&engine, id), STATE_DONE);
    assert!(dest.join("txt/a.txt").exists());
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let rep = undo(&journal, &backend, &cx, 1).unwrap();
    assert_eq!(rep.restored, 1, "{rep:?}");
    assert!(dest.join("txt").exists(), "pre-existing folder was removed");
}

/// W5/S5: normalisation catches trailing slashes, `.` and the /sdcard alias;
/// plan() and execute() refuse an invalid rule.
#[test]
fn validation_rejects_aliased_or_trailing_slash_destination() {
    let cases = [
        ("/sdcard/Download/", "/sdcard/Download/Sorted"),
        ("/sdcard/Download", "/sdcard/./Download/Sorted"),
        (
            "/sdcard/Download",
            "/storage/emulated/0/Download/Sorted",
        ),
    ];
    for (src, dest) in cases {
        let r = rule(src, dest, true, ConflictPolicy::Skip);
        assert!(!validate(&r).is_empty(), "{src} -> {dest} passed validate");
        let backend = LocalBackend::new();
        let token = CancelToken::new();
        let cx = OpCtx::new(&token);
        let listing = list_rule_files(&backend, &r, SystemTime::now(), &cx);
        // list may fail on a non-existent path; plan must still refuse.
        let listing = listing.unwrap_or_default();
        assert!(
            plan(&r, &listing, &FsDestView { paths: HashSet::new() }, SystemTime::now()).is_err(),
            "{src} -> {dest} planned"
        );
    }
    // Android/data as a source or destination is refused.
    for (src, dest) in [
        ("/sdcard/Android/data/com.x/files", "/sdcard/Sorted"),
        ("/sdcard/D", "/sdcard/Android/obb/Sorted"),
    ] {
        let r = rule(src, dest, true, ConflictPolicy::Skip);
        assert!(!validate(&r).is_empty(), "{src} -> {dest} passed");
    }
}

/// W6/S9: any dot component below the source is hidden, and include_hidden
/// actually controls it.
#[test]
fn hidden_dirs_and_include_hidden() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    std::fs::create_dir_all(src.join(".thumbnails")).unwrap();
    std::fs::write(src.join(".thumbnails/thumb.jpg"), b"x").unwrap();
    std::fs::write(src.join(".dotfile.jpg"), b"x").unwrap();
    std::fs::write(src.join("real.jpg"), b"x").unwrap();
    let dest = t.path().join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    let now = SystemTime::now() + Duration::from_secs(1);
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);

    let r = rule(
        &src.to_string_lossy(),
        &dest.to_string_lossy(),
        true,
        ConflictPolicy::Skip,
    );
    let listing = list_rule_files(&backend, &r, now, &cx).unwrap();
    let p = plan(&r, &listing, &FsDestView { paths: HashSet::new() }, now).unwrap();
    let got: Vec<_> = p.items.iter().map(|i| i.src.clone()).collect();
    assert_eq!(got.len(), 1, "{got:?}");
    assert!(got[0].ends_with("real.jpg"));

    let mut r2 = r.clone();
    r2.matcher.include_hidden = true;
    let p2 = plan(&r2, &listing, &FsDestView { paths: HashSet::new() }, now).unwrap();
    let got2: Vec<_> = p2.items.iter().map(|i| i.src.clone()).collect();
    assert_eq!(got2.len(), 3, "include_hidden had no effect: {got2:?}");
}

/// W11: `{source}` names the source root the file came from.
#[test]
fn template_source_uses_the_actual_source() {
    let t = tempfile::tempdir().unwrap();
    let a = t.path().join("Camera");
    let b = t.path().join("Downloads");
    let dest = t.path().join("Sorted");
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(a.join("one.jpg"), b"1").unwrap();
    std::fs::write(b.join("two.jpg"), b"2").unwrap();
    let mut r = rule(
        &a.to_string_lossy(),
        &dest.to_string_lossy(),
        false,
        ConflictPolicy::Skip,
    );
    r.sources.push(SourceSpec {
        path: b.to_string_lossy().into_owned(),
        recursive: false,
        max_depth: 32,
    });
    r.action = Action::Move {
        dest: DestSpec {
            root: dest.to_string_lossy().into_owned(),
            template: "{source}".into(),
            mirror_source_subdirs: false,
        },
    };
    let now = SystemTime::now() + Duration::from_secs(1);
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let listing = list_rule_files(&backend, &r, now, &cx).unwrap();
    let p = plan(&r, &listing, &FsDestView { paths: HashSet::new() }, now).unwrap();
    let dsts: Vec<_> = p
        .items
        .iter()
        .map(|i| i.dst.rsplit('/').nth(1).unwrap().to_string())
        .collect();
    assert!(dsts.contains(&"Camera".to_string()), "{dsts:?}");
    assert!(dsts.contains(&"Downloads".to_string()), "{dsts:?}");
}

/// B7: a relative destination is an error, not a silent path under `/`.
#[test]
fn relative_destination_is_rejected() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("a.txt"), b"x").unwrap();
    let mut r = rule(&src.to_string_lossy(), "/abs/dest", false, ConflictPolicy::Skip);
    // Bypass validate by editing the plan item itself (the imported-rule case).
    r.action = Action::Move {
        dest: DestSpec {
            root: "relative/Sorted".into(),
            template: String::new(),
            mirror_source_subdirs: false,
        },
    };
    let now = SystemTime::now() + Duration::from_secs(1);
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let listing = list_rule_files(&backend, &r, now, &cx).unwrap();
    let p = plan(&r, &listing, &FsDestView { paths: HashSet::new() }, now).unwrap();
    let engine = JobEngine::new(Arc::new(local_registry()), 1);
    let err = execute(&engine, &r, &p, &t.path().join("j.jsonl"), 1).unwrap_err();
    assert!(
        matches!(err.kind, fs_types::FsErrorKind::InvalidName),
        "{err}"
    );
}

/// The production watcher sorts a file that arrives in a source.
#[test]
fn watch_rule_sorts_an_arriving_file() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("in");
    let dest = t.path().join("out");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    let mut r = rule(
        &src.to_string_lossy(),
        &dest.to_string_lossy(),
        false,
        ConflictPolicy::Skip,
    );
    r.triggers.on_arrival = Some(ArrivalCfg {
        quiet_ms: 150,
        settle_checks: 2,
    });
    let engine = JobEngine::new(Arc::new(local_registry()), 1);
    let journal = t.path().join("watch.jsonl");
    let _watcher = watch_rule(engine, r, journal.clone()).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    std::fs::write(src.join("arrived.txt"), b"hello").unwrap();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(15) && !dest.join("arrived.txt").exists() {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(dest.join("arrived.txt").exists(), "watcher did not sort the file");
    assert_eq!(std::fs::read(dest.join("arrived.txt")).unwrap(), b"hello");
    assert!(!src.join("arrived.txt").exists());
}
