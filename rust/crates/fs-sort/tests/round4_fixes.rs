//! Round 4 review fixes (2026-12-16): every test checks the FILES ON DISK.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use fs_backend::{CancelToken, OpCtx};
use fs_jobs::{JobEngine, JobSpec};
use fs_local::LocalBackend;
use fs_sort::*;
use fs_types::wire::{STATE_CANCELLED, STATE_DONE, STATE_FAILED};
use fs_types::{BPath, Location, RootSpec};

fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn rule(id: u64, src: &str, dest: &str, copy: bool, policy: ConflictPolicy) -> SortRule {
    let d = DestSpec { root: dest.into(), template: String::new(), mirror_source_subdirs: false };
    SortRule {
        id,
        name: format!("rule {id}"),
        enabled: true,
        sources: vec![SourceSpec { path: src.into(), recursive: false, max_depth: 32 }],
        action: if copy { Action::Copy { dest: d } } else { Action::Move { dest: d } },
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
    while t0.elapsed() < Duration::from_secs(60) {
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

fn loc(p: &Path) -> Location {
    Location::new(RootSpec::Local, BPath::parse_normalizing(s(p).as_bytes()).unwrap())
}

struct Fx {
    t: tempfile::TempDir,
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
    Fx { src, dest, keep, journal, t }
}

/// Stopping an arrival watcher (or any other holder of an engine clone)
/// must not shut the app's engine down: a later copy job still runs.
#[test]
fn stopping_a_watcher_leaves_the_engine_working() {
    let f = fx();
    let e = engine();
    let mut r = rule(1, &s(&f.src), &s(&f.dest), false, ConflictPolicy::Skip);
    r.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 200, settle_checks: 2 });
    let w = watch_rule(e.clone(), r, f.journal.clone()).unwrap();
    drop(w);
    let other = f.t.path().join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(f.t.path().join("x.bin"), b"payload").unwrap();
    let id = e.submit(JobSpec::Copy {
        sources: vec![loc(&f.t.path().join("x.bin"))],
        target_dir: loc(&other),
        preserve: fs_backend::Preserve::Basic,
    });
    assert_eq!(wait(&e, id), STATE_DONE, "{:?}", e.job_error(id));
    assert_eq!(std::fs::read(other.join("x.bin")).unwrap(), b"payload");
}

// ---------------------------------------------------------------------------
// M1: a kept-aside file of an item that did not complete goes back

fn lines(j: &Path) -> Vec<serde_json::Value> {
    std::fs::read_to_string(j).unwrap().lines().filter_map(|l| serde_json::from_str(l).ok()).collect()
}

fn kept_back(j: &Path) -> Vec<serde_json::Value> {
    lines(j).into_iter().filter_map(|v| v.get("KeptBack").cloned()).collect()
}

fn set_mode(p: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(mode)).unwrap();
}

fn undo_run(j: &Path, run: u64) -> UndoReport {
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    undo(j, &backend, &OpCtx::new(&token), run).unwrap()
}

/// The reviewer's repro: the source folder is read-only, Move + Replace,
/// `out/a.pdf` exists.  The item fails (the source cannot be removed); the
/// old `out/a.pdf` must be back under its name, not left in the trash for
/// the 30-day expiry.
#[test]
fn m1_a_failed_replace_puts_the_old_file_back() {
    let f = fx();
    std::fs::write(f.src.join("a.pdf"), b"new").unwrap();
    std::fs::write(f.dest.join("a.pdf"), b"old, the only copy").unwrap();
    let r = rule(1, &s(&f.src), &s(&f.dest), false, ConflictPolicy::Overwrite);
    let p = preview(&r);
    assert!(matches!(p.items[0].conflict, ConflictOutcome::Overwrite(_)));
    set_mode(&f.src, 0o555);
    let e = engine();
    let id = execute_keep(&e, &r, &p, &f.journal, 21, Some(&f.keep)).unwrap();
    wait(&e, id);
    set_mode(&f.src, 0o755);
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"old, the only copy", "back under its name");
    assert!(!f.keep.join("21").join("a.pdf").exists(), "nothing left in the trash");
    assert_eq!(std::fs::read(f.src.join("a.pdf")).unwrap(), b"new");
    let kb = kept_back(&f.journal);
    assert_eq!(kb.len(), 1, "{kb:?}");
    assert_eq!(kb[0]["state"], KEPT_RESTORED);
    let runs = journal_runs(&f.journal).unwrap();
    assert_eq!((runs[0].replaced, runs[0].failed, runs[0].kept_aside), (0, 1, 0), "{runs:?}");
    // and undo neither moves nor reports anything lost
    let rep = undo_run(&f.journal, 21);
    assert_eq!((rep.lost_overwrites, rep.restored_replaced), (0, 0), "{rep:?}");
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"old, the only copy");
}

