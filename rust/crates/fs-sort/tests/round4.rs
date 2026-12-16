//! Round 4 (2026-12-16): the journal records what a run DID (a replaced file
//! is kept in the trash and put back by undo), the arrival watcher sees
//! subfolders and runs a burst of arrivals as one run, rule overlap warnings
//! and schedules in the rule model.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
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

fn move_rule(id: u64, src: &str, dest: &str, policy: ConflictPolicy) -> SortRule {
    SortRule {
        id,
        name: format!("rule {id}"),
        enabled: true,
        sources: vec![SourceSpec { path: src.into(), recursive: false, max_depth: 32 }],
        action: Action::Move {
            dest: DestSpec { root: dest.into(), template: String::new(), mirror_source_subdirs: false },
        },
        matcher: Matcher::default(),
        conflict: policy,
        triggers: Triggers::default(),
        schema_version: 1,
    }
}

fn engine() -> JobEngine {
    JobEngine::new(Arc::new(local_registry()), 1)
}

fn wait(engine: &JobEngine, id: u64) -> u8 {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(30) {
        if let Some(st @ (STATE_DONE | STATE_FAILED | STATE_CANCELLED)) = engine.state(id) {
            return st;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("job {id} did not finish");
}

fn preview(r: &SortRule) -> Plan {
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let now = SystemTime::now() + Duration::from_secs(1);
    let listing = list_rule_files(&backend, r, now, &OpCtx::new(&token)).unwrap();
    plan(r, &listing, &DiskDestView, now).unwrap()
}

fn journal_lines(j: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(j).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn intents(j: &Path) -> Vec<serde_json::Value> {
    journal_lines(j).into_iter().filter_map(|v| v.get("Intent").cloned()).collect()
}

fn undo_run(j: &Path, run: u64) -> UndoReport {
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    undo(j, &backend, &OpCtx::new(&token), run).unwrap()
}

struct Fx {
    _t: tempfile::TempDir,
    src: PathBuf,
    dest: PathBuf,
    keep: PathBuf,
    journal: PathBuf,
}

fn fx() -> Fx {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("in");
    let dest = t.path().join("out");
    let keep = t.path().join("vol").join(TRASH_DIR);
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&dest).unwrap();
    let journal = t.path().join("j.jsonl");
    Fx { src, dest, keep, journal, _t: t }
}

/// The preview planned a replace, but the destination vanished before Run:
/// the journal says nothing was replaced, nothing is kept, undo reports no
/// lost file and moves the file back.
#[test]
fn planned_replace_with_the_destination_gone_is_not_journalled_as_replaced() {
    let f = fx();
    std::fs::write(f.src.join("a.pdf"), b"new").unwrap();
    std::fs::write(f.dest.join("a.pdf"), b"old").unwrap();
    let r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::Overwrite);
    let p = preview(&r);
    assert!(matches!(p.items[0].conflict, ConflictOutcome::Overwrite(_)));
    std::fs::remove_file(f.dest.join("a.pdf")).unwrap();
    let e = engine();
    let id = execute_keep(&e, &r, &p, &f.journal, 7, Some(&f.keep)).unwrap();
    assert_eq!(wait(&e, id), STATE_DONE);
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"new");
    let i = intents(&f.journal);
    assert_eq!(i.len(), 1);
    assert_eq!(i[0]["replaced"], false, "{i:?}");
    assert!(i[0].get("kept").is_none());
    assert!(!f.keep.join("7").exists(), "nothing to keep, no run folder");
    assert_eq!(journal_runs(&f.journal).unwrap()[0].replaced, 0);
    let rep = undo_run(&f.journal, 7);
    assert_eq!((rep.restored, rep.lost_overwrites, rep.restored_replaced, rep.failed), (1, 0, 0, 0), "{rep:?}");
    assert_eq!(std::fs::read(f.src.join("a.pdf")).unwrap(), b"new");
    assert!(!f.dest.join("a.pdf").exists());
}

