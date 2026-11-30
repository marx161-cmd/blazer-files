//! Wire formats defined by this bridge on top of the core's 7.5 records.
//!
//! The core already owns the listing buffer (7.5.1), the job snapshot (7.5.2)
//! and the question record (7.5.3).  This module adds the three small records
//! the UI needs beyond those, all little-endian and fixed where it matters:
//!
//! - watch diff batch (`BLD1`)
//! - properties record (`BLP1`)
//! - filesystem capacity record (`BLF1`)
//!
//! The Kotlin decoders (`ListingModel`, `WatchDiffDecoder`, `PropertiesRecord`)
//! are tested against fixtures written by `tests/host_fixtures.rs`.

use fs_backend::{DirEntry, WatchDiff};
use fs_query::{DirListing, ListingEntry, MimeTable};
use fs_types::wire::ENTRY_STRIDE;
use fs_types::{FsInfo, Stat, LISTING_HEADER_LEN};

pub const DIFF_MAGIC: u32 = u32::from_le_bytes(*b"BLD1");
pub const DIFF_VERSION: u16 = 1;
pub const DIFF_FLAG_OVERFLOW: u16 = 1 << 0;
pub const DIFF_FLAG_ENDED: u16 = 1 << 1;

pub const DIFF_ADDED: u8 = 1;
pub const DIFF_REMOVED: u8 = 2;
pub const DIFF_CHANGED: u8 = 3;

/// Fixed part of one diff record, before the name bytes.
pub const DIFF_RECORD_LEN: usize = 108;

pub const PROPS_MAGIC: u32 = u32::from_le_bytes(*b"BLP1");
pub const PROPS_VERSION: u16 = 1;
pub const PROPS_FLAG_DIR: u16 = 1 << 0;
pub const PROPS_FLAG_RECURSIVE: u16 = 1 << 1;
pub const PROPS_LEN: usize = 160;

pub const FSINFO_MAGIC: u32 = u32::from_le_bytes(*b"BLF1");
pub const FSINFO_VERSION: u16 = 1;
pub const FSINFO_FLAG_READ_ONLY: u16 = 1 << 0;
pub const FSINFO_LEN: usize = 56;

/// One 96-byte entry record, encoded exactly as the listing assembler does.
pub fn entry_record_bytes(
    name: &[u8],
    stat: &Stat,
    target_stat: Option<&Stat>,
    link_target: Option<&[u8]>,
    mime: &MimeTable,
) -> [u8; ENTRY_STRIDE] {
    let effective_kind = stat.effective_kind(target_stat);
    let entry = ListingEntry {
        name: name.to_vec(),
        stat: stat.clone(),
        target_stat: target_stat.cloned(),
        link_target: link_target.map(|l| l.to_vec()),
        error: None,
        mime_id: mime.id_for(name, effective_kind),
        ext_off: fs_types::name_ext_off(name) as u32,
    };
    let listing = DirListing::new(vec![entry]);
    let buf = listing.encode_with_order(&[0]);
    let mut out = [0u8; ENTRY_STRIDE];
    out.copy_from_slice(&buf[LISTING_HEADER_LEN..LISTING_HEADER_LEN + ENTRY_STRIDE]);
    out
}

fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_i64(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(&v.to_le_bytes());
}
fn put_blob(out: &mut Vec<u8>, b: &[u8]) {
    put_u32(out, b.len() as u32);
    out.extend_from_slice(b);
}

/// Encode one coalesced diff batch.
pub fn encode_diff_batch(diffs: &[WatchDiff]) -> Vec<u8> {
    let mut records: Vec<(u8, Vec<u8>, [u8; ENTRY_STRIDE], Option<Vec<u8>>)> = Vec::new();
    let mime = MimeTable::standard();
    let mut flags = 0u16;
    for d in diffs {
        if d.overflow {
            flags |= DIFF_FLAG_OVERFLOW;
        }
        if d.ended {
            flags |= DIFF_FLAG_ENDED;
        }
        for e in &d.changed {
            records.push((
                DIFF_CHANGED,
                e.name.clone(),
                entry_record_bytes(&e.name, &e.stat, e.target_stat.as_ref(), e.link_target.as_deref(), &mime),
                e.link_target.clone(),
            ));
        }
        for e in &d.added {
            records.push((
                DIFF_ADDED,
                e.name.clone(),
                entry_record_bytes(&e.name, &e.stat, e.target_stat.as_ref(), e.link_target.as_deref(), &mime),
                e.link_target.clone(),
            ));
        }
        for name in &d.removed {
            records.push((DIFF_REMOVED, name.clone(), [0u8; ENTRY_STRIDE], None));
        }
    }

    let mut out = Vec::with_capacity(12 + records.len() * (DIFF_RECORD_LEN + 8));
    put_u32(&mut out, DIFF_MAGIC);
    put_u16(&mut out, DIFF_VERSION);
    put_u16(&mut out, flags);
    put_u32(&mut out, records.len() as u32);
    for (kind, name, entry, link) in records {
        out.push(kind);
        out.push(0);
        put_u16(&mut out, 0);
        put_u32(&mut out, name.len() as u32);
        out.extend_from_slice(&entry);
        let link = link.unwrap_or_default();
        put_u32(&mut out, link.len() as u32);
        out.extend_from_slice(&name);
        out.extend_from_slice(&link);
    }
    out
}