/// The keep-aside rename itself fails (the destination folder is
/// read-only): no file was kept, so undo must not report a lost one.
#[test]
fn m1_a_failed_keep_rename_is_not_a_lost_file() {
    let f = fx();
    std::fs::write(f.src.join("a.pdf"), b"new").unwrap();
    std::fs::write(f.dest.join("a.pdf"), b"old").unwrap();
    let r = rule(1, &s(&f.src), &s(&f.dest), false, ConflictPolicy::Overwrite);
    let p = preview(&r);
    std::fs::create_dir_all(&f.keep).unwrap();
    set_mode(&f.dest, 0o555);
    let e = engine();
    let id = execute_keep(&e, &r, &p, &f.journal, 22, Some(&f.keep)).unwrap();
    wait(&e, id);
    set_mode(&f.dest, 0o755);
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"old");
    assert_eq!(std::fs::read(f.src.join("a.pdf")).unwrap(), b"new");
    assert_eq!(kept_back(&f.journal)[0]["state"], KEPT_NOT_MOVED);
    let rep = undo_run(&f.journal, 22);
    assert_eq!(rep.lost_overwrites, 0, "nothing was ever kept: {rep:?}");
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"old");
}

/// A run killed between the keep-aside and the move (an Intent with `kept`,
/// no Done): the next start puts the file back; when the name was taken
/// meanwhile it stays in the trash, is journalled and counted, and the trash
/// expiry never removes it.
#[test]
fn m1_an_interrupted_run_is_recovered_at_the_next_start() {
    let f = fx();
    let run_ok: u64 = 1_000_000;
    let run_taken: u64 = 1_000_001;
    let kept_dir = |run: u64| f.keep.join(run.to_string());
    for run in [run_ok, run_taken] {
        std::fs::create_dir_all(kept_dir(run)).unwrap();
    }
    std::fs::write(kept_dir(run_ok).join("a.pdf"), b"old A").unwrap();
    std::fs::write(kept_dir(run_taken).join("b.pdf"), b"old B").unwrap();
    std::fs::write(f.dest.join("b.pdf"), b"a newer b").unwrap();
    std::fs::write(f.src.join("a.pdf"), b"new A").unwrap();
    std::fs::write(f.src.join("b.pdf"), b"new B").unwrap();
    use std::os::unix::fs::MetadataExt;
    let key = |p: &Path| {
        let m = std::fs::metadata(p).unwrap();
        (m.dev(), m.ino())
    };
    let mut text = String::new();
    for (run, name) in [(run_ok, "a.pdf"), (run_taken, "b.pdf")] {
        let kept = kept_dir(run).join(name);
        text += &serde_json::json!({"Start": {"run_id": run, "rule_id": 1, "rule_name": "r",
            "dest_roots": [s(&f.dest), s(&kept_dir(run))], "created_dirs": []}})
        .to_string();
        text += "\n";
        text += &serde_json::json!({"Intent": {"run_id": run, "op": "copy", "src": s(&f.src.join(name)),
            "dst": s(&f.dest.join(name)), "replaced": true, "kept": s(&kept),
            "kept_size": std::fs::metadata(&kept).unwrap().len(), "kept_key": key(&kept)}})
        .to_string();
        text += "\n";
    }
    std::fs::write(&f.journal, text).unwrap();
    let got = recover_kept(&f.journal).unwrap();
    assert_eq!(got, Recovered { restored: 1, left: 1 });
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"old A", "put back");
    assert_eq!(std::fs::read(f.dest.join("b.pdf")).unwrap(), b"a newer b", "never overwritten");
    assert_eq!(std::fs::read(kept_dir(run_taken).join("b.pdf")).unwrap(), b"old B", "left in the trash");
    let kb = kept_back(&f.journal);
    let left = kb.iter().find(|v| v["state"] == KEPT_LEFT).unwrap();
    assert_eq!(left["why"], "name taken");
    let runs = journal_runs(&f.journal).unwrap();
    let r_taken = runs.iter().find(|r| r.run_id == run_taken).unwrap();
    assert_eq!(r_taken.kept_aside, 1, "counted in the summary");
    // a second start does nothing more
    assert_eq!(recover_kept(&f.journal).unwrap(), Recovered::default());
    // 60 days later the expiry still keeps that only copy
    let later = SystemTime::UNIX_EPOCH + Duration::from_millis(run_taken) + Duration::from_secs(60 * 86400);
    expire_journal_trash(&f.journal, later, TRASH_MAX_AGE);
    assert_eq!(std::fs::read(kept_dir(run_taken).join("b.pdf")).unwrap(), b"old B", "never expired");
    // once the name is free again, undo puts it back
    std::fs::remove_file(f.dest.join("b.pdf")).unwrap();
    let rep = undo_run(&f.journal, run_taken);
    assert_eq!(rep.restored_replaced, 1, "{rep:?}");
    assert_eq!(std::fs::read(f.dest.join("b.pdf")).unwrap(), b"old B");
}

