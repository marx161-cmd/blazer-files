//! Listing assembly (wire 7.5.1) plus the cached re-sort.

use std::ops::ControlFlow;
use std::sync::Arc;

use fs_backend::{CancelToken, OpCtx};
use fs_query::{DirListing, SimpleCollator, SortSpec};
use fs_types::wire::LIST_FLAG_CASE_INSENSITIVE_DIR;
use fs_types::{Caps, FsError, Location};

use crate::ctx::{Ctx, ListingEntryCache, MAX_LIST_ENTRIES};

pub struct ListingResult {
    pub id: u64,
    pub bytes: Vec<u8>,
}

/// List one directory through the core and encode the whole buffer.
pub fn list_dir(
    ctx: &Ctx,
    loc: &Location,
    spec: SortSpec,
    show_hidden: bool,
) -> Result<ListingResult, FsError> {
    let (backend, path) = ctx.registry.resolve(loc)?;
    let cancel = CancelToken::new();
    let cx = OpCtx::new(&cancel);

    let mut entries = Vec::new();
    let mut truncated = false;
    backend.list(path, &cx, &mut |e| {
        if entries.len() >= MAX_LIST_ENTRIES {
            truncated = true;
            ControlFlow::Break(())
        } else {
            entries.push(e);
            ControlFlow::Continue(())
        }
    })?;

    let mut listing = DirListing::from_dir_entries(entries, &ctx.mime);
    if backend.caps(path).contains(Caps::CASE_INSENSITIVE) {
        listing.flags |= LIST_FLAG_CASE_INSENSITIVE_DIR;
    }
    if truncated {
        listing.flags |= fs_types::wire::LIST_FLAG_PARTIAL;
    }

    let collator = SimpleCollator;
    let order = listing.order(&spec, show_hidden, &collator);
    let bytes = listing.encode_with_order(&order);
    let id = ctx.store_listing(ListingEntryCache {
        listing: Arc::new(listing),
        order,
    });
    Ok(ListingResult { id, bytes })
}

/// The exact buffer of a cached listing (re-encoded from the cached entries,
/// so the cache holds one copy, not two).
pub fn list_bytes(ctx: &Ctx, listing_id: u64) -> Option<Vec<u8>> {
    let cached = ctx.get_listing(listing_id)?;
    Some(cached.listing.encode_with_order(&cached.order))
}

/// Re-sort a cached listing: a new order array and nothing else re-listed.
pub fn resort(
    ctx: &Ctx,
    listing_id: u64,
    spec: SortSpec,
    show_hidden: bool,
) -> Result<Vec<u32>, FsError> {
    let cached = ctx
        .get_listing(listing_id)
        .ok_or_else(|| FsError::not_found(fs_types::BPath::root()).message("listing expired"))?;
    Ok(cached.listing.resort(&spec, show_hidden, &SimpleCollator))
}
