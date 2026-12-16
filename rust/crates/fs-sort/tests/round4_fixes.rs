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