/// A replace run of a big copy cancelled mid-item: once the job ended the
/// destination name holds a whole file again (the old one put back), never
/// nothing; the trash holds no only-copy.
#[test]
fn m1_a_cancelled_replace_puts_the_old_file_back() {
    let mut cancelled_mid_item = false;
    for attempt in 0..6u64 {
        let f = fx();
        let big = vec![7u8; 96 * 1024 * 1024];
        std::fs::write(f.src.join("a.bin"), &big).unwrap();
        std::fs::write(f.dest.join("a.bin"), b"old").unwrap();
        let r = rule(1, &s(&f.src), &s(&f.dest), true, ConflictPolicy::Overwrite);
        let p = preview(&r);
        let e = engine();
        let run = 30 + attempt;
        let id = execute_keep(&e, &r, &p, &f.journal, run, Some(&f.keep)).unwrap();
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(10) {
            if std::fs::read_to_string(&f.journal).unwrap_or_default().contains("\"kept\":") {
                break;
            }
            std::thread::yield_now();
        }
        e.cancel(id);
        wait(&e, id);
        // the end-of-job restore runs on its own thread
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(5) && f.keep.join(run.to_string()).join("a.bin").exists() {
            let done = lines(&f.journal).iter().any(|v| v.get("Done").is_some());
            if done {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(300));
        let at_name = std::fs::read(f.dest.join("a.bin")).unwrap();
        let done = lines(&f.journal).iter().any(|v| v.get("Done").and_then(|d| d.get("outcome")) == Some(&"done".into()));
        if done {
            assert_eq!(at_name.len(), big.len(), "completed: the new file");
            continue;
        }
        cancelled_mid_item = true;
        assert_eq!(at_name, b"old", "cancelled: the old file is back");
        assert!(!f.keep.join(run.to_string()).join("a.bin").exists());
        break;
    }
    assert!(cancelled_mid_item, "the cancel never hit the item (machine too fast?)");
}

// ---------------------------------------------------------------------------
// S2: one active run per rule

fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

/// Catch-up and schedule plan the same Copy + Keep-both rule at once: the
/// second run is refused while the first one goes, so every file is copied
/// ONCE (before: `a (1).bin`, `y (1).pdf`).
#[test]
fn s2_a_second_run_of_a_busy_rule_is_refused() {
    let f = fx();
    std::fs::write(f.src.join("a.bin"), vec![1u8; 32 * 1024 * 1024]).unwrap();
    std::fs::write(f.src.join("y.pdf"), b"y").unwrap();
    let r = rule(5, &s(&f.src), &s(&f.dest), true, ConflictPolicy::RenameSuffix);
    let first = preview(&r);
    let second = preview(&r);
    let e = engine();
    let id = execute(&e, &r, &first, &f.journal, 40).unwrap();
    e.pause(id);
    let again = execute(&e, &r, &second, &f.journal, 41);
    assert!(again.as_ref().is_err_and(is_busy), "{again:?}");
    assert_eq!(active_run(&e, &f.journal, 5), Some(id));
    // another rule is not held up
    let other = rule(6, &s(&f.src), &s(&f.t.path().join("other")), true, ConflictPolicy::RenameSuffix);
    let oid = execute(&e, &other, &preview(&other), &f.journal, 42).unwrap();
    assert_eq!(wait(&e, oid), STATE_DONE);
    e.resume(id);
    assert_eq!(wait(&e, id), STATE_DONE);
    assert_eq!(names(&f.dest), vec!["a.bin", "y.pdf"], "copied once");
    assert_eq!(active_run(&e, &f.journal, 5), None);
    // free again once it ended
    let third = preview(&r);
    let id3 = execute(&e, &r, &third, &f.journal, 43).unwrap();
    assert_eq!(wait(&e, id3), STATE_DONE);
}

/// An arrival burst while a manual run of the same rule goes: the burst
/// waits for it and then runs once; nothing is copied twice.
#[test]
fn s2_an_arrival_burst_waits_for_the_running_manual_run() {
    let f = fx();
    std::fs::write(f.src.join("a.bin"), vec![1u8; 32 * 1024 * 1024]).unwrap();
    std::fs::write(f.src.join("y.pdf"), b"y").unwrap();
    let mut r = rule(7, &s(&f.src), &s(&f.dest), true, ConflictPolicy::RenameSuffix);
    r.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 200, settle_checks: 2 });
    let e = engine();
    let w = watch_rule(e.clone(), r.clone(), f.journal.clone()).unwrap();
    let t0 = Instant::now();
    while !w.status().ready && t0.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    let manual = preview(&r);
    let id = execute(&e, &r, &manual, &f.journal, 50).unwrap();
    e.pause(id);
    std::fs::write(f.src.join("z.txt"), b"arrived").unwrap();
    std::thread::sleep(Duration::from_millis(2500));
    assert!(!f.dest.join("z.txt").exists(), "waits for the manual run");
    e.resume(id);
    assert_eq!(wait(&e, id), STATE_DONE);
    let t0 = Instant::now();
    while !f.dest.join("z.txt").exists() && t0.elapsed() < Duration::from_secs(15) {
        std::thread::sleep(Duration::from_millis(50));
    }
    std::thread::sleep(Duration::from_millis(1500));
    drop(w);
    assert_eq!(names(&f.dest), vec!["a.bin", "y.pdf", "z.txt"], "each file once");
}

