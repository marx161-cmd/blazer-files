//! The sorter (step 4): rule JSON in, plan / run / history / undo out.
//!
//! A rule travels as `fs_sort::SortRule`'s own serde JSON (the Kotlin side
//! writes exactly that shape, `logic/SortRules.kt`), so there is one rule model
//! and Rust validates it.  Answers are small JSON objects; a plan's item list is
//! capped at [`PLAN_ITEMS_SHOWN`] while its counts are complete.
//!
//! The sorter works on local paths only (`fs_sort::execute` builds local
//! locations), through the context's own job engine, so a run shows up in the
//! app's job list with progress, pause and cancel like any copy.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use fs_backend::{CancelToken, OpCtx};
use fs_sort::{ConflictOutcome, DiskDestView, SortRule};
use fs_types::{FsError, FsErrorKind, RootSpec};
use serde_json::{json, Value};

use crate::ctx::Ctx;

/// How many planned items a preview carries (the counts are always complete).
pub const PLAN_ITEMS_SHOWN: usize = 400;

pub fn parse_rule(text: &[u8]) -> Result<SortRule, FsError> {
    serde_json::from_slice::<SortRule>(text).map_err(|e| {
        FsError::with_message(FsErrorKind::InvalidName, format!("rule: {e}"))
    })
}

/// The validation errors of a rule (empty = valid).
pub fn validate(rule: &SortRule) -> Vec<String> {
    fs_sort::validate(rule).into_iter().map(|e| e.0).collect()
}

/// A Delete rule never removes anything: its files move into a trash root,
/// `<run id>/` below it — one root per source, index-aligned with
/// `rule.sources`.  With no root given each source's root is its own volume's
/// (`<volume>/.blazer-trash`, `fs_sort::volume_trash`), so every move is a
/// plain rename, also for a rule with sources on internal storage and an SD
/// card; each root gets a `.nomedia` file.  A root given (tests) serves all.
fn trash_for(rule: &SortRule, trash: Option<&Path>) -> Result<Option<Vec<PathBuf>>, FsError> {
    if !matches!(rule.action, fs_sort::Action::Delete) {
        return Ok(None);
    }
    let roots = match trash {
        Some(t) if t.is_absolute() => {
            fs_sort::prepare_trash(t)?;
            vec![t.to_path_buf(); rule.sources.len().max(1)]
        }
        Some(_) => return Err(FsError::invalid_name("the trash folder must be absolute")),
        None => fs_sort::trash_roots_for(rule, &|p: &str| fs_sort::volume_trash(p))?,
    };
    Ok(Some(roots))
}

/// Each root's run folder (`<root>/<name>`), per source.
fn run_dirs(roots: &[PathBuf], name: &str) -> Vec<String> {
    roots.iter().map(|r| r.join(name).to_string_lossy().into_owned()).collect()
}

/// The distinct roots of a per-source list.
fn distinct(roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = Vec::new();
    for r in roots {
        if !out.contains(r) {
            out.push(r.clone());
        }
    }
    out
}

/// The trash of every volume the journal's Delete runs used (including an
/// old in-app trash): `action` 0 = usage, 1 = Empty trash (all runs, for
/// good), 2 = expiry (runs older than 30 days; never a run folder that holds
/// the only copy of a file kept aside for an item that did not complete,
/// `fs_sort::expire_journal_trash`).  JSON `{files, bytes, removed}`.
pub fn trash_json(journal: &Path, action: i32) -> Result<Value, FsError> {
    let roots = fs_sort::trash_roots_from_journal(journal);
    let removed = match action {
        0 => 0,
        1 => fs_sort::expire_trash(&roots, SystemTime::now(), None),
        2 => fs_sort::expire_journal_trash(journal, SystemTime::now(), fs_sort::TRASH_MAX_AGE),
        _ => return Err(FsError::invalid_name("unknown trash action")),
    };
    let (files, bytes) = fs_sort::trash_usage(&roots);
    Ok(json!({ "files": files, "bytes": bytes, "removed": removed, "roots": roots.len() }))
}

/// List and plan.  `trash_run` is the run's own trash folder of each source
/// for a Delete rule (`<root>/<run id>`), None otherwise.
fn listing_and_plan(ctx: &Ctx, rule: &SortRule, trash_run: Option<&[String]>) -> Result<fs_sort::Plan, FsError> {
    listing_and_plan_for(ctx, rule, trash_run, None)
}

