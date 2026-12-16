//! Listing assembly into the flat binary buffer of design 7.5.1, plus the
//! re-sort path that returns only a new order array.

use fs_backend::DirEntry;
use fs_types::wire::{
    EntryRecord, ListingHeader, ENTRY_HIDDEN, ENTRY_NAME_NOT_UTF8, ENTRY_STRIDE,
    ENTRY_UNIMPORTANT_PREFIX, LISTING_HEADER_LEN, LIST_FLAG_CASE_INSENSITIVE_DIR, NONE_I64,
    NONE_U32, NONE_U64,
};
use fs_types::{is_valid_utf8, FileKind, FsError, Stat, StatFlags};

use crate::collate::Collator;
use crate::mime::MimeTable;
use crate::sort::{sort_indices, SortSpec, Sortable};

/// One listing entry ready for encoding.
#[derive(Debug, Clone)]
pub struct ListingEntry {
    pub name: Vec<u8>,
    /// Own attributes (`lstat` for a symlink).
    pub stat: Stat,
    pub target_stat: Option<Stat>,
    pub link_target: Option<Vec<u8>>,
    /// Per-entry failure; such an entry is `kind = Unknown` + `ENTRY_ERR`.
    pub error: Option<FsError>,
    pub mime_id: u32,
    pub ext_off: u32,
}

impl ListingEntry {
    pub fn from_dir_entry(e: DirEntry, mime: &MimeTable) -> Self {
        let effective_kind = e.stat.effective_kind(e.target_stat.as_ref());
        let mime_id = mime.id_for(&e.name, effective_kind);
        let ext_off = fs_types::name_ext_off(&e.name) as u32;
        ListingEntry {
            name: e.name,
            stat: e.stat,
            target_stat: e.target_stat,
            link_target: e.link_target,
            error: e.error,
            mime_id,
            ext_off,
        }
    }

    pub fn effective_kind(&self) -> FileKind {
        self.stat.effective_kind(self.target_stat.as_ref())
    }

    /// Attributes the UI acts on: the target's for a healthy link.
    fn effective_stat(&self) -> &Stat {
        if self.stat.is_symlink() {
            self.target_stat.as_ref().unwrap_or(&self.stat)
        } else {
            &self.stat
        }
    }

    pub fn effective_size(&self) -> u64 {
        self.stat.effective_size(self.target_stat.as_ref())
    }

    /// A dot-name, or an entry the backend itself marks hidden (SMB's
    /// `FILE_ATTRIBUTE_HIDDEN`).  The entry's own flag counts, not a link
    /// target's: hiding is about the name shown in this folder.
    pub fn is_hidden(&self) -> bool {
        self.name.first() == Some(&b'.') || self.stat.flags.contains(StatFlags::HIDDEN)
    }

    fn sortable(&self) -> Sortable<'_> {
        let st = self.effective_stat();
        Sortable {
            name: &self.name,
            kind: self.effective_kind(),
            size: self.effective_size(),
            mtime_ns: st.mtime_ns,
            ext_off: self.ext_off as usize,
        }
    }
}

/// All entries of one directory plus the header flags.
#[derive(Debug, Clone)]
pub struct DirListing {
    pub entries: Vec<ListingEntry>,
    pub flags: u16,
}

impl DirListing {
    pub fn new(entries: Vec<ListingEntry>) -> Self {
        DirListing { entries, flags: 0 }
    }

    pub fn from_dir_entries(entries: Vec<DirEntry>, mime: &MimeTable) -> Self {
        DirListing {
            entries: entries.into_iter().map(|e| ListingEntry::from_dir_entry(e, mime)).collect(),
            flags: 0,
        }
    }

    pub fn with_case_insensitive_dir(mut self, yes: bool) -> Self {
        if yes {
            self.flags |= LIST_FLAG_CASE_INSENSITIVE_DIR;
        } else {
            self.flags &= !LIST_FLAG_CASE_INSENSITIVE_DIR;
        }
        self
    }

