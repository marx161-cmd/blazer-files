//! Rule model, matching, templates, plan, execute/journal/undo and arrival tests.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use fs_backend::{CancelToken, OpCtx};
use fs_jobs::JobEngine;
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::*;


fn ext(name: &str) -> Option<String> {
    extension_of(name)
}

#[test]
fn extension_rules() {
    assert_eq!(ext("a.JPG").as_deref(), Some("jpg"));
    assert_eq!(ext(".gitignore"), None);
    assert_eq!(ext(".config.json").as_deref(), Some("json"));
    assert_eq!(ext("file."), None);
    assert_eq!(ext("archive.tar.gz").as_deref(), Some("gz"));
    assert_eq!(ext("noext"), None);
    assert_eq!(ext("a..b").as_deref(), Some("b"));
    assert_eq!(ext("Ünïcode.MP4").as_deref(), Some("mp4"));
}

#[test]
fn globs_and_regex() {
    assert!(glob_match("photo.jpg", "*.jpg"));
    assert!(glob_match("a+b(1).jpg", "a+b(1).jpg"));
    assert!(!glob_match("a+b(1).jpg", "a+b(1).png"));
    assert!(glob_match("abc", "a?c"));
    assert!(!glob_match("abcd", "a?c"));
    let m = Matcher {
        name: Some(NamePattern::Globs(vec!["*.jpg".into(), " *.png".trim().into()])),
        extensions: ExtSet::Any,
        ..Default::default()
    };
    let cm = compile(&m).unwrap();
    let now = SystemTime::now();
    let f = FileFacts {
        name: "a.png".into(),
        rel_path: "a.png".into(),
        size: 1,
        mtime: now,
        hidden_path: false,
    };
    assert_eq!(matches(&cm, &f, now), MatchVerdict::Match);
    let m = Matcher {
        name: Some(NamePattern::Regex("^IMG_[0-9]+".into())),
        ..Default::default()
    };
    let cm = compile(&m).unwrap();
    let f = FileFacts { name: "IMG_42_extra.jpg".into(), ..f };
    assert_eq!(matches(&cm, &f, now), MatchVerdict::Match);
    let bad = Matcher {
        name: Some(NamePattern::Regex("(".into())),
        ..Default::default()
    };
    assert!(compile(&bad).is_err());
}

#[test]
fn exclude_size_age_hidden_and_incomplete() {
    let now = SystemTime::now();
    let m = Matcher {
        extensions: ExtSet::Set(["jpg".into()].into_iter().collect()),
        exclude: vec![NamePattern::Globs(vec!["*tmp*".into()])],
        min_size: Some(10),
        max_size: Some(100),
        min_age_days: Some(1),
        ..Default::default()
    };
    let cm = compile(&m).unwrap();
    let mk = |name: &str, size: u64, age_days: u64| FileFacts {
        name: name.into(),
        rel_path: name.into(),
        size,
        mtime: now - Duration::from_secs(age_days * 86400),
        hidden_path: false,
    };
    assert_eq!(matches(&cm, &mk("a.jpg", 10, 1), now), MatchVerdict::Match);
    assert_eq!(matches(&cm, &mk("a.jpg", 100, 30), now), MatchVerdict::Match);
    assert_eq!(
        matches(&cm, &mk("a.jpg", 9, 2), now),
        MatchVerdict::Reject(RejectReason::Size)
    );
    assert_eq!(
        matches(&cm, &mk("a.jpg", 50, 0), now),
        MatchVerdict::Reject(RejectReason::Age)
    );
    assert_eq!(
        matches(&cm, &mk("a.tmp.jpg", 50, 2), now),
        MatchVerdict::Reject(RejectReason::Excluded)
    );
    assert_eq!(
        matches(&cm, &mk("a.png", 50, 2), now),
        MatchVerdict::Reject(RejectReason::Extension)
    );
    assert!(is_incomplete_name("x.crdownload"));
    assert!(is_incomplete_name(".pending-123-x"));
    assert!(is_incomplete_name(".trashed-9-x"));
    assert!(!is_incomplete_name("x.jpg"));
    assert!(is_incomplete_name(".nomedia"));
}

