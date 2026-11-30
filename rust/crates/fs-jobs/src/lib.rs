//! `fs-jobs`: the file-job engine.
//!
//! Specs in, a bounded worker queue, scan-then-transfer with a conflict state
//! machine, parked questions answered from the UI thread, consistent fixed-size
//! progress snapshots, pause/cancel, duplicate naming and a changed-path batch.

pub mod dupname;
pub mod engine;
pub mod handle;
pub mod spec;

pub use dupname::duplicate_name;
pub use engine::JobEngine;
pub use handle::{
    ChangeKind, JobHandle, PathChange, Question, QuestionBuf,
};
pub use spec::{
    Answer, ConflictKind, ExpectedFile, JobId, JobSpec, QuestionId, RunEvent, RunItem,
    RunItemResult, RunOp, RunOutcome, RunSink, SortConflict,
};

#[cfg(test)]
mod tests;