    /// The sorted, hidden-filtered order array (indices into `entries`).
    pub fn order(&self, spec: &SortSpec, show_hidden: bool, collator: &dyn Collator) -> Vec<u32> {
        let mut map: Vec<u32> = Vec::with_capacity(self.entries.len());
        let mut sortables: Vec<Sortable<'_>> = Vec::with_capacity(self.entries.len());
        for (i, e) in self.entries.iter().enumerate() {
            if !show_hidden && e.is_hidden() {
                continue;
            }
            map.push(i as u32);
            sortables.push(e.sortable());
        }
        sort_indices(&sortables, spec, collator)
            .into_iter()
            .map(|i| map[i as usize])
            .collect()
    }

    /// Re-sort (or change the hidden filter) without re-listing: only a new
    /// order array is produced.
    pub fn resort(
        &self,
        spec: &SortSpec,
        show_hidden: bool,
        collator: &dyn Collator,
    ) -> Vec<u32> {
        self.order(spec, show_hidden, collator)
    }

    /// Encode the whole buffer for one order array.
    pub fn encode_with_order(&self, order: &[u32]) -> Vec<u8> {
        let mut arena: Vec<u8> = Vec::with_capacity(self.entries.len() * 16);
        let mut records = vec![0u8; self.entries.len() * ENTRY_STRIDE];

        for (i, e) in self.entries.iter().enumerate() {
            let st = e.effective_stat();
            let name_off = arena.len() as u32;
            arena.extend_from_slice(&e.name);
            let (link_off, link_len) = match &e.link_target {
                Some(t) => {
                    let off = arena.len() as u32;
                    arena.extend_from_slice(t);
                    (off, t.len() as u32)
                }
                None => (NONE_U32, 0),
            };

            let mut flags: u16 = 0;
            if e.is_hidden() {
                flags |= ENTRY_HIDDEN;
            }
            if matches!(e.name.first(), Some(b'.' | b'#')) {
                flags |= ENTRY_UNIMPORTANT_PREFIX;
            }
            if !is_valid_utf8(&e.name) {
                flags |= ENTRY_NAME_NOT_UTF8;
            }
            if e.error.is_some() {
                flags |= fs_types::wire::ENTRY_ERR;
            }
            if e.stat.flags.contains(StatFlags::ENCRYPTED) {
                flags |= fs_types::wire::ENTRY_ENCRYPTED;
            }
            if e.stat.flags.contains(StatFlags::HAS_THUMBNAIL) {
                flags |= fs_types::wire::ENTRY_HAS_THUMBNAIL;
            }
            if e.stat.flags.contains(StatFlags::IS_MOUNTPOINT) {
                flags |= fs_types::wire::ENTRY_IS_MOUNTPOINT;
            }
            if e.stat.flags.contains(StatFlags::APP_DATA_DIR) {
                flags |= fs_types::wire::ENTRY_APP_DATA_DIR;
            }

            let target_kind = if e.stat.kind == FileKind::Symlink {
                e.target_stat.as_ref().map(|t| t.kind.to_u8()).unwrap_or(0)
            } else {
                0
            };

            let rec = EntryRecord {
                name_off,
                name_len: e.name.len() as u32,
                link_off,
                link_len,
                kind: e.stat.kind.to_u8(),
                target_kind,
                flags,
                mode: st.mode.unwrap_or(NONE_U32),
                uid: st.uid.unwrap_or(NONE_U32),
                gid: st.gid.unwrap_or(NONE_U32),
                size: e.effective_size(),
                mtime_ns: st.mtime_ns.unwrap_or(NONE_I64),
                atime_ns: st.atime_ns.unwrap_or(NONE_I64),
                btime_ns: st.btime_ns.unwrap_or(NONE_I64),
                key_a: st.key.map(|k| k.a).unwrap_or(0),
                key_b: st.key.map(|k| k.b).unwrap_or(0),
                mime_id: e.mime_id,
                ext_off: e.ext_off,
                blocks: st.blocks.unwrap_or(NONE_U64),
            };
            rec.encode_into(&mut records[i * ENTRY_STRIDE..(i + 1) * ENTRY_STRIDE]);
        }

        let entry_count = self.entries.len() as u32;
        let arena_off = (LISTING_HEADER_LEN + self.entries.len() * ENTRY_STRIDE) as u32;
        let order_off = arena_off + arena.len() as u32;
        let header = ListingHeader {
            flags: self.flags,
            entry_count,
            entry_stride: ENTRY_STRIDE as u32,
            arena_off,
            arena_len: arena.len() as u32,
            order_off,
            order_count: order.len() as u32,
        };
        let mut out = Vec::with_capacity(
            LISTING_HEADER_LEN + records.len() + arena.len() + order.len() * 4,
        );
        out.extend_from_slice(&header.encode());
        out.extend_from_slice(&records);
        out.extend_from_slice(&arena);
        for idx in order {
            out.extend_from_slice(&idx.to_le_bytes());
        }
        out
    }