/// A real replace keeps the old file in `<keep>/<run id>/`, the journal says
/// where, and undo puts BOTH files back: the moved one to the source, the
/// replaced one to its name.  A second undo does nothing.
#[test]
fn a_real_replace_is_kept_and_undo_puts_it_back() {
    let f = fx();
    std::fs::write(f.src.join("a.pdf"), b"new").unwrap();
    std::fs::write(f.dest.join("a.pdf"), b"old file").unwrap();
    let r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::Overwrite);
    let p = preview(&r);
    let e = engine();
    let id = execute_keep(&e, &r, &p, &f.journal, 8, Some(&f.keep)).unwrap();
    assert_eq!(wait(&e, id), STATE_DONE);
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"new");
    let kept = f.keep.join("8").join("a.pdf");
    assert_eq!(std::fs::read(&kept).unwrap(), b"old file", "the replaced file is kept");
    let i = intents(&f.journal);
    assert_eq!(i.len(), 1, "one intent per item: {i:?}");
    assert_eq!(i[0]["replaced"], true);
    assert_eq!(i[0]["kept"], s(&kept));
    assert_eq!(journal_runs(&f.journal).unwrap()[0].replaced, 1);
    // the keep folder is a trash root of this journal (usage, Empty, expiry)
    assert_eq!(trash_roots_from_journal(&f.journal), vec![f.keep.clone()]);

    let rep = undo_run(&f.journal, 8);
    assert_eq!((rep.restored, rep.restored_replaced, rep.lost_overwrites, rep.failed), (1, 1, 0, 0), "{rep:?}");
    assert_eq!(std::fs::read(f.src.join("a.pdf")).unwrap(), b"new");
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"old file");
    assert!(!kept.exists());
    let runs = journal_runs(&f.journal).unwrap();
    assert_eq!((runs[0].done, runs[0].undone), (1, 1), "the kept file's undo line is not counted as an item");
    let again = undo_run(&f.journal, 8);
    assert_eq!((again.restored, again.restored_replaced, again.failed), (0, 0, 0), "{again:?}");
}

/// The preview showed a plain move (the name was free); by Run a file took
/// the name.  Under Replace the run must NOT replace it (the preview never
/// showed a replace): the item is skipped and the file stays.
#[test]
fn a_name_taken_after_the_preview_is_not_replaced() {
    let f = fx();
    std::fs::write(f.src.join("a.pdf"), b"new").unwrap();
    let r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::Overwrite);
    let p = preview(&r);
    assert!(matches!(p.items[0].conflict, ConflictOutcome::Proceed(_)));
    std::fs::write(f.dest.join("a.pdf"), b"someone else's").unwrap();
    let e = engine();
    let id = execute_keep(&e, &r, &p, &f.journal, 9, Some(&f.keep)).unwrap();
    assert_eq!(wait(&e, id), STATE_DONE);
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"someone else's");
    assert_eq!(std::fs::read(f.src.join("a.pdf")).unwrap(), b"new");
    let runs = journal_runs(&f.journal).unwrap();
    assert_eq!((runs[0].done, runs[0].skipped, runs[0].replaced), (0, 1, 0));
}

/// The replaced file changed between preview and run: the file that really
/// stood there is the one kept and put back (not what the preview saw).
#[test]
fn the_file_kept_is_the_one_that_stood_there_at_run_time() {
    let f = fx();
    std::fs::write(f.src.join("a.pdf"), b"new").unwrap();
    std::fs::write(f.dest.join("a.pdf"), b"v1").unwrap();
    let r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::Overwrite);
    let p = preview(&r);
    std::fs::write(f.dest.join("a.pdf"), b"v2, written after the preview").unwrap();
    let e = engine();
    let id = execute_keep(&e, &r, &p, &f.journal, 10, Some(&f.keep)).unwrap();
    assert_eq!(wait(&e, id), STATE_DONE);
    let i = intents(&f.journal);
    assert_eq!(i[0]["kept_size"], 29);
    let rep = undo_run(&f.journal, 10);
    assert_eq!(rep.restored_replaced, 1, "{rep:?}");
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"v2, written after the preview");
}

