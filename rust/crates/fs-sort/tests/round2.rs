//! Round 2 (sorter): name patterns as lists, folder excludes, journal
//! pruning, running a previewed plan exactly, and minimum age on arrival.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use fs_backend::{CancelToken, OpCtx};
use fs_jobs::JobEngine;
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::{STATE_CANCELLED, STATE_DONE, STATE_FAILED};

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn facts(name: &str, rel: &str) -> FileFacts {
    FileFacts { name: name.into(), rel_path: rel.into(), size: 1, mtime: SystemTime::now(), hidden_path: false }
}

fn move_rule(src: &str, dest: &str, recursive: bool) -> SortRule {
    SortRule {
        id: 9,
        name: "r2".into(),
        enabled: true,
        sources: vec![SourceSpec { path: src.into(), recursive, max_depth: 32 }],
        action: Action::Move { dest: DestSpec { root: dest.into(), template: String::new(), mirror_source_subdirs: false } },
        matcher: Matcher::default(),
        conflict: ConflictPolicy::RenameSuffix,
        triggers: Triggers::default(),
        schema_version: 1,
    }
}

fn listing(r: &SortRule) -> Vec<ListedFile> {
    let token = CancelToken::new();
    list_rule_files(&LocalBackend::new(), r, SystemTime::now(), &OpCtx::new(&token)).unwrap()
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

#[test]
fn regex_lists_match_any_line_and_the_old_single_regex_still_reads() {
    let m = Matcher {
        name: Some(NamePattern::Regexes(vec!["^IMG_".into(), " ".into(), "screenshot".into()])),
        ..Default::default()
    };
    let cm = compile(&m).unwrap();
    let now = SystemTime::now();
    assert_eq!(matches(&cm, &facts("img_1.jpg", "img_1.jpg"), now), MatchVerdict::Match);
    assert_eq!(matches(&cm, &facts("My Screenshot.png", "x"), now), MatchVerdict::Match);
    assert_eq!(matches(&cm, &facts("DSC.jpg", "DSC.jpg"), now), MatchVerdict::Reject(RejectReason::Name));
    // A bad line refuses the whole rule (FilePipe: fails closed; we refuse to save).
    let bad = Matcher { name: Some(NamePattern::Regexes(vec!["ok".into(), "(".into()])), ..Default::default() };
    assert!(compile(&bad).is_err());

    // A rule JSON written before round 2 (single regex, no exclude_dirs) reads
    // with exactly its old meaning.
    let old = r#"{"id":1,"name":"old","sources":[{"path":"/sdcard/Download"}],"action":"Delete",
        "matcher":{"extensions":"Any","kinds":[],"name":{"Regex":"^IMG_[0-9]+"},
        "exclude":[{"Globs":["*tmp*"]}],"min_size":null,"max_size":null,"min_age_days":3,
        "max_age_days":null,"include_hidden":false,"skip_incomplete":true}}"#;
    let r: SortRule = serde_json::from_str(old).unwrap();
    assert!(r.matcher.exclude_dirs.is_empty());
    assert_eq!(r.matcher.name, Some(NamePattern::Regex("^IMG_[0-9]+".into())));
    let cm = compile(&r.matcher).unwrap();
    let mut f = facts("IMG_42.jpg", "deep/IMG_42.jpg");
    f.mtime = now - Duration::from_secs(4 * 86400);
    assert_eq!(matches(&cm, &f, now), MatchVerdict::Match);
    f.name = "IMG_42tmp.jpg".into();
    assert_eq!(matches(&cm, &f, now), MatchVerdict::Reject(RejectReason::Excluded));
    f.name = "x_IMG_42.jpg".into();
    assert_eq!(matches(&cm, &f, now), MatchVerdict::Reject(RejectReason::Name));
}

#[test]
fn excludes_mix_globs_and_regexes() {
    let m = Matcher {
        exclude: vec![NamePattern::Globs(vec!["*.bak".into()]), NamePattern::Regexes(vec!["^draft".into()])],
        ..Default::default()
    };
    let cm = compile(&m).unwrap();
    let now = SystemTime::now();
    assert_eq!(matches(&cm, &facts("a.bak", "a.bak"), now), MatchVerdict::Reject(RejectReason::Excluded));
    assert_eq!(matches(&cm, &facts("Draft 1.txt", "Draft 1.txt"), now), MatchVerdict::Reject(RejectReason::Excluded));
    assert_eq!(matches(&cm, &facts("final.txt", "final.txt"), now), MatchVerdict::Match);
}

