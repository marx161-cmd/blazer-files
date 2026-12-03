//! Review-19 R19-5 (run ids per journal) and the step-4 history API
//! (`allocate_run_id`, `journal_runs`) the sorter UI lists and undoes from.

use std::collections::{HashMap, HashSet};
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

fn move_rule(id: u64, src: &str, dest: &str) -> SortRule {
    SortRule {
        id,
        name: format!("r{id}"),
        enabled: true,
        sources: vec![SourceSpec { path: src.into(), recursive: false, max_depth: 32 }],
        action: Action::Move {
            dest: DestSpec { root: dest.into(), template: String::new(), mirror_source_subdirs: false },
        },
        matcher: Matcher::default(),
        conflict: ConflictPolicy::RenameSuffix,
        triggers: Triggers::default(),
        schema_version: 1,
    }
}

fn run_once(engine: &JobEngine, r: &SortRule, journal: &Path) -> u64 {
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now() + Duration::from_secs(1);
    let listing = list_rule_files(&backend, r, now, &cx).unwrap();
    let p = plan(r, &listing, &DiskDestView, now).unwrap();
    let run_id = allocate_run_id(journal);
    let id = execute(engine, r, &p, journal, run_id).unwrap();
    assert_eq!(wait(engine, id), STATE_DONE);
    run_id
}

#[test]
fn run_ids_grow_past_the_journal_and_the_clock() {
    let t = tempfile::tempdir().unwrap();
    let journal = t.path().join("j.jsonl");
    let a = allocate_run_id(&journal);
    let b = allocate_run_id(&journal);
    assert!(b > a);
    // An id far in the future already in the journal is respected.
    let future = a + 10_000_000;
    std::fs::write(
        &journal,
        format!("{{\"Start\":{{\"run_id\":{future},\"rule_id\":1,\"rule_name\":\"x\",\"dest_roots\":[],\"created_dirs\":[]}}}}\n"),
    )
    .unwrap();
    assert!(allocate_run_id(&journal) > future);
    // A different journal has its own sequence (still clock-based).
    let other = allocate_run_id(&t.path().join("other.jsonl"));
    assert!(other >= a);
}

#[test]
fn history_lists_runs_newest_first_and_counts_undo() {
    let t = tempfile::tempdir().unwrap();
    let src = t.path().join("Download");
    let dest = t.path().join("Sorted");
    std::fs::create_dir_all(&src).unwrap();
    let journal = t.path().join("j.jsonl");
    assert!(journal_runs(&journal).unwrap().is_empty(), "no journal = empty history");
    let engine = engine();
    let rule = move_rule(7, &s(&src), &s(&dest));
    std::fs::write(src.join("a.pdf"), b"a").unwrap();
    std::fs::write(src.join("b.pdf"), b"b").unwrap();
    let first = run_once(&engine, &rule, &journal);
    std::fs::write(src.join("c.pdf"), b"c").unwrap();
    let second = run_once(&engine, &rule, &journal);
    let runs = journal_runs(&journal).unwrap();
    assert_eq!(runs.iter().map(|r| r.run_id).collect::<Vec<_>>(), vec![second, first]);
    assert_eq!((runs[1].done, runs[1].undone, runs[1].rule_id), (2, 0, 7));
    assert_eq!(runs[1].rule_name, "r7");
    assert_eq!(runs[1].op, "move");

    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), first).unwrap();
    assert_eq!(rep.restored, 2);
    assert_eq!(names(&src), vec!["a.pdf", "b.pdf"]);
    let runs = journal_runs(&journal).unwrap();
    assert_eq!((runs[1].done, runs[1].undone), (2, 2));
    assert_eq!((runs[0].done, runs[0].undone), (1, 0));
    // A torn line is skipped, never fatal.
    let mut text = std::fs::read_to_string(&journal).unwrap();
    text.push_str("{\"Done\":{\"run_id\":");
    std::fs::write(&journal, text).unwrap();
    assert_eq!(journal_runs(&journal).unwrap().len(), 2);
}

/// R19-5: two sort-on-arrival rules on one journal never share a run id, and
/// undo of one rule's run leaves the other rule's files where they are.
#[test]
fn two_arrival_rules_on_one_journal_keep_their_runs_apart() {
    let t = tempfile::tempdir().unwrap();
    let journal = t.path().join("journal.jsonl");
    let mk = |n: &str| {
        let s = t.path().join(format!("{n}-in"));
        let d = t.path().join(format!("{n}-out"));
        std::fs::create_dir_all(&s).unwrap();
        (s, d)
    };
    let (sa, da) = mk("A");
    let (sb, db) = mk("B");
    let mut ra = move_rule(1, &s(&sa), &s(&da));
    ra.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 150, settle_checks: 2 });
    let mut rb = move_rule(2, &s(&sb), &s(&db));
    rb.triggers.on_arrival = Some(ArrivalCfg { quiet_ms: 150, settle_checks: 2 });
    let ga = watch_rule(engine(), ra, journal.clone()).unwrap();
    let gb = watch_rule(engine(), rb, journal.clone()).unwrap();
    std::thread::sleep(Duration::from_millis(300));
    for i in 0..20 {
        std::fs::write(sa.join(format!("a{i:02}.pdf")), b"rule A file").unwrap();
    }
    std::fs::write(sb.join("b.pdf"), b"rule B file").unwrap();
    let t0 = Instant::now();
    while t0.elapsed() < Duration::from_secs(30) {
        if names(&da).len() == 20 && names(&db).len() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    std::thread::sleep(Duration::from_millis(500));
    drop(ga);
    drop(gb);
    assert_eq!(names(&da).len(), 20);
    assert_eq!(names(&db), vec!["b.pdf"]);

    let mut ids: HashMap<u64, Vec<u64>> = HashMap::new();
    for r in journal_runs(&journal).unwrap() {
        ids.entry(r.run_id).or_default().push(r.rule_id);
    }
    let text = std::fs::read_to_string(&journal).unwrap();
    let mut starts: HashSet<u64> = HashSet::new();
    for l in text.lines() {
        let v: serde_json::Value = serde_json::from_str(l).unwrap();
        if let Some(st) = v.get("Start") {
            assert!(starts.insert(st["run_id"].as_u64().unwrap()), "run id reused: {l}");
        }
    }
    let b_run = journal_runs(&journal).unwrap().into_iter().find(|r| r.rule_id == 2).unwrap().run_id;
    let backend = LocalBackend::new();
    let token = CancelToken::new();
    let rep = undo(&journal, &backend, &OpCtx::new(&token), b_run).unwrap();
    assert_eq!(rep.restored, 1);
    assert_eq!(names(&sb), vec!["b.pdf"]);
    assert!(names(&sa).is_empty(), "undo of rule B touched rule A: {:?}", names(&sa));
    assert_eq!(names(&da).len(), 20);
}