/// Undo never overwrites: the trash copy was emptied -> reported lost; a
/// new file at the name -> the kept file stays in the trash.
#[test]
fn undo_reports_an_emptied_keep_and_never_overwrites_the_name() {
    let f = fx();
    std::fs::write(f.src.join("a.pdf"), b"new A").unwrap();
    std::fs::write(f.src.join("b.pdf"), b"new B").unwrap();
    std::fs::write(f.dest.join("a.pdf"), b"old A").unwrap();
    std::fs::write(f.dest.join("b.pdf"), b"old B").unwrap();
    let r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::Overwrite);
    let p = preview(&r);
    let e = engine();
    let id = execute_keep(&e, &r, &p, &f.journal, 11, Some(&f.keep)).unwrap();
    assert_eq!(wait(&e, id), STATE_DONE);
    // a.pdf's kept copy goes (Empty trash); b.pdf: the user moves the sorted
    // file away and puts another file under the name.
    std::fs::remove_file(f.keep.join("11").join("a.pdf")).unwrap();
    std::fs::rename(f.dest.join("b.pdf"), f.src.join("b.pdf")).unwrap();
    std::fs::write(f.dest.join("b.pdf"), b"third file").unwrap();
    let rep = undo_run(&f.journal, 11);
    assert_eq!(rep.lost_overwrites, 1, "{rep:?}");
    assert_eq!(rep.restored, 1, "a.pdf moved back: {rep:?}");
    assert_eq!(std::fs::read(f.dest.join("b.pdf")).unwrap(), b"third file", "never overwritten");
    assert_eq!(std::fs::read(f.keep.join("11").join("b.pdf")).unwrap(), b"old B", "kept file stays in the trash");
}

/// Without any trash for the destination volume, a planned replace is not
/// done at all (no file is ever replaced without a kept copy).
#[test]
fn a_keep_folder_that_cannot_be_made_stops_before_replacing() {
    // `/proc` has no `.blazer-trash` we could create; use a keep root that
    // cannot be created instead: a path below a regular file.
    let f = fx();
    std::fs::write(f.src.join("a.pdf"), b"new").unwrap();
    std::fs::write(f.dest.join("a.pdf"), b"old").unwrap();
    let blocker = f.dest.parent().unwrap().join("blocker");
    std::fs::write(&blocker, b"x").unwrap();
    let r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::Overwrite);
    let p = preview(&r);
    let e = engine();
    let id = execute_keep(&e, &r, &p, &f.journal, 12, Some(&blocker.join(TRASH_DIR))).unwrap();
    let st = wait(&e, id);
    assert_eq!(st, STATE_FAILED, "a keep folder that cannot be made fails the run");
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"old", "the old file is untouched");
    assert_eq!(std::fs::read(f.src.join("a.pdf")).unwrap(), b"new");
}

/// Prune keeps an old run while its kept files exist (they can still be put
/// back), and drops it once the keep folder is gone.
#[test]
fn prune_keeps_a_run_whose_replaced_files_are_kept() {
    let f = fx();
    std::fs::write(f.src.join("a.pdf"), b"new").unwrap();
    std::fs::write(f.dest.join("a.pdf"), b"old").unwrap();
    let r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::Overwrite);
    let p = preview(&r);
    let e = engine();
    let old = SystemTime::now() - Duration::from_secs(200 * 86400);
    let run = old.duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis() as u64;
    let id = execute_keep(&e, &r, &p, &f.journal, run, Some(&f.keep)).unwrap();
    assert_eq!(wait(&e, id), STATE_DONE);
    assert_eq!(prune_journal(&f.journal, SystemTime::now(), JOURNAL_MAX_AGE).unwrap(), 0);
    std::fs::remove_dir_all(f.keep.join(run.to_string())).unwrap();
    assert_eq!(prune_journal(&f.journal, SystemTime::now(), JOURNAL_MAX_AGE).unwrap(), 1);
}

