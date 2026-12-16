//! Per-job state: consistent progress snapshot, the parked-question protocol,
//! pause/cancel and the changed-path result batch.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use fs_backend::{CancelToken, Preserve};
use fs_types::wire::*;
use fs_types::{BPath, EntryRecord, FsError, FsErrorKind, Location, QuestionRecord, Stat};

use crate::outcome::{ItemRecord, ItemReport};
use crate::spec::{Answer, JobId, JobOptions, JobSpec, QuestionId};

/// Lock a mutex even if an earlier panic poisoned it.  A panic in one job must
/// not take down `snapshot()` for every other job.
pub trait LockOk<T> {
    fn lock_ok(&self) -> MutexGuard<'_, T>;
}

impl<T> LockOk<T> for Mutex<T> {
    fn lock_ok(&self) -> MutexGuard<'_, T> {
        self.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

// ---------------------------------------------------------------------------
// Questions

/// One parked question, awaiting [`Answer`].
#[derive(Debug, Clone)]
pub struct Question {
    pub id: QuestionId,
    pub kind: u8,
    pub allowed: u16,
    pub src_name: Vec<u8>,
    pub src: Stat,
    pub dst_name: Vec<u8>,
    pub dst: Option<Stat>,
    pub error: Option<FsError>,
    pub suggested_name: Vec<u8>,
    pub payload: Vec<u8>,
}

fn record_for(name: &[u8], stat: &Stat) -> EntryRecord {
    let mut r = EntryRecord::new(0, name.len() as u32);
    r.kind = stat.kind.to_u8();
    r.link_off = NONE_U32;
    r.mode = stat.mode.unwrap_or(NONE_U32);
    r.uid = stat.uid.unwrap_or(NONE_U32);
    r.gid = stat.gid.unwrap_or(NONE_U32);
    r.size = stat.size;
    r.mtime_ns = stat.mtime_ns.unwrap_or(NONE_I64);
    r.atime_ns = stat.atime_ns.unwrap_or(NONE_I64);
    r.btime_ns = stat.btime_ns.unwrap_or(NONE_I64);
    r.key_a = stat.key.map(|k| k.a).unwrap_or(0);
    r.key_b = stat.key.map(|k| k.b).unwrap_or(0);
    r.blocks = stat.blocks.unwrap_or(NONE_U64);
    r.ext_off = fs_types::name_ext_off(name) as u32;
    r
}

impl Question {
    pub fn encode(&self) -> Vec<u8> {
        let err = self.error.as_ref();
        QuestionRecord {
            question_id: self.id,
            kind: self.kind,
            allowed_answers: self.allowed,
            src: record_for(&self.src_name, &self.src),
            dst: self.dst.as_ref().map(|s| record_for(&self.dst_name, s)),
            error_code: err.map(|e| e.kind.code()).unwrap_or(0),
            error_message: err
                .map(|e| e.to_string().into_bytes())
                .unwrap_or_default(),
            suggested_name: self.suggested_name.clone(),
            payload: self.payload.clone(),
            src_name: self.src_name.clone(),
            dst_name: self.dst_name.clone(),
        }
        .encode()
    }
}

/// An encoded question, as returned by [`JobEngine::question`](crate::JobEngine::question).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionBuf {
    pub bytes: Vec<u8>,
}

impl QuestionBuf {
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }
}