#[test]
fn folder_patterns_follow_filepipe() {
    let globs = Matcher {
        exclude_dirs: vec![NamePattern::Globs(vec!["cache".into(), "/top".into(), "a/b*".into(), "  ".into()])],
        ..Default::default()
    };
    let cm = compile(&globs).unwrap();
    // a bare name: that folder at any depth (case-insensitive)
    assert!(cm.excludes_dir("cache"));
    assert!(cm.excludes_dir("x/y/Cache"));
    assert!(!cm.excludes_dir("cachet"));
    // leading `/`: only directly in the source
    assert!(cm.excludes_dir("top"));
    assert!(!cm.excludes_dir("x/top"));
    // a `/` inside: the relative path
    assert!(cm.excludes_dir("a/bee"));
    assert!(!cm.excludes_dir("z/a/bee"));
    // a file below an excluded folder is rejected, one beside it is not
    let now = SystemTime::now();
    assert_eq!(matches(&cm, &facts("f.jpg", "x/cache/deeper/f.jpg"), now), MatchVerdict::Reject(RejectReason::Excluded));
    assert_eq!(matches(&cm, &facts("cache", "x/cache"), now), MatchVerdict::Match);
    assert_eq!(matches(&cm, &facts("f.jpg", "x/top/f.jpg"), now), MatchVerdict::Match);

    let re = Matcher { exclude_dirs: vec![NamePattern::Regexes(vec!["/^cache$".into(), "thumb".into()])], ..Default::default() };
    let cm = compile(&re).unwrap();
    assert!(cm.excludes_dir("cache"));
    assert!(!cm.excludes_dir("x/cache"));
    assert!(cm.excludes_dir("x/.Thumbnails"));
    let bad = Matcher { exclude_dirs: vec![NamePattern::Regexes(vec!["[".into()])], ..Default::default() };
    assert!(compile(&bad).is_err());
}

#[test]
fn excluded_folders_are_pruned_from_the_walk_and_the_plan() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    for d in ["keep", "cache/inner", "keep/cache", "top"] {
        std::fs::create_dir_all(src.join(d)).unwrap();
    }
    for f in ["a.txt", "keep/b.txt", "cache/inner/c.txt", "keep/cache/d.txt", "top/e.txt"] {
        std::fs::write(src.join(f), b"x").unwrap();
    }
    let mut r = move_rule(&s(&src), &s(&t.path().join("dest")), true);
    r.matcher.exclude_dirs = vec![NamePattern::Globs(vec!["cache".into(), "/top".into()])];
    let names: Vec<String> = listing(&r).into_iter().map(|f| f.rel_path).collect();
    assert_eq!(names, vec!["a.txt".to_string(), "keep/b.txt".to_string()]);

    // A listing that still holds a file below an excluded folder (e.g. from
    // another caller) is rejected by the plan.
    let mut full = listing(&move_rule(&s(&src), &s(&t.path().join("dest")), true));
    full.sort_by(|a, b| a.path.cmp(&b.path));
    let p = plan(&r, &full, &DiskDestView, SystemTime::now()).unwrap();
    let planned: Vec<&str> = p.items.iter().map(|i| i.src.rsplit('/').next().unwrap()).collect();
    assert_eq!(planned, vec!["a.txt", "b.txt"]);
    assert_eq!(p.rejected.len(), 3);
}

/// A journal line for a run started `days_ago`.
fn start_line(run_id: u64, dest_roots: &[String]) -> String {
    serde_json::json!({"Start":{"run_id":run_id,"rule_id":1,"rule_name":"r","dest_roots":dest_roots,"created_dirs":[]}}).to_string()
}

fn done_line(run_id: u64, src: &str, dst: &str, size: u64, mtime_ns: i64) -> String {
    serde_json::json!({"Done":{"run_id":run_id,"op":"move","src":src,"dst":dst,"outcome":"done","error":null,
        "size":size,"mtime_ns":mtime_ns,"key":null}})
    .to_string()
}