#[test]
fn templates_render_dates_kind_ext_and_mirror() {
    let dest = DestSpec {
        root: "/dest".into(),
        template: "{year}/{month:02}/{day:02}/{kind}".into(),
        mirror_source_subdirs: false,
    };
    let tz = chrono::FixedOffset::east_opt(0).unwrap();
    let when = SystemTime::UNIX_EPOCH + Duration::from_secs(1_600_000_000);
    let f = FileFacts {
        name: "a.JPG".into(),
        rel_path: "sub/a.JPG".into(),
        size: 1,
        mtime: when,
        hidden_path: false,
    };
    let segs = render_dest(&dest, &f, "/src/photos", &tz).unwrap();
    assert_eq!(segs, vec!["2020", "09", "13", "image"]);
    let dest = DestSpec {
        root: "/dest".into(),
        template: "{ext}".into(),
        mirror_source_subdirs: true,
    };
    let segs = render_dest(&dest, &f, "/src/photos", &tz).unwrap();
    assert_eq!(segs, vec!["sub", "jpg"]);
    let dest = DestSpec {
        root: "/dest".into(),
        template: "../evil".into(),
        mirror_source_subdirs: false,
    };
    assert!(render_dest(&dest, &f, "/src", &tz).is_err());
    let dest = DestSpec {
        root: "/dest".into(),
        template: "/abs".into(),
        mirror_source_subdirs: false,
    };
    assert!(render_dest(&dest, &f, "/src", &tz).is_err());
}

#[test]
fn conflicts_and_in_plan_reservation() {
    let exists: HashSet<PathBuf> = ["/d/a.jpg".into()].into_iter().collect();
    let reserved: HashSet<PathBuf> = HashSet::new();
    let wanted = Path::new("/d/a.jpg");
    assert_eq!(
        resolve_conflict(ConflictPolicy::Skip, wanted, |p| exists.contains(p), &reserved),
        ConflictOutcome::Skip(wanted.to_path_buf())
    );
    assert_eq!(
        resolve_conflict(ConflictPolicy::Overwrite, wanted, |p| exists.contains(p), &reserved),
        ConflictOutcome::Overwrite(wanted.to_path_buf())
    );
    assert_eq!(
        resolve_conflict(ConflictPolicy::RenameSuffix, wanted, |p| exists.contains(p), &reserved),
        ConflictOutcome::Proceed("/d/a (1).jpg".into())
    );
    let mut r2 = HashSet::new();
    r2.insert(PathBuf::from("/d/a (1).jpg"));
    assert_eq!(
        resolve_conflict(ConflictPolicy::RenameSuffix, wanted, |p| exists.contains(p), &r2),
        ConflictOutcome::Proceed("/d/a (2).jpg".into())
    );
    // a.tar.gz -> a.tar(1).gz, dotfile and no extension.
    assert_eq!(
        resolve_conflict(
            ConflictPolicy::RenameSuffix,
            Path::new("/d/a.tar.gz"),
            |p| p == Path::new("/d/a.tar.gz"),
            &HashSet::new()
        ),
        ConflictOutcome::Proceed("/d/a.tar (1).gz".into())
    );
    assert_eq!(
        resolve_conflict(
            ConflictPolicy::RenameSuffix,
            Path::new("/d/.bashrc"),
            |p| p == Path::new("/d/.bashrc"),
            &HashSet::new()
        ),
        ConflictOutcome::Proceed("/d/.bashrc (1)".into())
    );
    assert_eq!(
        resolve_conflict(
            ConflictPolicy::RenameSuffix,
            Path::new("/d/README"),
            |p| p == Path::new("/d/README"),
            &HashSet::new()
        ),
        ConflictOutcome::Proceed("/d/README (1)".into())
    );
}

fn rule(dest: &str) -> SortRule {
    SortRule {
        id: 1,
        name: "r".into(),
        enabled: true,
        sources: vec![SourceSpec {
            path: "/src".into(),
            recursive: true,
            max_depth: 32,
        }],
        action: Action::Move {
            dest: DestSpec {
                root: dest.into(),
                template: String::new(),
                mirror_source_subdirs: false,
            },
        },
        matcher: Matcher { extensions: ExtSet::Any, ..Default::default() },
        conflict: ConflictPolicy::RenameSuffix,
        triggers: Triggers::default(),
        schema_version: 1,
    }
}

#[test]
fn validation_catches_the_safety_guards() {
    let mut r = rule("/src/out");
    r.sources[0].recursive = true;
    assert!(validate(&r).iter().any(|e| e.0.contains("inside the recursive source")));
    let mut r = rule("/src");
    r.sources[0].path = "/src".into();
    assert!(validate(&r).iter().any(|e| e.0.contains("equals destination")));
    let mut r = rule("/src/sub/dest");
    r.action = Action::Move {
        dest: DestSpec { root: "/src/sub/dest".into(), template: String::new(), mirror_source_subdirs: false },
    };
    r.sources[0].path = "/src/sub".into();
    assert!(validate(&r).iter().any(|e| e.0.contains("inside the recursive source")));
    let mut r = rule("/dest");
    r.sources = vec![SourceSpec { path: "/a".into(), recursive: true, max_depth: 32 }, SourceSpec { path: "/a/b".into(), recursive: false, max_depth: 32 }];
    assert!(validate(&r).iter().any(|e| e.0.contains("redundant")));
    let mut r = rule("/dest");
    r.sources[0].path = "/a/../b".into();
    assert!(validate(&r).iter().any(|e| e.0.contains("..")));
}

