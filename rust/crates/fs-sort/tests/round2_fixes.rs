//! Fixes after the round-2 review (2026-12-16): duplicate sources, per-volume
//! trash, prune guard, watcher stop, pattern lines, Kotlin pattern fixture.

use std::path::Path;
use std::time::SystemTime;

use fs_sort::*;

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn rule_with_sources(sources: &[(&str, bool)]) -> SortRule {
    SortRule {
        id: 1,
        name: "dup".into(),
        enabled: true,
        sources: sources
            .iter()
            .map(|(p, rec)| SourceSpec { path: p.to_string(), recursive: *rec, max_depth: 32 })
            .collect(),
        action: Action::Delete,
        matcher: Matcher::default(),
        conflict: ConflictPolicy::RenameSuffix,
        triggers: Triggers::default(),
        schema_version: 1,
    }
}

fn has(errors: &[RuleError], needle: &str) -> bool {
    errors.iter().any(|e| e.0.contains(needle))
}

#[test]
fn the_same_source_twice_is_refused_in_any_spelling() {
    // Android aliases (not on this host: compared by normalised spelling).
    for (a, b) in [
        ("/sdcard/Download", "/storage/emulated/0/Download"),
        ("/storage/self/primary/Download", "/sdcard/Download/"),
        ("/sdcard/Download", "/sdcard//Download/."),
    ] {
        let e = validate(&rule_with_sources(&[(a, false), (b, false)]));
        assert!(has(&e, "listed twice"), "{a} + {b}: {e:?}");
    }
    // Real folders: a symlink to the same folder, by (device, inode).
    let t = tempfile::tempdir().unwrap();
    let real = t.path().join("real");
    std::fs::create_dir_all(&real).unwrap();
    let link = t.path().join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let e = validate(&rule_with_sources(&[(&s(&real), false), (&s(&link), false)]));
    assert!(has(&e, "listed twice"), "{e:?}");
    // One inside another, reached through a symlink, under a recursive source.
    std::fs::create_dir_all(real.join("inner")).unwrap();
    let e = validate(&rule_with_sources(&[(&s(&real), true), (&s(&link.join("inner")), true)]));
    assert!(has(&e, "redundant under a recursive source"), "{e:?}");
    // Distinct folders, or nested under a NON-recursive source, stay fine.
    let other = t.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    assert!(validate(&rule_with_sources(&[(&s(&real), true), (&s(&other), true)])).is_empty());
    assert!(validate(&rule_with_sources(&[(&s(&real), false), (&s(&real.join("inner")), false)])).is_empty());
    // A doubled source never reaches a plan.
    let r = rule_with_sources(&[(&s(&real), false), (&s(&link), false)]);
    assert!(plan(&r, &[], &DiskDestView, SystemTime::now()).is_err());
}

fn start_line(run_id: u64, dest_roots: &[String]) -> String {
    serde_json::json!({"Start":{"run_id":run_id,"rule_id":1,"rule_name":"r","dest_roots":dest_roots,"created_dirs":[]}})
        .to_string()
}

/// A trash folder that cannot be seen right now (volume unmounted, or not
/// readable) keeps its run; only NotFound with the volume root present drops it.
#[test]
fn prune_keeps_a_run_whose_trash_volume_is_missing_or_unreadable() {
    use std::os::unix::fs::PermissionsExt;
    let t = tempfile::tempdir().unwrap();
    let journal = t.path().join("journal.jsonl");
    let now = SystemTime::now();
    let base = now.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as u64 - 100 * 86_400_000;
    let (unmounted, locked, gone) = (base, base + 1, base + 2);
    // an SD card that is not mounted: the volume root itself is missing
    let unmounted_dir = t.path().join("storage/ABCD-1234/.blazer-trash").join(unmounted.to_string());
    // a volume that is there but cannot be read
    let locked_vol = t.path().join("locked");
    std::fs::create_dir_all(locked_vol.join(".blazer-trash").join(locked.to_string())).unwrap();
    let locked_dir = locked_vol.join(".blazer-trash").join(locked.to_string());
    // a volume that is there and readable, the run's trash folder emptied away
    let vol = t.path().join("vol");
    std::fs::create_dir_all(vol.join(".blazer-trash")).unwrap();
    let gone_dir = vol.join(".blazer-trash").join(gone.to_string());
    let lines = [
        start_line(unmounted, &[s(&unmounted_dir)]),
        start_line(locked, &[s(&locked_dir)]),
        start_line(gone, &[s(&gone_dir)]),
    ];
    std::fs::write(&journal, lines.join("\n") + "\n").unwrap();
    std::fs::set_permissions(&locked_vol, std::fs::Permissions::from_mode(0o000)).unwrap();
    let dropped = prune_journal(&journal, now, JOURNAL_MAX_AGE);
    std::fs::set_permissions(&locked_vol, std::fs::Permissions::from_mode(0o755)).unwrap();
    let ids: Vec<u64> = journal_runs(&journal).unwrap().iter().map(|r| r.run_id).collect();
    // (as root, mode 000 locks nothing: the folder is simply found and kept)
    assert_eq!(dropped.unwrap(), 1);
    assert!(ids.contains(&unmounted), "unmounted volume dropped its run: {ids:?}");
    assert!(ids.contains(&locked), "unreadable volume dropped its run: {ids:?}");
    assert!(!ids.contains(&gone), "a trash folder surely gone keeps its run: {ids:?}");
}