#[test]
fn prune_drops_old_runs_but_keeps_undoable_trash_and_protected_undos() {
    use std::os::unix::fs::MetadataExt;
    let t = tempfile::tempdir().unwrap();
    let journal = t.path().join("journal.jsonl");
    let now = SystemTime::now();
    let ms = |d: u64| now.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as u64 - d * 86_400_000;
    let old_plain = ms(100);
    let old_trash_kept = ms(95) + 1;
    let old_trash_gone = ms(95) + 2;
    let old_undone = ms(91);
    let recent = ms(10);
    let trash = t.path().join(".blazer-trash");
    std::fs::create_dir_all(trash.join(old_trash_kept.to_string())).unwrap();
    let restored = t.path().join("restored.txt");
    std::fs::write(&restored, b"back").unwrap();
    let m = std::fs::metadata(&restored).unwrap();
    let mns = m.mtime() * 1_000_000_000 + m.mtime_nsec();
    let lines = [
        start_line(old_plain, &["/d".into()]),
        done_line(old_plain, "/s/a", "/d/a", 1, 1),
        start_line(old_trash_kept, &[s(&trash.join(old_trash_kept.to_string()))]),
        start_line(old_trash_gone, &[s(&trash.join(old_trash_gone.to_string()))]),
        "{\"torn".to_string(),
        start_line(old_undone, &["/d".into()]),
        done_line(old_undone, &s(&restored), "/d/restored.txt", 4, mns),
        serde_json::json!({"Undone":{"run_id":old_undone,"src":s(&restored),"kind":"move"}}).to_string(),
        start_line(recent, &["/d".into()]),
        done_line(recent, "/s/b", "/d/b", 1, 1),
    ];
    std::fs::write(&journal, lines.join("\n") + "\n").unwrap();
    let before_ino = std::fs::metadata(&journal).unwrap().ino();

    assert_eq!(prune_journal(&journal, now, JOURNAL_MAX_AGE).unwrap(), 2);
    let ids: Vec<u64> = journal_runs(&journal).unwrap().iter().map(|r| r.run_id).collect();
    assert_eq!(ids, vec![recent, old_undone, old_trash_kept]);
    let text = std::fs::read_to_string(&journal).unwrap();
    assert!(text.contains("{\"torn"), "torn lines stay");
    assert_ne!(std::fs::metadata(&journal).unwrap().ino(), before_ino, "rewritten by rename");
    assert!(!std::fs::read_dir(t.path()).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().contains("prune")));
    // Nothing more to drop; a second prune leaves the file alone.
    assert_eq!(prune_journal(&journal, now, JOURNAL_MAX_AGE).unwrap(), 0);

    // Once the restored file changed, its run is no longer protected.
    std::fs::write(&restored, b"changed!").unwrap();
    assert_eq!(prune_journal(&journal, now, JOURNAL_MAX_AGE).unwrap(), 1);
    // Once the trash folder is gone, that run goes too.
    std::fs::remove_dir(trash.join(old_trash_kept.to_string())).unwrap();
    assert_eq!(prune_journal(&journal, now, JOURNAL_MAX_AGE).unwrap(), 1);
    let ids: Vec<u64> = journal_runs(&journal).unwrap().iter().map(|r| r.run_id).collect();
    assert_eq!(ids, vec![recent]);
    // A missing journal is nothing to prune.
    assert_eq!(prune_journal(&t.path().join("none.jsonl"), now, JOURNAL_MAX_AGE).unwrap(), 0);
}

#[test]
fn a_run_after_a_prune_still_journals_and_undoes() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(src.join("a.txt"), b"a").unwrap();
    let journal = t.path().join("journal.jsonl");
    let old = SystemTime::now() - Duration::from_secs(200 * 86400);
    let old_id = old.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as u64;
    std::fs::write(&journal, start_line(old_id, &["/d".into()]) + "\n").unwrap();
    let r = move_rule(&s(&src), &s(&dest), false);
    let engine = JobEngine::new(Arc::new(local_registry()), 1);
    let p = plan(&r, &listing(&r), &DiskDestView, SystemTime::now()).unwrap();
    assert_eq!(prune_journal(&journal, SystemTime::now(), JOURNAL_MAX_AGE).unwrap(), 1);
    let run_id = allocate_run_id(&journal);
    let job = execute(&engine, &r, &p, &journal, run_id).unwrap();
    assert_eq!(wait(&engine, job), STATE_DONE);
    let runs = journal_runs(&journal).unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].done, 1);
    let token = CancelToken::new();
    let rep = undo(&journal, &LocalBackend::new(), &OpCtx::new(&token), run_id).unwrap();
    assert_eq!(rep.restored, 1);
    assert!(src.join("a.txt").exists());
}

#[test]
fn ripe_time_is_mtime_plus_minimum_age_for_files_that_would_match() {
    let now = SystemTime::now();
    let m = Matcher {
        extensions: ExtSet::Set(["log".to_string()].into_iter().collect()),
        min_age_days: Some(2),
        max_age_days: Some(10),
        ..Default::default()
    };
    let cm = compile(&m).unwrap();
    let mut f = facts("a.log", "a.log");
    f.mtime = now - Duration::from_secs(86400);
    assert_eq!(ripe_at(&cm, &f, now), Some(f.mtime + Duration::from_secs(2 * 86400)));
    f.name = "a.txt".into();
    assert_eq!(ripe_at(&cm, &f, now), None, "wrong type never ripens");
    f.name = "a.log".into();
    f.mtime = now - Duration::from_secs(3 * 86400);
    assert_eq!(ripe_at(&cm, &f, now), None, "already old enough");
    f.mtime = now - Duration::from_secs(11 * 86400);
    assert_eq!(ripe_at(&cm, &f, now), None, "too old is never young again");
    let no_min = compile(&Matcher::default()).unwrap();
    assert_eq!(ripe_at(&no_min, &facts("a.log", "a.log"), now), None);
}

