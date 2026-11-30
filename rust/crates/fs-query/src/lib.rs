//! `fs-query`: listing assembly and the flat wire buffer, natural sorting,
//! search, directory size, checksums and MIME types.

pub mod checksum;
pub mod collate;
pub mod dirsize;
pub mod listing;
pub mod mime;
pub mod search;
pub mod sort;

pub use checksum::{checksum, Algo, Checksums};
pub use collate::{natural_key, Collator, SimpleCollator};
pub use dirsize::{dir_size, file_size, DirSize};
pub use listing::{DirListing, ListingEntry};
pub use mime::{mime_for, MimeTable, DIRECTORY_MIME, OCTET_STREAM};
pub use search::{name_matches, search, SearchHit, SearchOpts, SearchStats};
pub use sort::{sort_indices, SortKey, SortSpec, Sortable};