/// As [`listing_and_plan`]; with a journal, an on-arrival rule leaves out the
/// files an undo put back unchanged (`fs_sort::undone_files`), so its
/// catch-up run does not undo the undo.
fn listing_and_plan_for(
    ctx: &Ctx,
    rule: &SortRule,
    trash_run: Option<&[String]>,
    journal: Option<&Path>,
) -> Result<fs_sort::Plan, FsError> {
    plan_with(&ctx.registry, rule, trash_run, journal)
}

fn plan_with(
    registry: &fs_backend::Registry,
    rule: &SortRule,
    trash_run: Option<&[String]>,
    journal: Option<&Path>,
) -> Result<fs_sort::Plan, FsError> {
    let backend = registry.require(&RootSpec::Local)?;
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now();
    let mut listing = fs_sort::list_rule_files(backend.as_ref(), rule, now, &cx)?;
    // Rules that run by themselves leave files undone by hand alone (else
    // the next run would sort them straight back).
    let by_itself = rule.triggers.on_arrival.is_some() || rule.triggers.schedule.is_some();
    if let (Some(j), true) = (journal, by_itself) {
        listing = fs_sort::drop_undone(listing, &fs_sort::undone_files(j));
    }
    match trash_run {
        Some(t) => fs_sort::plan_to_trashes(rule, &listing, &DiskDestView, now, t),
        None => fs_sort::plan(rule, &listing, &DiskDestView, now),
    }
    .map_err(|e| FsError::with_message(FsErrorKind::InvalidName, e.0))
}

/// A dry run.  `{"errors":[…]}` for an invalid rule; otherwise the counts and
/// up to [`PLAN_ITEMS_SHOWN`] items `{src,dst,size,outcome}` where outcome is
/// `move`/`copy`/`trash`, `replace` or `skip`.  A Delete rule's preview shows
/// where each file would go in the trash (`trash/next/…`).
pub fn plan_json(ctx: &Ctx, rule: &SortRule, trash: Option<&Path>) -> Result<Value, FsError> {
    let errors = validate(rule);
    if !errors.is_empty() {
        return Ok(json!({ "errors": errors }));
    }
    let trash_run = trash_for(rule, trash)?.map(|t| run_dirs(&t, "next"));
    let p = listing_and_plan(ctx, rule, trash_run.as_deref())?;
    Ok(plan_value(rule, &p, PLAN_ITEMS_SHOWN))
}

/// Plan afresh and start the run as one job.  Returns the job id, or 0 when
/// the plan has nothing to do (no job, no journal entry — the background
/// catch-up scan relies on that); the run id comes from the journal's
/// allocator (R19-5).  A Delete rule goes to `trash/<run id>/`.
pub fn run(ctx: &Ctx, rule: &SortRule, journal: &Path, trash: Option<&Path>) -> Result<u64, FsError> {
    run_with_id(ctx, rule, journal, trash).map(|(job, _)| job)
}

/// [`run`], also returning the run id (0 with job 0).
fn run_with_id(ctx: &Ctx, rule: &SortRule, journal: &Path, trash: Option<&Path>) -> Result<(u64, u64), FsError> {
    run_parts(&ctx.registry, &ctx.engine, rule, journal, trash)
}

fn run_parts(
    registry: &fs_backend::Registry,
    engine: &fs_jobs::JobEngine,
    rule: &SortRule,
    journal: &Path,
    trash: Option<&Path>,
) -> Result<(u64, u64), FsError> {
    let errors = validate(rule);
    if let Some(first) = errors.first() {
        return Err(FsError::invalid_name(first));
    }
    let trash = trash_for(rule, trash)?;
    if let Some(dir) = journal.parent() {
        std::fs::create_dir_all(dir).map_err(|e| FsError::from_io(&e, None))?;
    }
    // S2: the rule's run is going — refused before any listing (the run
    // itself checks again, `fs_sort::execute`)
    if fs_sort::active_run(engine, journal, rule.id).is_some() {
        return Err(busy(rule));
    }
    let run_id = fs_sort::allocate_run_id(journal);
    let trash_run = trash.map(|t| run_dirs(&t, &run_id.to_string()));
    let p = plan_with(registry, rule, trash_run.as_deref(), Some(journal))?;
    let acts = p
        .items
        .iter()
        .filter(|i| !matches!(i.conflict, ConflictOutcome::Skip(_)))
        .count();
    if acts == 0 {
        return Ok((0, 0));
    }
    let job = fs_sort::execute(engine, rule, &p, journal, run_id)?;
    Ok((job, run_id))
}