// ---------------------------------------------------------------------------
// Changed paths

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeKind {
    Created = 1,
    Removed = 2,
    Renamed = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathChange {
    pub kind: ChangeKind,
    pub path: BPath,
    pub other: Option<BPath>,
}

// ---------------------------------------------------------------------------
// Consistent progress state

struct ProgressState {
    seq: u64,
    state: u8,
    phase: u8,
    flags: u8,
    question_id: u32,
    files_total: u64,
    files_done: u64,
    bytes_total: u64,
    bytes_done: u64,
    skipped: u64,
    errors: u64,
    rate_bps: u64,
    last_error_code: i32,
    last_rate_at: Instant,
    last_rate_bytes: u64,
}

impl ProgressState {
    fn new() -> Self {
        ProgressState {
            seq: 1,
            state: STATE_QUEUED,
            phase: PHASE_NONE,
            flags: 0,
            question_id: 0,
            files_total: 0,
            files_done: 0,
            bytes_total: 0,
            bytes_done: 0,
            skipped: 0,
            errors: 0,
            rate_bps: 0,
            last_error_code: 0,
            last_rate_at: Instant::now(),
            last_rate_bytes: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Job handle

pub struct JobHandle {
    pub id: JobId,
    pub kind: u8,
    pub spec: JobSpec,
    /// Submit-time options (copy/move): starting policy, exact targets.
    pub options: JobOptions,
    pub cancel: CancelToken,
    progress: Mutex<ProgressState>,
    current_name: Mutex<Vec<u8>>,
    started_ms: u64,
    paused: Mutex<bool>,
    pause_cv: Condvar,
    question: Mutex<Option<Question>>,
    answer_slot: Mutex<Option<(QuestionId, Answer)>>,
    answer_cv: Condvar,
    next_question: AtomicU32,
    answered: AtomicU32,
    results: Mutex<Vec<PathChange>>,
    results_truncated: AtomicBool,
    warnings: AtomicU64,
    warning_log: Mutex<Vec<String>>,
    final_error: Mutex<Option<FsError>>,
    report: Mutex<ItemReport>,
}

impl JobHandle {
    pub fn new(id: JobId, spec: JobSpec) -> Self {
        Self::with_options(id, spec, JobOptions::default())
    }

    pub fn with_options(id: JobId, spec: JobSpec, options: JobOptions) -> Self {
        JobHandle {
            id,
            kind: spec.kind(),
            spec,
            options,
            cancel: CancelToken::new(),
            progress: Mutex::new(ProgressState::new()),
            current_name: Mutex::new(Vec::new()),
            started_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_millis() as u64)
                .unwrap_or(0),
            paused: Mutex::new(false),
            pause_cv: Condvar::new(),
            question: Mutex::new(None),
            answer_slot: Mutex::new(None),
            answer_cv: Condvar::new(),
            next_question: AtomicU32::new(0),
            answered: AtomicU32::new(0),
            results: Mutex::new(Vec::new()),
            results_truncated: AtomicBool::new(false),
            warnings: AtomicU64::new(0),
            warning_log: Mutex::new(Vec::new()),
            final_error: Mutex::new(None),
            report: Mutex::new(ItemReport::default()),
        }
    }

    // -- state ---------------------------------------------------------

    pub fn state(&self) -> u8 {
        self.progress.lock_ok().state
    }

    pub fn phase(&self) -> u8 {
        self.progress.lock_ok().phase
    }

    pub fn is_finished(&self) -> bool {
        matches!(
            self.state(),
            STATE_DONE | STATE_FAILED | STATE_CANCELLED
        )
    }

    pub fn set_state(&self, state: u8) {
        let mut p = self.progress.lock_ok();
        p.state = state;
        p.seq += 1;
    }

    pub fn set_phase(&self, phase: u8) {
        let mut p = self.progress.lock_ok();
        p.phase = phase;
        p.seq += 1;
    }

    pub fn set_state_phase(&self, state: u8, phase: u8) {
        let mut p = self.progress.lock_ok();
        p.state = state;
        p.phase = phase;
        p.seq += 1;
    }

    pub fn set_flag(&self, flag: u8) {
        let mut p = self.progress.lock_ok();
        p.flags |= flag;
        p.seq += 1;
    }

    pub fn clear_flag(&self, flag: u8) {
        let mut p = self.progress.lock_ok();
        p.flags &= !flag;
        p.seq += 1;
    }

    pub fn set_last_error(&self, code: i32) {
        let mut p = self.progress.lock_ok();
        p.last_error_code = code;
        p.seq += 1;
    }

    pub fn set_current_name(&self, name: &[u8]) {
        let mut n = self.current_name.lock_ok();
        n.clear();
        n.extend_from_slice(name);
    }

    pub fn current_name(&self) -> Vec<u8> {
        self.current_name.lock_ok().clone()
    }

    // -- totals and progress ------------------------------------------

    pub fn add_totals(&self, nodes: u64, bytes: u64) {
        let mut p = self.progress.lock_ok();
        p.files_total = p.files_total.saturating_add(nodes);
        p.bytes_total = p.bytes_total.saturating_add(bytes);
        p.seq += 1;
    }

    /// Replace a provisional total (pack/extract know the whole plan before
    /// they start, so the percentage means something from the first byte).
    pub fn set_totals(&self, nodes: u64, bytes: u64) {
        let mut p = self.progress.lock_ok();
        p.files_total = nodes;
        p.bytes_total = bytes;
        p.seq += 1;
    }

    pub fn add_bytes(&self, delta: u64) {
        let mut p = self.progress.lock_ok();
        p.bytes_done = p.bytes_done.saturating_add(delta);
        let now = Instant::now();
        let elapsed = now.duration_since(p.last_rate_at);
        if elapsed >= Duration::from_millis(50) {
            let delta_bytes = p.bytes_done.saturating_sub(p.last_rate_bytes);
            let rate = delta_bytes as f64 / elapsed.as_secs_f64();
            p.rate_bps = if p.rate_bps == 0 {
                rate as u64
            } else {
                (p.rate_bps.saturating_mul(3) + rate as u64) / 4
            };
            p.last_rate_at = now;
            p.last_rate_bytes = p.bytes_done;
        }
        p.seq += 1;
    }

    pub fn file_done(&self) {
        let mut p = self.progress.lock_ok();
        p.files_done = p.files_done.saturating_add(1);
        p.seq += 1;
    }

    /// Count an already-transferred directory tree as done (whole-dir rename).
    pub fn subtree_done(&self, nodes: u64, bytes: u64) {
        let mut p = self.progress.lock_ok();
        p.files_done = p.files_done.saturating_add(nodes);
        p.files_total = p.files_total.max(p.files_done);
        p.bytes_done = p.bytes_done.saturating_add(bytes);
        p.bytes_total = p.bytes_total.max(p.bytes_done);
        p.seq += 1;
    }

    /// A skipped node/subtree: remove what will not be transferred from the
    /// totals so `done <= total` always holds.  `copied` bytes were already
    /// added to `bytes_done` for the current file.
    pub fn skip(&self, nodes: u64, bytes: u64, copied: u64) {
        let mut p = self.progress.lock_ok();
        p.files_total = p.files_total.saturating_sub(nodes);
        let uncopied = bytes.saturating_sub(copied);
        p.bytes_total = p.bytes_total.saturating_sub(uncopied);
        if p.bytes_total < p.bytes_done {
            p.bytes_total = p.bytes_done;
        }
        if p.files_total < p.files_done {
            p.files_total = p.files_done;
        }
        p.skipped = p.skipped.saturating_add(nodes.max(1));
        p.seq += 1;
    }

    pub fn error(&self) {
        let mut p = self.progress.lock_ok();
        p.errors = p.errors.saturating_add(1);
        p.seq += 1;
    }

    pub fn warning(&self) {
        self.warnings.fetch_add(1, Ordering::Relaxed);
    }

    pub fn warnings(&self) -> u64 {
        self.warnings.load(Ordering::Relaxed)
    }

    /// Additive: record a warning with its text (in memory only; the 128-byte
    /// snapshot keeps its existing layout).
    pub fn add_warning(&self, text: String) {
        self.warnings.fetch_add(1, Ordering::Relaxed);
        let mut log = self.warning_log.lock_ok();
        if log.len() < 1024 {
            log.push(text);
        }
    }

    pub fn warning_texts(&self) -> Vec<String> {
        self.warning_log.lock_ok().clone()
    }

    /// A single consistent snapshot.  Everything lives under one mutex, so the
    /// fixed record can never show `bytes_done > bytes_total`.
    pub fn snapshot(&self) -> JobSnapshot {
        let p = self.progress.lock_ok();
        JobSnapshot {
            job_id: self.id,
            seq: p.seq,
            kind: self.kind,
            state: p.state,
            phase: p.phase,
            flags: p.flags,
            question_id: p.question_id,
            files_total: p.files_total,
            files_done: p.files_done,
            bytes_total: p.bytes_total,
            bytes_done: p.bytes_done,
            skipped: p.skipped,
            errors: p.errors,
            started_ms: self.started_ms,
            rate_bps: p.rate_bps,
            current_name_off: 0,
            current_name_len: 0,
            last_error_code: p.last_error_code,
        }
    }

    // -- question protocol --------------------------------------------

    fn next_question_id(&self) -> QuestionId {
        self.next_question.fetch_add(1, Ordering::SeqCst) + 1
    }

    /// Ask one question and park until it is answered or the job is cancelled.
    pub fn ask(&self, mut q: Question) -> Result<Answer, FsError> {
        q.id = self.next_question_id();
        let qid = q.id;

        let mut answer = self.answer_slot.lock_ok();
        *answer = None;
        self.answered.store(0, Ordering::SeqCst);
        {
            let mut slot = self.question.lock_ok();
            *slot = Some(q);
        }
        let (prev_state, prev_phase) = {
            let mut p = self.progress.lock_ok();
            let prev = (p.state, p.phase);
            p.state = STATE_AWAITING_ANSWER;
            p.flags |= SNAP_FLAG_HAS_QUESTION;
            p.question_id = qid;
            p.seq += 1;
            prev
        };

        let result = loop {
            if self.cancel.is_cancelled() {
                break Err(FsError::interrupted());
            }
            if let Some((answered_id, ans)) = answer.take() {
                if answered_id == qid {
                    break Ok(ans);
                }
                // An answer for an older question: ignore it.
            }
            let (guard, _) = self
                .answer_cv
                .wait_timeout(answer, Duration::from_millis(20))
                .unwrap();
            answer = guard;
        };

        {
            let mut slot = self.question.lock_ok();
            *slot = None;
        }
        {
            let mut p = self.progress.lock_ok();
            p.flags &= !SNAP_FLAG_HAS_QUESTION;
            p.question_id = 0;
            if !self.cancel.is_cancelled() {
                p.state = if prev_state == STATE_AWAITING_ANSWER {
                    STATE_RUNNING
                } else {
                    prev_state
                };
                p.phase = prev_phase;
            }
            p.seq += 1;
        }
        result
    }

    pub fn answer(&self, qid: QuestionId, ans: Answer) -> Result<(), FsError> {
        let current = {
            let slot = self.question.lock_ok();
            slot.as_ref().map(|q| (q.id, q.allowed))
        };
        let (expected, allowed) = match current {
            Some((id, allowed)) => (id, allowed),
            None => {
                return Err(FsError::with_message(
                    FsErrorKind::Protocol("no question is pending".into()),
                    "no question",
                ))
            }
        };
        if qid != expected {
            return Err(FsError::with_message(
                FsErrorKind::Protocol(format!("question {qid} is not pending")),
                "stale question id",
            ));
        }
        if !ans.is_allowed(allowed) {
            return Err(FsError::with_message(
                FsErrorKind::Protocol("answer not allowed".into()),
                "answer not allowed for this question",
            ));
        }
        if self.answered.swap(qid, Ordering::SeqCst) == qid {
            return Err(FsError::with_message(
                FsErrorKind::Protocol("question already answered".into()),
                "question already answered",
            ));
        }
        *self.answer_slot.lock_ok() = Some((qid, ans));
        self.answer_cv.notify_all();
        Ok(())
    }

    pub fn question(&self) -> Option<QuestionBuf> {
        self.question
            .lock()
            .unwrap()
            .as_ref()
            .map(|q| QuestionBuf { bytes: q.encode() })
    }

    // -- control -------------------------------------------------------

    pub fn pause(&self) {
        *self.paused.lock_ok() = true;
        self.set_flag(SNAP_FLAG_PAUSED);
    }

    pub fn resume(&self) {
        *self.paused.lock_ok() = false;
        self.clear_flag(SNAP_FLAG_PAUSED);
        self.pause_cv.notify_all();
    }

    pub fn is_paused(&self) -> bool {
        *self.paused.lock_ok()
    }

    pub fn cancel(&self) {
        self.cancel.cancel();
        *self.paused.lock_ok() = false;
        self.pause_cv.notify_all();
        self.answer_cv.notify_all();
        // A parked question must not leave HAS_QUESTION set.
        let mut p = self.progress.lock_ok();
        p.flags &= !SNAP_FLAG_PAUSED;
        p.seq += 1;
    }

    /// Cancel check + pause gate, used between nodes and chunks.
    pub fn check_control(&self) -> Result<(), FsError> {
        loop {
            self.cancel.check()?;
            let paused = self.paused.lock_ok();
            if !*paused {
                return Ok(());
            }
            let _ = self
                .pause_cv
                .wait_timeout(paused, Duration::from_millis(50))
                .unwrap();
        }
    }

    // -- results -------------------------------------------------------

    pub fn record_change(&self, kind: ChangeKind, path: BPath, other: Option<BPath>) {
        let mut r = self.results.lock_ok();
        if r.len() < 10_000 {
            r.push(PathChange { kind, path, other });
        } else {
            self.results_truncated.store(true, Ordering::Relaxed);
        }
    }

    pub fn results_truncated(&self) -> bool {
        self.results_truncated.load(Ordering::Relaxed)
    }

    /// Drain the changed-path batch into `out` (`u32 count`, then kind u8,
    /// path blob, other blob).  Returns whether anything was written.
    pub fn take_results(&self, out: &mut Vec<u8>) -> bool {
        let mut r = self.results.lock_ok();
        if r.is_empty() {
            return false;
        }
        let start = out.len();
        out.extend_from_slice(&(r.len() as u32).to_le_bytes());
        for c in r.drain(..) {
            out.push(c.kind as u8);
            let p = c.path.to_bytes();
            out.extend_from_slice(&(p.len() as u32).to_le_bytes());
            out.extend_from_slice(&p);
            let o = c.other.map(|o| o.to_bytes()).unwrap_or_default();
            out.extend_from_slice(&(o.len() as u32).to_le_bytes());
            out.extend_from_slice(&o);
        }
        out.len() > start
    }

    pub fn results_len(&self) -> usize {
        self.results.lock_ok().len()
    }

    // -- per-item outcomes (copy/move) -----------------------------------

    pub fn init_items(&self, items: Vec<ItemRecord>) {
        self.report.lock_ok().init(items);
    }

    pub fn set_top_item(&self, i: usize, rec: ItemRecord) {
        self.report.lock_ok().set_top(i, rec);
    }

    pub fn push_descendant(&self, rec: ItemRecord) {
        self.report.lock_ok().push_descendant(rec);
    }

    pub fn set_policy(&self, bits: u32) {
        self.report.lock_ok().policy = bits;
    }

    /// A copy of the per-item report (empty, `recorded == false`, for a job
    /// that is not a copy/move).
    pub fn item_report(&self) -> ItemReport {
        self.report.lock_ok().clone()
    }

    // -- finishing -----------------------------------------------------

    pub fn finish_done(&self) {
        self.cancel.reset();
        self.set_state_phase(STATE_DONE, PHASE_NONE);
    }

    pub fn finish_cancelled(&self) {
        self.set_state_phase(STATE_CANCELLED, PHASE_NONE);
    }

    pub fn finish_failed(&self, e: &FsError) {
        if matches!(
            e.kind,
            FsErrorKind::Interrupted
        ) {
            self.finish_cancelled();
            return;
        }
        self.set_last_error(e.kind.code());
        *self.final_error.lock_ok() = Some(e.clone());
        self.set_state_phase(STATE_FAILED, PHASE_NONE);
    }

    pub fn final_error(&self) -> Option<FsError> {
        self.final_error.lock_ok().clone()
    }

    /// The kind of the spec, for tests and the snapshot.
    pub fn preserve(&self) -> Preserve {
        match &self.spec {
            JobSpec::Copy { preserve, .. } => *preserve,
            _ => Preserve::All,
        }
    }
}

/// Helper for the engine: locations of a spec's sources.
pub fn spec_sources(spec: &JobSpec) -> Vec<&Location> {
    match spec {
        JobSpec::Copy { sources, .. } | JobSpec::Move { sources, .. } => sources.iter().collect(),
        JobSpec::Delete { paths } => paths.iter().collect(),
        JobSpec::Rename { path, .. } | JobSpec::Mkdir { path } | JobSpec::CreateFile { path } => {
            vec![path]
        }
        JobSpec::Pack { sources, output, .. } => {
            let mut v = sources.iter().collect::<Vec<_>>();
            v.push(output);
            v
        }
        JobSpec::Extract { archives, target_dir, .. } => {
            let mut v = archives.iter().collect::<Vec<_>>();
            v.push(target_dir);
            v
        }
        JobSpec::RunPlan { items, .. } => items.iter().map(|i| &i.src).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spec::Answer;

    fn handle() -> JobHandle {
        let loc = Location::local_bytes(b"/a").unwrap();
        JobHandle::new(
            1,
            JobSpec::Copy {
                sources: vec![loc.clone()],
                target_dir: loc,
                preserve: Preserve::Basic,
            },
        )
    }

    #[test]
    fn snapshot_is_consistent_under_updates() {
        let h = handle();
        h.add_totals(10, 100);
        for _ in 0..5 {
            h.add_bytes(10);
            h.file_done();
            let s = h.snapshot();
            assert!(s.bytes_done <= s.bytes_total);
            assert!(s.files_done <= s.files_total);
        }
        h.skip(2, 20, 0);
        let s = h.snapshot();
        assert!(s.bytes_done <= s.bytes_total);
        assert!(s.files_done <= s.files_total);
        assert!(s.skipped >= 2);
    }

    #[test]
    fn question_ids_increment_and_answers_validate() {
        let h = std::sync::Arc::new(handle());
        let h2 = std::sync::Arc::clone(&h);
        // Ask on another thread so we can answer from this one.
        let t = std::thread::spawn(move || {
            let q = Question {
                id: 0,
                kind: Q_CONFLICT,
                allowed: A_CONFLICT_ALL,
                src_name: b"a".to_vec(),
                src: Stat::file(1),
                dst_name: b"b".to_vec(),
                dst: Some(Stat::file(2)),
                error: None,
                suggested_name: b"a (1)".to_vec(),
                payload: Vec::new(),
            };
            h2.ask(q).unwrap()
        });
        // Wait for the question to be visible.
        let mut id = 0;
        for _ in 0..200 {
            if let Some(q) = h.question() {
                let rec = fs_types::QuestionRecord::decode(q.as_slice()).unwrap();
                id = rec.question_id;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(id > 0);
        assert!(h.answer(id + 1, Answer::Skip { all: false }).is_err());
        h.answer(id, Answer::Skip { all: false }).unwrap();
        let a = t.join().unwrap();
        assert_eq!(a, Answer::Skip { all: false });
        assert_ne!(h.state(), STATE_AWAITING_ANSWER);
        assert_ne!(h.snapshot().flags & SNAP_FLAG_HAS_QUESTION, SNAP_FLAG_HAS_QUESTION);
    }

    #[test]
    fn a_second_answer_to_the_same_question_is_rejected() {
        let h = std::sync::Arc::new(handle());
        let h2 = std::sync::Arc::clone(&h);
        let t = std::thread::spawn(move || {
            let q = Question {
                id: 0,
                kind: Q_CONFLICT,
                allowed: A_CONFLICT_ALL,
                src_name: b"a".to_vec(),
                src: Stat::file(1),
                dst_name: b"b".to_vec(),
                dst: Some(Stat::file(2)),
                error: None,
                suggested_name: Vec::new(),
                payload: Vec::new(),
            };
            h2.ask(q)
        });
        let mut qid = 0;
        for _ in 0..200 {
            if let Some(q) = h.question() {
                qid = fs_types::QuestionRecord::decode(q.as_slice()).unwrap().question_id;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(qid > 0);
        h.answer(qid, Answer::Skip { all: false }).unwrap();
        let second = h.answer(qid, Answer::Replace { all: true });
        assert!(second.is_err(), "the second answer must be rejected");
        assert_eq!(t.join().unwrap().unwrap(), Answer::Skip { all: false });
    }

    #[test]
    fn changed_path_batch_sets_a_truncation_flag() {
        let h = handle();
        for _ in 0..10_005 {
            h.record_change(crate::handle::ChangeKind::Created, fs_types::BPath::root(), None);
        }
        assert!(h.results_truncated());
        let mut out = Vec::new();
        assert!(h.take_results(&mut out));
        let count = u32::from_le_bytes(out[0..4].try_into().unwrap());
        assert_eq!(count, 10_000);
    }

    #[test]
    fn cancel_wakes_a_parked_question() {
        let h = std::sync::Arc::new(handle());
        let h2 = std::sync::Arc::clone(&h);
        let t = std::thread::spawn(move || {
            let q = Question {
                id: 0,
                kind: Q_ERROR,
                allowed: A_ERROR_ALL,
                src_name: b"a".to_vec(),
                src: Stat::file(1),
                dst_name: Vec::new(),
                dst: None,
                error: Some(FsError::with_message(FsErrorKind::AccessDenied, "x")),
                suggested_name: Vec::new(),
                payload: Vec::new(),
            };
            h2.ask(q)
        });
        std::thread::sleep(Duration::from_millis(20));
        let start = Instant::now();
        h.cancel();
        let r = t.join().unwrap();
        assert!(r.unwrap_err().is_interrupted());
        assert!(start.elapsed() < Duration::from_millis(500));
    }
}
