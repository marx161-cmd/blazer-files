//! Job specs and answers.

use fs_backend::Preserve;
use fs_types::wire::*;
use fs_types::Location;

pub type JobId = u64;
pub type QuestionId = u32;

/// One planned file operation, executed with a source-unchanged re-check.
#[derive(Debug, Clone)]
pub struct RunItem {
    pub src: Location,
    pub dst: Location,
    pub op: RunOp,
    pub expected: Option<ExpectedFile>,
    pub conflict: SortConflict,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ExpectedFile {
    pub size: u64,
    pub mtime_ns: Option<i64>,
    pub key: Option<fs_types::FileKey>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOp {
    Move,
    Copy,
    Delete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortConflict {
    Skip,
    /// Replace what stands at the destination (published with a plain
    /// rename over it).
    Overwrite,
    /// M2: replace, for a caller whose sink moves the old destination file
    /// away at [`RunEvent::Intent`] (the sorter's keep-aside).  The new file
    /// is then published with a NO-REPLACE primitive: a file that newly
    /// arrived at that name in the meantime (another rule, the camera, a
    /// download) is never replaced: the item fails with
    /// [`NAME_TAKEN_AGAIN`] and both files stay as they are.
    ReplaceKeptAside,
    RenameSuffix,
    /// Skip only a destination that is byte-for-byte the same file; any other
    /// collision falls back to a free suffix (never overwrite).
    SkipIfIdentical,
}

/// The error of a [`SortConflict::ReplaceKeptAside`] item whose destination
/// name was taken again after the old file was moved aside.
pub const NAME_TAKEN_AGAIN: &str =
    "the destination name was taken again while the item ran (a new file arrived there); nothing was replaced";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    Done,
    Skipped,
    Failed,
    /// S1: a move's copy is complete and published at `dst`, but the source
    /// was kept (it changed after the publish, it could not be checked, or
    /// its delete failed after a replace).  Not done: the source still
    /// exists; the destination is the run's file.
    CopiedSourceKept,
}

#[derive(Clone, Debug)]
pub struct RunItemResult {
    pub src: Location,
    pub dst: Option<Location>,
    pub outcome: RunOutcome,
    pub error: Option<String>,
}

/// Events from one RunPlan item, in order: `Intent` before the filesystem
/// operation (so a crash cannot move a file without a record), `Done` after,
/// and `CreatedDir` for each directory the plan actually created.
#[derive(Clone, Debug)]
pub enum RunEvent {
    Intent(RunItem),
    Done(RunItemResult),
    CreatedDir {
        path: fs_types::BPath,
        key: Option<fs_types::FileKey>,
    },
}

/// The journal hook.  Returning an error fails the run (never ignore a
/// journal write).
#[derive(Clone)]
pub struct RunSink(
    pub std::sync::Arc<dyn Fn(RunEvent) -> Result<(), fs_types::FsError> + Send + Sync>,
);

impl std::fmt::Debug for RunSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "RunSink")
    }
}

#[derive(Clone)]
pub enum JobSpec {
    Copy {
        sources: Vec<Location>,
        target_dir: Location,
        preserve: Preserve,
    },
    Move {
        sources: Vec<Location>,
        target_dir: Location,
    },
    Delete {
        paths: Vec<Location>,
    },
    Rename {
        path: Location,
        new_name: Vec<u8>,
    },
    Mkdir {
        path: Location,
    },
    CreateFile {
        path: Location,
    },
    Pack {
        sources: Vec<Location>,
        output: Location,
        format: fs_archive::ArchiveFormat,
        password: Option<String>,
    },
    Extract {
        archives: Vec<Location>,
        target_dir: Location,
        password: Option<String>,
    },
    RunPlan {
        items: Vec<RunItem>,
        sink: Option<RunSink>,
    },
}

impl std::fmt::Debug for JobSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            JobSpec::Copy { sources, target_dir, preserve } => f
                .debug_struct("Copy")
                .field("sources", sources)
                .field("target_dir", target_dir)
                .field("preserve", preserve)
                .finish(),
            JobSpec::Move { sources, target_dir } => f
                .debug_struct("Move")
                .field("sources", sources)
                .field("target_dir", target_dir)
                .finish(),
            JobSpec::Delete { paths } => {
                f.debug_struct("Delete").field("paths", paths).finish()
            }
            JobSpec::Rename { path, new_name } => f
                .debug_struct("Rename")
                .field("path", path)
                .field("new_name", new_name)
                .finish(),
            JobSpec::Mkdir { path } => f.debug_struct("Mkdir").field("path", path).finish(),
            JobSpec::CreateFile { path } => {
                f.debug_struct("CreateFile").field("path", path).finish()
            }
            // X4: never print an archive password.
            JobSpec::Pack { sources, output, format, password } => f
                .debug_struct("Pack")
                .field("sources", sources)
                .field("output", output)
                .field("format", format)
                .field("password", &password.as_ref().map(|_| "<redacted>"))
                .finish(),
            JobSpec::Extract { archives, target_dir, password } => f
                .debug_struct("Extract")
                .field("archives", archives)
                .field("target_dir", target_dir)
                .field("password", &password.as_ref().map(|_| "<redacted>"))
                .finish(),
            JobSpec::RunPlan { items, sink } => f
                .debug_struct("RunPlan")
                .field("items", items)
                .field("sink", sink)
                .finish(),
        }
    }
}