#[allow(dead_code)]
fn names(dir: &Path) -> HashSet<String> {
    std::fs::read_dir(dir)
        .map(|rd| rd.map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect())
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Item 2: the arrival watcher sees subfolders.

fn arrival(r: &mut SortRule, quiet_ms: u32) {
    r.triggers.on_arrival = Some(ArrivalCfg { quiet_ms, settle_checks: 2 });
}

fn wait_for(p: &Path, secs: u64) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        if p.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

fn wait_ready(w: &RuleWatcher) -> WatchStatus {
    let t0 = Instant::now();
    loop {
        let st = w.status();
        if st.ready || t0.elapsed() > Duration::from_secs(10) {
            return st;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A recursive rule sorts files arriving in an existing subfolder, in a
/// subfolder made after the watch started, and in a folder tree moved in;
/// `{rel_dir}` (mirror) proves the path below the source is right.
#[test]
fn recursive_arrival_rule_sees_old_and_new_subfolders() {
    let f = fx();
    std::fs::create_dir_all(f.src.join("old/deep")).unwrap();
    let mut r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::RenameSuffix);
    r.sources[0].recursive = true;
    if let Action::Move { dest } = &mut r.action {
        dest.mirror_source_subdirs = true;
    }
    arrival(&mut r, 150);
    let w = watch_rule(engine(), r, f.journal.clone()).unwrap();
    let st = wait_ready(&w);
    assert_eq!(st.folders, 3, "in, in/old, in/old/deep: {st:?}");
    assert!(!st.partial);
    std::fs::write(f.src.join("old/deep/a.pdf"), b"a").unwrap();
    assert!(wait_for(&f.dest.join("old/deep/a.pdf"), 10), "file in an existing subfolder");
    std::fs::create_dir_all(f.src.join("new/x/y")).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    std::fs::write(f.src.join("new/x/y/b.pdf"), b"b").unwrap();
    assert!(wait_for(&f.dest.join("new/x/y/b.pdf"), 10), "file in a folder made after the start");
    // a tree prepared elsewhere and moved in at once
    let outside = f.dest.parent().unwrap().join("prepared");
    std::fs::create_dir_all(outside.join("p/q")).unwrap();
    std::fs::write(outside.join("p/q/c.pdf"), b"c").unwrap();
    std::fs::rename(outside.join("p"), f.src.join("p")).unwrap();
    assert!(wait_for(&f.dest.join("p/q/c.pdf"), 10), "file in a folder moved in");
    drop(w);
}

/// Not recursive: a subfolder is not watched; excluded, hidden and trash
/// folders are never watched.
#[test]
fn watcher_skips_excluded_hidden_trash_and_non_recursive_folders() {
    let f = fx();
    for d in ["sub", "cache", ".thumbnails", TRASH_DIR, "sub/cache"] {
        std::fs::create_dir_all(f.src.join(d)).unwrap();
    }
    let mut flat = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::RenameSuffix);
    arrival(&mut flat, 150);
    let w = watch_rule(engine(), flat, f.journal.clone()).unwrap();
    assert_eq!(wait_ready(&w).folders, 1);
    std::fs::write(f.src.join("sub/x.pdf"), b"x").unwrap();
    std::fs::write(f.src.join("top.pdf"), b"t").unwrap();
    assert!(wait_for(&f.dest.join("top.pdf"), 10));
    std::thread::sleep(Duration::from_millis(600));
    assert!(!f.dest.join("x.pdf").exists(), "a non-recursive rule left the subfolder alone");
    drop(w);

    let mut r = move_rule(2, &s(&f.src), &s(&f.dest), ConflictPolicy::RenameSuffix);
    r.sources[0].recursive = true;
    r.matcher.exclude_dirs = vec![NamePattern::Globs(vec!["cache".into()])];
    arrival(&mut r, 150);
    let w = watch_rule(engine(), r, f.journal.clone()).unwrap();
    assert_eq!(wait_ready(&w).folders, 2, "in + sub only");
    std::fs::write(f.src.join("cache/c.pdf"), b"c").unwrap();
    std::fs::write(f.src.join(".thumbnails/h.pdf"), b"h").unwrap();
    std::fs::write(f.src.join("sub/y.pdf"), b"y").unwrap();
    assert!(wait_for(&f.dest.join("y.pdf"), 10));
    std::thread::sleep(Duration::from_millis(600));
    assert!(f.src.join("cache/c.pdf").exists() && f.src.join(".thumbnails/h.pdf").exists());
    // a folder made later under an excluded name is not watched either
    std::fs::create_dir_all(f.src.join("sub/deeper/cache")).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(w.status().folders, 3, "sub/deeper added, sub/deeper/cache not");
    drop(w);
}

/// Over the limit: the watcher keeps what it has, says it is partial, and
/// still sorts arrivals in the folders it watches.
#[test]
fn watch_limit_reports_partial_and_keeps_working() {
    let f = fx();
    for i in 0..6 {
        std::fs::create_dir_all(f.src.join(format!("d{i}"))).unwrap();
    }
    let mut r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::RenameSuffix);
    r.sources[0].recursive = true;
    arrival(&mut r, 150);
    let w = watch_rule_with(engine(), r, f.journal.clone(), None, WatchOpts { limit: 4, ..Default::default() }).unwrap();
    let st = wait_ready(&w);
    assert_eq!((st.folders, st.partial), (4, true), "{st:?}");
    std::fs::write(f.src.join("top.pdf"), b"t").unwrap();
    assert!(wait_for(&f.dest.join("top.pdf"), 10));
    drop(w);
}

/// Stopping during the start-up walk of a big tree returns promptly.
#[test]
fn stop_during_the_seed_walk_is_prompt() {
    let f = fx();
    for i in 0..60 {
        for j in 0..40 {
            std::fs::create_dir_all(f.src.join(format!("a{i}/b{j}"))).unwrap();
        }
    }
    let mut r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::RenameSuffix);
    r.sources[0].recursive = true;
    arrival(&mut r, 150);
    let w = watch_rule(engine(), r, f.journal.clone()).unwrap();
    let t0 = Instant::now();
    drop(w);
    assert!(t0.elapsed() < Duration::from_secs(2), "stop took {:?}", t0.elapsed());
}

