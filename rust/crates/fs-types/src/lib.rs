//! `fs-types`: paths, backend identity, metadata, errors and the wire records
//! shared by the blazer-files Rust core.
//!
//! No dependencies beyond `std`.  Paths are bytes end to end.

pub mod caps;
pub mod error;
pub mod location;
pub mod path;
pub mod stat;
pub mod wire;

pub use caps::Caps;
pub use error::{ErrorDetail, FsError, FsErrorKind};
pub use location::{Location, RootSpec};
pub use path::{is_valid_utf8, name_ext_off, name_extension, BPath};
pub use stat::{FileKey, FileKind, FsInfo, Stat, StatFlags, TimeSpec};
pub use wire::{
    EntryRecord, JobSnapshot, ListingHeader, ListingView, QuestionRecord, ENTRY_STRIDE,
    LISTING_HEADER_LEN, SNAPSHOT_LEN,
};