impl JobSpec {
    pub fn kind(&self) -> u8 {
        match self {
            JobSpec::Copy { .. } => JOB_COPY,
            JobSpec::Move { .. } => JOB_MOVE,
            JobSpec::Delete { .. } => JOB_DELETE,
            JobSpec::Rename { .. } => JOB_RENAME,
            JobSpec::Mkdir { .. } => JOB_MKDIR,
            JobSpec::CreateFile { .. } => JOB_CREATE_FILE,
            JobSpec::Pack { .. } => JOB_PACK,
            JobSpec::Extract { .. } => JOB_EXTRACT,
            JobSpec::RunPlan { .. } => JOB_RUN_PLAN,
        }
    }

    /// Delete / rename / mkdir / create do not wait behind long transfers.
    pub fn is_immediate(&self) -> bool {
        // Pack/Extract are multi-gigabyte transfers: they belong in the
        // transfer queue, not next to delete/rename (B5).
        matches!(
            self,
            JobSpec::Delete { .. }
                | JobSpec::Rename { .. }
                | JobSpec::Mkdir { .. }
                | JobSpec::CreateFile { .. }
                | JobSpec::RunPlan { .. }
        )
    }
}

/// One answer to one question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Replace { all: bool },
    Merge { all: bool },
    Skip { all: bool },
    Rename { name: Vec<u8> },
    KeepBoth { all: bool },
    Retry,
    Cancel,
    UserActionDone { ok: bool },
    Remount,
}

impl Answer {
    pub fn bit(&self) -> u16 {
        match self {
            Answer::Replace { .. } => A_REPLACE,
            Answer::Merge { .. } => A_MERGE,
            Answer::Skip { .. } => A_SKIP,
            Answer::Rename { .. } => A_RENAME,
            Answer::KeepBoth { .. } => A_KEEP_BOTH,
            Answer::Retry => A_RETRY,
            Answer::Cancel => A_CANCEL,
            Answer::UserActionDone { .. } => A_USER_ACTION_DONE,
            Answer::Remount => A_REMOUNT,
        }
    }

    pub fn is_allowed(&self, mask: u16) -> bool {
        mask & self.bit() != 0
    }

    pub fn is_cancel(&self) -> bool {
        matches!(self, Answer::Cancel)
    }
}

/// Sticky "apply to all" answers as bits: what a job ended with
/// ([`crate::outcome::ItemReport::policy`]) and what a job may start with
/// ([`JobOptions::policy`]).  Error answers ("Skip all errors") are never part
/// of it: a retry exists to try the errors again.
pub mod policy {
    /// File onto file: Replace all.
    pub const REPLACE_ALL: u32 = 1;
    /// File onto file: Skip all.
    pub const SKIP_REPLACE_ALL: u32 = 2;
    /// Folder onto folder: Merge all.
    pub const MERGE_ALL: u32 = 4;
    /// Folder onto folder: Skip all.
    pub const SKIP_MERGE_ALL: u32 = 8;
    /// Any conflict: Keep both, all.  Inherited by a job at submit it answers
    /// FILE conflicts only: a folder is never split into `dir (1)` by an
    /// answer the user gave somewhere else.
    pub const KEEP_BOTH_ALL: u32 = 16;
    /// A copy/move into itself: Skip all.
    pub const SKIP_INTO_ITSELF: u32 = 32;
    pub const ALL: u32 = 63;
}

/// One source's exact destination for a copy/move submitted with
/// [`JobOptions::targets`] (a retry): `path` is on the target folder's
/// backend.  `replace`: the user already answered Replace (file) / Merge
/// (folder) for this very item, so a conflict at `path` is not asked again.
///
/// The conflict of an item WITH an exact target is never pre-answered by the
/// inherited [`JobOptions::policy`]: its destination was decided by the first
/// run (a folder it created, a name it chose), so it is either `replace` or
/// asked again.  The policy only answers conflicts the retry meets for the
/// first time (inside a folder, or an item without an exact target).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetOverride {
    pub path: fs_types::BPath,
    pub replace: bool,
}

/// Submit-time options of a copy/move.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JobOptions {
    /// [`policy`] bits the job starts with.
    pub policy: u32,
    /// Empty, or one entry per source: `None` = target folder + the source's
    /// name (as a plain submit), `Some` = that exact destination.
    pub targets: Vec<Option<TargetOverride>>,
    /// A move only (a retry): source folders to remove after the transfer IF
    /// they are then empty, in the order given (deepest first).  A plain
    /// rmdir each, never recursive: a folder that still holds anything (an
    /// item the user skipped) stays, silently.  Each must be a proper
    /// ancestor of one of the job's sources on the same root, else ignored.
    pub prune: Vec<fs_types::Location>,
}

/// The human label of a conflict answer for the job flags bookkeeping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictKind {
    FileOntoFile,
    DirOntoDir,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answer_bits_are_in_the_masks() {
        assert!(Answer::Replace { all: false }.is_allowed(A_CONFLICT_ALL));
        assert!(Answer::KeepBoth { all: true }.is_allowed(A_CONFLICT_ALL));
        assert!(!Answer::Merge { all: false }.is_allowed(A_ERROR_ALL));
        assert!(Answer::Retry.is_allowed(A_ERROR_ALL));
        assert!(Answer::Skip { all: false }.is_allowed(A_ERROR_ALL));
        assert!(Answer::Cancel.is_cancel());
    }

    #[test]
    fn spec_kinds_and_immediate() {
        let loc = Location::local_bytes(b"/x").unwrap();
        let copy = JobSpec::Copy {
            sources: vec![loc.clone()],
            target_dir: loc.clone(),
            preserve: Preserve::Basic,
        };
        assert_eq!(copy.kind(), JOB_COPY);
        assert!(!copy.is_immediate());
        assert!(JobSpec::Delete { paths: vec![loc.clone()] }.is_immediate());
        assert!(JobSpec::Mkdir { path: loc }.is_immediate());
    }
}