#[test]
fn a_previewed_plan_runs_exactly_and_skips_changed_files() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("src");
    let dest = t.path().join("dest");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    for f in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(src.join(f), f).unwrap();
    }
    let r = move_rule(&s(&src), &s(&dest), false);
    let mut p = plan(&r, &listing(&r), &DiskDestView, SystemTime::now()).unwrap();
    assert_eq!(p.items.len(), 3);
    // after the preview: one changes, one goes, one new arrives
    std::fs::write(src.join("a.txt"), b"longer now").unwrap();
    std::fs::remove_file(src.join("b.txt")).unwrap();
    std::fs::write(src.join("new.txt"), b"n").unwrap();
    let stale = drop_stale(&mut p);
    assert_eq!(stale, vec![s(&src.join("a.txt")), s(&src.join("b.txt"))]);
    let engine = JobEngine::new(Arc::new(local_registry()), 1);
    let journal = t.path().join("j.jsonl");
    let job = execute(&engine, &r, &p, &journal, allocate_run_id(&journal)).unwrap();
    assert_eq!(wait(&engine, job), STATE_DONE);
    assert!(dest.join("c.txt").exists());
    assert!(src.join("a.txt").exists() && src.join("new.txt").exists());
    assert!(!dest.join("new.txt").exists(), "a file the preview did not show is never run");
}

#[test]
fn a_trash_preview_is_rebased_onto_its_run_folder() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("logs");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    std::fs::write(src.join("sub/a.log"), b"a").unwrap();
    let mut r = move_rule(&s(&src), "/unused", true);
    r.action = Action::Delete;
    let trash = t.path().join(".blazer-trash");
    let next = s(&trash.join("next"));
    let mut p = plan_to_trash(&r, &listing(&r), &DiskDestView, SystemTime::now(), &next).unwrap();
    let run = s(&trash.join("123"));
    rebase_trash(&mut p, &next, &run);
    assert_eq!(p.items[0].dst, format!("{run}/logs/sub/a.log"));
    assert_eq!(p.trash.as_deref(), Some(run.as_str()));
    assert!(p.dest_roots.contains(&run));
    assert!(p.created_dirs.iter().all(|d| d.starts_with(&run)));
    assert!(matches!(&p.items[0].conflict, ConflictOutcome::Proceed(x) if s(x) == p.items[0].dst));
}

fn set_mtime(path: &Path, t: SystemTime) {
    let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(t).unwrap();
}

/// A file that arrives too young is run by the watcher itself the moment it
/// comes of age (no catch-up needed); one already lying there at start too.
#[test]
fn an_arrival_rule_with_a_minimum_age_runs_a_file_when_it_comes_of_age() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("in");
    let dest = t.path().join("out");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    let day = Duration::from_secs(86400);
    // present at start, of age in ~2 s
    std::fs::write(src.join("early.log"), b"e").unwrap();
    set_mtime(&src.join("early.log"), SystemTime::now() - day + Duration::from_secs(2));
    // far from of age: must stay
    std::fs::write(src.join("young.log"), b"y").unwrap();
    let mut r = move_rule(&s(&src), &s(&dest), false);
    r.matcher.min_age_days = Some(1);
    r.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 150, settle_checks: 2 });
    let engine = JobEngine::new(Arc::new(local_registry()), 1);
    let journal = t.path().join("watch.jsonl");
    let _w = watch_rule(engine, r, journal.clone()).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    // arrives after start, of age in ~3 s
    std::fs::write(src.join("late.log"), b"l").unwrap();
    set_mtime(&src.join("late.log"), SystemTime::now() - day + Duration::from_secs(3));
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(20) && !(dest.join("early.log").exists() && dest.join("late.log").exists()) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(dest.join("early.log").exists(), "the file present at start was not run when of age");
    assert!(dest.join("late.log").exists(), "the arrived file was not run when of age");
    assert!(src.join("young.log").exists());
    // not before its time: late.log's run started at or after its ripe time
    assert!(t0.elapsed() >= Duration::from_secs(2));
}
