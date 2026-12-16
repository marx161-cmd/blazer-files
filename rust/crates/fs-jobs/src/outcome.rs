//! Per-item outcomes of a copy/move (round 4, "Retry these" made exact).
//!
//! Every TOP-LEVEL source of a copy/move gets one [`ItemRecord`], in source
//! order, never truncated: where it went (the destination actually used after
//! a "Keep both" rename or a merge), how it ended, and for a folder whether
//! every descendant completed.  Every descendant that did NOT complete (failed,
//! skipped, cancelled, or never reached because the job stopped) gets its own
//! record in a second list, capped at [`DESCENDANT_CAP`] with an explicit
//! `truncated` flag; each top-level record counts its unfinished descendants
//! (`unfinished_descendants`) including the ones the cap dropped, so a reader
//! can tell per folder whether its list is whole.
//!
//! After a failure the engine looks at what exists where (`src_state`,
//! `dst_state`, a fresh no-follow stat each), so a move that fell back to
//! copy + delete and failed between the two says which copy survived.

use fs_types::BPath;

/// The most descendant records one job keeps.
pub const DESCENDANT_CAP: usize = 10_000;

/// Why an item was skipped without an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipWhy {
    /// The user said Skip to a question that was not an I/O error (a copy
    /// into itself).
    User = 1,
    /// The user (or a sticky "apply to all") answered Skip to a name conflict.
    Conflict = 2,
    /// The item already is the destination (a move onto itself, a copy onto
    /// the same inode through an alias): nothing to do, nothing missing.
    AlreadyThere = 3,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemOutcome {
    Done,
    /// An error ended the item (the user answered Skip / Skip all to it, or
    /// it ended the job).  `code` is `FsErrorKind::code()`.
    Failed { code: i32, message: String },
    Skipped(SkipWhy),
    /// The job was cancelled while this item was in progress.
    Cancelled,
    /// The job ended before this item was started.
    NotStarted,
    /// S1: a move whose copy is complete and published at the recorded
    /// destination, while its source was kept (changed after the publish,
    /// could not be checked, or could not be deleted).  Not done; a retry
    /// must never copy it again nor replace that destination.
    CopiedSourceKept { code: i32, message: String },
}

impl ItemOutcome {
    pub fn failed(e: &fs_types::FsError) -> Self {
        ItemOutcome::Failed { code: e.kind.code(), message: e.to_string() }
    }

    pub fn copied_source_kept(e: &fs_types::FsError) -> Self {
        ItemOutcome::CopiedSourceKept { code: e.kind.code(), message: e.to_string() }
    }

    /// Wire code: 0 done, 1 failed, 2 skipped, 3 cancelled, 4 not started,
    /// 5 copied with the source kept.
    pub fn code(&self) -> u8 {
        match self {
            ItemOutcome::Done => 0,
            ItemOutcome::Failed { .. } => 1,
            ItemOutcome::Skipped(_) => 2,
            ItemOutcome::Cancelled => 3,
            ItemOutcome::NotStarted => 4,
            ItemOutcome::CopiedSourceKept { .. } => 5,
        }
    }
}

/// How the destination path was decided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resolution {
    /// Not decided yet: `dst` is the planned path (target folder + name),
    /// the user may still be asked about it.
    Planned = 0,
    /// Nothing was at the planned path: the item's own name.
    New = 1,
    /// Something was there and the user answered Replace (file) / Merge
    /// (folder): `dst` is that existing path.
    Existing = 2,
    /// "Keep both" or a typed rename: `dst` is the new name.
    Renamed = 3,
}

/// What a fresh stat found after the item ended (only looked at when it did
/// not end Done).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Presence {
    Unknown = 0,
    Absent = 1,
    Present = 2,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemRecord {
    /// Index of the top-level source this item belongs to.
    pub top: u32,
    pub top_level: bool,
    pub src: BPath,
    /// The destination actually used, or the planned one ([`Resolution::Planned`]).
    pub dst: Option<BPath>,
    /// `None` when the engine never looked (a child the job did not reach).
    pub is_dir: Option<bool>,
    pub outcome: ItemOutcome,
    /// Folders: every descendant completed.  Files: `outcome == Done`.
    pub complete: bool,
    /// Folders: the children were walked, so every unfinished one has its
    /// own descendant record.  False when the folder ended before its
    /// children were read (not created, listing failed): then the whole
    /// folder is unfinished.
    pub children_walked: bool,
    pub resolution: Resolution,
    pub src_state: Presence,
    pub dst_state: Presence,
    /// Top-level only: descendants recorded as unfinished, including any the
    /// cap dropped.
    pub unfinished_descendants: u64,
}

impl ItemRecord {
    pub fn not_started(top: u32, top_level: bool, src: BPath, dst: Option<BPath>) -> Self {
        ItemRecord {
            top,
            top_level,
            src,
            dst,
            is_dir: None,
            outcome: ItemOutcome::NotStarted,
            complete: false,
            children_walked: false,
            resolution: Resolution::Planned,
            src_state: Presence::Unknown,
            dst_state: Presence::Unknown,
            unfinished_descendants: 0,
        }
    }
}

/// The whole report of one job.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ItemReport {
    /// False for a job that is not a copy/move (nothing was recorded).
    pub recorded: bool,
    pub items: Vec<ItemRecord>,
    pub descendants: Vec<ItemRecord>,
    /// The descendant list hit [`DESCENDANT_CAP`].
    pub truncated: bool,
    /// The sticky "apply to all" answers the job ended with
    /// ([`crate::spec::policy`] bits): a retry submits with them.
    pub policy: u32,
}

impl ItemReport {
    pub fn init(&mut self, items: Vec<ItemRecord>) {
        self.recorded = true;
        self.items = items;
        self.descendants.clear();
        self.truncated = false;
    }

    /// Replace top-level record `i`, keeping its descendant count.
    pub fn set_top(&mut self, i: usize, mut rec: ItemRecord) {
        if let Some(slot) = self.items.get_mut(i) {
            rec.top = i as u32;
            rec.top_level = true;
            rec.unfinished_descendants = slot.unfinished_descendants;
            *slot = rec;
        }
    }

    pub fn push_descendant(&mut self, mut rec: ItemRecord) {
        rec.top_level = false;
        if let Some(top) = self.items.get_mut(rec.top as usize) {
            top.unfinished_descendants = top.unfinished_descendants.saturating_add(1);
        }
        if self.descendants.len() < DESCENDANT_CAP {
            self.descendants.push(rec);
        } else {
            self.truncated = true;
        }
    }
}