/// A file that appears and vanishes before it settles does not keep the
/// watcher in its short timed wait (it is forgotten).
#[test]
fn a_vanished_candidate_is_forgotten() {
    let f = fx();
    let mut r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::RenameSuffix);
    arrival(&mut r, 100);
    let w = watch_rule(engine(), r, f.journal.clone()).unwrap();
    wait_ready(&w);
    std::fs::write(f.src.join("tmp.pdf"), b"x").unwrap();
    std::fs::remove_file(f.src.join("tmp.pdf")).unwrap();
    std::fs::write(f.src.join("real.pdf"), b"r").unwrap();
    assert!(wait_for(&f.dest.join("real.pdf"), 10));
    drop(w);
}

// ---------------------------------------------------------------------------
// Item 3: one run per burst of arrivals.

/// Twenty files landing together are ONE run (one journal entry); a later
/// burst is a second run.
#[test]
fn a_burst_of_arrivals_is_one_run() {
    let f = fx();
    let mut r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::RenameSuffix);
    arrival(&mut r, 150);
    let w = watch_rule(engine(), r, f.journal.clone()).unwrap();
    wait_ready(&w);
    for i in 0..20 {
        std::fs::write(f.src.join(format!("a{i:02}.pdf")), b"burst one").unwrap();
    }
    assert!(wait_for(&f.dest.join("a19.pdf"), 10));
    let t0 = Instant::now();
    while names(&f.dest).len() < 20 && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    std::thread::sleep(Duration::from_millis(800));
    for i in 0..5 {
        std::fs::write(f.src.join(format!("b{i}.pdf")), b"burst two").unwrap();
    }
    assert!(wait_for(&f.dest.join("b4.pdf"), 10));
    std::thread::sleep(Duration::from_millis(500));
    drop(w);
    let runs = journal_runs(&f.journal).unwrap();
    let mut done: Vec<usize> = runs.iter().map(|r| r.done).collect();
    done.sort();
    assert_eq!(done, vec![5, 20], "{runs:?}");
}