/// Everything the properties dialog shows, in one record.
pub struct PropsInput<'a> {
    pub name: &'a [u8],
    pub stat: &'a Stat,
    pub target_stat: Option<&'a Stat>,
    pub link_target: Option<&'a [u8]>,
    pub recursive: Option<fs_query::DirSize>,
}

pub fn encode_properties(mime: &MimeTable, input: PropsInput<'_>) -> Vec<u8> {
    let st = input.target_stat.unwrap_or(input.stat);
    let entry = entry_record_bytes(
        input.name,
        input.stat,
        input.target_stat,
        input.link_target,
        mime,
    );
    let mut out = Vec::with_capacity(PROPS_LEN);
    put_u32(&mut out, PROPS_MAGIC);
    put_u16(&mut out, PROPS_VERSION);
    let mut flags = 0u16;
    if st.kind.is_dir() {
        flags |= PROPS_FLAG_DIR;
    }
    if input.recursive.is_some() {
        flags |= PROPS_FLAG_RECURSIVE;
    }
    put_u16(&mut out, flags);
    out.extend_from_slice(&entry);
    put_i64(&mut out, st.ctime_ns.unwrap_or(fs_types::wire::NONE_I64));
    put_u32(&mut out, st.nlink.unwrap_or(fs_types::wire::NONE_U32));
    put_u32(&mut out, 0);
    let ds = input.recursive.unwrap_or_default();
    let name = input.name.to_vec();
    put_u64(&mut out, ds.files);
    put_u64(&mut out, ds.dirs);
    put_u64(&mut out, ds.apparent);
    put_u64(&mut out, ds.allocated);
    put_u64(&mut out, ds.errors);
    debug_assert_eq!(out.len(), PROPS_LEN);
    // The name follows the fixed record (length-prefixed), because the two
    // embedded entry records have no arena.
    put_blob(&mut out, &name);
    out
}

pub fn encode_fsinfo(info: &FsInfo) -> Vec<u8> {
    let mut out = Vec::with_capacity(FSINFO_LEN);
    put_u32(&mut out, FSINFO_MAGIC);
    put_u16(&mut out, FSINFO_VERSION);
    put_u16(&mut out, if info.read_only { FSINFO_FLAG_READ_ONLY } else { 0 });
    put_u64(&mut out, info.block_size);
    put_u64(&mut out, info.total_bytes);
    put_u64(&mut out, info.free_bytes);
    put_u64(&mut out, info.available_bytes);
    put_u64(&mut out, info.total_inodes);
    put_u64(&mut out, info.free_inodes);
    debug_assert_eq!(out.len(), FSINFO_LEN);
    out
}

/// Encode a batch of search hits as a listing buffer.  Names are the path
/// relative to the search root, so the UI can show "sub/dir/file.txt".
pub fn search_hits_to_listing(
    mime: &MimeTable,
    root: &fs_types::BPath,
    hits: &[fs_query::SearchHit],
) -> Vec<u8> {
    let root_bytes = root.to_bytes();
    let entries: Vec<ListingEntry> = hits
        .iter()
        .map(|h| {
            let full = h.path.to_bytes();
            let mut rel: &[u8] = full.as_slice();
            if rel.starts_with(&root_bytes) {
                rel = &rel[root_bytes.len()..];
            }
            while rel.first() == Some(&b'/') {
                rel = &rel[1..];
            }
            let name = if rel.is_empty() { full.clone() } else { rel.to_vec() };
            let effective = h.stat.effective_kind(h.target_stat.as_ref());
            ListingEntry {
                mime_id: mime.id_for(h.name.as_slice(), effective),
                ext_off: fs_types::name_ext_off(&name) as u32,
                name,
                stat: h.stat.clone(),
                target_stat: h.target_stat.clone(),
                link_target: None,
                error: None,
            }
        })
        .collect();
    let listing = DirListing::new(entries);
    let order = listing.order(
        &fs_query::SortSpec::default(),
        true,
        &fs_query::SimpleCollator,
    );
    listing.encode_with_order(&order)
}

/// Kept for tests that want to rebuild a diff record from a DirEntry.
pub fn diff_record_for_entry(kind: u8, e: &DirEntry, mime: &MimeTable) -> Vec<u8> {
    let mut out = Vec::new();
    out.push(kind);
    out.push(0);
    put_u16(&mut out, 0);
    put_u32(&mut out, e.name.len() as u32);
    out.extend_from_slice(&entry_record_bytes(
        &e.name,
        &e.stat,
        e.target_stat.as_ref(),
        e.link_target.as_deref(),
        mime,
    ));
    put_u32(&mut out, 0);
    out.extend_from_slice(&e.name);
    out
}
