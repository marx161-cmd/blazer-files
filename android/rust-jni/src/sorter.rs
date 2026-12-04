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
use std::time::SystemTime;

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
/// `<run id>/` below it.  With no root given the root is the source's own
/// volume (`<volume>/.blazer-trash`, `fs_sort::volume_trash`), so the move is
/// a plain rename; the root gets a `.nomedia` file.
fn trash_for(rule: &SortRule, trash: Option<&Path>) -> Result<Option<PathBuf>, FsError> {
    if !matches!(rule.action, fs_sort::Action::Delete) {
        return Ok(None);
    }
    let root = match trash {
        Some(t) if t.is_absolute() => t.to_path_buf(),
        Some(_) => return Err(FsError::invalid_name("the trash folder must be absolute")),
        None => rule
            .sources
            .first()
            .and_then(|s| fs_sort::volume_trash(&s.path))
            .ok_or_else(|| FsError::with_message(FsErrorKind::NotSupported, "no trash folder for this source's volume"))?,
    };
    fs_sort::prepare_trash(&root)?;
    Ok(Some(root))
}

/// The trash of every volume the journal's Delete runs used (including an
/// old in-app trash): `action` 0 = usage, 1 = Empty trash (all runs, for
/// good), 2 = expiry (runs older than 30 days).  JSON `{files, bytes, removed}`.
pub fn trash_json(journal: &Path, action: i32) -> Result<Value, FsError> {
    let roots = fs_sort::trash_roots_from_journal(journal);
    let removed = match action {
        0 => 0,
        1 => fs_sort::expire_trash(&roots, SystemTime::now(), None),
        2 => fs_sort::expire_trash(&roots, SystemTime::now(), Some(fs_sort::TRASH_MAX_AGE)),
        _ => return Err(FsError::invalid_name("unknown trash action")),
    };
    let (files, bytes) = fs_sort::trash_usage(&roots);
    Ok(json!({ "files": files, "bytes": bytes, "removed": removed, "roots": roots.len() }))
}

/// List and plan.  `trash_run` is the run's own trash folder for a Delete
/// rule (`trash/<run id>`), None otherwise.
fn listing_and_plan(ctx: &Ctx, rule: &SortRule, trash_run: Option<&Path>) -> Result<fs_sort::Plan, FsError> {
    listing_and_plan_for(ctx, rule, trash_run, None)
}

/// As [`listing_and_plan`]; with a journal, an on-arrival rule leaves out the
/// files an undo put back unchanged (`fs_sort::undone_files`), so its
/// catch-up run does not undo the undo.
fn listing_and_plan_for(
    ctx: &Ctx,
    rule: &SortRule,
    trash_run: Option<&Path>,
    journal: Option<&Path>,
) -> Result<fs_sort::Plan, FsError> {
    let backend = ctx.registry.require(&RootSpec::Local)?;
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now();
    let mut listing = fs_sort::list_rule_files(backend.as_ref(), rule, now, &cx)?;
    if let (Some(j), Some(_)) = (journal, &rule.triggers.on_arrival) {
        listing = fs_sort::drop_undone(listing, &fs_sort::undone_files(j));
    }
    match trash_run {
        Some(t) => fs_sort::plan_to_trash(rule, &listing, &DiskDestView, now, &t.to_string_lossy()),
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
    let trash_run = trash_for(rule, trash)?.map(|t| t.join("next"));
    let p = listing_and_plan(ctx, rule, trash_run.as_deref())?;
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
        if items.len() < PLAN_ITEMS_SHOWN {
            items.push(json!({ "src": it.src, "dst": it.dst, "size": it.size, "outcome": outcome }));
        }
    }
    Ok(json!({
        "errors": [],
        "total": p.items.len(),
        "proceed": proceed,
        "replace": replace,
        "skip": skip,
        "rejected": p.rejected.len(),
        "warnings": p.warnings,
        "created_dirs": p.created_dirs,
        "items": items,
    }))
}

/// Plan afresh and start the run as one job.  Returns the job id, or 0 when
/// the plan has nothing to do (no job, no journal entry — the background
/// catch-up scan relies on that); the run id comes from the journal's
/// allocator (R19-5).  A Delete rule goes to `trash/<run id>/`.
pub fn run(ctx: &Ctx, rule: &SortRule, journal: &Path, trash: Option<&Path>) -> Result<u64, FsError> {
    let errors = validate(rule);
    if let Some(first) = errors.first() {
        return Err(FsError::invalid_name(first));
    }
    let trash = trash_for(rule, trash)?;
    if let Some(dir) = journal.parent() {
        std::fs::create_dir_all(dir).map_err(|e| FsError::from_io(&e, None))?;
    }
    let run_id = fs_sort::allocate_run_id(journal);
    let trash_run = trash.map(|t| t.join(run_id.to_string()));
    let p = listing_and_plan_for(ctx, rule, trash_run.as_deref(), Some(journal))?;
    let acts = p
        .items
        .iter()
        .filter(|i| !matches!(i.conflict, ConflictOutcome::Skip(_)))
        .count();
    if acts == 0 {
        return Ok(0);
    }
    fs_sort::execute(&ctx.engine, rule, &p, journal, run_id)
}

// ---------------------------------------------------------------------------
// Sort on arrival: one watcher per rule, kept here by id until stopped.

fn watchers() -> &'static Mutex<HashMap<u64, fs_sort::RuleWatcher>> {
    static W: OnceLock<Mutex<HashMap<u64, fs_sort::RuleWatcher>>> = OnceLock::new();
    W.get_or_init(|| Mutex::new(HashMap::new()))
}

static NEXT_WATCH: AtomicU64 = AtomicU64::new(1);

/// Start watching a rule's source folders (inotify; idle costs no wake-ups).
/// Each file that arrives and settles is planned and run like a manual run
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
    let w = fs_sort::watch_rule_opts(ctx.engine.clone(), rule, journal.to_path_buf(), trash)?;
    let id = NEXT_WATCH.fetch_add(1, Ordering::SeqCst);
    watchers().lock().unwrap_or_else(|e| e.into_inner()).insert(id, w);
    Ok(id)
}

/// Stop one watcher (joins its thread; returns at once).  False if unknown.
pub fn watch_stop(id: u64) -> bool {
    let w = watchers().lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    w.is_some()
}

/// How many watchers run (diagnostics and tests).
pub fn watch_count() -> usize {
    watchers().lock().unwrap_or_else(|e| e.into_inner()).len()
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
        "unparsable": r.unparsable,
    }))
}