    /// Encode with a fresh sort.
    pub fn encode(
        &self,
        spec: &SortSpec,
        show_hidden: bool,
        collator: &dyn Collator,
    ) -> Vec<u8> {
        let order = self.order(spec, show_hidden, collator);
        self.encode_with_order(&order)
    }
}

/// Independent reference sort used by tests and benchmarks: a plain
/// `sort_by` over names following the same documented chain.
pub fn reference_name_order(entries: &[ListingEntry]) -> Vec<u32> {
    let mut idx: Vec<u32> = (0..entries.len() as u32).collect();
    let coll = crate::collate::SimpleCollator;
    let mut keys: Vec<(bool, u8, Vec<u8>, Vec<u8>)> = entries
        .iter()
        .map(|e| {
            (
                e.effective_kind().is_dir(),
                match e.name.first() {
                    Some(b'.' | b'#') => 1,
                    _ => 0,
                },
                coll.key(&e.name),
                e.name.clone(),
            )
        })
        .collect();
    idx.sort_by(|a, b| {
        let ka = &keys[*a as usize];
        let kb = &keys[*b as usize];
        (!ka.0, ka.1, &ka.2, &ka.3).cmp(&(!kb.0, kb.1, &kb.2, &kb.3))
    });
    keys.clear();
    idx
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collate::SimpleCollator;

    fn stat(kind: FileKind, size: u64) -> Stat {
        Stat { kind, size, mode: Some(0o644), uid: Some(1), gid: Some(2), ..Default::default() }
    }

    fn entry(name: &[u8], kind: FileKind, size: u64) -> ListingEntry {
        ListingEntry {
            name: name.to_vec(),
            stat: stat(kind, size),
            target_stat: None,
            link_target: None,
            error: None,
            mime_id: 0,
            ext_off: fs_types::name_ext_off(name) as u32,
        }
    }

    #[test]
    fn encodes_header_arena_and_order() {
        let mime = MimeTable::standard();
        let mut entries = vec![
            entry(b"b.txt", FileKind::File, 2),
            entry(b"a.txt", FileKind::File, 1),
            entry(b".hidden", FileKind::File, 3),
        ];
        entries[0].mime_id = mime.id_for(b"b.txt", FileKind::File);
        entries[1].mime_id = mime.id_for(b"a.txt", FileKind::File);
        let a_mime = entries[1].mime_id;
        let listing = DirListing::new(entries);
        let c = SimpleCollator;
        let order = listing.order(&SortSpec::default(), false, &c);
        assert_eq!(order, vec![1, 0]);
        let buf = listing.encode_with_order(&order);
        let view = fs_types::ListingView::parse(&buf).unwrap();
        assert_eq!(view.header.entry_count, 3);
        assert_eq!(view.header.order_count, 2);
        assert_eq!(view.order(), vec![1, 0]);
        assert_eq!(view.entry(1).unwrap().name(view.arena).unwrap(), b"a.txt");
        assert!(view.entry(2).unwrap().flags & ENTRY_HIDDEN != 0);
        assert_eq!(view.entry(1).unwrap().mime_id, a_mime);
        assert_eq!(view.entry(1).unwrap().size, 1);
    }

    #[test]
    fn a_backend_hidden_flag_hides_a_name_without_a_dot() {
        // SMB's FILE_ATTRIBUTE_HIDDEN reaches the listing as StatFlags::HIDDEN:
        // the entry must leave the order with "Hidden" off and carry the wire
        // flag, exactly like a dot-name (round-3 item 3: it never did).
        let mut desktop_ini = entry(b"desktop.ini", FileKind::File, 1);
        desktop_ini.stat.flags.insert(StatFlags::HIDDEN);
        let listing = DirListing::new(vec![
            entry(b"photo.jpg", FileKind::File, 2),
            desktop_ini,
            entry(b".dot", FileKind::File, 3),
        ]);
        let c = SimpleCollator;
        assert_eq!(listing.order(&SortSpec::default(), false, &c), vec![0]);
        let all = listing.order(&SortSpec::default(), true, &c);
        assert_eq!(all.len(), 3);
        let buf = listing.encode_with_order(&all);
        let view = fs_types::ListingView::parse(&buf).unwrap();
        assert_eq!(view.entry(0).unwrap().flags & ENTRY_HIDDEN, 0);
        assert!(view.entry(1).unwrap().flags & ENTRY_HIDDEN != 0);
        assert!(view.entry(2).unwrap().flags & ENTRY_HIDDEN != 0);
    }

    #[test]
    fn resort_only_changes_the_order_array() {
        let listing = DirListing::new(vec![
            entry(b"b", FileKind::File, 10),
            entry(b"a", FileKind::Dir, 1),
            entry(b".x", FileKind::File, 5),
        ]);
        let c = SimpleCollator;
        let by_name = listing.resort(&SortSpec::default(), false, &c);
        assert_eq!(by_name, vec![1, 0]);
        let by_size = listing.resort(&SortSpec::new(crate::sort::SortKey::Size, true), false, &c);
        assert_eq!(by_size, vec![1, 0]);
        let with_hidden = listing.resort(&SortSpec::default(), true, &c);
        assert_eq!(with_hidden.len(), 3);
        // Re-encoding with the new order keeps every entry.
        let buf = listing.encode_with_order(&with_hidden);
        let view = fs_types::ListingView::parse(&buf).unwrap();
        assert_eq!(view.header.entry_count, 3);
        assert_eq!(view.order(), with_hidden);
    }

    #[test]
    fn symlink_entries_carry_target_kind_and_size() {
        let mut e = entry(b"link", FileKind::Symlink, 4);
        e.link_target = Some(b"target".to_vec());
        e.target_stat = Some(Stat { kind: FileKind::Dir, size: 4096, ..Default::default() });
        let listing = DirListing::new(vec![e]);
        let buf = listing.encode_with_order(&[0]);
        let view = fs_types::ListingView::parse(&buf).unwrap();
        let rec = view.entry(0).unwrap();
        assert_eq!(rec.kind(), FileKind::Symlink);
        assert_eq!(rec.target_kind(), FileKind::Dir);
        assert_eq!(rec.size, 4096);
        assert_eq!(rec.link(view.arena).unwrap(), b"target");
    }

    #[test]
    fn errored_entry_is_kept_with_err_flag() {
        let mut e = entry(b"gone", FileKind::Unknown, 0);
        e.error = Some(FsError::with_message(fs_types::FsErrorKind::EntryUnreadable, "gone"));
        let listing = DirListing::new(vec![e]);
        let buf = listing.encode_with_order(&[0]);
        let view = fs_types::ListingView::parse(&buf).unwrap();
        let rec = view.entry(0).unwrap();
        assert!(rec.is_err());
        assert_eq!(rec.kind(), FileKind::Unknown);
        assert_eq!(rec.name(view.arena).unwrap(), b"gone");
    }

    #[test]
    fn reference_order_matches_engine_order() {
        let listing = DirListing::new(vec![
            entry(b"file10", FileKind::File, 0),
            entry(b"file2", FileKind::File, 0),
            entry(b"dir", FileKind::Dir, 0),
            entry(b"#temp", FileKind::File, 0),
            entry(b".x", FileKind::File, 0),
        ]);
        let c = SimpleCollator;
        let ours = listing.order(&SortSpec::default(), true, &c);
        let refo = reference_name_order(&listing.entries);
        assert_eq!(ours, refo);
    }
}