fn busy(rule: &SortRule) -> FsError {
    FsError::with_message(
        FsErrorKind::Busy,
        format!("“{}” is already running; try again when it has finished", rule.name),
    )
}

/// A run started in the background (`trigger`: 1 catch-up, 2 schedule):
/// as [`run`], and its result is reported through [`events_wait`] once the
/// job ends.
///
/// S2: while another run of the rule is going (an arrival burst, a manual
/// run, the catch-up) the request is not dropped: it waits for that run on
/// its own thread and then runs ONCE (answer 0: nothing started now).
pub fn run_reported(ctx: &Ctx, rule: &SortRule, journal: &Path, trash: Option<&Path>, trigger: i32) -> Result<u64, FsError> {
    let what = match trigger {
        2 => "schedule",
        _ => "catch-up",
    };
    match run_parts(&ctx.registry, &ctx.engine, rule, journal, trash) {
        Ok((job, run_id)) => {
            if job > 0 {
                report_when_done(ctx.engine.clone(), job, run_id, rule.id, journal.to_path_buf(), what);
            }
            Ok(job)
        }
        Err(e) if fs_sort::is_busy(&e) => {
            requeue_once(ctx, rule.clone(), journal.to_path_buf(), trash.map(Path::to_path_buf), what);
            Ok(0)
        }
        Err(e) => Err(e),
    }
}