#[test]
fn plan_is_deterministic_and_reserves_names() {
    let now = SystemTime::now();
    let listing = vec![
        ListedFile {
            path: "/src/b.jpg".into(),
            rel_path: "b.jpg".into(),
            size: 1,
            mtime: now,
            mtime_ns: Some(0),
            hidden: false,
            key: None,
        },
        ListedFile {
            path: "/src/a.jpg".into(),
            rel_path: "a.jpg".into(),
            size: 1,
            mtime: now,
            mtime_ns: Some(0),
            hidden: false,
            key: None,
        },
    ];
    let r = rule("/dest");
    let view = FsDestView { paths: HashSet::new() };
    let p = plan(&r, &listing, &view, now).unwrap();
    assert_eq!(p.items.len(), 2);
    assert_eq!(p.items[0].src, "/src/a.jpg");
    // Two sources with the same name reach the same destination: the plan
    // itself flags the collision by renaming the second.
    let listing = vec![
        ListedFile {
            path: "/src/one/x.jpg".into(),
            rel_path: "one/x.jpg".into(),
            size: 1,
            mtime: now,
            mtime_ns: Some(0),
            hidden: false,
            key: None,
        },
        ListedFile {
            path: "/src/two/x.jpg".into(),
            rel_path: "two/x.jpg".into(),
            size: 1,
            mtime: now,
            mtime_ns: Some(0),
            hidden: false,
            key: None,
        },
    ];
    let p = plan(&r, &listing, &view, now).unwrap();
    let dsts: Vec<&str> = p.items.iter().map(|i| i.dst.as_str()).collect();
    assert_eq!(dsts, vec!["/dest/x.jpg", "/dest/x (1).jpg"]);
}

fn tmp() -> tempfile::TempDir {
    tempfile::Builder::new().prefix("blazer-sort-").tempdir().unwrap()
}