/// Stopping a watcher while its start-up walk (seeding the young files of a
/// minimum-age rule) runs over a big recursive source returns promptly: the
/// walk shares the watcher's stop flag.  Compared with stopping the same
/// watcher without a walk (the inotify shutdown has its own fixed cost).
#[test]
fn stopping_a_watcher_during_a_slow_start_up_walk_returns_promptly() {
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("big");
    for a in 0..150 {
        for b in 0..100 {
            std::fs::create_dir_all(src.join(format!("d{a}/e{b}"))).unwrap();
        }
    }
    let dest = t.path().join("out");
    std::fs::create_dir_all(&dest).unwrap();
    let mut r = rule_with_sources(&[(&s(&src), true)]);
    r.action = Action::Move { dest: DestSpec { root: s(&dest), template: String::new(), mirror_source_subdirs: false } };
    r.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 150, settle_checks: 2 });
    let stop_after_5ms = |r: SortRule, j: &str| {
        let engine = fs_jobs::JobEngine::new(Arc::new(local_registry()), 1);
        let w = watch_rule(engine, r, t.path().join(j)).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let t0 = Instant::now();
        drop(w);
        t0.elapsed()
    };
    // no minimum age: no start-up walk
    let plain = stop_after_5ms(r.clone(), "a.jsonl");
    r.matcher.min_age_days = Some(1);
    // how long the whole walk takes here (warm cache)
    let token = fs_backend::CancelToken::new();
    let t0 = Instant::now();
    list_rule_files(&fs_local::LocalBackend::new(), &r, SystemTime::now(), &fs_backend::OpCtx::new(&token)).unwrap();
    let walk = t0.elapsed();
    let seeded = stop_after_5ms(r, "b.jsonl");
    eprintln!("walk {walk:?}, stop {seeded:?}, stop without a walk {plain:?}");
    assert!(seeded < plain + walk / 4, "stop took {seeded:?} (without a walk {plain:?}), a whole walk {walk:?}");
}