// ---------------------------------------------------------------------------
// G1 (2026-12-16): the interim gate is gone — every run (nobody watching or
// by hand) replaces with Copy and across volumes again, through the engine's
// no-replace publish (M2) and the source re-check (S1).

/// Copy + Replace: replaced, the old file kept in the trash; a plain copy
/// beside it still runs.  Nothing is "held".
#[test]
fn g1_a_copy_replaces_again() {
    let f = fx();
    std::fs::write(f.src.join("a.pdf"), b"new").unwrap();
    std::fs::write(f.src.join("b.pdf"), b"plain").unwrap();
    std::fs::write(f.dest.join("a.pdf"), b"old").unwrap();
    let r = rule(8, &s(&f.src), &s(&f.dest), true, ConflictPolicy::Overwrite);
    let e = engine();
    let id = execute_keep(&e, &r, &preview(&r), &f.journal, 60, Some(&f.keep)).unwrap();
    assert_eq!(wait(&e, id), STATE_DONE);
    assert_eq!(std::fs::read(f.dest.join("a.pdf")).unwrap(), b"new", "replaced");
    assert_eq!(std::fs::read(f.keep.join("60").join("a.pdf")).unwrap(), b"old", "old file kept");
    assert_eq!(std::fs::read(f.dest.join("b.pdf")).unwrap(), b"plain");
    assert_eq!(std::fs::read(f.src.join("a.pdf")).unwrap(), b"new", "a copy keeps its source");
    let runs = journal_runs(&f.journal).unwrap();
    assert_eq!((runs[0].done, runs[0].replaced, runs[0].held), (2, 1, 0), "{runs:?}");
}

