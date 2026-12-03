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

use std::path::Path;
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

fn listing_and_plan(ctx: &Ctx, rule: &SortRule) -> Result<fs_sort::Plan, FsError> {
    let backend = ctx.registry.require(&RootSpec::Local)?;
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let now = SystemTime::now();
    let listing = fs_sort::list_rule_files(backend.as_ref(), rule, now, &cx)?;
    fs_sort::plan(rule, &listing, &DiskDestView, now)
        .map_err(|e| FsError::with_message(FsErrorKind::InvalidName, e.0))
}

/// A dry run.  `{"errors":[…]}` for an invalid rule; otherwise the counts and
/// up to [`PLAN_ITEMS_SHOWN`] items `{src,dst,size,outcome}` where outcome is
/// `move`/`copy`/`delete`, `replace` or `skip`.
pub fn plan_json(ctx: &Ctx, rule: &SortRule) -> Result<Value, FsError> {
    let errors = validate(rule);
    if !errors.is_empty() {
        return Ok(json!({ "errors": errors }));
    }
    let p = listing_and_plan(ctx, rule)?;
    let verb = match rule.action {
        fs_sort::Action::Move { .. } => "move",
        fs_sort::Action::Copy { .. } => "copy",
        fs_sort::Action::Delete => "delete",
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

/// Plan afresh and start the run as one job.  Returns the job id; the run id
/// comes from the journal's allocator (R19-5).
pub fn run(ctx: &Ctx, rule: &SortRule, journal: &Path) -> Result<u64, FsError> {
    let errors = validate(rule);
    if let Some(first) = errors.first() {
        return Err(FsError::invalid_name(first));
    }
    if let Some(dir) = journal.parent() {
        std::fs::create_dir_all(dir).map_err(|e| FsError::from_io(&e, None))?;
    }
    let p = listing_and_plan(ctx, rule)?;
    let run_id = fs_sort::allocate_run_id(journal);
    fs_sort::execute(&ctx.engine, rule, &p, journal, run_id)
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
