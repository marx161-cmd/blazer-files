//! The job engine: bounded worker count, scan-then-transfer, conflicts,
//! parked questions, progress snapshots, cancel/pause and duplicate naming.
//!
//! All tree walks (scan, transfer, delete) are iterative with an explicit
//! heap stack: a deep tree must not overflow a worker's 2 MiB stack.  Delete
//! goes through [`Backend::remove_tree`], which the local backend implements
//! with directory fds and `O_NOFOLLOW`.

use std::collections::{BTreeMap, HashSet};

use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use fs_archive::ArchiveFormat;
use crossbeam_channel::{unbounded, Receiver, Sender};
use fs_backend::{
    copy_node, move_node, same_backend, same_dir, self_target, Backend, CopyOpts, OpCtx,
    Preserve, Registry, RenameFlags, SelfTarget, TreeErrorAction, WriteOpts,
};
use fs_types::wire::*;
use fs_types::{BPath, EntryRecord, FsError, FsErrorKind, FileKey, FileKind, Location, Stat};

use crate::dupname::duplicate_name;
use crate::handle::{ChangeKind, JobHandle, LockOk, Question, QuestionBuf};
use crate::outcome::{ItemOutcome, ItemRecord, ItemReport, Presence, Resolution, SkipWhy};
use crate::spec::{
    policy, Answer, ConflictKind, JobId, JobOptions, JobSpec, QuestionId, RunEvent, RunItemResult,
    RunOp, RunOutcome, RunSink, SortConflict,
};

/// Soft cap on queued transfers.  `submit` never blocks: above this the job is
/// failed with `Busy` and its id is still returned.
const MAX_QUEUED: usize = 1024;
const MAX_DEPTH: usize = 4096;
const MAX_ATTEMPTS: usize = 100;
const MAX_SCAN_STEPS: usize = 20_000_000;

// ---------------------------------------------------------------------------
// Engine

/// A handle on the job engine.  Clones share one engine; dropping a clone is
/// inert.  The engine shuts down (every job cancelled, the workers stopped)
/// when the LAST handle goes, or at once on [`JobEngine::shutdown`] (E1:
/// before, every clone's drop shut the whole engine down).
pub struct JobEngine {
    inner: Arc<Inner>,
    /// Counts the handles; the workers and runners hold `inner` only, so
    /// this drops exactly when the last `JobEngine` goes.
    _owner: Arc<Owner>,
}

impl Clone for JobEngine {
    fn clone(&self) -> Self {
        JobEngine {
            inner: Arc::clone(&self.inner),
            _owner: Arc::clone(&self._owner),
        }
    }
}

/// Shuts the engine down when the last [`JobEngine`] handle is dropped.
struct Owner {
    inner: Arc<Inner>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        shutdown_inner(&self.inner);
    }
}

struct Inner {
    registry: Arc<Registry>,
    jobs: Mutex<BTreeMap<JobId, Arc<JobHandle>>>,
    next_id: AtomicU64,
    tx: Sender<Arc<JobHandle>>,
    queued: AtomicUsize,
    shutdown: AtomicBool,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl JobEngine {
    pub fn new(registry: Arc<Registry>, workers: usize) -> Self {
        let (tx, rx) = unbounded::<Arc<JobHandle>>();
        let inner = Arc::new(Inner {
            registry,
            jobs: Mutex::new(BTreeMap::new()),
            next_id: AtomicU64::new(0),
            tx,
            queued: AtomicUsize::new(0),
            shutdown: AtomicBool::new(false),
            workers: Mutex::new(Vec::new()),
        });
        let mut handles = Vec::new();
        for i in 0..workers.max(1) {
            let inner2 = Arc::clone(&inner);
            let rx2: Receiver<Arc<JobHandle>> = rx.clone();
            let h = thread::Builder::new()
                .name(format!("blazer-job-{i}"))
                .spawn(move || worker_loop(&inner2, &rx2))
                .expect("spawn job worker");
            handles.push(h);
        }
        inner.workers.lock_ok().extend(handles);
        let owner = Arc::new(Owner { inner: Arc::clone(&inner) });
        JobEngine { inner, _owner: owner }
    }

    /// Shuts the engine down now, whatever other handles exist: every job
    /// is cancelled, the workers stop, and later submits fail
    /// (`Disconnected`).  Called by the app when its context is freed.
    pub fn shutdown(&self) {
        shutdown_inner(&self.inner);
    }

    /// True when both handles are the same engine (clones of one).
    pub fn same_engine(&self, other: &JobEngine) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }

    /// True once [`shutdown`](Self::shutdown) ran (or the last handle went).
    pub fn is_shut_down(&self) -> bool {
        self.inner.shutdown.load(Ordering::SeqCst)
    }

    /// Never blocks the caller.  Above the soft queue cap the job is returned
    /// already failed with `Busy` (its id is still valid for snapshots).
    pub fn submit(&self, spec: JobSpec) -> JobId {
        self.submit_with(spec, JobOptions::default())
    }

    /// [`submit`](Self::submit) with submit-time options: a starting
    /// "apply to all" policy and, for a copy/move, exact per-source
    /// destinations (a retry of unfinished items).  A `targets` list whose
    /// length is not the source count fails the job (`Protocol`).
    pub fn submit_with(&self, spec: JobSpec, options: JobOptions) -> JobId {
        let id = self.inner.next_id.fetch_add(1, Ordering::SeqCst) + 1;
        let handle = Arc::new(JobHandle::with_options(id, spec, options));
        self.inner
            .jobs
            .lock_ok()
            .insert(id, Arc::clone(&handle));
        if self.inner.shutdown.load(Ordering::SeqCst) {
            handle.finish_failed(&FsError::with_message(
                FsErrorKind::Disconnected,
                "job engine is shutting down",
            ));
        } else if handle.spec.is_immediate() {
            let inner = Arc::clone(&self.inner);
            let h = Arc::clone(&handle);
            thread::Builder::new()
                .name(format!("blazer-job-{id}-now"))
                .spawn(move || run_one(&inner, &h))
                .expect("spawn immediate job");
        } else {
            let queued = self.inner.queued.fetch_add(1, Ordering::SeqCst);
            if queued >= MAX_QUEUED {
                self.inner.queued.fetch_sub(1, Ordering::SeqCst);
                handle.finish_failed(&FsError::with_message(
                    FsErrorKind::Busy,
                    "job queue is full; try again later",
                ));
            } else if self.inner.tx.send(Arc::clone(&handle)).is_err() {
                self.inner.queued.fetch_sub(1, Ordering::SeqCst);
                handle.finish_failed(&FsError::with_message(
                    FsErrorKind::Disconnected,
                    "job engine is shutting down",
                ));
            }
        }
        id
    }

    pub fn state(&self, id: JobId) -> Option<u8> {
        self.get(id).map(|h| h.state())
    }

    pub fn snapshot(&self, id: JobId) -> Option<JobSnapshot> {
        self.get(id).map(|h| h.snapshot())
    }

    /// All live jobs as concatenated fixed 128-byte records, then the current
    /// name arena referenced by `current_name_off` (offsets are absolute in
    /// `out`, including any bytes already present).
    pub fn snapshot_all(&self, out: &mut Vec<u8>) {
        let handles: Vec<Arc<JobHandle>> = self.inner.jobs.lock_ok().values().cloned().collect();
        let start = out.len();
        let mut records: Vec<JobSnapshot> = Vec::with_capacity(handles.len());
        let mut names: Vec<Vec<u8>> = Vec::with_capacity(handles.len());
        for h in &handles {
            records.push(h.snapshot());
            names.push(h.current_name());
        }
        let arena_off = start + records.len() * SNAPSHOT_LEN;
        let mut arena: Vec<u8> = Vec::new();
        for (i, s) in records.iter_mut().enumerate() {
            s.current_name_off = (arena_off + arena.len()) as u32;
            s.current_name_len = names[i].len() as u32;
            arena.extend_from_slice(&names[i]);
        }
        for s in &records {
            out.extend_from_slice(&s.encode());
        }
        out.extend_from_slice(&arena);
    }

    /// Additive: the warning texts for a job, if it recorded any.
    pub fn warnings(&self, id: JobId) -> Vec<String> {
        self.get(id).map(|h| h.warning_texts()).unwrap_or_default()
    }

    pub fn question(&self, id: JobId) -> Option<QuestionBuf> {
        self.get(id).and_then(|h| h.question())
    }

    pub fn answer(&self, id: JobId, qid: QuestionId, a: Answer) -> Result<(), FsError> {
        let h = self
            .get(id)
            .ok_or_else(|| FsError::at(FsErrorKind::NotFound, None))?;
        h.answer(qid, a)
    }

    pub fn cancel(&self, id: JobId) {
        if let Some(h) = self.get(id) {
            h.cancel();
        }
    }

    pub fn pause(&self, id: JobId) {
        if let Some(h) = self.get(id) {
            h.pause();
        }
    }

    pub fn resume(&self, id: JobId) {
        if let Some(h) = self.get(id) {
            h.resume();
        }
    }

    pub fn take_results(&self, id: JobId, out: &mut Vec<u8>) -> bool {
        self.get(id).map(|h| h.take_results(out)).unwrap_or(false)
    }

    pub fn results_truncated(&self, id: JobId) -> bool {
        self.get(id).map(|h| h.results_truncated()).unwrap_or(false)
    }

    pub fn job_error(&self, id: JobId) -> Option<FsError> {
        self.get(id).and_then(|h| h.final_error())
    }

    /// The per-item outcomes of a copy/move ([`ItemReport`]); `None` for a
    /// job the engine does not know.  Complete once the job is finished.
    pub fn item_report(&self, id: JobId) -> Option<ItemReport> {
        self.get(id).map(|h| h.item_report())
    }

    pub fn forget(&self, id: JobId) -> bool {
        let mut jobs = self.inner.jobs.lock_ok();
        match jobs.get(&id) {
            Some(h) if h.is_finished() => {
                jobs.remove(&id);
                true
            }
            _ => false,
        }
    }

    pub fn job_ids(&self) -> Vec<JobId> {
        self.inner.jobs.lock_ok().keys().copied().collect()
    }

    pub fn registry(&self) -> &Arc<Registry> {
        &self.inner.registry
    }

    fn get(&self, id: JobId) -> Option<Arc<JobHandle>> {
        self.inner.jobs.lock_ok().get(&id).cloned()
    }
}

fn shutdown_inner(inner: &Inner) {
    inner.shutdown.store(true, Ordering::SeqCst);
    for h in inner.jobs.lock_ok().values() {
        h.cancel();
    }
    let workers: Vec<JoinHandle<()>> = inner.workers.lock_ok().drain(..).collect();
    let me = thread::current().id();
    for w in workers {
        // The last handle may be dropped on a worker itself (a sink that
        // owned a clone): never join the current thread.
        if w.thread().id() != me {
            let _ = w.join();
        }
    }
}