/// Move + Replace to another volume (tmpfs -> the build disk): replaced,
/// the old file kept in that volume's trash, the source gone.
#[test]
fn g1_a_cross_volume_move_replaces_again() {
    let f = fx();
    let far = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    use std::os::unix::fs::MetadataExt;
    if std::fs::metadata(far.path()).unwrap().dev() == std::fs::metadata(f.t.path()).unwrap().dev() {
        eprintln!("no second volume here; skipped");
        return;
    }
    let out = far.path().join("out");
    let keep = far.path().join("trash");
    std::fs::create_dir_all(&out).unwrap();
    std::fs::write(f.src.join("c.pdf"), b"new c").unwrap();
    std::fs::write(out.join("c.pdf"), b"old c").unwrap();
    let r = rule(10, &s(&f.src), &s(&out), false, ConflictPolicy::Overwrite);
    let e = engine();
    let id = execute_keep(&e, &r, &preview(&r), &f.journal, 71, Some(&keep)).unwrap();
    assert_eq!(wait(&e, id), STATE_DONE);
    assert_eq!(std::fs::read(out.join("c.pdf")).unwrap(), b"new c", "replaced");
    assert_eq!(std::fs::read(keep.join("71").join("c.pdf")).unwrap(), b"old c");
    assert!(!f.src.join("c.pdf").exists());
    let runs = journal_runs(&f.journal).unwrap();
    assert_eq!((runs[0].done, runs[0].replaced, runs[0].held), (1, 1, 0), "{runs:?}");
}

/// A journal an older build wrote with the gate's "held" lines still counts
/// them (history shows what those runs did).
#[test]
fn g1_old_held_lines_are_still_counted() {
    let f = fx();
    let mut text = serde_json::json!({"Start": {"run_id": 5, "rule_id": 1, "rule_name": "r",
        "dest_roots": [s(&f.dest)], "created_dirs": []}})
    .to_string();
    text += "\n";
    text += &serde_json::json!({"Done": {"run_id": 5, "op": "copy", "kept": null, "src": s(&f.src.join("a")),
        "dst": s(&f.dest.join("a")), "outcome": "skipped", "error": HELD_FOR_ENGINE_FIX,
        "size": null, "mtime_ns": null, "key": null}})
    .to_string();
    text += "\n";
    std::fs::write(&f.journal, text).unwrap();
    let runs = journal_runs(&f.journal).unwrap();
    assert_eq!((runs[0].skipped, runs[0].held), (1, 1), "{runs:?}");
}

// ---------------------------------------------------------------------------
// Nit: zero-byte files; the reviewer's missing growing-file test