/// A file still being written is not moved half-written; while it is, a file
/// that settled long ago still runs once the batch's maximum wait is over.
#[test]
fn a_growing_file_waits_and_the_batch_has_a_maximum_wait() {
    let f = fx();
    let mut r = move_rule(1, &s(&f.src), &s(&f.dest), ConflictPolicy::RenameSuffix);
    arrival(&mut r, 150); // batch: quiet 225 ms, max 2.25 s
    let w = watch_rule(engine(), r, f.journal.clone()).unwrap();
    wait_ready(&w);
    std::fs::write(f.src.join("early.pdf"), b"early").unwrap();
    let grow = f.src.join("growing.mkv");
    let mut file = std::fs::File::create(&grow).unwrap();
    let t0 = Instant::now();
    let mut early_at = None;
    let mut written = 0usize;
    use std::io::Write;
    while t0.elapsed() < Duration::from_millis(4000) {
        file.write_all(&[7u8; 4096]).unwrap();
        file.flush().unwrap();
        written += 4096;
        if early_at.is_none() && f.dest.join("early.pdf").exists() {
            early_at = Some(t0.elapsed());
        }
        assert!(!f.dest.join("growing.mkv").exists(), "moved while still being written");
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(file);
    let early_at = early_at.expect("the settled file waited for the growing one");
    assert!(early_at < Duration::from_millis(3500), "max wait not honoured: {early_at:?}");
    assert!(wait_for(&f.dest.join("growing.mkv"), 10));
    assert_eq!(std::fs::metadata(f.dest.join("growing.mkv")).unwrap().len() as usize, written);
    drop(w);
    assert_eq!(journal_runs(&f.journal).unwrap().len(), 2);
}

// ---------------------------------------------------------------------------
// Item 4: overlap warnings.

fn typed(id: u64, src: &str, dest: &str, exts: &[&str]) -> SortRule {
    let mut r = move_rule(id, src, dest, ConflictPolicy::RenameSuffix);
    if !exts.is_empty() {
        r.matcher.extensions = ExtSet::Set(exts.iter().map(|e| e.to_string()).collect());
    }
    r
}

#[test]
fn overlap_same_folder_same_types_is_certain() {
    let a = typed(1, "/sdcard/Download", "/sdcard/Pictures", &["jpg"]);
    let b = typed(2, "/storage/emulated/0/Download", "/sdcard/Other", &["jpg", "png"]);
    let w = overlaps(&a, &[b]);
    assert_eq!(w.len(), 1, "{w:?}");
    assert_eq!((w[0].kind.as_str(), w[0].certain, w[0].rule_id), ("same_files", true, 2));
}

#[test]
fn overlap_exact_no_cases() {
    let a = typed(1, "/sdcard/Download", "/sdcard/Pictures", &["jpg"]);
    // different extensions
    assert!(overlaps(&a, &[typed(2, "/sdcard/Download", "/sdcard/Docs", &["pdf"])]).is_empty());
    // type vs extension of another type
    let mut docs = typed(3, "/sdcard/Download", "/sdcard/Docs", &[]);
    docs.matcher.kinds.insert(Kind::Document);
    assert!(overlaps(&a, &[docs]).is_empty());
    // disjoint sizes
    let mut small = typed(4, "/sdcard/Download", "/sdcard/S", &["jpg"]);
    small.matcher.max_size = Some(1000);
    let mut big = a.clone();
    big.matcher.min_size = Some(2000);
    assert!(overlaps(&big, &[small]).is_empty());
    // a subfolder of a NON-recursive source is a different folder
    assert!(overlaps(&a, &[typed(5, "/sdcard/Download/Telegram", "/sdcard/T", &["jpg"])]).is_empty());
    // disabled rules do not count
    let mut off = typed(6, "/sdcard/Download", "/sdcard/X", &["jpg"]);
    off.enabled = false;
    assert!(overlaps(&a, &[off]).is_empty());
    // name globs whose literal ends cannot meet
    let mut img = typed(7, "/sdcard/Download", "/sdcard/I", &[]);
    img.matcher.name = Some(NamePattern::Globs(vec!["IMG_*".into()]));
    let mut scr = typed(8, "/sdcard/Download", "/sdcard/Sc", &[]);
    scr.matcher.name = Some(NamePattern::Globs(vec!["Screenshot_*".into()]));
    assert!(overlaps(&img, &[scr]).is_empty());
    // a glob fixing an extension the other refuses
    let mut pdfname = typed(9, "/sdcard/Download", "/sdcard/P", &[]);
    pdfname.matcher.name = Some(NamePattern::Globs(vec!["*.pdf".into()]));
    assert!(overlaps(&a, &[pdfname]).is_empty());
}

#[test]
fn overlap_may_cases() {
    let a = typed(1, "/sdcard/Download", "/sdcard/Pictures", &["jpg"]);
    // recursive source above: shares the folder
    let mut deep = typed(2, "/sdcard", "/sdcard/All", &[]);
    deep.sources[0].recursive = true;
    let w = overlaps(&a, &[deep]);
    assert_eq!(w.len(), 1);
    assert!(!w[0].certain, "different trees: may, not will");
    // regex name: unknown -> may
    let mut re = typed(3, "/sdcard/Download", "/sdcard/R", &[]);
    re.matcher.name = Some(NamePattern::Regexes(vec!["^IMG".into()]));
    let w = overlaps(&a, &[re]);
    assert_eq!((w.len(), w[0].certain), (1, false));
    // globs that can meet
    let mut g1 = typed(4, "/sdcard/Download", "/sdcard/G", &[]);
    g1.matcher.name = Some(NamePattern::Globs(vec!["IMG_*".into()]));
    let mut g2 = typed(5, "/sdcard/Download", "/sdcard/H", &[]);
    g2.matcher.name = Some(NamePattern::Globs(vec!["*.jpg".into()]));
    assert_eq!(overlaps(&g1, &[g2]).len(), 1);
}

#[test]
fn overlap_ping_pong() {
    let mut a = typed(1, "/sdcard/Download", "/sdcard/Pictures", &["jpg"]);
    let mut b = typed(2, "/sdcard/Pictures", "/sdcard/Download", &["jpg"]);
    b.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 2000, settle_checks: 2 });
    let w = overlaps(&a, &[b.clone()]);
    assert!(w.iter().any(|x| x.kind == "feeds"), "{w:?}");
    assert!(!w.iter().any(|x| x.kind == "fed_by"), "a does not run by itself");
    a.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 2000, settle_checks: 2 });
    let w = overlaps(&a, &[b.clone()]);
    assert!(w.iter().any(|x| x.kind == "feeds") && w.iter().any(|x| x.kind == "fed_by"), "{w:?}");
    // the other rule takes only pdfs: no ping-pong for jpgs
    b.matcher.extensions = ExtSet::Set(["pdf".to_string()].into_iter().collect());
    assert!(overlaps(&a, &[b.clone()]).is_empty());
    // a destination with a layout puts files BELOW it: a recursive source there
    let mut c = typed(3, "/sdcard/Sorted", "/sdcard/X", &[]);
    c.sources[0].recursive = true;
    c.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 2000, settle_checks: 2 });
    let mut d = typed(4, "/sdcard/In", "/sdcard/Sorted", &["jpg"]);
    if let Action::Move { dest } = &mut d.action {
        dest.template = "{year}".into();
    }
    assert!(overlaps(&d, &[c]).iter().any(|x| x.kind == "feeds"));
}