fn worker_loop(inner: &Arc<Inner>, rx: &Receiver<Arc<JobHandle>>) {
    loop {
        if inner.shutdown.load(Ordering::SeqCst) {
            break;
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(h) => {
                inner.queued.fetch_sub(1, Ordering::SeqCst);
                run_one(inner, &h);
            }
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => continue,
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn run_one(inner: &Arc<Inner>, h: &Arc<JobHandle>) {
    if h.cancel.is_cancelled() {
        h.finish_cancelled();
        return;
    }
    // A panic anywhere (backend, engine, a poisoned assumption) must end this
    // job in Failed(Internal) and leave the worker alive for the next one.
    let result = std::panic::catch_unwind(AssertUnwindSafe(|| {
        let mut runner = Runner::new(Arc::clone(inner), Arc::clone(h));
        match &h.spec {
            JobSpec::Copy { .. } => {
                h.set_state_phase(STATE_SCANNING, PHASE_SCAN);
                runner.run_copy_move(false)
            }
            JobSpec::Move { .. } => {
                h.set_state_phase(STATE_SCANNING, PHASE_SCAN);
                runner.run_copy_move(true)
            }
            JobSpec::Delete { .. } => {
                h.set_state_phase(STATE_SCANNING, PHASE_SCAN);
                runner.run_delete()
            }
            JobSpec::Rename { .. } | JobSpec::Mkdir { .. } | JobSpec::CreateFile { .. } => {
                h.set_state_phase(STATE_RUNNING, PHASE_NONE);
                runner.run_simple()
            }
            JobSpec::Pack { .. } => {
                h.set_state_phase(STATE_RUNNING, PHASE_TRANSFER);
                runner.run_pack()
            }
            JobSpec::Extract { .. } => {
                h.set_state_phase(STATE_SCANNING, PHASE_SCAN);
                runner.run_extract()
            }
            JobSpec::RunPlan { .. } => {
                h.set_state_phase(STATE_RUNNING, PHASE_TRANSFER);
                runner.run_plan()
            }
        }
    }));
    match result {
        Ok(Ok(())) => h.finish_done(),
        Ok(Err(e)) => h.finish_failed(&e),
        Err(_) => h.finish_failed(&FsError::with_message(
            FsErrorKind::Internal,
            "job panicked; the worker is still alive",
        )),
    }
}

// ---------------------------------------------------------------------------
// Sticky "apply to all" flags, per question kind

#[derive(Debug, Default, Clone)]
struct JobFlags {
    skip_into_itself: bool,
    replace_all: bool,
    merge_all: bool,
    skip_replace_all: bool,
    skip_merge_all: bool,
    keep_both_all: bool,
    skip_all_errors: bool,
    skip_all_scan_errors: bool,
}

impl JobFlags {
    /// The sticky conflict answers as [`policy`] bits (error answers are
    /// never part of it).
    fn policy_bits(&self) -> u32 {
        let mut b = 0;
        if self.replace_all {
            b |= policy::REPLACE_ALL;
        }
        if self.skip_replace_all {
            b |= policy::SKIP_REPLACE_ALL;
        }
        if self.merge_all {
            b |= policy::MERGE_ALL;
        }
        if self.skip_merge_all {
            b |= policy::SKIP_MERGE_ALL;
        }
        if self.keep_both_all {
            b |= policy::KEEP_BOTH_ALL;
        }
        if self.skip_into_itself {
            b |= policy::SKIP_INTO_ITSELF;
        }
        b
    }

    fn union(&self, other: &JobFlags) -> u32 {
        self.policy_bits() | other.policy_bits()
    }

    fn from_policy(bits: u32) -> Self {
        JobFlags {
            replace_all: bits & policy::REPLACE_ALL != 0,
            skip_replace_all: bits & policy::SKIP_REPLACE_ALL != 0,
            merge_all: bits & policy::MERGE_ALL != 0,
            skip_merge_all: bits & policy::SKIP_MERGE_ALL != 0,
            keep_both_all: bits & policy::KEEP_BOTH_ALL != 0,
            skip_into_itself: bits & policy::SKIP_INTO_ITSELF != 0,
            ..Default::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Runner

struct Runner {
    inner: Arc<Inner>,
    handle: Arc<JobHandle>,
    /// The sticky answers the user gave in THIS run.
    flags: JobFlags,
    /// The sticky answers the job was submitted with ([`JobOptions::policy`],
    /// a retry): they answer only conflicts of their own kind, never the
    /// conflict of an item with an exact target, and Keep both only for
    /// files ([`Runner::ask_conflict`]).
    inherited: JobFlags,
    /// The current top-level item has an exact target and its own conflict
    /// is not resolved yet: the inherited answers stay out of it.
    exact_top: bool,
    /// Time spent on presence stats so far ([`PRESENCE_BUDGET`]).
    presence_spent: std::cell::Cell<Duration>,
    /// Copy/move: per-item outcomes are recorded ([`ItemReport`]).
    recording: bool,
    /// The top-level source being transferred.
    cur_top: usize,
    /// The next conflict question of the current top-level item is already
    /// answered Replace / Merge ([`crate::spec::TargetOverride::replace`]).
    pre_answer: bool,
    /// Why the last `stat_with_questions` returned `None`.
    last_miss: Option<FsError>,
    /// The destination the current leaf resolved to, and how.
    leaf_target: Option<(BPath, Resolution)>,
    /// The destination the current top-level item resolved to, and how.
    top_dst: Option<(BPath, Resolution)>,
}

impl Runner {
    fn new(inner: Arc<Inner>, handle: Arc<JobHandle>) -> Self {
        let inherited = JobFlags::from_policy(handle.options.policy);
        Runner {
            inner,
            handle,
            flags: JobFlags::default(),
            inherited,
            exact_top: false,
            presence_spent: std::cell::Cell::new(Duration::ZERO),
            recording: false,
            cur_top: 0,
            pre_answer: false,
            last_miss: None,
            leaf_target: None,
            top_dst: None,
        }
    }

    fn backend(&self, loc: &Location) -> Result<Arc<dyn Backend>, FsError> {
        self.inner.registry.require(&loc.root)
    }

    fn token(&self) -> fs_backend::CancelToken {
        self.handle.cancel.clone()
    }

    // -- entry points --------------------------------------------------

    fn run_copy_move(&mut self, is_move: bool) -> Result<(), FsError> {
        let r = self.run_copy_move_inner(is_move);
        // The sticky answers the job ended with: a retry starts with them.
        self.handle.set_policy(self.flags.union(&self.inherited));
        r
    }

    fn run_copy_move_inner(&mut self, is_move: bool) -> Result<(), FsError> {
        let (sources, target_dir, preserve) = match &self.handle.spec {
            JobSpec::Copy { sources, target_dir, preserve } => {
                (sources.clone(), target_dir.clone(), *preserve)
            }
            JobSpec::Move { sources, target_dir } => {
                // W5: a move is not "preserve the source's SELinux label and
                // owner on another filesystem".  Basic keeps mode + mtime and
                // user.* xattrs; security.* is never copied.
                (sources.clone(), target_dir.clone(), Preserve::Basic)
            }
            _ => return Err(FsError::new(FsErrorKind::Protocol("wrong job".into()))),
        };
        let targets = self.handle.options.targets.clone();
        if !targets.is_empty() && targets.len() != sources.len() {
            return Err(FsError::with_message(
                FsErrorKind::Protocol("one target per source".into()),
                "the target list does not match the sources",
            ));
        }
        // Where each source goes: its exact target, else target folder + name.
        let planned: Vec<Option<BPath>> = sources
            .iter()
            .enumerate()
            .map(|(i, loc)| match targets.get(i).and_then(|t| t.as_ref()) {
                Some(t) => Some(t.path.clone()),
                None => target_dir.path.join(loc.path.file_name().unwrap_or_default()).ok(),
            })
            .collect();
        self.handle.init_items(
            sources
                .iter()
                .enumerate()
                .map(|(i, l)| ItemRecord::not_started(i as u32, true, l.path.clone(), planned[i].clone()))
                .collect(),
        );
        self.recording = true;

        let dst = self.backend(&target_dir)?;
        {
            let token = self.token();
            let cx = OpCtx::new(&token);
            let tstat = dst.stat(&target_dir.path, true, &cx).map_err(|e| {
                FsError::at(FsErrorKind::NotFound, Some(target_dir.path.clone()))
                    .message(format!("target directory: {e}"))
            })?;
            if !tstat.kind.is_dir() {
                return Err(FsError::at(
                    FsErrorKind::NotDir,
                    Some(target_dir.path.clone()),
                ));
            }
        }

        // 1. Scan every source into the totals.
        let mut scanned: Vec<(usize, Arc<dyn Backend>, BPath, BPath)> = Vec::new();
        for (i, loc) in sources.iter().enumerate() {
            self.handle.check_control()?;
            self.cur_top = i;
            let src = self.backend(loc)?;
            let sp = loc.path.clone();
            let probe_dst = match &planned[i] {
                Some(p) => p.clone(),
                None => target_dir.path.join(sp.file_name().unwrap_or_default())?,
            };
            let token = self.token();
            let cx = OpCtx::new(&token);
            let st = match self.stat_with_questions(src.as_ref(), &sp, &cx)? {
                Some(st) => st,
                None => {
                    self.note_miss(src.as_ref(), dst.as_ref(), 0, &sp, &probe_dst);
                    continue;
                }
            };

            let token = self.token();
            let cx = OpCtx::new(&token);
            match self_target(src.as_ref(), &sp, dst.as_ref(), &probe_dst, &cx)? {
                // A move onto itself is a no-op.  For a copy the transfer
                // decides: same directory means duplicate naming (W6), a
                // hardlink elsewhere means "nothing to do".
                Some(SelfTarget::OverItself) if is_move => {
                    self.skip_source(src.as_ref(), &sp, &st, &cx);
                    let rec = self.item(&sp, Some(&probe_dst), Some(st.kind.is_dir()), ItemOutcome::Skipped(SkipWhy::AlreadyThere), Resolution::Planned);
                    self.note(0, rec);
                    continue;
                }
                Some(SelfTarget::IntoItself) => {
                    if self.flags.skip_into_itself || self.inherited.skip_into_itself {
                        self.skip_source(src.as_ref(), &sp, &st, &cx);
                        let rec = self.item(&sp, Some(&probe_dst), Some(st.kind.is_dir()), ItemOutcome::Skipped(SkipWhy::User), Resolution::Planned);
                        self.note(0, rec);
                        continue;
                    }
                    let name = sp.file_name().unwrap_or_default().to_vec();
                    let q = Question {
                        id: 0,
                        kind: Q_INTO_ITSELF,
                        allowed: A_SKIP | A_CANCEL,
                        src_name: name.clone(),
                        src: st.clone(),
                        dst_name: target_dir.path.file_name().unwrap_or_default().to_vec(),
                        dst: None,
                        error: None,
                        suggested_name: Vec::new(),
                        payload: Vec::new(),
                    };
                    let ans = self.handle.ask(q)?;
                    match ans {
                        Answer::Skip { all } => {
                            if all {
                                self.flags.skip_into_itself = true;
                            }
                            self.handle.error();
                            self.skip_source(src.as_ref(), &sp, &st, &cx);
                            let rec = self.item(&sp, Some(&probe_dst), Some(st.kind.is_dir()), ItemOutcome::Skipped(SkipWhy::User), Resolution::Planned);
                            self.note(0, rec);
                            continue;
                        }
                        Answer::Cancel => {
                            self.handle.cancel();
                            return Err(FsError::interrupted());
                        }
                        _ => return Err(answer_protocol_error()),
                    }
                }
                _ => {}
            }

            let token = self.token();
            let cx = OpCtx::new(&token);
            self.scan_tree(src.as_ref(), &sp, &cx)?;
            scanned.push((i, src, sp, probe_dst));
        }

        // 2. Transfer.
        self.handle.set_state_phase(STATE_RUNNING, PHASE_TRANSFER);
        for (i, src, sp, dp) in scanned {
            self.handle.check_control()?;
            self.cur_top = i;
            let exact = targets.get(i).and_then(|t| t.as_ref());
            self.pre_answer = exact.map(|t| t.replace).unwrap_or(false);
            self.exact_top = exact.is_some();
            let token = self.token();
            let cx = OpCtx::new(&token);
            self.transfer_tree(src.as_ref(), &sp, dst.as_ref(), &dp, is_move, preserve, &cx)?;
        }

        // 3. A move retry: the source folders that are empty now.
        if is_move {
            self.prune_empty_dirs(&sources);
        }
        Ok(())
    }

    /// [`JobOptions::prune`]: a plain rmdir of each listed folder that is a
    /// proper ancestor of one of `sources`; whatever fails (not empty, gone,
    /// no permission) is left as it is.  Never recursive.
    fn prune_empty_dirs(&mut self, sources: &[Location]) {
        let prune = self.handle.options.prune.clone();
        for p in prune {
            if self.handle.check_control().is_err() {
                return;
            }
            let ancestor = sources
                .iter()
                .any(|s| s.root == p.root && s.path != p.path && s.path.starts_with(&p.path));
            if !ancestor || p.path.is_root() {
                continue;
            }
            let Ok(b) = self.backend(&p) else { continue };
            let token = self.token();
            let cx = OpCtx::new(&token);
            match b.stat(&p.path, false, &cx) {
                Ok(st) if st.kind == FileKind::Dir => {}
                _ => continue,
            }
            if b.remove(&p.path, true, &cx).is_ok() {
                self.handle.record_change(ChangeKind::Removed, p.path.clone(), None);
            }
        }
    }

    // -- per-item outcomes ---------------------------------------------

    fn item(
        &self,
        sp: &BPath,
        dst: Option<&BPath>,
        is_dir: Option<bool>,
        outcome: ItemOutcome,
        resolution: Resolution,
    ) -> ItemRecord {
        let complete = matches!(outcome, ItemOutcome::Done | ItemOutcome::Skipped(SkipWhy::AlreadyThere));
        ItemRecord {
            top: self.cur_top as u32,
            top_level: false,
            src: sp.clone(),
            dst: dst.cloned(),
            is_dir,
            outcome,
            complete,
            children_walked: false,
            resolution,
            src_state: Presence::Unknown,
            dst_state: Presence::Unknown,
            unfinished_descendants: 0,
        }
    }

    /// Looks at what exists where after an item that failed.  Never after a
    /// cancel or a timeout (the backend may be the reason: a stat would block
    /// the cancel) — then both stay [`Presence::Unknown`], which every reader
    /// treats as "not safe" (no overwrite, no source deletion).
    fn with_presence(&self, mut rec: ItemRecord, src: &dyn Backend, dst: &dyn Backend) -> ItemRecord {
        if !self.presence_allowed(&rec.outcome) {
            return rec;
        }
        rec.src_state = self.presence(src, &rec.src);
        if let Some(d) = &rec.dst {
            rec.dst_state = self.presence(dst, d);
        }
        rec
    }

    fn presence_allowed(&self, outcome: &ItemOutcome) -> bool {
        if self.handle.cancel.is_cancelled() {
            return false;
        }
        match outcome {
            ItemOutcome::Cancelled => false,
            ItemOutcome::Failed { code, .. } => {
                *code != FsErrorKind::Timeout.code() && *code != FsErrorKind::Interrupted.code()
            }
            _ => true,
        }
    }

    /// A no-follow stat of `p` on the job's own token (a cancel interrupts
    /// it), each at most [`PRESENCE_EACH`], all of them together at most
    /// [`PRESENCE_BUDGET`] per job; past that: unknown.
    fn presence(&self, b: &dyn Backend, p: &BPath) -> Presence {
        let spent = self.presence_spent.get();
        if spent >= PRESENCE_BUDGET || self.handle.cancel.is_cancelled() {
            return Presence::Unknown;
        }
        let start = std::time::Instant::now();
        let deadline = start + (PRESENCE_BUDGET - spent).min(PRESENCE_EACH);
        let token = self.token();
        let cx = OpCtx::with_deadline(&token, deadline);
        let r = b.stat(p, false, &cx);
        self.presence_spent.set(spent + start.elapsed());
        if std::time::Instant::now() >= deadline || self.handle.cancel.is_cancelled() {
            return Presence::Unknown;
        }
        match r {
            Ok(_) => Presence::Present,
            Err(e) if e.is_not_found() => Presence::Absent,
            Err(_) => Presence::Unknown,
        }
    }

    /// Top-level records always; a descendant only when it did not finish.
    fn note(&self, depth: usize, rec: ItemRecord) {
        if !self.recording {
            return;
        }
        if depth == 0 {
            self.handle.set_top_item(self.cur_top, rec);
        } else if rec.outcome != ItemOutcome::Done {
            self.handle.push_descendant(rec);
        }
    }

    /// The source could not be stat'ed (gone, or an error the user skipped).
    fn note_miss(&mut self, src: &dyn Backend, dst: &dyn Backend, depth: usize, sp: &BPath, dp: &BPath) {
        if !self.recording {
            return;
        }
        let e = self
            .last_miss
            .take()
            .unwrap_or_else(|| FsError::at(FsErrorKind::NotFound, Some(sp.clone())));
        let rec = self.item(sp, Some(dp), None, ItemOutcome::failed(&e), Resolution::Planned);
        let rec = self.with_presence(rec, src, dst);
        self.note(depth, rec);
    }

    /// The walk of one top-level item ended with an error (a cancel, a
    /// failed job): every frame still on the stack is unfinished.  The node
    /// in progress is recorded whole, every child a folder had not reached
    /// yet as NotStarted, and the top-level item as Cancelled / Failed.
    fn note_abort(&mut self, stack: &[XFrame], e: &FsError, src: &dyn Backend, dst: &dyn Backend) {
        if !self.recording {
            return;
        }
        let outcome = if e.is_interrupted() {
            ItemOutcome::Cancelled
        } else {
            ItemOutcome::failed(e)
        };
        let mut top_set = false;
        for f in stack.iter().rev() {
            if f.state == X_ENTER {
                // Not finished: the whole node (a leaf's resolved target if
                // it got that far).
                let (dp, res) = if !f.is_dir {
                    self.leaf_target
                        .clone()
                        .unwrap_or_else(|| (f.dp.clone(), f.resolution))
                } else {
                    (f.dp.clone(), f.resolution)
                };
                let rec = self.item(&f.sp, Some(&dp), Some(f.is_dir), outcome.clone(), res);
                let rec = self.with_presence(rec, src, dst);
                self.note(f.depth, rec);
                if f.depth == 0 {
                    top_set = true;
                }
                continue;
            }
            // A folder whose children were being transferred.
            for name in f.children.iter().skip(f.next) {
                let (Ok(csp), Ok(cdp)) = (f.sp.join(name), f.dp.join(name)) else {
                    continue;
                };
                let rec = self.item(&csp, Some(&cdp), None, ItemOutcome::NotStarted, Resolution::Planned);
                self.note(f.depth + 1, rec);
            }
            if f.depth == 0 || f.post_failed {
                let mut rec = self.item(&f.sp, Some(&f.dp), Some(true), outcome.clone(), f.resolution);
                rec.children_walked = true;
                if self.presence_allowed(&outcome) {
                    rec.src_state = self.presence(src, &f.sp);
                }
                rec.dst_state = Presence::Present;
                self.note(f.depth, rec);
                if f.depth == 0 {
                    top_set = true;
                }
            }
        }
        if !top_set {
            // The top frame was already popped (its post-order step failed).
            let (dp, res) = self.top_dst.clone().unwrap_or_else(|| {
                let cur = self.handle.item_report();
                let dp = cur
                    .items
                    .get(self.cur_top)
                    .and_then(|r| r.dst.clone())
                    .unwrap_or_else(BPath::root);
                (dp, Resolution::Planned)
            });
            let sp = self
                .handle
                .item_report()
                .items
                .get(self.cur_top)
                .map(|r| r.src.clone())
                .unwrap_or_else(BPath::root);
            let rec = self.item(&sp, Some(&dp), None, outcome, res);
            let rec = self.with_presence(rec, src, dst);
            self.note(0, rec);
        }
    }

    fn skip_source(&mut self, backend: &dyn Backend, sp: &BPath, st: &Stat, cx: &OpCtx<'_>) {
        let counts = counts_for(backend, sp, st, cx);
        self.handle.skip(counts.0, counts.1, 0);
    }

    /// Iterative pre-order scan.  Errors ask Retry/Skip/Skip-all and never
    /// abort the walk.
    fn scan_tree(&mut self, backend: &dyn Backend, root: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        let mut stack: Vec<(BPath, usize)> = vec![(root.clone(), 0)];
        let mut steps = 0usize;
        while let Some((path, depth)) = stack.pop() {
            self.handle.check_control()?;
            steps += 1;
            if steps > MAX_SCAN_STEPS {
                return Err(FsError::with_message(
                    FsErrorKind::Internal,
                    "scan did not terminate",
                ));
            }
            if depth > MAX_DEPTH {
                self.handle.error();
                continue;
            }
            let st = match backend.stat(&path, false, cx) {
                Ok(st) => st,
                Err(e) if e.is_not_found() => {
                    self.handle.error();
                    continue;
                }
                Err(e) => {
                    let ans = self.ask_error(
                        path.file_name().unwrap_or_default(),
                        &Stat::default(),
                        path.file_name().unwrap_or_default(),
                        None,
                        &e,
                        true,
                    )?;
                    match ans {
                        Answer::Retry | Answer::Remount => stack.push((path, depth)),
                        Answer::Skip { .. } => {
                            self.handle.error();
                        }
                        Answer::Cancel => {
                            self.handle.cancel();
                            return Err(FsError::interrupted());
                        }
                        _ => return Err(answer_protocol_error()),
                    }
                    continue;
                }
            };
            let bytes = if st.kind == FileKind::File { st.size } else { 0 };
            self.handle.add_totals(1, bytes);
            if st.kind.is_dir() {
                let mut names: Vec<Vec<u8>> = Vec::new();
                match backend.list(&path, cx, &mut |e| {
                    names.push(e.name);
                    std::ops::ControlFlow::Continue(())
                }) {
                    Ok(()) => {
                        for n in names.into_iter().rev() {
                            if let Ok(child) = path.join(&n) {
                                stack.push((child, depth + 1));
                            }
                        }
                    }
                    Err(e) => {
                        let ans = self.ask_error(
                            path.file_name().unwrap_or_default(),
                            &st,
                            path.file_name().unwrap_or_default(),
                            None,
                            &e,
                            true,
                        )?;
                        match ans {
                            Answer::Retry | Answer::Remount => stack.push((path, depth)),
                            Answer::Skip { .. } => {
                                self.handle.error();
                            }
                            Answer::Cancel => {
                                self.handle.cancel();
                                return Err(FsError::interrupted());
                            }
                            _ => return Err(answer_protocol_error()),
                        }
                    }
                }
            }
        }
        Ok(())
    }

    fn stat_with_questions(
        &mut self,
        backend: &dyn Backend,
        path: &BPath,
        cx: &OpCtx<'_>,
    ) -> Result<Option<Stat>, FsError> {
        let mut retries = 0usize;
        self.last_miss = None;
        loop {
            self.handle.check_control()?;
            match backend.stat(path, false, cx) {
                Ok(st) => return Ok(Some(st)),
                Err(e) if e.is_not_found() => {
                    self.handle.error();
                    self.last_miss = Some(e);
                    return Ok(None);
                }
                Err(e) => {
                    retries += 1;
                    let ans = self.ask_error(
                        path.file_name().unwrap_or_default(),
                        &Stat::default(),
                        path.file_name().unwrap_or_default(),
                        None,
                        &e,
                        false,
                    )?;
                    match ans {
                        Answer::Retry | Answer::Remount if retries < 10 => continue,
                        Answer::Skip { .. } | Answer::Retry | Answer::Remount => {
                            self.handle.error();
                            self.last_miss = Some(e);
                            return Ok(None);
                        }
                        Answer::Cancel => {
                            self.handle.cancel();
                            return Err(FsError::interrupted());
                        }
                        _ => return Err(answer_protocol_error()),
                    }
                }
            }
        }
    }

    // -- transfer ------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn transfer_tree(
        &mut self,
        src: &dyn Backend,
        sp0: &BPath,
        dst: &dyn Backend,
        dp0: &BPath,
        is_move: bool,
        preserve: Preserve,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        self.top_dst = None;
        self.leaf_target = None;
        let st = match self.stat_with_questions(src, sp0, cx) {
            Ok(Some(st)) => st,
            Ok(None) => {
                self.pre_answer = false;
                self.exact_top = false;
                self.note_miss(src, dst, 0, sp0, dp0);
                return Ok(());
            }
            Err(e) => {
                self.pre_answer = false;
                self.exact_top = false;
                return Err(e);
            }
        };
        let mut stack: Vec<XFrame> = vec![XFrame::new(sp0.clone(), dp0.clone(), 0, st)];
        let r = self.transfer_walk(&mut stack, src, dst, is_move, preserve, cx);
        self.pre_answer = false;
        self.exact_top = false;
        if let Err(e) = &r {
            self.note_abort(&stack, e, src, dst);
        }
        r
    }

    /// A record for frame `f` that did not finish, with what exists where.
    fn frame_item(
        &self,
        f: &XFrame,
        outcome: ItemOutcome,
        src: &dyn Backend,
        dst: &dyn Backend,
    ) -> ItemRecord {
        let mut rec = self.item(&f.sp, Some(&f.dp), Some(f.is_dir), outcome, f.resolution);
        rec.children_walked = f.is_dir && (f.walked || f.renamed);
        if matches!(
            rec.outcome,
            ItemOutcome::Failed { .. } | ItemOutcome::Cancelled | ItemOutcome::CopiedSourceKept { .. }
        ) {
            self.with_presence(rec, src, dst)
        } else {
            rec
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn transfer_walk(
        &mut self,
        stack: &mut Vec<XFrame>,
        src: &dyn Backend,
        dst: &dyn Backend,
        is_move: bool,
        preserve: Preserve,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        let mut active: HashSet<FileKey> = HashSet::new();

        while !stack.is_empty() {
            self.handle.check_control()?;
            let idx = stack.len() - 1;
            let depth = stack[idx].depth;
            match stack[idx].state {
                X_ENTER => {
                    if stack[idx].retries > MAX_ATTEMPTS {
                        return Err(answer_protocol_error());
                    }
                    self.handle
                        .set_current_name(stack[idx].sp.file_name().unwrap_or_default());
                    let is_dir = stack[idx].st.kind.is_dir();
                    stack[idx].is_dir = is_dir;
                    if !is_dir {
                        let sp = stack[idx].sp.clone();
                        let st = stack[idx].st.clone();
                        let mut target = stack[idx].dp.clone();
                        let end = self.transfer_leaf(src, &sp, dst, &mut target, &st, is_move, preserve)?;
                        if depth == 0 {
                            self.pre_answer = false;
                            self.exact_top = false;
                        }
                        let (dp, res) = self
                            .leaf_target
                            .take()
                            .unwrap_or((target.clone(), Resolution::Planned));
                        stack[idx].dp = dp;
                        stack[idx].resolution = res;
                        stack[idx].all_ok = end == ItemOutcome::Done;
                        let rec = self.frame_item(&stack[idx], end, src, dst);
                        self.note(depth, rec);
                        stack[idx].recorded = true;
                        stack[idx].state = X_POST;
                        continue;
                    }

                    // A folder that is already created (a Retry after its listing
                    // failed) is only listed again: its loop guard is set, its
                    // destination decided, and the folder there is our own.
                    if !stack[idx].created {
                        // Cycle guard: a directory that is already on this walk's
                        // stack must not be entered again (checked once per
                        // frame: a Retry re-enters with its own key set).
                        if let (None, Some(k)) = (stack[idx].dir_key, stack[idx].st.key) {
                            if !active.insert(k) {
                                self.handle.error();
                                let sp = stack[idx].sp.clone();
                                let st = stack[idx].st.clone();
                                let counts = counts_for(src, &sp, &st, cx);
                                self.handle.skip(counts.0, counts.1, 0);
                                stack[idx].all_ok = false;
                                let e = FsError::at(FsErrorKind::Loop, Some(sp.clone()))
                                    .message("this folder is already being copied (a folder loop)");
                                let rec = self.frame_item(&stack[idx], ItemOutcome::failed(&e), src, dst);
                                self.note(depth, rec);
                                stack[idx].recorded = true;
                                stack[idx].state = X_POST;
                                continue;
                            }
                            stack[idx].dir_key = Some(k);
                        }

                        // Conflict / merge resolution.
                        let sp = stack[idx].sp.clone();
                        let st = stack[idx].st.clone();
                        let dp = stack[idx].dp.clone();
                        let resolved = self.resolve_dir_target(src, &sp, dst, &dp, &st, is_move)?;
                        if depth == 0 {
                            self.pre_answer = false;
                            self.exact_top = false;
                        }
                        match resolved {
                            DirTarget::Skip(outcome) => {
                                if let Some(k) = stack[idx].dir_key.take() {
                                    active.remove(&k);
                                }
                                let counts = counts_for(src, &sp, &st, cx);
                                self.handle.skip(counts.0, counts.1, 0);
                                stack[idx].all_ok = false;
                                let rec = self.frame_item(&stack[idx], outcome, src, dst);
                                self.note(depth, rec);
                                stack[idx].recorded = true;
                                stack[idx].state = X_POST;
                                continue;
                            }
                            DirTarget::Transfer { target, merged } => {
                                let res = if merged {
                                    Resolution::Existing
                                } else if target != dp {
                                    Resolution::Renamed
                                } else {
                                    Resolution::New
                                };
                                if depth == 0 {
                                    self.top_dst = Some((target.clone(), res));
                                }
                                stack[idx].dp = target;
                                stack[idx].merged = merged;
                                stack[idx].resolution = res;
                            }
                        }

                        // Whole-directory rename on a same-filesystem move.
                        if is_move && !stack[idx].merged {
                            let sp = stack[idx].sp.clone();
                            let st = stack[idx].st.clone();
                            let target = stack[idx].dp.clone();
                            let counts = counts_for(src, &sp, &st, cx);
                            let opts = CopyOpts {
                                preserve: Preserve::All,
                                replace: false,
                                fsync: true,
                                follow_links: false,
                                atomic_replace: true,
                            };
                            let mut prog = |_d: u64| {};
                            match move_node(src, &sp, dst, &target, &opts, cx, &mut prog) {
                                Ok(stats) if stats.renamed => {
                                    self.handle.subtree_done(counts.0, counts.1);
                                    self.handle
                                        .record_change(ChangeKind::Removed, sp, None);
                                    self.handle
                                        .record_change(ChangeKind::Created, target, None);
                                    stack[idx].renamed = true;
                                    stack[idx].all_ok = true;
                                    let rec = self.frame_item(&stack[idx], ItemOutcome::Done, src, dst);
                                    self.note(depth, rec);
                                    stack[idx].recorded = true;
                                    stack[idx].state = X_POST;
                                    continue;
                                }
                                Ok(_) => {}
                                Err(e) if e.is_cross_device() => {}
                                Err(e) if e.is_interrupted() => return Err(e),
                                Err(e) => {
                                    let ans = self.ask_error(
                                        sp.file_name().unwrap_or_default(),
                                        &st,
                                        target.file_name().unwrap_or_default(),
                                        None,
                                        &e,
                                        false,
                                    )?;
                                    match ans {
                                        Answer::Retry | Answer::Remount => {}
                                        Answer::Skip { .. } => {
                                            if let Some(k) = stack[idx].dir_key.take() {
                                                active.remove(&k);
                                            }
                                            self.handle.error();
                                            self.handle.skip(counts.0, counts.1, 0);
                                            stack[idx].all_ok = false;
                                            let rec = self.frame_item(&stack[idx], ItemOutcome::failed(&e), src, dst);
                                            self.note(depth, rec);
                                            stack[idx].recorded = true;
                                            stack[idx].state = X_POST;
                                            continue;
                                        }
                                        Answer::Cancel => {
                                            self.handle.cancel();
                                            return Err(FsError::interrupted());
                                        }
                                        _ => return Err(answer_protocol_error()),
                                    }
                                }
                            }
                        }

                        // Recursive copy (mkdir + metadata; children next).
                        let sp = stack[idx].sp.clone();
                        let st = stack[idx].st.clone();
                        let target = stack[idx].dp.clone();
                        let opts = CopyOpts {
                            preserve,
                            replace: true,
                            fsync: is_move,
                            follow_links: false,
                            atomic_replace: true,
                        };
                        let handle = Arc::clone(&self.handle);
                        let mut prog = |d: u64| handle.add_bytes(d);
                        let created = copy_node(src, &sp, dst, &target, &opts, cx, &mut prog);
                        match created {
                            Ok(stats) => {
                                self.handle.warning_n(stats.metadata_warnings as u64);
                                self.handle.file_done();
                                self.handle
                                    .record_change(ChangeKind::Created, target.clone(), None);
                                stack[idx].created = true;
                            }
                            Err(e) if e.is_interrupted() => return Err(e),
                            Err(e) => {
                                let ans = self.ask_error(
                                    sp.file_name().unwrap_or_default(),
                                    &st,
                                    target.file_name().unwrap_or_default(),
                                    None,
                                    &e,
                                    false,
                                )?;
                                match ans {
                                    Answer::Retry | Answer::Remount => {
                                        stack[idx].retries += 1;
                                        continue;
                                    }
                                    Answer::Skip { .. } => {
                                        if let Some(k) = stack[idx].dir_key.take() {
                                            active.remove(&k);
                                        }
                                        self.handle.error();
                                        let counts = counts_for(src, &sp, &st, cx);
                                        self.handle.skip(counts.0, counts.1, 0);
                                        stack[idx].all_ok = false;
                                        let rec = self.frame_item(&stack[idx], ItemOutcome::failed(&e), src, dst);
                                        self.note(depth, rec);
                                        stack[idx].recorded = true;
                                        stack[idx].state = X_POST;
                                        continue;
                                    }
                                    Answer::Cancel => {
                                        self.handle.cancel();
                                        return Err(FsError::interrupted());
                                    }
                                    _ => return Err(answer_protocol_error()),
                                }
                            }
                        }
                    }
                    let sp = stack[idx].sp.clone();
                    let st = stack[idx].st.clone();
                    let target = stack[idx].dp.clone();

                    // List the children once; names only.
                    let mut names: Vec<Vec<u8>> = Vec::new();
                    match src.list(&sp, cx, &mut |e| {
                        names.push(e.name);
                        std::ops::ControlFlow::Continue(())
                    }) {
                        Ok(()) => {
                            stack[idx].children = names;
                            stack[idx].next = 0;
                            stack[idx].walked = true;
                            stack[idx].state = X_CHILDREN;
                        }
                        Err(e) => {
                            let ans = self.ask_error(
                                sp.file_name().unwrap_or_default(),
                                &st,
                                target.file_name().unwrap_or_default(),
                                None,
                                &e,
                                false,
                            )?;
                            self.handle.error();
                            match ans {
                                Answer::Retry | Answer::Remount => {
                                    stack[idx].retries += 1;
                                }
                                Answer::Skip { .. } => {
                                    stack[idx].all_ok = false;
                                    // Created (or merged into) but its
                                    // children were never read.
                                    stack[idx].fail = Some(ItemOutcome::failed(&e));
                                    stack[idx].state = X_POST;
                                }
                                Answer::Cancel => {
                                    self.handle.cancel();
                                    return Err(FsError::interrupted());
                                }
                                _ => return Err(answer_protocol_error()),
                            }
                        }
                    }
                }
                X_CHILDREN => {
                    if stack[idx].next < stack[idx].children.len() {
                        let name = stack[idx].children[stack[idx].next].clone();
                        stack[idx].next += 1;
                        let sp = stack[idx].sp.join(&name)?;
                        let dp = stack[idx].dp.join(&name)?;
                        let depth = stack[idx].depth + 1;
                        match self.stat_with_questions(src, &sp, cx)? {
                            Some(cst) => {
                                stack.push(XFrame::new(sp, dp, depth, cst));
                            }
                            None => {
                                stack[idx].all_ok = false;
                                self.note_miss(src, dst, depth, &sp, &dp);
                            }
                        }
                    } else {
                        stack[idx].state = X_POST;
                    }
                }
                X_POST => {
                    let mut frame = stack.pop().expect("frame");
                    if let Some(k) = frame.dir_key.take() {
                        active.remove(&k);
                    }
                    if frame.is_dir && !frame.renamed {
                        if is_move && frame.all_ok {
                            let mut retries = 0usize;
                            let removed: Result<(), FsError> = loop {
                                match src.remove_dir_checked(&frame.sp, frame.st.key, cx) {
                                    Ok(()) => {
                                        self.handle
                                            .record_change(ChangeKind::Removed, frame.sp.clone(), None);
                                        break Ok(());
                                    }
                                    Err(e) if e.is_not_found() => break Ok(()),
                                    Err(e) if matches!(e.kind, FsErrorKind::NotEmpty) => {
                                        frame.all_ok = false;
                                        break Ok(());
                                    }
                                    Err(e) if e.is_interrupted() => break Err(e),
                                    Err(e) => {
                                        retries += 1;
                                        let ans = match self.ask_error(
                                            frame.sp.file_name().unwrap_or_default(),
                                            &frame.st,
                                            frame.dp.file_name().unwrap_or_default(),
                                            None,
                                            &e,
                                            false,
                                        ) {
                                            Ok(a) => a,
                                            Err(e) => break Err(e),
                                        };
                                        match ans {
                                            Answer::Retry | Answer::Remount if retries < 10 => continue,
                                            Answer::Skip { .. } | Answer::Retry | Answer::Remount => {
                                                self.handle.error();
                                                frame.all_ok = false;
                                                // Moved, but the emptied source
                                                // folder is still there.
                                                if frame.fail.is_none() {
                                                    frame.fail = Some(ItemOutcome::failed(&e));
                                                }
                                                break Ok(());
                                            }
                                            Answer::Cancel => {
                                                self.handle.cancel();
                                                break Err(FsError::interrupted());
                                            }
                                            _ => break Err(answer_protocol_error()),
                                        }
                                    }
                                }
                            };
                            if let Err(e) = removed {
                                // Back on the stack, so the abort records this
                                // folder: its children are all moved, the
                                // emptied source folder is still there.
                                frame.all_ok = false;
                                frame.post_failed = true;
                                stack.push(frame);
                                return Err(e);
                            }
                        }
                        let mut warnings = fs_backend::CopyStats::default();
                        let _ = fs_backend::refresh_dir_metadata(
                            src,
                            &frame.sp,
                            dst,
                            &frame.dp,
                            &CopyOpts {
                                preserve,
                                replace: true,
                                ..Default::default()
                            },
                            cx,
                            &mut warnings,
                        );
                        self.handle.warning_n(warnings.metadata_warnings as u64);
                    }
                    if frame.is_dir && !frame.recorded {
                        match frame.fail.take() {
                            Some(o) => {
                                let rec = self.frame_item(&frame, o, src, dst);
                                self.note(frame.depth, rec);
                            }
                            None if frame.depth == 0 => {
                                let mut rec = self.frame_item(&frame, ItemOutcome::Done, src, dst);
                                rec.complete = frame.all_ok;
                                self.note(0, rec);
                            }
                            // A finished folder below the top: its unfinished
                            // children carry their own records.
                            None => {}
                        }
                    }
                    if let Some(parent) = stack.last_mut() {
                        parent.all_ok &= frame.all_ok;
                    }
                }
                _ => return Err(FsError::new(FsErrorKind::Protocol("bad frame".into()))),
            }
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn resolve_dir_target(
        &mut self,
        src: &dyn Backend,
        sp: &BPath,
        dst: &dyn Backend,
        dp: &BPath,
        st: &Stat,
        is_move: bool,
    ) -> Result<DirTarget, FsError> {
        let mut target = dp.clone();
        let mut attempts = 0usize;
        loop {
            attempts += 1;
            if attempts > MAX_ATTEMPTS {
                return Err(answer_protocol_error());
            }
            self.handle.check_control()?;
            let token = self.token();
            let cx = OpCtx::new(&token);
            match dst.stat(&target, false, &cx) {
                Err(e) if e.is_not_found() => {
                    return Ok(DirTarget::Transfer { target, merged: false })
                }
                Err(e) => {
                    let ans = self.ask_error(
                        sp.file_name().unwrap_or_default(),
                        st,
                        target.file_name().unwrap_or_default(),
                        None,
                        &e,
                        false,
                    )?;
                    match ans {
                        Answer::Retry | Answer::Remount => continue,
                        Answer::Skip { .. } => return Ok(DirTarget::Skip(ItemOutcome::failed(&e))),
                        Answer::Cancel => {
                            self.handle.cancel();
                            return Err(FsError::interrupted());
                        }
                        _ => return Err(answer_protocol_error()),
                    }
                }
                Ok(t) => {
                    if is_same_item(src, sp, st, dst, &target, &t) {
                        let same_folder = if *sp == target {
                            Some(true)
                        } else {
                            same_dir(
                                src,
                                sp.parent().as_ref().unwrap_or(&BPath::root()),
                                dst,
                                target.parent().as_ref().unwrap_or(&BPath::root()),
                                &cx,
                            )
                        };
                        if !is_move && same_folder == Some(true) {
                            // Paste into the same folder (Duplicate), also
                            // through an alias (W6).
                            target = keep_both(dst, &target)?;
                            continue;
                        }
                        return Ok(DirTarget::Skip(ItemOutcome::Skipped(SkipWhy::AlreadyThere)));
                    }
                    if t.kind.is_dir() {
                        let ans = self.ask_conflict(
                            ConflictKind::DirOntoDir,
                            sp.file_name().unwrap_or_default(),
                            st,
                            target.file_name().unwrap_or_default(),
                            &t,
                        )?;
                        match ans {
                            Answer::Merge { .. } | Answer::Replace { .. } => {
                                return Ok(DirTarget::Transfer { target, merged: true })
                            }
                            Answer::Skip { .. } => return Ok(DirTarget::Skip(ItemOutcome::Skipped(SkipWhy::Conflict))),
                            Answer::Rename { name } => target = rename_target(&target, &name)?,
                            Answer::KeepBoth { .. } => target = keep_both(dst, &target)?,
                            Answer::Cancel => {
                                self.handle.cancel();
                                return Err(FsError::interrupted());
                            }
                            _ => return Err(answer_protocol_error()),
                        }
                    } else {
                        let ans = self.ask_bad_conflict(
                            sp.file_name().unwrap_or_default(),
                            st,
                            target.file_name().unwrap_or_default(),
                            &t,
                        )?;
                        match ans {
                            Answer::Skip { .. } => return Ok(DirTarget::Skip(ItemOutcome::Skipped(SkipWhy::Conflict))),
                            Answer::Rename { name } => target = rename_target(&target, &name)?,
                            Answer::Cancel => {
                                self.handle.cancel();
                                return Err(FsError::interrupted());
                            }
                            _ => return Err(answer_protocol_error()),
                        }
                    }
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn transfer_leaf(
        &mut self,
        src: &dyn Backend,
        sp: &BPath,
        dst: &dyn Backend,
        dp: &mut BPath,
        st: &Stat,
        is_move: bool,
        preserve: Preserve,
    ) -> Result<ItemOutcome, FsError> {
        let mut target = dp.clone();
        let mut replace = false;
        let mut renamed = false;
        self.leaf_target = None;
        let mut attempts = 0usize;
        loop {
            attempts += 1;
            if attempts > MAX_ATTEMPTS {
                return Err(answer_protocol_error());
            }
            self.handle.check_control()?;
            let token = self.token();
            let cx = OpCtx::new(&token);
            match dst.stat(&target, false, &cx) {
                Err(e) if e.is_not_found() => break,
                Err(e) => {
                    let ans = self.ask_error(
                        sp.file_name().unwrap_or_default(),
                        st,
                        target.file_name().unwrap_or_default(),
                        None,
                        &e,
                        false,
                    )?;
                    match ans {
                        Answer::Retry | Answer::Remount => continue,
                        Answer::Skip { .. } => {
                            self.handle.error();
                            self.handle.skip(1, leaf_bytes(st), 0);
                            self.leaf_target = Some((target.clone(), Resolution::Planned));
                            return Ok(ItemOutcome::failed(&e));
                        }
                        Answer::Cancel => {
                            self.handle.cancel();
                            return Err(FsError::interrupted());
                        }
                        _ => return Err(answer_protocol_error()),
                    }
                }
                Ok(t) => {
                    if is_same_item(src, sp, st, dst, &target, &t) {
                        let same_folder = if *sp == target {
                            Some(true)
                        } else {
                            same_dir(
                                src,
                                sp.parent().as_ref().unwrap_or(&BPath::root()),
                                dst,
                                target.parent().as_ref().unwrap_or(&BPath::root()),
                                &cx,
                            )
                        };
                        if !is_move && same_folder == Some(true) {
                            target = keep_both(dst, &target)?;
                            renamed = true;
                            continue;
                        }
                        // Copying onto itself, or moving onto itself.
                        self.handle.skip(1, leaf_bytes(st), 0);
                        self.leaf_target = Some((target.clone(), Resolution::Planned));
                        return Ok(ItemOutcome::Skipped(SkipWhy::AlreadyThere));
                    }
                    if t.kind.is_dir() {
                        let ans = self.ask_bad_conflict(
                            sp.file_name().unwrap_or_default(),
                            st,
                            target.file_name().unwrap_or_default(),
                            &t,
                        )?;
                        match ans {
                            Answer::Skip { .. } => {
                                self.handle.error();
                                self.handle.skip(1, leaf_bytes(st), 0);
                                self.leaf_target = Some((target.clone(), Resolution::Planned));
                                return Ok(ItemOutcome::Skipped(SkipWhy::Conflict));
                            }
                            Answer::Rename { name } => {
                                target = rename_target(&target, &name)?;
                                renamed = true;
                            }
                            Answer::Cancel => {
                                self.handle.cancel();
                                return Err(FsError::interrupted());
                            }
                            _ => return Err(answer_protocol_error()),
                        }
                    } else {
                        let ans = self.ask_conflict(
                            ConflictKind::FileOntoFile,
                            sp.file_name().unwrap_or_default(),
                            st,
                            target.file_name().unwrap_or_default(),
                            &t,
                        )?;
                        match ans {
                            Answer::Replace { .. } => {
                                replace = true;
                                break;
                            }
                            Answer::Skip { .. } => {
                                self.handle.error();
                                self.handle.skip(1, leaf_bytes(st), 0);
                                self.leaf_target = Some((target.clone(), Resolution::Planned));
                                return Ok(ItemOutcome::Skipped(SkipWhy::Conflict));
                            }
                            Answer::Rename { name } => {
                                target = rename_target(&target, &name)?;
                                renamed = true;
                            }
                            Answer::KeepBoth { .. } => {
                                target = keep_both(dst, &target)?;
                                renamed = true;
                            }
                            Answer::Cancel => {
                                self.handle.cancel();
                                return Err(FsError::interrupted());
                            }
                            _ => return Err(answer_protocol_error()),
                        }
                    }
                }
            }
        }
        if replace && same_backend(src, dst) && *sp == target {
            // Never: a Replace of the source by itself truncates it.
            return Err(FsError::at(FsErrorKind::Internal, Some(target))
                .message("refusing to replace a file by itself"));
        }
        *dp = target.clone();
        let resolution = if replace {
            Resolution::Existing
        } else if renamed {
            Resolution::Renamed
        } else {
            Resolution::New
        };
        self.leaf_target = Some((target.clone(), resolution));

        let opts = CopyOpts {
            preserve,
            replace,
            fsync: is_move || replace,
            follow_links: false,
            atomic_replace: true,
        };

        let mut copied = 0u64;
        let mut retries = 0usize;
        loop {
            self.handle.check_control()?;
            let token = self.token();
            let cx = OpCtx::new(&token);
            let handle = Arc::clone(&self.handle);
            let mut prog = |d: u64| {
                copied += d;
                handle.add_bytes(d);
            };
            let result = if is_move {
                move_node(src, sp, dst, &target, &opts, &cx, &mut prog)
                    .map(|s| (s.renamed, s.copy.metadata_warnings as u64))
            } else {
                copy_node(src, sp, dst, &target, &opts, &cx, &mut prog)
                    .map(|s| (false, s.metadata_warnings as u64))
            };
            match result {
                Ok((renamed, warnings)) => {
                    if renamed {
                        self.handle.subtree_done(1, leaf_bytes(st));
                    } else {
                        self.handle.file_done();
                    }
                    self.handle.warning_n(warnings);
                    if is_move {
                        self.handle
                            .record_change(ChangeKind::Removed, sp.clone(), None);
                    }
                    self.handle
                        .record_change(ChangeKind::Created, target.clone(), None);
                    return Ok(ItemOutcome::Done);
                }
                Err(e) if e.is_interrupted() => return Err(e),
                Err(e) if is_move && fs_backend::is_copied_source_kept(&e) => {
                    // S1: the copy is complete and published, the source was
                    // kept.  No Retry question: a retry would copy it again.
                    // Counted as an error so the job offers "Retry these",
                    // whose plan lists it as copied with the source kept.
                    self.handle.error();
                    self.handle.file_done();
                    self.handle.add_warning(format!("{}: {e}", sp.display_lossy()));
                    self.handle
                        .record_change(ChangeKind::Created, target.clone(), None);
                    return Ok(ItemOutcome::copied_source_kept(&e));
                }
                Err(e) => {
                    retries += 1;
                    let ans = self.ask_error(
                        sp.file_name().unwrap_or_default(),
                        st,
                        target.file_name().unwrap_or_default(),
                        None,
                        &e,
                        false,
                    )?;
                    match ans {
                        Answer::Retry | Answer::Remount if retries < 10 => continue,
                        Answer::Retry | Answer::Remount | Answer::Skip { .. } => {
                            self.handle.error();
                            self.handle.skip(1, leaf_bytes(st), copied);
                            return Ok(ItemOutcome::failed(&e));
                        }
                        Answer::Cancel => {
                            self.handle.cancel();
                            return Err(FsError::interrupted());
                        }
                        _ => return Err(answer_protocol_error()),
                    }
                }
            }
        }
    }

    fn run_pack(&mut self) -> Result<(), FsError> {
        let (sources, output, format, password) = match &self.handle.spec {
            JobSpec::Pack { sources, output, format, password } => {
                (sources.clone(), output.clone(), *format, password.clone())
            }
            _ => return Err(FsError::new(FsErrorKind::Protocol("wrong job".into()))),
        };
        let out_backend = self.backend(&output)?;
        let mut resolved = Vec::new();
        let mut nodes = 0u64;
        let mut total = 0u64;
        for loc in &sources {
            let backend = self.backend(loc)?;
            let token = self.token();
            let cx = OpCtx::new(&token);
            let st = backend.stat(&loc.path, false, &cx)?;
            // The output must not live inside a source tree.
            if st.kind.is_dir()
                && matches!(
                    fs_backend::self_target(
                        backend.as_ref(),
                        &loc.path,
                        out_backend.as_ref(),
                        &output.path,
                        &cx,
                    )?,
                    Some(fs_backend::SelfTarget::IntoItself)
                )
            {
                return Err(FsError::at(
                    FsErrorKind::InvalidName,
                    Some(output.path.clone()),
                )
                .message("the archive output is inside a source tree"));
            }
            let counts = counts_for(backend.as_ref(), &loc.path, &st, &cx);
            nodes += counts.0;
            total += counts.1;
            resolved.push((backend, loc.path.clone()));
        }
        self.handle.set_totals(nodes.max(1), total);
        let token = self.token();
        let cx = OpCtx::new(&token);
        let password = password.filter(|p| !p.is_empty());
        let parent = output.path.parent().unwrap_or_else(BPath::root);
        ensure_dir_chain(out_backend.as_ref(), &parent, &cx)?;

        // D7: pack into a temp sibling and publish with NOREPLACE, so an
        // existing archive is never truncated and a failed pack leaves no
        // partial file at the user's name.
        // AES-256 zip rewrites its local header, so it needs a seekable file.
        // That is only possible when the output really is on the local
        // filesystem; a network destination gets a typed error, never a
        // silently unencrypted archive.
        let seekable_zip =
            format == ArchiveFormat::Zip && password.is_some() && matches!(output.root, fs_types::RootSpec::Local);
        if format == ArchiveFormat::Zip && password.is_some() && !seekable_zip {
            return Err(FsError::at(
                FsErrorKind::NotSupported,
                Some(output.path.clone()),
            )
            .message("an encrypted zip can only be written to a local destination"));
        }
        enum PackOut {
            Stream(Box<dyn fs_backend::WriteHandle>),
            File(std::fs::File),
        }
        static PACK_SEQ: AtomicU64 = AtomicU64::new(0);
        let (mut w, temp) = loop {
            let name = format!(
                ".blazer-pack-{}-{}",
                std::process::id(),
                PACK_SEQ.fetch_add(1, Ordering::Relaxed)
            );
            let temp = parent.join(name.as_bytes())?;
            if seekable_zip {
                use std::os::unix::ffi::OsStrExt;
                let temp_bytes = temp.to_bytes();
                let temp_os = std::ffi::OsStr::from_bytes(&temp_bytes);
                let path = std::path::Path::new(temp_os);
                match std::fs::OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .open(path)
                {
                    Ok(f) => break (PackOut::File(f), temp),
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                    Err(e) => return Err(FsError::from_io(&e, Some(temp.clone()))),
                }
            }
            let opts = WriteOpts {
                create: fs_backend::Create::Exclusive,
                truncate: false,
                append: false,
                mode: None,
                in_place: false,
            };
            match out_backend.open_write(&temp, opts, &cx) {
                Ok(w) => break (PackOut::Stream(w), temp),
                Err(e) if e.is_exists() => continue,
                Err(e) => return Err(e),
            }
        };
        let ctl = Arc::clone(&self.handle);
        let mut control = move || ctl.check_control();
        let prog = Arc::clone(&self.handle);
        let mut progress = move |d: u64| prog.add_bytes(d);
        let mut pctx = fs_archive::PackCtx {
            control: &mut control,
            progress: &mut progress,
        };
        let mut report = fs_archive::PackReport::default();
        let packed = match &mut w {
            PackOut::File(f) => {
                fs_archive::pack_zip_seekable_report(&resolved, f, password.as_deref(), &cx, &mut pctx, &mut report)
            }
            PackOut::Stream(s) => fs_archive::pack_to_report(
                &resolved,
                s.as_mut(),
                format,
                password.as_deref(),
                &cx,
                &mut pctx,
                &mut report,
            ),
        };
        let finished = match packed {
            Ok(()) => match w {
                PackOut::File(f) => f
                    .sync_all()
                    .map_err(|e| FsError::from_io(&e, Some(temp.clone()))),
                PackOut::Stream(s) => s.finish(),
            },
            Err(e) => {
                drop(w);
                Err(e)
            }
        };
        if let Err(e) = finished {
            let clean = fs_backend::CancelToken::new();
            let _ = out_backend.remove(&temp, false, &OpCtx::new(&clean));
            // A writer error caused by cancel is a cancellation, not a failure.
            if cx.check().is_err() {
                return Err(FsError::interrupted());
            }
            return Err(e);
        }
        // M2 rest: surface entries that changed while being packed.  The
        // archive is still valid; the user must know the copy is not current.
        for text in report.warnings {
            self.handle.add_warning(text);
        }
        // R19-4: every way out of the publish loop that is not a publish
        // removes the temp — an error from the conflict question (cancel), an
        // invalid typed name, a failed stat or rename — so no finished archive
        // is left behind as a hidden `.blazer-pack-*`.
        let mut target = output.path.clone();
        let mut publish = RenameFlags { no_replace: true };
        let published: Result<Option<BPath>, FsError> = (|| {
            loop {
                match out_backend.rename(&temp, &target, publish, &cx) {
                    Ok(()) => return Ok(Some(target)),
                    Err(e) if e.is_exists() => {
                        let dst_st = out_backend.stat(&target, false, &cx)?;
                        let src_st = out_backend.stat(&temp, false, &cx)?;
                        let ans = self.ask_conflict(
                            ConflictKind::FileOntoFile,
                            // Show the archive's real name, not the temp name.
                            output.path.file_name().unwrap_or_default(),
                            &src_st,
                            target.file_name().unwrap_or_default(),
                            &dst_st,
                        )?;
                        match ans {
                            Answer::Replace { .. } => {
                                publish = RenameFlags { no_replace: false };
                            }
                            Answer::Skip { .. } => {
                                let clean = fs_backend::CancelToken::new();
                                let _ = out_backend.remove(&temp, false, &OpCtx::new(&clean));
                                self.handle.skip(1, total, 0);
                                return Ok(None);
                            }
                            Answer::Rename { name } => {
                                validate_rename(&name)?;
                                target = target.parent().unwrap_or_else(BPath::root).join(&name)?;
                            }
                            Answer::KeepBoth { .. } => {
                                let tparent = target.parent().unwrap_or_else(BPath::root);
                                let new_name = duplicate_name(
                                    target.file_name().unwrap_or_default(),
                                    |n| {
                                        out_backend
                                            .stat(
                                                &tparent.join(n).unwrap_or_else(|_| tparent.clone()),
                                                false,
                                                &cx,
                                            )
                                            .is_ok()
                                    },
                                );
                                target = tparent.join(&new_name)?;
                            }
                            Answer::Cancel => {
                                self.handle.cancel();
                                let clean = fs_backend::CancelToken::new();
                                let _ = out_backend.remove(&temp, false, &OpCtx::new(&clean));
                                return Err(FsError::interrupted());
                            }
                            _ => return Err(answer_protocol_error()),
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
        })();
        let target = match published {
            Ok(Some(t)) => t,
            Ok(None) => return Ok(()),
            Err(e) => {
                let clean = fs_backend::CancelToken::new();
                let _ = out_backend.remove(&temp, false, &OpCtx::new(&clean));
                return Err(e);
            }
        };
        let _ = out_backend.sync_dir(&parent, &cx);
        self.handle.file_done();
        self.handle.record_change(ChangeKind::Created, target, None);
        Ok(())
    }

    fn run_plan(&mut self) -> Result<(), FsError> {
        let (items, sink) = match &self.handle.spec {
            JobSpec::RunPlan { items, sink } => (items.clone(), sink.clone()),
            _ => return Err(FsError::new(FsErrorKind::Protocol("wrong job".into()))),
        };
        // Sum the plan's expected sizes up front so the percentage is real
        // from the first byte instead of growing per item.
        let total_bytes: u64 = items
            .iter()
            .filter_map(|i| i.expected.as_ref().map(|e| e.size))
            .sum();
        self.handle.set_totals(items.len() as u64, total_bytes);
        for item in items {
            self.handle.check_control()?;
            let token = self.token();
            let cx = OpCtx::new(&token);
            let src_backend = self.backend(&item.src)?;
            let st = match src_backend.stat(&item.src.path, false, &cx) {
                Ok(st) => st,
                Err(e) => {
                    self.handle.error();
                    emit(
                        &sink,
                        RunEvent::Done(RunItemResult {
                            src: item.src.clone(),
                            dst: None,
                            outcome: RunOutcome::Failed,
                            error: Some(e.to_string()),
                        }),
                    )?;
                    continue;
                }
            };
            if let Some(expected) = item.expected {
                let changed = expected.size != st.size
                    || expected.mtime_ns != st.mtime_ns
                    || (expected.key.is_some() && expected.key != st.key);
                if changed {
                    self.handle.skip(1, if st.kind == FileKind::File { st.size } else { 0 }, 0);
                    emit(
                        &sink,
                        RunEvent::Done(RunItemResult {
                            src: item.src.clone(),
                            dst: None,
                            outcome: RunOutcome::Skipped,
                            error: Some("source changed since the plan".into()),
                        }),
                    )?;
                    continue;
                }
            }
            if item.op == RunOp::Delete {
                emit(&sink, RunEvent::Intent(item.clone()))?;
                let token = self.token();
                let cx = OpCtx::new(&token);
                let r = if st.kind.is_dir() {
                    src_backend.remove_tree(&item.src.path, &cx, &mut |_, _| TreeErrorAction::Skip, &mut |_| {})
                } else {
                    src_backend.remove(&item.src.path, false, &cx)
                };
                match r {
                    Ok(()) => {
                        self.handle.file_done();
                        self.handle
                            .record_change(ChangeKind::Removed, item.src.path.clone(), None);
                        emit(
                            &sink,
                            RunEvent::Done(RunItemResult {
                                src: item.src.clone(),
                                dst: None,
                                outcome: RunOutcome::Done,
                                error: None,
                            }),
                        )?;
                    }
                    Err(e) if e.is_interrupted() => return Err(e),
                    Err(e) => {
                        self.handle.error();
                        emit(
                            &sink,
                            RunEvent::Done(RunItemResult {
                                src: item.src.clone(),
                                dst: None,
                                outcome: RunOutcome::Failed,
                                error: Some(e.to_string()),
                            }),
                        )?;
                    }
                }
                continue;
            }

            // Resolve the conflict at execution time.
            let dst_backend = self.backend(&item.dst)?;
            let mut target = item.dst.path.clone();
            let mut replace = false;
            if let Ok(dst_st) = dst_backend.stat(&target, false, &cx) {
                let rename_suffix = |cur: &BPath| -> Result<BPath, FsError> {
                    let parent = cur.parent().unwrap_or_else(BPath::root);
                    let name = cur.file_name().unwrap_or_default().to_vec();
                    let new_name = duplicate_name(&name, |n| {
                        dst_backend
                            .stat(&parent.join(n).unwrap_or_else(|_| parent.clone()), false, &cx)
                            .is_ok()
                    });
                    parent.join(&new_name)
                };
                match item.conflict {
                    SortConflict::Skip => {
                        self.handle.skip(1, if st.kind == FileKind::File { st.size } else { 0 }, 0);
                        emit(
                            &sink,
                            RunEvent::Done(RunItemResult {
                                src: item.src.clone(),
                                dst: Some(item.dst.with_path(target)),
                                outcome: RunOutcome::Skipped,
                                error: None,
                            }),
                        )?;
                        continue;
                    }
                    SortConflict::Overwrite => replace = true,
                    // M2: the sink moves the old file aside at Intent; the
                    // new file is published no-replace (replace stays false).
                    SortConflict::ReplaceKeptAside => {}
                    SortConflict::RenameSuffix => target = rename_suffix(&target)?,
                    // D1/W11: skip a true duplicate, otherwise pick a free
                    // name; a collision must never become an overwrite.
                    SortConflict::SkipIfIdentical => {
                        // M4: identical means the same bytes, not the same
                        // inode.  Size first, then a streaming BLAKE3 compare.
                        // NEW-3: a read error on either side is a per-item
                        // failure; it must not abort the rest of the run.
                        let identical = if dst_st.size != st.size {
                            false
                        } else {
                            match same_content(
                                src_backend.as_ref(),
                                &item.src.path,
                                dst_backend.as_ref(),
                                &target,
                                &cx,
                            ) {
                                Ok(v) => v,
                                Err(e) if e.is_interrupted() => return Err(e),
                                Err(e) => {
                                    self.handle.error();
                                    emit(
                                        &sink,
                                        RunEvent::Done(RunItemResult {
                                            src: item.src.clone(),
                                            dst: Some(item.dst.with_path(target)),
                                            outcome: RunOutcome::Failed,
                                            error: Some(format!(
                                                "cannot compare with the destination: {e}"
                                            )),
                                        }),
                                    )?;
                                    continue;
                                }
                            }
                        };
                        if identical {
                            self.handle.skip(
                                1,
                                if st.kind == FileKind::File { st.size } else { 0 },
                                0,
                            );
                            emit(
                                &sink,
                                RunEvent::Done(RunItemResult {
                                    src: item.src.clone(),
                                    dst: Some(item.dst.with_path(target)),
                                    outcome: RunOutcome::Skipped,
                                    error: Some("identical file already at the destination".into()),
                                }),
                            )?;
                            continue;
                        }
                        target = rename_suffix(&target)?;
                    }
                }
            }
            // Ensure the destination parent chain exists and report the
            // directories this run actually created (W4), with their keys so
            // undo can refuse to remove a directory someone replaced.
            // R19-7: a folder that cannot be created (or checked) fails this
            // item only; the rest of the run goes on.
            let mut chain_err: Option<FsError> = None;
            if let Some(parent) = target.parent() {
                let mut cur = BPath::root();
                for seg in parent.segments() {
                    cur = match cur.join(seg) {
                        Ok(c) => c,
                        Err(e) => {
                            chain_err = Some(e);
                            break;
                        }
                    };
                    let made = match dst_backend.stat(&cur, false, &cx) {
                        Ok(_) => false,
                        Err(e) if e.is_not_found() => match dst_backend.mkdir(&cur, None, &cx) {
                            Ok(()) => true,
                            Err(e) if e.is_exists() => false,
                            Err(e) => {
                                chain_err = Some(e);
                                break;
                            }
                        },
                        Err(e) => {
                            chain_err = Some(e);
                            break;
                        }
                    };
                    if made {
                        let key = dst_backend.stat(&cur, false, &cx).ok().and_then(|s| s.key);
                        emit(&sink, RunEvent::CreatedDir { path: cur.clone(), key })?;
                    }
                }
            }
            if let Some(e) = chain_err {
                if e.is_interrupted() {
                    return Err(e);
                }
                self.handle.error();
                self.handle.add_warning(format!(
                    "{}: cannot create the destination folder: {e}",
                    item.src.path.display_lossy()
                ));
                emit(
                    &sink,
                    RunEvent::Done(RunItemResult {
                        src: item.src.clone(),
                        dst: Some(item.dst.with_path(target)),
                        outcome: RunOutcome::Failed,
                        error: Some(format!("cannot create the destination folder: {e}")),
                    }),
                )?;
                continue;
            }
            // H2: record the target this run actually resolved (a conflict may
            // have appended a suffix), so undo never trusts the planned name.
            let mut resolved = item.clone();
            resolved.dst = item.dst.with_path(target.clone());
            emit(&sink, RunEvent::Intent(resolved))?;
            let opts = CopyOpts {
                preserve: Preserve::Basic,
                replace,
                fsync: true,
                follow_links: false,
                atomic_replace: true,
            };
            let handle = Arc::clone(&self.handle);
            let mut prog = |d: u64| handle.add_bytes(d);
            let result = if item.op == RunOp::Move {
                move_node(src_backend.as_ref(), &item.src.path, dst_backend.as_ref(), &target, &opts, &cx, &mut prog)
                    .map(|_| ())
            } else {
                copy_node(src_backend.as_ref(), &item.src.path, dst_backend.as_ref(), &target, &opts, &cx, &mut prog)
                    .map(|_| ())
            };
            match result {
                Ok(()) => {
                    self.handle.file_done();
                    if item.op == RunOp::Move {
                        self.handle
                            .record_change(ChangeKind::Removed, item.src.path.clone(), None);
                    }
                    self.handle
                        .record_change(ChangeKind::Created, target.clone(), None);
                    emit(
                        &sink,
                        RunEvent::Done(RunItemResult {
                            src: item.src.clone(),
                            dst: Some(item.dst.with_path(target)),
                            outcome: RunOutcome::Done,
                            error: None,
                        }),
                    )?;
                }
                Err(e) if e.is_interrupted() => {
                    // A cancel after the rename still has a complete target:
                    // record it so undo can see the move happened.
                    if item.op == RunOp::Move
                        && dst_backend.stat(&target, false, &cx).is_ok()
                        && src_backend.stat(&item.src.path, false, &cx).is_err()
                    {
                        emit(
                            &sink,
                            RunEvent::Done(RunItemResult {
                                src: item.src.clone(),
                                dst: Some(item.dst.with_path(target)),
                                outcome: RunOutcome::Done,
                                error: None,
                            }),
                        )?;
                    }
                    return Err(e);
                }
                Err(e) if item.op == RunOp::Move && fs_backend::is_copied_source_kept(&e) => {
                    // S1: the run's file is complete at `target`, the source
                    // stayed.  Recorded as such: never "both kept" by a guess.
                    self.handle.error();
                    self.handle.file_done();
                    self.handle
                        .record_change(ChangeKind::Created, target.clone(), None);
                    emit(
                        &sink,
                        RunEvent::Done(RunItemResult {
                            src: item.src.clone(),
                            dst: Some(item.dst.with_path(target)),
                            outcome: RunOutcome::CopiedSourceKept,
                            error: Some(e.to_string()),
                        }),
                    )?;
                }
                Err(e) => {
                    self.handle.error();
                    let error = if item.conflict == SortConflict::ReplaceKeptAside && e.is_exists() {
                        format!("{}: {}", target.display_lossy(), crate::spec::NAME_TAKEN_AGAIN)
                    } else {
                        e.to_string()
                    };
                    emit(
                        &sink,
                        RunEvent::Done(RunItemResult {
                            src: item.src.clone(),
                            dst: Some(item.dst.with_path(target)),
                            outcome: RunOutcome::Failed,
                            error: Some(error),
                        }),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn run_extract(&mut self) -> Result<(), FsError> {
        let (archives, target_dir, password) = match &self.handle.spec {
            JobSpec::Extract { archives, target_dir, password } => {
                (archives.clone(), target_dir.clone(), password.clone())
            }
            _ => return Err(FsError::new(FsErrorKind::Protocol("wrong job".into()))),
        };
        let dest = self.backend(&target_dir)?;
        {
            let token = self.token();
            let cx = OpCtx::new(&token);
            // Nit: the destination folder may not exist yet; create it like
            // the old extractor did instead of failing NotFound.
            ensure_dir_chain(dest.as_ref(), &target_dir.path, &cx)?;
        }
        let mut prepared = Vec::new();
        let mut nodes = 0u64;
        let mut bytes_total = 0u64;
        for loc in &archives {
            let outer = self.backend(loc)?;
            let token = self.token();
            let cx = OpCtx::new(&token);
            let archive = fs_archive::ArchiveBackend::new(loc.clone(), outer);
            archive.set_password(password.clone());
            let entries = archive.entries(&cx)?;
            nodes += entries.len() as u64;
            bytes_total += entries.iter().map(|e| e.size).sum::<u64>();
            prepared.push(archive);
        }
        self.handle.set_totals(nodes.max(1), bytes_total);
        self.handle.set_state_phase(STATE_RUNNING, PHASE_TRANSFER);
        for archive in prepared {
            let token = self.token();
            let cx = OpCtx::new(&token);
            let handle = Arc::clone(&self.handle);
            let h = Arc::clone(&handle);
            let mut progress = move |d: u64| h.add_bytes(d);
            let h = Arc::clone(&handle);
            let mut control = move || h.check_control();
            let ask_handle = Arc::clone(&handle);
            let flags = &mut self.flags;
            let stat_dest = Arc::clone(&dest);
            let stat_token = token.clone();
            let stat_dir = target_dir.path.clone();
            let mut ask =
                move |e: &fs_archive::ArchiveEntry| -> Result<fs_archive::ExtractConflict, FsError> {
                    // N10: give the question the existing file's stat.
                    let dst_stat = {
                        let mut p = stat_dir.clone();
                        let mut ok = true;
                        for s in e.path.segments() {
                            match p.join(s) {
                                Ok(next) => p = next,
                                Err(_) => {
                                    ok = false;
                                    break;
                                }
                            }
                        }
                        if ok {
                            let cx = OpCtx::new(&stat_token);
                            stat_dest.stat(&p, false, &cx).ok()
                        } else {
                            None
                        }
                    };
                    ask_archive_conflict(&ask_handle, flags, e, dst_stat.as_ref())
                };
            let mut ectx = fs_archive::ExtractCtx {
                ask: &mut ask,
                control: &mut control,
                progress: &mut progress,
            };
            let stats = archive.extract(dest.as_ref(), &target_dir.path, &cx, &mut ectx)?;
            // B6: entries the destination refused were skipped by the
            // extractor; count them as errors and keep their texts.
            for _ in 0..stats.failed {
                handle.error();
            }
            for text in stats.failures {
                handle.add_warning(text);
            }
            handle.file_done();
            if stats.written > 0 {
                handle.record_change(ChangeKind::Created, target_dir.path.clone(), None);
            }
        }
        Ok(())
    }

    // -- delete --------------------------------------------------------

    fn run_delete(&mut self) -> Result<(), FsError> {
        let paths = match &self.handle.spec {
            JobSpec::Delete { paths } => paths.clone(),
            _ => return Err(FsError::new(FsErrorKind::Protocol("wrong job".into()))),
        };
        let mut resolved = Vec::new();
        for loc in &paths {
            if loc.path.is_root() {
                return Err(FsError::invalid_name("refusing to delete the filesystem root"));
            }
            resolved.push((self.backend(loc)?, loc.path.clone()));
        }
        for (backend, path) in &resolved {
            let token = self.token();
            let cx = OpCtx::new(&token);
            self.scan_tree(backend.as_ref(), path, &cx)?;
        }
        self.handle.set_state_phase(STATE_RUNNING, PHASE_TRANSFER);
        for (backend, path) in resolved {
            let token = self.token();
            let cx = OpCtx::new(&token);
            let handle = Arc::clone(&self.handle);
            let flags = &mut self.flags;
            let backend_for_stat = Arc::clone(&backend);
            backend.remove_tree(
                &path,
                &cx,
                &mut |p, e| {
                    handle.error();
                    let name = p.file_name().unwrap_or_default();
                    let st = backend_for_stat
                        .stat(p, false, &cx)
                        .unwrap_or_else(|_| Stat::default());
                    let ans = ask_error_on(&handle, flags, name, &st, name, None, e, false)
                        .unwrap_or(Answer::Skip { all: false });
                    match ans {
                        Answer::Retry | Answer::Remount => TreeErrorAction::Retry,
                        Answer::Cancel => {
                            handle.cancel();
                            TreeErrorAction::Skip
                        }
                        _ => {
                            let counts = counts_for(backend_for_stat.as_ref(), p, &st, &cx);
                            handle.skip(counts.0, counts.1, 0);
                            TreeErrorAction::Skip
                        }
                    }
                },
                &mut |p| {
                    handle.file_done();
                    handle.record_change(ChangeKind::Removed, p.clone(), None);
                },
            )?;
        }
        Ok(())
    }

    // -- rename / mkdir / create --------------------------------------

    fn run_simple(&mut self) -> Result<(), FsError> {
        match self.handle.spec.clone() {
            JobSpec::Rename { path, new_name } => {
                if new_name.is_empty() || new_name == b"." || new_name == b".." {
                    return Err(FsError::invalid_name("invalid new name"));
                }
                let backend = self.backend(&path)?;
                let target = path.path.parent().ok_or_else(|| {
                    FsError::invalid_name("cannot rename the filesystem root")
                })?;
                let to = target.join(&new_name)?;
                if to == path.path {
                    return Ok(());
                }
                let token = self.token();
                let cx = OpCtx::new(&token);
                backend.rename(&path.path, &to, RenameFlags { no_replace: true }, &cx)?;
                let _ = backend.sync_dir(&target, &cx);
                self.handle.file_done();
                self.handle
                    .record_change(ChangeKind::Renamed, path.path.clone(), Some(to));
                Ok(())
            }
            JobSpec::Mkdir { path } => {
                let backend = self.backend(&path)?;
                let token = self.token();
                let cx = OpCtx::new(&token);
                backend.mkdir(&path.path, None, &cx)?;
                let _ = backend.sync_dir(path.path.parent().as_ref().unwrap_or(&path.path), &cx);
                self.handle.file_done();
                self.handle.record_change(ChangeKind::Created, path.path, None);
                Ok(())
            }
            JobSpec::CreateFile { path } => {
                let backend = self.backend(&path)?;
                let token = self.token();
                let cx = OpCtx::new(&token);
                let h = backend.open_write(&path.path, WriteOpts::create_new(), &cx)?;
                h.finish()?;
                self.handle.file_done();
                self.handle.record_change(ChangeKind::Created, path.path, None);
                Ok(())
            }
            _ => Err(FsError::new(FsErrorKind::Protocol("wrong job".into()))),
        }
    }

    // -- questions -----------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    fn ask_error(
        &mut self,
        src_name: &[u8],
        src_stat: &Stat,
        dst_name: &[u8],
        dst_stat: Option<&Stat>,
        err: &FsError,
        scan: bool,
    ) -> Result<Answer, FsError> {
        let handle = Arc::clone(&self.handle);
        let answer = ask_error_on(
            &handle,
            &mut self.flags,
            src_name,
            src_stat,
            dst_name,
            dst_stat,
            err,
            scan,
        )?;
        if answer.is_cancel() {
            self.handle.cancel();
            return Err(FsError::interrupted());
        }
        Ok(answer)
    }

    fn ask_conflict(
        &mut self,
        kind: ConflictKind,
        src_name: &[u8],
        src_stat: &Stat,
        dst_name: &[u8],
        dst_stat: &Stat,
    ) -> Result<Answer, FsError> {
        // A retry item the user already answered Replace / Merge for.
        if std::mem::take(&mut self.pre_answer) {
            return Ok(match kind {
                ConflictKind::FileOntoFile => Answer::Replace { all: false },
                ConflictKind::DirOntoDir => Answer::Merge { all: false },
            });
        }
        match kind {
            ConflictKind::FileOntoFile => {
                if self.flags.replace_all {
                    return Ok(Answer::Replace { all: false });
                }
                if self.flags.skip_replace_all {
                    return Ok(Answer::Skip { all: false });
                }
            }
            ConflictKind::DirOntoDir => {
                if self.flags.merge_all {
                    return Ok(Answer::Merge { all: false });
                }
                if self.flags.skip_merge_all {
                    return Ok(Answer::Skip { all: false });
                }
            }
        }
        if self.flags.keep_both_all {
            return Ok(Answer::KeepBoth { all: false });
        }
        // Inherited answers (a retry): only for a conflict the first run
        // never met, of the kind the user answered; Keep both for files only.
        if !self.exact_top {
            let inh = &self.inherited;
            match kind {
                ConflictKind::FileOntoFile => {
                    if inh.replace_all {
                        return Ok(Answer::Replace { all: false });
                    }
                    if inh.skip_replace_all {
                        return Ok(Answer::Skip { all: false });
                    }
                    if inh.keep_both_all {
                        return Ok(Answer::KeepBoth { all: false });
                    }
                }
                ConflictKind::DirOntoDir => {
                    if inh.merge_all {
                        return Ok(Answer::Merge { all: false });
                    }
                    if inh.skip_merge_all {
                        return Ok(Answer::Skip { all: false });
                    }
                }
            }
        }
        let allowed = match kind {
            ConflictKind::FileOntoFile => {
                A_REPLACE | A_SKIP | A_RENAME | A_KEEP_BOTH | A_CANCEL
            }
            ConflictKind::DirOntoDir => A_MERGE | A_SKIP | A_RENAME | A_KEEP_BOTH | A_CANCEL,
        };
        let q = Question {
            id: 0,
            kind: Q_CONFLICT,
            allowed,
            src_name: src_name.to_vec(),
            src: src_stat.clone(),
            dst_name: dst_name.to_vec(),
            dst: Some(dst_stat.clone()),
            error: None,
            suggested_name: dst_name.to_vec(),
            payload: Vec::new(),
        };
        let ans = self.handle.ask(q)?;
        match &ans {
            Answer::Replace { all } => {
                if *all {
                    self.flags.replace_all = true;
                }
            }
            Answer::Merge { all } => {
                if *all {
                    self.flags.merge_all = true;
                }
            }
            Answer::Skip { all } => {
                if *all {
                    match kind {
                        ConflictKind::FileOntoFile => self.flags.skip_replace_all = true,
                        ConflictKind::DirOntoDir => self.flags.skip_merge_all = true,
                    }
                }
            }
            Answer::KeepBoth { all } => {
                if *all {
                    self.flags.keep_both_all = true;
                }
            }
            Answer::Rename { name } => validate_rename(name)?,
            Answer::Cancel => {
                self.handle.cancel();
                return Err(FsError::interrupted());
            }
            _ => return Err(answer_protocol_error()),
        }
        Ok(ans)
    }

    fn ask_bad_conflict(
        &mut self,
        src_name: &[u8],
        src_stat: &Stat,
        dst_name: &[u8],
        dst_stat: &Stat,
    ) -> Result<Answer, FsError> {
        let q = Question {
            id: 0,
            kind: Q_ERROR,
            allowed: A_SKIP | A_RENAME | A_CANCEL,
            src_name: src_name.to_vec(),
            src: src_stat.clone(),
            dst_name: dst_name.to_vec(),
            dst: Some(dst_stat.clone()),
            error: Some(FsError::with_message(
                FsErrorKind::IsDir,
                "a file and a directory cannot replace each other",
            )),
            suggested_name: dst_name.to_vec(),
            payload: Vec::new(),
        };
        let ans = self.handle.ask(q)?;
        match &ans {
            Answer::Skip { .. } | Answer::Rename { .. } | Answer::Cancel => {
                if matches!(ans, Answer::Cancel) {
                    self.handle.cancel();
                    return Err(FsError::interrupted());
                }
                if let Answer::Rename { name } = &ans {
                    validate_rename(name)?;
                }
                Ok(ans)
            }
            _ => Err(answer_protocol_error()),
        }
    }
}

// ---------------------------------------------------------------------------
// Frames and helpers

const X_ENTER: u8 = 0;
const X_CHILDREN: u8 = 1;
const X_POST: u8 = 2;

struct XFrame {
    sp: BPath,
    dp: BPath,
    depth: usize,
    st: Stat,
    state: u8,
    is_dir: bool,
    children: Vec<Vec<u8>>,
    next: usize,
    all_ok: bool,
    dir_key: Option<FileKey>,
    renamed: bool,
    created: bool,
    merged: bool,
    retries: usize,
    /// How `dp` was decided.
    resolution: Resolution,
    /// The item's record was already written.
    recorded: bool,
    /// The children were listed and walked.
    walked: bool,
    /// The folder failed after it was created (its children unread, or the
    /// emptied source not removed): recorded post-order.
    fail: Option<ItemOutcome>,
    /// Its post-order step (removing the emptied source folder of a move)
    /// ended the walk: [`Runner::note_abort`] records it.
    post_failed: bool,
}

impl XFrame {
    fn new(sp: BPath, dp: BPath, depth: usize, st: Stat) -> Self {
        let is_dir = st.kind.is_dir();
        XFrame {
            sp,
            dp,
            depth,
            st,
            state: X_ENTER,
            is_dir,
            children: Vec::new(),
            next: 0,
            all_ok: true,
            dir_key: None,
            renamed: false,
            created: false,
            merged: false,
            retries: 0,
            resolution: Resolution::Planned,
            recorded: false,
            walked: false,
            fail: None,
            post_failed: false,
        }
    }
}

enum DirTarget {
    /// Not transferred, and why.
    Skip(ItemOutcome),
    Transfer { target: BPath, merged: bool },
}

/// The answers an error question offers.  "Remount" only for a read-only
/// filesystem (EROFS): it is the one error a remount (read-write) can cure;
/// for anything else (a special file, a permission, a full disk) it was a
/// meaningless button.
pub(crate) fn error_answers(err: &FsError) -> u16 {
    let read_only = matches!(err.kind, FsErrorKind::ReadOnly | FsErrorKind::Io { errno: 30 });
    if read_only {
        A_ERROR_ALL
    } else {
        A_ERROR_ALL & !A_REMOUNT
    }
}

/// The free-function question helper, usable from `remove_tree` callbacks.
#[allow(clippy::too_many_arguments)]
fn ask_error_on(
    handle: &JobHandle,
    flags: &mut JobFlags,
    src_name: &[u8],
    src_stat: &Stat,
    dst_name: &[u8],
    dst_stat: Option<&Stat>,
    err: &FsError,
    scan: bool,
) -> Result<Answer, FsError> {
    if (scan && flags.skip_all_scan_errors) || (!scan && flags.skip_all_errors) {
        return Ok(Answer::Skip { all: false });
    }
    let q = Question {
        id: 0,
        kind: Q_ERROR,
        allowed: error_answers(err),
        src_name: src_name.to_vec(),
        src: src_stat.clone(),
        dst_name: dst_name.to_vec(),
        dst: dst_stat.cloned(),
        error: Some(err.clone()),
        suggested_name: Vec::new(),
        payload: Vec::new(),
    };
    let ans = handle.ask(q)?;
    match &ans {
        Answer::Skip { all } => {
            if *all {
                if scan {
                    flags.skip_all_scan_errors = true;
                } else {
                    flags.skip_all_errors = true;
                }
            }
            Ok(ans)
        }
        Answer::Retry | Answer::Remount => Ok(ans),
        Answer::Cancel => Ok(ans),
        _ => Err(answer_protocol_error()),
    }
}

/// Walk a subtree without asking questions; used for skip/rename accounting.
fn counts_for(backend: &dyn Backend, path: &BPath, st: &Stat, cx: &OpCtx<'_>) -> (u64, u64) {
    if !st.kind.is_dir() {
        let bytes = if st.kind == FileKind::File { st.size } else { 0 };
        return (1, bytes);
    }
    let mut nodes = 0u64;
    let mut bytes = 0u64;
    let mut stack = vec![path.clone()];
    let mut steps = 0usize;
    while let Some(p) = stack.pop() {
        steps += 1;
        if steps > MAX_SCAN_STEPS || cx.check().is_err() {
            break;
        }
        let Ok(st) = backend.stat(&p, false, cx) else {
            continue;
        };
        nodes += 1;
        if st.kind == FileKind::File {
            bytes += st.size;
        }
        if st.kind.is_dir() {
            let mut names = Vec::new();
            if backend
                .list(&p, cx, &mut |e| {
                    names.push(e.name);
                    std::ops::ControlFlow::Continue(())
                })
                .is_ok()
            {
                for n in names {
                    if let Ok(child) = p.join(&n) {
                        stack.push(child);
                    }
                }
            }
        }
    }
    (nodes, bytes)
}

/// M4: byte identity for SkipIfIdentical.  Streams both files through BLAKE3;
/// never compares inode numbers.
fn same_content(
    a: &dyn Backend,
    ap: &BPath,
    b: &dyn Backend,
    bp: &BPath,
    cx: &OpCtx<'_>,
) -> Result<bool, FsError> {
    let mut ha = a.open_read(ap, cx)?;
    let mut hb = b.open_read(bp, cx)?;
    let mut ba = vec![0u8; 64 * 1024];
    let mut bb = vec![0u8; 64 * 1024];
    let mut ca = blake3::Hasher::new();
    let mut cb = blake3::Hasher::new();
    loop {
        cx.check()?;
        let na = read_fill(ha.as_mut(), &mut ba).map_err(|e| FsError::from_io(&e, Some(ap.clone())))?;
        let nb = read_fill(hb.as_mut(), &mut bb).map_err(|e| FsError::from_io(&e, Some(bp.clone())))?;
        if na != nb {
            return Ok(false);
        }
        if na == 0 {
            break;
        }
        ca.update(&ba[..na]);
        cb.update(&bb[..nb]);
    }
    Ok(ca.finalize() == cb.finalize())
}

fn read_fill(h: &mut dyn fs_backend::ReadHandle, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut n = 0usize;
    while n < buf.len() {
        let r = h.read(&mut buf[n..])?;
        if r == 0 {
            break;
        }
        n += r;
    }
    Ok(n)
}

fn ensure_dir_chain(backend: &dyn Backend, dir: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
    let mut cur = BPath::root();
    for seg in dir.segments() {
        cur = cur.join(seg)?;
        if backend.stat(&cur, false, cx).is_err() {
            match backend.mkdir(&cur, None, cx) {
                Ok(()) => {}
                Err(e) if e.is_exists() => {}
                Err(e) => return Err(e),
            }
        }
    }
    Ok(())
}

fn archive_stat(e: &fs_archive::ArchiveEntry) -> Stat {
    Stat {
        kind: e.kind,
        size: e.size,
        mode: e.mode,
        mtime_ns: e.mtime_ns,
        ..Default::default()
    }
}

fn ask_archive_conflict(
    handle: &Arc<JobHandle>,
    flags: &mut JobFlags,
    e: &fs_archive::ArchiveEntry,
    dst_stat: Option<&Stat>,
) -> Result<fs_archive::ExtractConflict, FsError> {
    if e.bad {
        if flags.skip_all_errors {
            return Ok(fs_archive::ExtractConflict::Skip);
        }
        let q = Question {
            id: 0,
            kind: Q_ERROR,
            allowed: A_SKIP | A_CANCEL,
            src_name: e.raw_name.clone(),
            src: archive_stat(e),
            dst_name: e.raw_name.clone(),
            dst: dst_stat.cloned(),
            error: Some(FsError::with_message(
                FsErrorKind::InvalidName,
                "archive entry name is unsafe; it was not extracted",
            )),
            suggested_name: Vec::new(),
            payload: Vec::new(),
        };
        return match handle.ask(q)? {
            Answer::Skip { all } => {
                if all {
                    flags.skip_all_errors = true;
                }
                Ok(fs_archive::ExtractConflict::Skip)
            }
            Answer::Cancel => Ok(fs_archive::ExtractConflict::Cancel),
            _ => Err(answer_protocol_error()),
        };
    }
    if flags.replace_all {
        return Ok(fs_archive::ExtractConflict::Replace);
    }
    if flags.skip_replace_all {
        return Ok(fs_archive::ExtractConflict::Skip);
    }
    if flags.keep_both_all {
        return Ok(fs_archive::ExtractConflict::KeepBoth);
    }
    let q = Question {
        id: 0,
        kind: Q_CONFLICT,
        allowed: A_REPLACE | A_SKIP | A_RENAME | A_KEEP_BOTH | A_CANCEL,
        src_name: e.raw_name.clone(),
        src: archive_stat(e),
        dst_name: e
            .path
            .file_name()
            .map(|n| n.to_vec())
            .unwrap_or_default(),
        dst: dst_stat.cloned(),
        error: None,
        suggested_name: e
            .path
            .file_name()
            .map(|n| n.to_vec())
            .unwrap_or_default(),
        payload: Vec::new(),
    };
    let ans = handle.ask(q)?;
    match ans {
        Answer::Replace { all } => {
            if all {
                flags.replace_all = true;
            }
            Ok(fs_archive::ExtractConflict::Replace)
        }
        Answer::Skip { all } => {
            if all {
                flags.skip_replace_all = true;
            }
            Ok(fs_archive::ExtractConflict::Skip)
        }
        Answer::KeepBoth { all } => {
            if all {
                flags.keep_both_all = true;
            }
            Ok(fs_archive::ExtractConflict::KeepBoth)
        }
        Answer::Rename { name } => {
            validate_rename(&name)?;
            // N10: the frozen fs-archive API carries the typed component out
            // of band; the next KeepBoth in this thread consumes it.
            fs_archive::set_rename_override(name);
            Ok(fs_archive::ExtractConflict::KeepBoth)
        }
        Answer::Cancel => Ok(fs_archive::ExtractConflict::Cancel),
        _ => Err(answer_protocol_error()),
    }
}

/// The destination `tp` (stat `t`) is the source `sp` (stat `st`) itself: the
/// same backend and either the same file key or — for a backend whose stats
/// carry no key (SFTP, some SMB) — the very same path.
fn is_same_item(src: &dyn Backend, sp: &BPath, st: &Stat, dst: &dyn Backend, tp: &BPath, t: &Stat) -> bool {
    if !same_backend(src, dst) {
        return false;
    }
    (st.key.is_some() && st.key == t.key) || sp == tp
}

/// The longest one presence stat may take ([`Runner::presence`]).
const PRESENCE_EACH: Duration = Duration::from_millis(500);
/// The most time one job spends on presence stats in all.
const PRESENCE_BUDGET: Duration = Duration::from_secs(2);

fn emit(sink: &Option<RunSink>, ev: RunEvent) -> Result<(), FsError> {
    match sink {
        Some(s) => (s.0)(ev),
        None => Ok(()),
    }
}

fn answer_protocol_error() -> FsError {
    FsError::with_message(FsErrorKind::Protocol("unexpected answer".into()), "unexpected answer")
}

fn leaf_bytes(st: &Stat) -> u64 {
    if st.kind == FileKind::File {
        st.size
    } else {
        0
    }
}

fn validate_rename(name: &[u8]) -> Result<(), FsError> {
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') || name.contains(&0) {
        return Err(FsError::invalid_name("invalid conflict rename"));
    }
    Ok(())
}

fn rename_target(cur: &BPath, name: &[u8]) -> Result<BPath, FsError> {
    validate_rename(name)?;
    let parent = cur
        .parent()
        .ok_or_else(|| FsError::invalid_name("cannot rename the root"))?;
    parent.join(name)
}

fn keep_both(dst: &dyn Backend, cur: &BPath) -> Result<BPath, FsError> {
    let parent = cur
        .parent()
        .ok_or_else(|| FsError::invalid_name("cannot duplicate the root"))?;
    let name = cur.file_name().unwrap_or_default();
    let token = fs_backend::CancelToken::new();
    let cx = OpCtx::new(&token);
    let new_name = duplicate_name(name, |n| {
        parent
            .join(n)
            .map(|p| dst.stat(&p, false, &cx).is_ok())
            .unwrap_or(false)
    });
    parent.join(&new_name)
}

/// Encode one entry record for callers that want a question-like record.
pub fn encode_entry(name: &[u8], stat: &Stat) -> [u8; ENTRY_STRIDE] {
    let mut r = EntryRecord::new(0, name.len() as u32);
    r.kind = stat.kind.to_u8();
    r.size = stat.size;
    r.mode = stat.mode.unwrap_or(NONE_U32);
    r.mtime_ns = stat.mtime_ns.unwrap_or(NONE_I64);
    r.encode()
}

impl JobHandle {
    pub fn warning_n(&self, n: u64) {
        for _ in 0..n {
            self.warning();
        }
    }
}
