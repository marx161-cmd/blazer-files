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