/// Waits (a check every 500 ms) for the rule's running job to end, then runs
/// the rule once more and reports it; a second busy answer drops it (the
/// next catch-up or slot covers it).
fn requeue_once(ctx: &Ctx, rule: SortRule, journal: PathBuf, trash: Option<PathBuf>, what: &'static str) {
    let engine = ctx.engine.clone();
    let registry = std::sync::Arc::clone(&ctx.registry);
    let _ = std::thread::Builder::new().name("blazer-sort-requeue".into()).spawn(move || {
        while fs_sort::active_run(&engine, &journal, rule.id).is_some() {
            std::thread::sleep(Duration::from_millis(500));
        }
        if let Ok((job, run_id)) = run_parts(&registry, &engine, &rule, &journal, trash.as_deref()) {
            if job > 0 {
                report_when_done(engine.clone(), job, run_id, rule.id, journal.clone(), what);
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Finished background runs, for the per-run notification.

/// Most finished runs kept until the app reads them (the oldest go first).
const EVENTS_KEPT: usize = 64;

struct Events {
    queue: std::collections::VecDeque<Value>,
    /// Bumped by [`events_interrupt`]: every waiter returns.
    generation: u64,
}

fn events() -> &'static (Mutex<Events>, std::sync::Condvar) {
    static E: OnceLock<(Mutex<Events>, std::sync::Condvar)> = OnceLock::new();
    E.get_or_init(|| {
        (Mutex::new(Events { queue: std::collections::VecDeque::new(), generation: 0 }), std::sync::Condvar::new())
    })
}

fn push_event(v: Value) {
    let (m, cv) = events();
    let mut e = m.lock().unwrap_or_else(|e| e.into_inner());
    while e.queue.len() >= EVENTS_KEPT {
        e.queue.pop_front();
    }
    e.queue.push_back(v);
    cv.notify_all();
}

/// Waits for the job of a background run to end (a check every 300 ms while
/// it runs; the run's own thread, no wake-ups once it ended), then reports
/// the run as the journal has it: `{rule_id, rule_name, run_id, job, op,
/// done, failed, skipped, replaced, trigger}`.  A run that did nothing is
/// not reported.
pub fn report_when_done(engine: fs_jobs::JobEngine, job: u64, run_id: u64, rule_id: u64, journal: PathBuf, trigger: &str) {
    let trigger = trigger.to_string();
    let _ = std::thread::Builder::new().name("blazer-sort-report".into()).spawn(move || {
        use fs_types::wire::{STATE_CANCELLED, STATE_DONE, STATE_FAILED};
        loop {
            match engine.state(job) {
                Some(STATE_DONE | STATE_FAILED | STATE_CANCELLED) | None => break,
                _ => std::thread::sleep(Duration::from_millis(300)),
            }
        }
        let Ok(runs) = fs_sort::journal_runs(&journal) else { return };
        let Some(r) = runs.into_iter().find(|r| r.run_id == run_id) else { return };
        if r.done == 0 && r.failed == 0 && r.kept_aside == 0 && r.held == 0 {
            return;
        }
        push_event(json!({
            "rule_id": rule_id,
            "rule_name": r.rule_name,
            "run_id": run_id,
            "job": job,
            "op": r.op,
            "done": r.done,
            "failed": r.failed,
            "skipped": r.skipped,
            "replaced": r.replaced,
            "kept_aside": r.kept_aside,
            "held": r.held,
            "trigger": trigger,
        }));
    });
}

/// The background runs finished since the last call (JSON array, oldest
/// first).  Blocks until there is one, `timeout_ms` passes (0 = no limit)
/// or [`events_interrupt`] is called; then `[]`.
pub fn events_wait(timeout_ms: u64) -> Value {
    let (m, cv) = events();
    let mut e = m.lock().unwrap_or_else(|e| e.into_inner());
    let gen = e.generation;
    let deadline = (timeout_ms > 0).then(|| Instant::now() + Duration::from_millis(timeout_ms));
    while e.queue.is_empty() && e.generation == gen {
        match deadline {
            None => e = cv.wait(e).unwrap_or_else(|e| e.into_inner()),
            Some(d) => {
                let left = d.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    break;
                }
                e = cv.wait_timeout(e, left).unwrap_or_else(|e| e.into_inner()).0;
            }
        }
    }
    Value::Array(e.queue.drain(..).collect())
}

/// Wakes every [`events_wait`] (the service is stopping).
pub fn events_interrupt() {
    let (m, cv) = events();
    m.lock().unwrap_or_else(|e| e.into_inner()).generation += 1;
    cv.notify_all();
}

// ---------------------------------------------------------------------------
// Preview, then run exactly that preview.

/// A previewed plan stays runnable this long.
pub const PREVIEW_TTL: Duration = Duration::from_secs(30 * 60);
/// At most this many previews are kept (the oldest goes first).
const PREVIEWS_KEPT: usize = 16;
/// ...and at most this many planned items in all of them (a preview of a huge
/// tree holds every item); the newest preview is always kept.
pub const PREVIEW_ITEMS_KEPT: usize = 100_000;
/// How many stale paths a run-of-a-preview answer names.
const STALE_NAMED: usize = 50;

struct Preview {
    rule: SortRule,
    plan: fs_sort::Plan,
    /// Delete rules: the trash root of each source; the plan points at
    /// `<root>/next`.
    trash_roots: Option<Vec<PathBuf>>,
    made: Instant,
}

fn previews() -> &'static Mutex<HashMap<u64, Preview>> {
    static P: OnceLock<Mutex<HashMap<u64, Preview>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_PREVIEW: AtomicU64 = AtomicU64::new(1);

/// Drops the oldest previews until one more (of `new_items` items) fits in
/// `max_count` previews and `max_items` items in all; the new one always fits.
fn make_room(map: &mut HashMap<u64, Preview>, new_items: usize, max_count: usize, max_items: usize) {
    while map.len() >= max_count
        || (!map.is_empty() && map.values().map(|pv| pv.plan.items.len()).sum::<usize>() + new_items > max_items)
    {
        let Some(oldest) = map.iter().min_by_key(|(_, pv)| pv.made).map(|(k, _)| *k) else { break };
        map.remove(&oldest);
    }
}

/// The JSON of a plan: counts, every item `{src,dst,size,outcome}` (or the
/// first `cap`), outcome `move`/`copy`/`trash`, `replace` or `skip`.
fn plan_value(rule: &SortRule, p: &fs_sort::Plan, cap: usize) -> Value {
    let verb = match rule.action {
        fs_sort::Action::Move { .. } => "move",
        fs_sort::Action::Copy { .. } => "copy",
        fs_sort::Action::Delete => "trash",
    };
    let (mut proceed, mut replace, mut skip) = (0usize, 0usize, 0usize);
    let mut items = Vec::new();
    for it in &p.items {
        let outcome = match it.conflict {
            ConflictOutcome::Proceed(_) => {
                proceed += 1;
                verb
            }
            ConflictOutcome::Overwrite(_) => {
                replace += 1;
                "replace"
            }
            ConflictOutcome::Skip(_) => {
                skip += 1;
                "skip"
            }
        };
        if items.len() < cap {
            items.push(json!({ "src": it.src, "dst": it.dst, "size": it.size, "outcome": outcome }));
        }
    }
    json!({
        "errors": [],
        "total": p.items.len(),
        "proceed": proceed,
        "replace": replace,
        "skip": skip,
        "rejected": p.rejected.len(),
        "warnings": p.warnings,
        "created_dirs": p.created_dirs,
        "items": items,
    })
}

/// Overlap warnings for saving `rule` next to `others` (a JSON array of
/// rules; the disabled ones and `rule`'s own id are ignored):
/// `[{rule_id, rule_name, kind, certain, why}]`, see `fs_sort::overlaps`.
pub fn overlaps_json(rule: &SortRule, others: &[u8]) -> Result<Value, FsError> {
    let others: Vec<SortRule> = serde_json::from_slice(others)
        .map_err(|e| FsError::with_message(FsErrorKind::InvalidName, format!("rules: {e}")))?;
    serde_json::to_value(fs_sort::overlaps(rule, &others))
        .map_err(|e| FsError::with_message(FsErrorKind::Internal, e.to_string()))
}

/// Validation only (no listing): `{"errors":[…]}`.
pub fn validate_json(rule: &SortRule) -> Value {
    json!({ "errors": validate(rule) })
}

/// A preview the Run button can execute as it is: like [`plan_json`] but
/// with EVERY item, the files an undo put back left out for an on-arrival
/// rule (as a run does), and a `plan_id` for [`run_preview`].  The plan is
/// kept for [`PREVIEW_TTL`].
pub fn preview_json(ctx: &Ctx, rule: &SortRule, journal: &Path, trash: Option<&Path>) -> Result<Value, FsError> {
    let errors = validate(rule);
    if !errors.is_empty() {
        return Ok(json!({ "errors": errors }));
    }
    let trash_roots = trash_for(rule, trash)?;
    let next = trash_roots.as_ref().map(|t| run_dirs(t, "next"));
    let p = listing_and_plan_for(ctx, rule, next.as_deref(), Some(journal))?;
    let mut v = plan_value(rule, &p, usize::MAX);
    let id = NEXT_PREVIEW.fetch_add(1, Ordering::SeqCst);
    let mut map = previews().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, pv| pv.made.elapsed() < PREVIEW_TTL);
    make_room(&mut map, p.items.len(), PREVIEWS_KEPT, PREVIEW_ITEMS_KEPT);
    map.insert(id, Preview { rule: rule.clone(), plan: p, trash_roots, made: Instant::now() });
    v["plan_id"] = json!(id);
    Ok(v)
}

/// Run exactly the plan a [`preview_json`] showed.  The rule must be the one
/// previewed (else an error: preview again); each file must still have the
/// size and mtime it had then, else it is left out and named in `stale`.
/// Answer `{job, stale_count, stale:[first 50 paths]}`; job 0 = nothing left
/// to do.  The preview is used up.  A Delete plan is moved from the
/// placeholder `trash/next` to its run's own `trash/<run id>`.
pub fn run_preview(ctx: &Ctx, plan_id: u64, rule: &SortRule, journal: &Path) -> Result<Value, FsError> {
    let errors = validate(rule);
    if let Some(first) = errors.first() {
        return Err(FsError::invalid_name(first));
    }
    // S2: refused while the rule runs; the preview stays for a later Run
    if fs_sort::active_run(&ctx.engine, journal, rule.id).is_some() {
        return Err(busy(rule));
    }
    let pv = previews().lock().unwrap_or_else(|e| e.into_inner()).remove(&plan_id);
    let Some(pv) = pv.filter(|pv| pv.made.elapsed() < PREVIEW_TTL) else {
        return Err(FsError::with_message(FsErrorKind::NotFound, "the preview has expired; preview again"));
    };
    if pv.rule != *rule {
        return Err(FsError::with_message(FsErrorKind::InvalidName, "the rule changed since the preview; preview again"));
    }
    if let Some(dir) = journal.parent() {
        std::fs::create_dir_all(dir).map_err(|e| FsError::from_io(&e, None))?;
    }
    let mut p = pv.plan;
    let run_id = fs_sort::allocate_run_id(journal);
    if let Some(roots) = &pv.trash_roots {
        for root in distinct(roots) {
            fs_sort::prepare_trash(&root)?;
            fs_sort::rebase_trash(
                &mut p,
                &root.join("next").to_string_lossy(),
                &root.join(run_id.to_string()).to_string_lossy(),
            );
        }
    }
    let stale = fs_sort::drop_stale(&mut p);
    let acts = p.items.iter().filter(|i| !matches!(i.conflict, ConflictOutcome::Skip(_))).count();
    let job = if acts == 0 { 0 } else { fs_sort::execute(&ctx.engine, rule, &p, journal, run_id)? };
    Ok(json!({
        "job": job,
        "stale_count": stale.len(),
        "stale": stale.iter().take(STALE_NAMED).collect::<Vec<_>>(),
    }))
}

/// Drops journal runs older than 90 days (never one whose trash still
/// exists); the number of runs dropped.  First (service start, History) the
/// files an interrupted run kept aside go back to their names
/// (`fs_sort::recover_kept`).
pub fn prune(journal: &Path) -> Result<usize, FsError> {
    // a file left in the trash is counted in its run's History line
    let _ = fs_sort::recover_kept(journal);
    fs_sort::prune_journal(journal, SystemTime::now(), fs_sort::JOURNAL_MAX_AGE)
}

// ---------------------------------------------------------------------------
// Sort on arrival: one watcher per rule, kept here by id until stopped.

/// Watch id -> (the engine of the context that started it, the watcher).
type Watchers = HashMap<u64, (fs_jobs::JobEngine, fs_sort::RuleWatcher)>;

fn watchers() -> &'static Mutex<Watchers> {
    static W: OnceLock<Mutex<Watchers>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The context that owns `engine` is being freed: stop (and join) every
/// watcher it started, so none outlives it holding a shut-down engine.
/// Returns how many were stopped.
pub fn stop_watchers_of(engine: &fs_jobs::JobEngine) -> usize {
    let gone: Vec<(fs_jobs::JobEngine, fs_sort::RuleWatcher)> = {
        let mut map = watchers().lock().unwrap_or_else(|e| e.into_inner());
        let ids: Vec<u64> = map.iter().filter(|(_, (e, _))| e.same_engine(engine)).map(|(id, _)| *id).collect();
        ids.into_iter().filter_map(|id| map.remove(&id)).collect()
    };
    // dropped outside the lock: each drop joins its watcher thread
    let n = gone.len();
    drop(gone);
    n
}

static NEXT_WATCH: AtomicU64 = AtomicU64::new(1);

/// Start watching a rule's source folders (inotify, subfolders included for
/// a recursive source; idle costs no wake-ups).  The files of one burst of
/// arrivals, once settled, are planned and run as ONE run like a manual run
/// (minimum age respected, journal + undo); a Delete rule goes to the trash.
/// Returns a watch id for [`watch_stop`].
pub fn watch_start(ctx: &Ctx, rule: SortRule, journal: &Path, trash: Option<&Path>) -> Result<u64, FsError> {
    let errors = validate(&rule);
    if let Some(first) = errors.first() {
        return Err(FsError::invalid_name(first));
    }
    if !rule.enabled {
        return Err(FsError::with_message(FsErrorKind::NotSupported, "the rule is off"));
    }
    let trash = trash_for(&rule, trash)?;
    if let Some(dir) = journal.parent() {
        std::fs::create_dir_all(dir).map_err(|e| FsError::from_io(&e, None))?;
    }
    let mut rule = rule;
    if rule.triggers.on_arrival.is_none() {
        rule.triggers.on_arrival = Some(fs_sort::ArrivalCfg { quiet_ms: 2000, settle_checks: 2 });
    }
    let (engine, rule_id, j) = (ctx.engine.clone(), rule.id, journal.to_path_buf());
    let on_run: fs_sort::OnRun = std::sync::Arc::new(move |job, run_id| {
        report_when_done(engine.clone(), job, run_id, rule_id, j.clone(), "arrival");
    });
    let opts = fs_sort::WatchOpts { on_run: Some(on_run), ..Default::default() };
    let w = fs_sort::watch_rule_with(ctx.engine.clone(), rule, journal.to_path_buf(), trash, opts)?;
    let id = NEXT_WATCH.fetch_add(1, Ordering::SeqCst);
    watchers().lock().unwrap_or_else(|e| e.into_inner()).insert(id, (ctx.engine.clone(), w));
    Ok(id)
}

/// Stop one watcher (joins its thread; returns at once).  False if unknown.
pub fn watch_stop(id: u64) -> bool {
    let w = watchers().lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    w.is_some()
}

/// Every running watcher: `[{id, folders, partial, ready}]` — `partial`:
/// some folders could not be watched (limit), their arrivals wait for the
/// catch-up run.
pub fn watch_status_json() -> Value {
    let map = watchers().lock().unwrap_or_else(|e| e.into_inner());
    let mut out: Vec<Value> = map
        .iter()
        .map(|(id, (_, w))| {
            let st = w.status();
            json!({ "id": id, "folders": st.folders, "partial": st.partial, "ready": st.ready })
        })
        .collect();
    out.sort_by_key(|v| v["id"].as_u64());
    Value::Array(out)
}

/// How many watchers run (diagnostics and tests).
pub fn watch_count() -> usize {
    watchers().lock().unwrap_or_else(|e| e.into_inner()).len()
}

/// History's actions on a file kept aside and left in the trash
/// (`fs_sort::kept_files`, listed per run in the history JSON as
/// `kept_files`): `action` 1 = Restore (no-replace; `as_name` = "Restore as"
/// that name in the same folder), 2 = Delete.  JSON: `{"restored": path}`,
/// `{"taken": true, "suggest": "name (1)"}` (nothing changed), or
/// `{"deleted": true}`.
pub fn kept_json(journal: &Path, action: i32, run_id: u64, kept: &str, as_name: Option<&str>) -> Result<Value, FsError> {
    match action {
        1 => Ok(match fs_sort::restore_kept_file(journal, run_id, kept, as_name)? {
            fs_sort::KeptRestore::Restored(p) => json!({ "restored": p }),
            fs_sort::KeptRestore::NameTaken { suggest } => json!({ "taken": true, "suggest": suggest }),
        }),
        2 => {
            fs_sort::delete_kept_file(journal, run_id, kept)?;
            Ok(json!({ "deleted": true }))
        }
        _ => Err(FsError::invalid_name("unknown kept-file action")),
    }
}

/// Every run in the journal, newest first.
pub fn history_json(journal: &Path) -> Result<Value, FsError> {
    let runs = fs_sort::journal_runs(journal)?;
    serde_json::to_value(runs).map_err(|e| FsError::with_message(FsErrorKind::Internal, e.to_string()))
}

/// Undo one run (synchronous; the caller is off the main thread).
pub fn undo_json(ctx: &Ctx, journal: &Path, run_id: u64) -> Result<Value, FsError> {
    let backend = ctx.registry.require(&RootSpec::Local)?;
    let token = CancelToken::new();
    let r = fs_sort::undo(journal, backend.as_ref(), &OpCtx::new(&token), run_id)?;
    Ok(json!({
        "restored": r.restored,
        "deleted_copies": r.deleted_copies,
        "modified": r.modified,
        "failed": r.failed,
        "removed_dirs": r.removed_dirs,
        "lost_overwrites": r.lost_overwrites,
        "restored_replaced": r.restored_replaced,
        "unparsable": r.unparsable,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn preview(items: usize, age_ms: u64) -> Preview {
        let item = fs_sort::PlanItem {
            src: "/s".into(),
            dst: "/d".into(),
            size: 0,
            mtime_ns: None,
            key: None,
            conflict: ConflictOutcome::Proceed(PathBuf::from("/d")),
        };
        Preview {
            rule: parse_rule(br#"{"id":1,"name":"r","sources":[{"path":"/x"}],"action":"Delete"}"#).unwrap(),
            plan: fs_sort::Plan { items: vec![item; items], ..Default::default() },
            trash_roots: None,
            made: Instant::now() - Duration::from_millis(age_ms),
        }
    }

    /// A finished background run is reported once with what the journal
    /// says it did; a waiter is woken by an interrupt.
    #[test]
    fn a_finished_run_is_reported_as_an_event() {
        let t = std::env::temp_dir().join(format!("blazer-sort-ev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("in")).unwrap();
        std::fs::write(t.join("in/a.pdf"), b"a").unwrap();
        std::fs::write(t.join("in/b.pdf"), b"b").unwrap();
        let rule = parse_rule(
            format!(
                r#"{{"id":42,"name":"PDFs","sources":[{{"path":"{0}/in"}}],"action":{{"Move":{{"dest":{{"root":"{0}/out"}}}}}}}}"#,
                t.display()
            )
            .as_bytes(),
        )
        .unwrap();
        let journal = t.join("j.jsonl");
        let engine = fs_jobs::JobEngine::new(std::sync::Arc::new(fs_sort::local_registry()), 1);
        let backend = fs_local::LocalBackend::new();
        let token = CancelToken::new();
        let listing = fs_sort::list_rule_files(&backend, &rule, SystemTime::now(), &OpCtx::new(&token)).unwrap();
        let p = fs_sort::plan(&rule, &listing, &DiskDestView, SystemTime::now()).unwrap();
        let job = fs_sort::execute(&engine, &rule, &p, &journal, 77).unwrap();
        report_when_done(engine.clone(), job, 77, 42, journal.clone(), "arrival");
        let ev = events_wait(10_000);
        let ev = ev.as_array().unwrap();
        assert_eq!(ev.len(), 1, "{ev:?}");
        assert_eq!((ev[0]["rule_id"].as_u64(), ev[0]["done"].as_u64(), ev[0]["op"].as_str()), (Some(42), Some(2), Some("move")));
        assert_eq!(ev[0]["rule_name"], "PDFs");
        let waiter = std::thread::spawn(|| events_wait(0));
        std::thread::sleep(Duration::from_millis(100));
        events_interrupt();
        assert_eq!(waiter.join().unwrap(), json!([]));
        let _ = std::fs::remove_dir_all(&t);
    }

    /// Review 5 item 5: freeing a context stops the watchers it started
    /// (the global map no longer keeps them, and their shut-down engine).
    #[test]
    fn freeing_the_context_stops_its_watchers() {
        let t = std::env::temp_dir().join(format!("blazer-sort-ctxfree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        std::fs::create_dir_all(t.join("in")).unwrap();
        let rule = parse_rule(
            format!(
                r#"{{"id":7,"name":"w","sources":[{{"path":"{0}/in"}}],"action":{{"Move":{{"dest":{{"root":"{0}/out"}}}}}},"triggers":{{"on_arrival":{{"quiet_ms":100,"settle_checks":2}}}}}}"#,
                t.display()
            )
            .as_bytes(),
        )
        .unwrap();
        let ctx = Ctx::new(1);
        let id = watch_start(&ctx, rule, &t.join("j.jsonl"), None).unwrap();
        let listed = |id: u64| watch_status_json().as_array().unwrap().iter().any(|w| w["id"].as_u64() == Some(id));
        assert!(listed(id));
        drop(ctx);
        assert!(!listed(id), "the watcher went with its context");
        assert!(!watch_stop(id));
        let _ = std::fs::remove_dir_all(&t);
    }

    /// Kept previews are capped by count AND by their items in all, oldest
    /// first; a preview bigger than the cap alone is still kept.
    #[test]
    fn kept_previews_are_capped_by_total_items() {
        let mut map = HashMap::new();
        map.insert(1, preview(40, 300));
        map.insert(2, preview(40, 200));
        map.insert(3, preview(10, 100));
        make_room(&mut map, 30, 16, 100);
        let mut left: Vec<u64> = map.keys().copied().collect();
        left.sort();
        assert_eq!(left, vec![2, 3], "40 + 10 + 30 fits once the oldest went");
        make_room(&mut map, 500, 16, 100);
        assert!(map.is_empty(), "a huge new preview evicts all others");
        map.insert(4, preview(500, 50));
        make_room(&mut map, 1, 16, 100);
        assert!(map.is_empty());
        for i in 0..3 {
            map.insert(10 + i, preview(1, 100 - i));
        }
        make_room(&mut map, 1, 3, 1000);
        assert_eq!(map.len(), 2, "count cap still applies");
        assert!(!map.contains_key(&10));
    }
}