// ---------------------------------------------------------------------------
// Item 6: the main-button setting travels with the rule.

#[test]
fn primary_run_round_trips_and_is_left_out_when_off() {
    let mut r = move_rule(1, "/sdcard/In", "/sdcard/Out", ConflictPolicy::RenameSuffix);
    assert!(!serde_json::to_string(&r).unwrap().contains("primary_run"));
    r.triggers.primary_run = true;
    let j = serde_json::to_string(&r).unwrap();
    assert!(j.contains("\"primary_run\":true"));
    let back: SortRule = serde_json::from_str(&j).unwrap();
    assert!(back.triggers.primary_run);
}

// ---------------------------------------------------------------------------
// Item 7: schedules in the rule model.

#[test]
fn schedules_round_trip_and_are_validated() {
    let mut r = move_rule(1, "/sdcard/In", "/sdcard/Out", ConflictPolicy::RenameSuffix);
    assert!(!serde_json::to_string(&r).unwrap().contains("schedule"));
    for (s, json) in [
        (Schedule::EveryHours { hours: 6 }, r#""schedule":{"EveryHours":{"hours":6}}"#),
        (Schedule::Daily { minute: 540 }, r#""schedule":{"Daily":{"minute":540}}"#),
        (Schedule::Weekly { days: vec![1, 3, 5], minute: 1290 }, r#""schedule":{"Weekly":{"days":[1,3,5],"minute":1290}}"#),
    ] {
        r.triggers.schedule = Some(s.clone());
        let j = serde_json::to_string(&r).unwrap();
        assert!(j.contains(json), "{j}");
        let back: SortRule = serde_json::from_str(&j).unwrap();
        assert_eq!(back.triggers.schedule, Some(s));
        assert!(validate(&r).is_empty(), "{:?}", validate(&r));
    }
    for bad in [
        Schedule::EveryHours { hours: 0 },
        Schedule::EveryHours { hours: 169 },
        Schedule::Daily { minute: 1440 },
        Schedule::Weekly { days: vec![], minute: 0 },
        Schedule::Weekly { days: vec![0], minute: 0 },
        Schedule::Weekly { days: vec![8], minute: 0 },
    ] {
        r.triggers.schedule = Some(bad.clone());
        assert_eq!(validate(&r).len(), 1, "{bad:?}");
    }
    // an older rule JSON (no schedule) still reads
    let old = r#"{"id":3,"name":"x","sources":[{"path":"/sdcard/a"}],"action":"Delete","triggers":{"on_arrival":null,"shortcut":false}}"#;
    let o: SortRule = serde_json::from_str(old).unwrap();
    assert_eq!(o.triggers.schedule, None);
}