fn wait(engine: &fs_jobs::JobEngine, id: u64) -> u8 {
    use fs_types::wire::{STATE_CANCELLED, STATE_DONE, STATE_FAILED};
    let t = std::time::Instant::now();
    while t.elapsed() < std::time::Duration::from_secs(30) {
        if let Some(st) = engine.state(id) {
            if matches!(st, STATE_DONE | STATE_FAILED | STATE_CANCELLED) {
                return st;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    panic!("job hung");
}

fn listing(r: &SortRule) -> Vec<ListedFile> {
    let token = fs_backend::CancelToken::new();
    list_rule_files(&fs_local::LocalBackend::new(), r, SystemTime::now(), &fs_backend::OpCtx::new(&token)).unwrap()
}

/// A Delete rule with sources on two volumes (two temp folders standing in
/// for internal storage and an SD card): each file goes to ITS volume's
/// trash; the journal names both, so usage, undo, Empty trash and prune
/// reach both.  Only a phone with an SD card proves the rename stays on the
/// card (different st_dev); here both are on one file system.
#[test]
fn a_multi_source_delete_rule_trashes_on_each_sources_own_volume() {
    use std::sync::Arc;
    let t = tempfile::tempdir().unwrap();
    let (va, vb) = (t.path().join("volA"), t.path().join("volB"));
    for (v, f) in [(&va, "a.log"), (&vb, "b.log")] {
        std::fs::create_dir_all(v.join("logs/sub")).unwrap();
        std::fs::write(v.join("logs").join(f), f).unwrap();
        std::fs::write(v.join("logs/sub").join(f), f).unwrap();
    }
    let r = rule_with_sources(&[(&s(&va.join("logs")), true), (&s(&vb.join("logs")), true)]);
    let (va2, vb2) = (va.clone(), vb.clone());
    let resolve = move |p: &str| -> Option<std::path::PathBuf> {
        if Path::new(p).starts_with(&va2) {
            Some(va2.join(TRASH_DIR))
        } else if Path::new(p).starts_with(&vb2) {
            Some(vb2.join(TRASH_DIR))
        } else {
            None
        }
    };
    let roots = trash_roots_for(&r, &resolve).unwrap();
    assert_eq!(roots, vec![va.join(TRASH_DIR), vb.join(TRASH_DIR)]);
    assert!(va.join(TRASH_DIR).join(".nomedia").exists() && vb.join(TRASH_DIR).join(".nomedia").exists());
    // a source with no volume trash is an error, never a fallback
    let r_bad = rule_with_sources(&[(&s(&va.join("logs")), true), ("/elsewhere", true)]);
    assert!(trash_roots_for(&r_bad, &resolve).is_err());

    let journal = t.path().join("app/journal.jsonl");
    std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
    let run_id = allocate_run_id(&journal);
    let runs: Vec<String> = roots.iter().map(|r| s(&r.join(run_id.to_string()))).collect();
    let p = plan_to_trashes(&r, &listing(&r), &DiskDestView, SystemTime::now(), &runs).unwrap();
    assert_eq!(p.items.len(), 4);
    for it in &p.items {
        let vol = if it.src.starts_with(&s(&va)) { &va } else { &vb };
        assert!(it.dst.starts_with(&s(&vol.join(TRASH_DIR))), "{} -> {}", it.src, it.dst);
    }
    assert!(p.dest_roots.contains(&runs[0]) && p.dest_roots.contains(&runs[1]));
    // the wrong number of trash folders is refused
    assert!(plan_to_trashes(&r, &[], &DiskDestView, SystemTime::now(), &runs[..1]).is_err());

    let engine = fs_jobs::JobEngine::new(Arc::new(local_registry()), 1);
    let job = execute(&engine, &r, &p, &journal, run_id).unwrap();
    assert_eq!(wait(&engine, job), fs_types::wire::STATE_DONE);
    assert!(va.join(TRASH_DIR).join(run_id.to_string()).join("logs/sub/a.log").exists());
    assert!(vb.join(TRASH_DIR).join(run_id.to_string()).join("logs/sub/b.log").exists());
    assert!(!va.join("logs/a.log").exists() && !vb.join("logs/b.log").exists());

    let found = trash_roots_from_journal(&journal);
    assert_eq!(found, roots);
    assert_eq!(trash_usage(&found), (4, 20));

    // undo restores both volumes and removes both run folders
    let token = fs_backend::CancelToken::new();
    let rep = undo(&journal, &fs_local::LocalBackend::new(), &fs_backend::OpCtx::new(&token), run_id).unwrap();
    assert_eq!(rep.restored, 4);
    assert!(va.join("logs/sub/a.log").exists() && vb.join("logs/sub/b.log").exists());
    assert!(!va.join(TRASH_DIR).join(run_id.to_string()).exists());
    assert!(!vb.join(TRASH_DIR).join(run_id.to_string()).exists());

    // a second run: prune keeps it while either trash folder exists; Empty
    // trash removes both
    let run2 = allocate_run_id(&journal);
    let runs2: Vec<String> = roots.iter().map(|r| s(&r.join(run2.to_string()))).collect();
    let p2 = plan_to_trashes(&r, &listing(&r), &DiskDestView, SystemTime::now(), &runs2).unwrap();
    let job = execute(&engine, &r, &p2, &journal, run2).unwrap();
    assert_eq!(wait(&engine, job), fs_types::wire::STATE_DONE);
    std::fs::remove_dir_all(&runs2[0]).unwrap();
    let later = SystemTime::now() + std::time::Duration::from_secs(200 * 86400);
    prune_journal(&journal, later, JOURNAL_MAX_AGE).unwrap();
    assert!(journal_runs(&journal).unwrap().iter().any(|x| x.run_id == run2), "run with trash left on volume B was pruned");
    assert_eq!(expire_trash(&trash_roots_from_journal(&journal), SystemTime::now(), None), 1);
    assert_eq!(trash_usage(&roots), (0, 0));
}

/// One trash folder under two spellings counts once.
#[test]
fn two_spellings_of_one_trash_root_are_one_root() {
    let t = tempfile::tempdir().unwrap();
    let vol = t.path().join("vol");
    std::fs::create_dir_all(vol.join("a")).unwrap();
    std::fs::create_dir_all(vol.join("b")).unwrap();
    let alias = t.path().join("alias");
    std::os::unix::fs::symlink(&vol, &alias).unwrap();
    let r = rule_with_sources(&[(&s(&vol.join("a")), false), (&s(&alias.join("b")), false)]);
    let (v2, a2) = (vol.clone(), alias.clone());
    let resolve = move |p: &str| -> Option<std::path::PathBuf> {
        Some(if p.starts_with(&s(&a2)) { a2.join(TRASH_DIR) } else { v2.join(TRASH_DIR) })
    };
    let roots = trash_roots_for(&r, &resolve).unwrap();
    assert_eq!(roots, vec![vol.join(TRASH_DIR), vol.join(TRASH_DIR)]);
    // a journal naming both spellings yields one root
    let journal = t.path().join("j.jsonl");
    let lines = [
        start_line(5, &[s(&vol.join(TRASH_DIR).join("5"))]),
        serde_json::json!({"Done":{"run_id":5,"op":"trash","src":"/x","dst":"/y","outcome":"done","error":null,"size":null,"mtime_ns":null,"key":null}}).to_string(),
        start_line(6, &[s(&alias.join(TRASH_DIR).join("6"))]),
        serde_json::json!({"Done":{"run_id":6,"op":"trash","src":"/x","dst":"/y","outcome":"done","error":null,"size":null,"mtime_ns":null,"key":null}}).to_string(),
    ];
    std::fs::write(&journal, lines.join("\n") + "\n").unwrap();
    assert_eq!(trash_roots_from_journal(&journal), vec![vol.join(TRASH_DIR)]);
}

/// Pattern lines keep their spaces (`^ ` = a name starting with a space);
/// only the line terminator goes and fully empty RegEx lines are skipped.
/// A line of spaces only, or a folder line naming no folder (`/`, blank), is
/// an error at save, never ignored.
#[test]
fn pattern_lines_keep_their_spaces_and_blank_lines_are_errors() {
    let now = SystemTime::now();
    let f = |name: &str| FileFacts { name: name.into(), rel_path: name.into(), size: 1, mtime: now, hidden_path: false };
    let m = Matcher { name: Some(NamePattern::Regexes(vec!["^ ".into(), "".into(), "x\r\n".into()])), ..Default::default() };
    let cm = compile(&m).unwrap();
    assert_eq!(matches(&cm, &f(" lead.txt"), now), MatchVerdict::Match);
    assert_eq!(matches(&cm, &f("box.txt"), now), MatchVerdict::Match, "terminator stripped, `x` kept");
    assert_eq!(matches(&cm, &f("lead.pdf"), now), MatchVerdict::Reject(RejectReason::Name), "`^ ` was trimmed to `^`");
    // an exclude regex `^ ` excludes only names starting with a space
    let m = Matcher { exclude: vec![NamePattern::Regexes(vec!["^ ".into()])], ..Default::default() };
    let cm = compile(&m).unwrap();
    assert_eq!(matches(&cm, &f("a.txt"), now), MatchVerdict::Match);
    assert_eq!(matches(&cm, &f(" a.txt"), now), MatchVerdict::Reject(RejectReason::Excluded));
    // spaces-only lines: errors in every box
    for m in [
        Matcher { name: Some(NamePattern::Regexes(vec!["a".into(), "  ".into()])), ..Default::default() },
        Matcher { name: Some(NamePattern::Globs(vec![" ".into()])), ..Default::default() },
        Matcher { exclude: vec![NamePattern::Globs(vec!["".into()])], ..Default::default() },
        Matcher { exclude: vec![NamePattern::Regexes(vec!["\t".into()])], ..Default::default() },
        Matcher { exclude_dirs: vec![NamePattern::Globs(vec!["".into()])], ..Default::default() },
        Matcher { exclude_dirs: vec![NamePattern::Globs(vec!["/".into()])], ..Default::default() },
        Matcher { exclude_dirs: vec![NamePattern::Regexes(vec!["//".into()])], ..Default::default() },
        Matcher { exclude_dirs: vec![NamePattern::Globs(vec!["  ".into()])], ..Default::default() },
    ] {
        assert!(compile(&m).is_err(), "{m:?}");
        let mut r = rule_with_sources(&[("/storage/emulated/0/Download", false)]);
        r.matcher = m;
        assert!(has(&validate(&r), "pattern"), "a blank line passed validation");
    }
    // a folder line keeps inner and outer spaces: ` cache` is not `cache`
    let m = Matcher { exclude_dirs: vec![NamePattern::Globs(vec![" cache".into()])], ..Default::default() };
    let cm = compile(&m).unwrap();
    assert!(cm.excludes_dir(" cache"));
    assert!(!cm.excludes_dir("cache"));
}

/// A temporary file an interrupted prune left behind goes at the next prune,
/// even one with nothing to drop; a fresh one of another process stays.
#[test]
fn prune_removes_its_own_leftover_temp_files() {
    let t = tempfile::tempdir().unwrap();
    let journal = t.path().join("journal.jsonl");
    std::fs::write(&journal, start_line(allocate_run_id(&journal), &["/d".into()]) + "\n").unwrap();
    let old = t.path().join(".journal.jsonl.prune-4242");
    let mine = t.path().join(format!(".journal.jsonl.prune-{}", std::process::id()));
    let fresh_other = t.path().join(".journal.jsonl.prune-4343");
    let unrelated = t.path().join(".other.jsonl.prune-4242");
    for f in [&old, &mine, &fresh_other, &unrelated] {
        std::fs::write(f, b"partial").unwrap();
    }
    let f = std::fs::OpenOptions::new().write(true).open(&old).unwrap();
    f.set_modified(SystemTime::now() - std::time::Duration::from_secs(3600)).unwrap();
    assert_eq!(prune_journal(&journal, SystemTime::now(), JOURNAL_MAX_AGE).unwrap(), 0);
    assert!(!old.exists() && !mine.exists());
    assert!(fresh_other.exists() && unrelated.exists());
}

/// The Kotlin editor's wildcard -> RegEx rewrites (the RegEx switch), as the
/// committed fixture `android/app/src/test/resources/fixtures/sort_patterns.json`
/// lists them (written by the JVM test `SortPatternsExactTest`): every
/// RegEx compiles here and matches exactly the names (and folders) its
/// wildcard matches, through the real matcher, as include and as exclude.
/// Names holding a literal `*` are skipped: `glob_match` takes a pattern `*`
/// facing a name `*` as a plain character (documented limit, MISSING.md §2).
#[test]
fn kotlin_wildcard_to_regex_rewrites_match_the_same_names() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../android/app/src/test/resources/fixtures/sort_patterns.json");
    let v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    let strs = |k: &str| -> Vec<String> {
        v[k].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_string()).collect()
    };
    let pairs = |k: &str| -> Vec<(String, String)> {
        v[k].as_array()
            .unwrap()
            .iter()
            .map(|p| (p["wildcard"].as_str().unwrap().to_string(), p["regex"].as_str().unwrap().to_string()))
            .collect()
    };
    let names = strs("names");
    let dirs = strs("dirs");
    let now = SystemTime::now();
    let files = pairs("files");
    assert!(files.len() >= 20 && names.len() >= 30, "fixture too small");
    let mut compared = 0;
    for (w, r) in &files {
        let inc_g = compile(&Matcher { name: Some(NamePattern::Globs(vec![w.clone()])), ..Default::default() }).unwrap();
        let inc_r = compile(&Matcher { name: Some(NamePattern::Regexes(vec![r.clone()])), ..Default::default() })
            .unwrap_or_else(|e| panic!("{r:?} does not compile: {e}"));
        let exc_g = compile(&Matcher { exclude: vec![NamePattern::Globs(vec![w.clone()])], ..Default::default() }).unwrap();
        let exc_r = compile(&Matcher { exclude: vec![NamePattern::Regexes(vec![r.clone()])], ..Default::default() }).unwrap();
        for n in names.iter().filter(|n| !n.contains('*')) {
            let f = FileFacts { name: n.clone(), rel_path: n.clone(), size: 1, mtime: now, hidden_path: false };
            assert_eq!(matches(&inc_g, &f, now), matches(&inc_r, &f, now), "include {w:?} / {r:?} on {n:?}");
            assert_eq!(matches(&exc_g, &f, now), matches(&exc_r, &f, now), "exclude {w:?} / {r:?} on {n:?}");
            compared += 1;
        }
    }
    for (w, r) in pairs("folders") {
        // the editor stores folder lines without their trailing `/`
        let g = compile(&Matcher {
            exclude_dirs: vec![NamePattern::Globs(vec![w.trim_end_matches('/').to_string()])],
            ..Default::default()
        })
        .unwrap();
        let x = compile(&Matcher {
            exclude_dirs: vec![NamePattern::Regexes(vec![r.trim_end_matches('/').to_string()])],
            ..Default::default()
        })
        .unwrap_or_else(|e| panic!("{r:?} does not compile: {e}"));
        for d in &dirs {
            assert_eq!(g.excludes_dir(d), x.excludes_dir(d), "folder {w:?} / {r:?} on {d:?}");
            compared += 1;
        }
    }
    assert!(compared > 1000, "{compared}");
}