/// A zero-byte file is "not ready": it is not due in the busy loop, does
/// not keep the tracker busy, is looked at again with a growing backoff and
/// dropped after the maximum wait; written to, it settles normally.
#[test]
fn nit_a_zero_byte_file_backs_off_and_is_dropped() {
    let t0 = SystemTime::now();
    let mut tr = ArrivalTracker::new(Duration::from_millis(400), Duration::from_millis(200));
    tr.empty_max = Duration::from_secs(6);
    assert!(tr.on_change("/x/empty.pdf", t0));
    let mut at = t0 + Duration::from_millis(400);
    let mut checks = 0;
    let mut last_gap = Duration::ZERO;
    while at < t0 + Duration::from_secs(10) {
        if tr.due(at).is_empty() {
            at += Duration::from_millis(50);
            continue;
        }
        assert!(!tr.confirm("/x/empty.pdf", at, 0, Some(1), None));
        checks += 1;
        assert!(tr.is_idle(), "a zero-byte file does not hold a batch up");
        if let Some(next) = tr.next_wake() {
            let gap = next.duration_since(at).unwrap();
            assert!(gap >= last_gap, "backoff grows");
            last_gap = gap;
        }
        at += Duration::from_millis(50);
    }
    assert!(checks <= 8, "a few looks, not a 150 ms loop: {checks}");
    assert!(tr.due(at).is_empty() && tr.next_wake().is_none(), "dropped after the maximum wait");
    // the same file written to later is an ordinary arrival again
    assert!(tr.on_change("/x/empty.pdf", at));
    let t1 = at + Duration::from_millis(400);
    assert!(!tr.confirm("/x/empty.pdf", t1, 5, Some(2), None));
    assert!(tr.confirm("/x/empty.pdf", t1 + Duration::from_millis(250), 5, Some(2), None));
}

fn wait_for(p: &Path, secs: u64) -> bool {
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(secs) {
        if p.exists() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    false
}

fn arrival_rule(f: &Fx, quiet_ms: u32) -> (JobEngine, RuleWatcher) {
    let mut r = rule(11, &s(&f.src), &s(&f.dest), false, ConflictPolicy::Skip);
    r.triggers.on_arrival = Some(ArrivalCfg { quiet_ms, settle_checks: 2 });
    let e = engine();
    let w = watch_rule(e.clone(), r, f.journal.clone()).unwrap();
    let t0 = Instant::now();
    while !w.status().ready && t0.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(10));
    }
    (e, w)
}

/// An empty file lying in the source does not make the burst wait for the
/// maximum (6 s here): the real file is sorted once the rule is quiet.
#[test]
fn nit_a_zero_byte_file_does_not_hold_the_batch_up() {
    let f = fx();
    let (_e, w) = arrival_rule(&f, 400);
    std::fs::write(f.src.join("empty.pdf"), b"").unwrap();
    let t0 = Instant::now();
    std::fs::write(f.src.join("real.pdf"), b"content").unwrap();
    assert!(wait_for(&f.dest.join("real.pdf"), 10));
    let took = t0.elapsed();
    drop(w);
    assert!(took < Duration::from_millis(4000), "sorted after {took:?} (the 6 s maximum would mean held up)");
    assert!(f.src.join("empty.pdf").exists(), "the empty file is left alone");
}

/// A writer that pauses for longer than the quiet time: the half-written
/// file settles and is moved (a rename on one volume) while the writer
/// waits; the writer's later bytes land in the moved file, so the sorted
/// file ends up whole and nothing is left behind.  (A Copy rule or a
/// cross-volume move would sort the half file — see MISSING.md, S1.)
#[test]
fn a_growing_file_with_a_multi_second_pause_ends_up_whole() {
    use std::io::Write;
    let f = fx();
    let (_e, w) = arrival_rule(&f, 400);
    let mut file = std::fs::File::create(f.src.join("slow.bin")).unwrap();
    file.write_all(&[1u8; 4096]).unwrap();
    file.sync_all().unwrap();
    std::thread::sleep(Duration::from_millis(3000));
    file.write_all(&[2u8; 4096]).unwrap();
    file.sync_all().unwrap();
    drop(file);
    std::thread::sleep(Duration::from_millis(2500));
    drop(w);
    let got = std::fs::read(f.dest.join("slow.bin")).unwrap();
    assert_eq!(got.len(), 8192, "whole");
    assert!(got[..4096].iter().all(|b| *b == 1) && got[4096..].iter().all(|b| *b == 2));
    assert!(!f.src.join("slow.bin").exists());
}