fn wait_state(engine: &JobEngine, id: u64) -> u8 {
    let start = std::time::Instant::now();
    while start.elapsed() < Duration::from_secs(20) {
        if let Some(s) = engine.state(id) {
            if matches!(s, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
                return s;
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("job did not finish");
}

#[test]
fn execute_writes_a_journal_per_item_and_undo_restores() {
    let t = tmp();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("a.txt"), b"alpha").unwrap();
    std::fs::write(src.join("sub/b.txt"), b"beta").unwrap();

    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut r = rule(&dest.to_string_lossy());
    r.sources[0].path = src.to_string_lossy().into_owned();
    r.action = Action::Move {
        dest: DestSpec {
            root: dest.to_string_lossy().into_owned(),
            template: "{ext}".into(),
            mirror_source_subdirs: true,
        },
    };
    let now = SystemTime::now();
    let listing = list_rule_files(&backend, &r, now, &cx).unwrap();
    assert_eq!(listing.len(), 2);
    let view = FsDestView { paths: HashSet::new() };
    let p = plan(&r, &listing, &view, now).unwrap();
    assert_eq!(p.items.len(), 2);

    let registry = Arc::new(local_registry());
    let engine = JobEngine::new(registry, 2);
    let journal = t.path().join("journal.jsonl");
    let id = execute(&engine, &r, &p, &journal, 1).unwrap();
    assert_eq!(wait_state(&engine, id), STATE_DONE);
    let text = std::fs::read_to_string(&journal).unwrap();
    assert!(text.contains("\"Start\""));
    assert!(text.contains("\"Intent\""));
    assert_eq!(text.lines().filter(|l| l.contains("\"Done\"")).count(), 2);
    assert!(dest.join("txt/a.txt").exists());
    assert!(dest.join("sub/txt/b.txt").exists());

    // Undo: restore both and remove the created directory.
    let report = undo(&journal, &backend, &cx, 1).unwrap();
    assert_eq!(report.restored, 2, "{report:?}");
    assert!(src.join("a.txt").exists());
    assert!(src.join("sub/b.txt").exists());
    assert!(!dest.join("txt").exists(), "created dirs are swept when empty");
}

#[test]
fn execute_skips_a_file_that_changed_after_the_plan() {
    let t = tmp();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("a.txt"), b"alpha").unwrap();
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut r = rule(&dest.to_string_lossy());
    r.sources[0].path = src.to_string_lossy().into_owned();
    r.action = Action::Move {
        dest: DestSpec { root: dest.to_string_lossy().into_owned(), template: String::new(), mirror_source_subdirs: false },
    };
    let now = SystemTime::now();
    let listing = list_rule_files(&backend, &r, now, &cx).unwrap();
    let p = plan(&r, &listing, &FsDestView { paths: HashSet::new() }, now).unwrap();
    // Grow the file after the plan.
    std::fs::write(src.join("a.txt"), b"alpha and more").unwrap();
    let registry = Arc::new(local_registry());
    let engine = JobEngine::new(registry, 2);
    let journal = t.path().join("j.jsonl");
    let id = execute(&engine, &r, &p, &journal, 2).unwrap();
    assert_eq!(wait_state(&engine, id), STATE_DONE);
    let text = std::fs::read_to_string(&journal).unwrap();
    assert!(text.contains("\"skipped\""), "{text}");
    assert!(src.join("a.txt").exists());
    assert!(!dest.join("a.txt").exists());
}

#[test]
fn arrival_tracker_waits_for_quiet_and_two_settled_reads() {
    let t0 = SystemTime::UNIX_EPOCH + Duration::from_secs(1000);
    let mut tr = ArrivalTracker::new(Duration::from_secs(5), Duration::from_secs(1));
    let path = "/d/x.bin";
    assert!(!tr.on_change("/d/x.crdownload", t0), "temp names are ignored");
    assert!(tr.on_change(path, t0));
    assert!(tr.due(t0 + Duration::from_secs(4)).is_empty());
    assert_eq!(tr.due(t0 + Duration::from_secs(5)), vec![path.to_string()]);
    let k = Some(fs_types::FileKey::new(1, 2));
    assert!(!tr.confirm(path, t0 + Duration::from_secs(5), 10, Some(1), k));
    assert!(!tr.confirm(path, t0 + Duration::from_secs(5), 12, Some(1), k));
    assert!(tr.confirm(path, t0 + Duration::from_secs(6), 12, Some(1), k));
    assert!(!tr.confirm(path, t0 + Duration::from_secs(7), 12, Some(1), k));
    // Zero-byte never counts.
    assert!(tr.on_change("/d/empty", t0));
    assert!(!tr.confirm("/d/empty", t0 + Duration::from_secs(7), 0, None, None));
}

#[test]
fn real_watcher_reports_a_settled_file() {
    let t = tmp();
    let dir = t.path().join("in");
    std::fs::create_dir(&dir).unwrap();
    let d2 = dir.clone();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        std::fs::write(d2.join("arrived.txt"), b"done").unwrap();
    });
    let found = watch_one_for_test(&dir, Duration::from_millis(100), Duration::from_millis(100), Duration::from_secs(10));
    assert_eq!(found.map(|p| p.file_name().unwrap().to_string_lossy().into_owned()), Some("arrived.txt".into()));
}

#[test]
fn rule_is_serde_roundtrip() {
    let r = rule("/dest");
    let json = serde_json::to_string(&r).unwrap();
    let back: SortRule = serde_json::from_str(&json).unwrap();
    assert_eq!(r, back);
}

#[test]
fn undo_of_a_copy_deletes_the_copy_and_keeps_the_source() {
    let t = tmp();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("c.txt"), b"copy me").unwrap();
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut r = rule(&dest.to_string_lossy());
    r.sources[0].path = src.to_string_lossy().into_owned();
    r.action = Action::Copy {
        dest: DestSpec {
            root: dest.to_string_lossy().into_owned(),
            template: String::new(),
            mirror_source_subdirs: false,
        },
    };
    let now = SystemTime::now();
    let listing = list_rule_files(&backend, &r, now, &cx).unwrap();
    let p = plan(&r, &listing, &FsDestView { paths: HashSet::new() }, now).unwrap();
    let engine = JobEngine::new(Arc::new(local_registry()), 2);
    let journal = t.path().join("j.jsonl");
    let id = execute(&engine, &r, &p, &journal, 9).unwrap();
    assert_eq!(wait_state(&engine, id), STATE_DONE);
    assert!(dest.join("c.txt").exists());
    let report = undo(&journal, &backend, &cx, 9).unwrap();
    assert_eq!(report.deleted_copies, 1, "{report:?}");
    assert!(!dest.join("c.txt").exists());
    assert!(src.join("c.txt").exists());
}
