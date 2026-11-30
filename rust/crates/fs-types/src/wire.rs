//! Little-endian wire records from design 7.5.
//!
//! Everything here is plain bytes so the Kotlin side can read a direct
//! `ByteBuffer` with absolute `getInt`/`getLong` calls and build no objects.
//!
//! - 7.5.1 directory listing: 32-byte header, 96-byte entries, names in an
//!   arena, then the sort order array.
//! - 7.5.2 job snapshot: fixed 128-byte records, concatenated by the engine.
//! - 7.5.3 question: fixed header, two entry records and three
//!   length-prefixed blobs.

use crate::stat::FileKind;

pub const LISTING_MAGIC: u32 = u32::from_le_bytes(*b"BLS1");
pub const LISTING_VERSION: u16 = 1;
pub const LISTING_HEADER_LEN: usize = 32;
pub const ENTRY_STRIDE: usize = 96;
pub const SNAPSHOT_LEN: usize = 128;
pub const QUESTION_HEADER_LEN: usize = 204;

/// Sentinels used inside fixed records.
pub const NONE_U32: u32 = u32::MAX;
pub const NONE_U64: u64 = u64::MAX;
pub const NONE_I64: i64 = i64::MIN;

// ---------------------------------------------------------------------------
// Header flags

pub const LIST_FLAG_PARTIAL: u16 = 1 << 0;
pub const LIST_FLAG_FROM_CACHE: u16 = 1 << 1;
pub const LIST_FLAG_CASE_INSENSITIVE_DIR: u16 = 1 << 2;

// ---------------------------------------------------------------------------
// Per-entry flags

pub const ENTRY_HIDDEN: u16 = 1 << 0;
pub const ENTRY_UNIMPORTANT_PREFIX: u16 = 1 << 1;
pub const ENTRY_ENCRYPTED: u16 = 1 << 2;
pub const ENTRY_HAS_THUMBNAIL: u16 = 1 << 3;
pub const ENTRY_NAME_NOT_UTF8: u16 = 1 << 4;
pub const ENTRY_ERR: u16 = 1 << 5;
pub const ENTRY_IS_MOUNTPOINT: u16 = 1 << 6;
pub const ENTRY_APP_DATA_DIR: u16 = 1 << 7;

// ---------------------------------------------------------------------------
// Job snapshot enums (stable numbers)

pub const JOB_COPY: u8 = 1;
pub const JOB_MOVE: u8 = 2;
pub const JOB_DELETE: u8 = 3;
pub const JOB_RENAME: u8 = 4;
pub const JOB_MKDIR: u8 = 5;
pub const JOB_CREATE_FILE: u8 = 6;
pub const JOB_PACK: u8 = 7;
pub const JOB_EXTRACT: u8 = 8;
pub const JOB_RUN_PLAN: u8 = 9;

pub const STATE_QUEUED: u8 = 0;
pub const STATE_SCANNING: u8 = 1;
pub const STATE_RUNNING: u8 = 2;
pub const STATE_AWAITING_ANSWER: u8 = 3;
pub const STATE_DONE: u8 = 4;
pub const STATE_FAILED: u8 = 5;
pub const STATE_CANCELLED: u8 = 6;

pub const PHASE_NONE: u8 = 0;
pub const PHASE_SCAN: u8 = 1;
pub const PHASE_TRANSFER: u8 = 2;
pub const PHASE_CLEANUP: u8 = 3;

pub const SNAP_FLAG_CANCELLABLE: u8 = 1 << 0;
pub const SNAP_FLAG_PAUSED: u8 = 1 << 1;
pub const SNAP_FLAG_HAS_QUESTION: u8 = 1 << 2;
pub const SNAP_FLAG_HAS_RESULTS: u8 = 1 << 3;
pub const SNAP_FLAG_INDETERMINATE: u8 = 1 << 4;

// ---------------------------------------------------------------------------
// Question kinds and answers

pub const Q_CONFLICT: u8 = 1;
pub const Q_INTO_ITSELF: u8 = 2;
pub const Q_OVER_ITSELF: u8 = 3;
pub const Q_ERROR: u8 = 4;
pub const Q_USER_ACTION: u8 = 5;

pub const A_REPLACE: u16 = 1 << 0;
pub const A_MERGE: u16 = 1 << 1;
pub const A_SKIP: u16 = 1 << 2;
pub const A_RENAME: u16 = 1 << 3;
pub const A_KEEP_BOTH: u16 = 1 << 4;
pub const A_RETRY: u16 = 1 << 5;
pub const A_CANCEL: u16 = 1 << 6;
pub const A_USER_ACTION_DONE: u16 = 1 << 7;
pub const A_REMOUNT: u16 = 1 << 8;

/// Answers that close a conflict question.
pub const A_CONFLICT_ALL: u16 = A_REPLACE | A_MERGE | A_SKIP | A_RENAME | A_KEEP_BOTH | A_CANCEL;
/// Answers that close an error question.
pub const A_ERROR_ALL: u16 = A_RETRY | A_SKIP | A_CANCEL | A_REMOUNT;

// ---------------------------------------------------------------------------
// Byte helpers

pub fn put_u8(out: &mut Vec<u8>, v: u8) {
    out.push(v);
}
pub fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
pub fn put_u32(out: &mut Vec<u8>, v: u32) {
    out.extend_from_slice(&v.to_le_bytes());
}
pub fn put_u64(out: &mut Vec<u8>, v: u64) {
    out.extend_from_slice(&v.to_le_bytes());
}
pub fn put_i64(out: &mut Vec<u8>, v: i64) {
    out.extend_from_slice(&v.to_le_bytes());
}
pub fn put_blob(out: &mut Vec<u8>, b: &[u8]) {
    put_u32(out, b.len() as u32);
    out.extend_from_slice(b);
}

fn get_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes(buf[off..off + 2].try_into().unwrap())
}
fn get_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
}
fn get_u64(buf: &[u8], off: usize) -> u64 {
    u64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}
fn get_i64(buf: &[u8], off: usize) -> i64 {
    i64::from_le_bytes(buf[off..off + 8].try_into().unwrap())
}

/// Bounds-checked reader for the length-prefixed parts.
pub struct WireReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> WireReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        WireReader { buf, pos: 0 }
    }

    pub fn remaining(&self) -> usize {
        self.buf.len().saturating_sub(self.pos)
    }

    pub fn u8(&mut self) -> Option<u8> {
        let v = *self.buf.get(self.pos)?;
        self.pos += 1;
        Some(v)
    }

    pub fn u16(&mut self) -> Option<u16> {
        if self.remaining() < 2 {
            return None;
        }
        let v = get_u16(self.buf, self.pos);
        self.pos += 2;
        Some(v)
    }

    pub fn u32(&mut self) -> Option<u32> {
        if self.remaining() < 4 {
            return None;
        }
        let v = get_u32(self.buf, self.pos);
        self.pos += 4;
        Some(v)
    }

    pub fn u64(&mut self) -> Option<u64> {
        if self.remaining() < 8 {
            return None;
        }
        let v = get_u64(self.buf, self.pos);
        self.pos += 8;
        Some(v)
    }

    pub fn i64(&mut self) -> Option<i64> {
        if self.remaining() < 8 {
            return None;
        }
        let v = get_i64(self.buf, self.pos);
        self.pos += 8;
        Some(v)
    }

    pub fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let end = self.pos.checked_add(n)?;
        let s = self.buf.get(self.pos..end)?;
        self.pos = end;
        Some(s)
    }

    pub fn blob(&mut self) -> Option<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
}

// ---------------------------------------------------------------------------
// 7.5.1 listing

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ListingHeader {
    pub flags: u16,
    pub entry_count: u32,
    pub entry_stride: u32,
    pub arena_off: u32,
    pub arena_len: u32,
    pub order_off: u32,
    pub order_count: u32,
}

impl ListingHeader {
    pub fn encode(&self) -> [u8; LISTING_HEADER_LEN] {
        let mut b = [0u8; LISTING_HEADER_LEN];
        b[0..4].copy_from_slice(&LISTING_MAGIC.to_le_bytes());
        b[4..6].copy_from_slice(&LISTING_VERSION.to_le_bytes());
        b[6..8].copy_from_slice(&self.flags.to_le_bytes());
        b[8..12].copy_from_slice(&self.entry_count.to_le_bytes());
        b[12..16].copy_from_slice(&self.entry_stride.to_le_bytes());
        b[16..20].copy_from_slice(&self.arena_off.to_le_bytes());
        b[20..24].copy_from_slice(&self.arena_len.to_le_bytes());
        b[24..28].copy_from_slice(&self.order_off.to_le_bytes());
        b[28..32].copy_from_slice(&self.order_count.to_le_bytes());
        b
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < LISTING_HEADER_LEN || get_u32(buf, 0) != LISTING_MAGIC {
            return None;
        }
        if get_u16(buf, 4) != LISTING_VERSION {
            return None;
        }
        let stride = get_u32(buf, 12);
        if stride as usize != ENTRY_STRIDE {
            return None;
        }
        Some(ListingHeader {
            flags: get_u16(buf, 6),
            entry_count: get_u32(buf, 8),
            entry_stride: stride,
            arena_off: get_u32(buf, 16),
            arena_len: get_u32(buf, 20),
            order_off: get_u32(buf, 24),
            order_count: get_u32(buf, 28),
        })
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EntryRecord {
    pub name_off: u32,
    pub name_len: u32,
    pub link_off: u32,
    pub link_len: u32,
    pub kind: u8,
    /// Effective kind after following a link; `0` means a broken link.
    pub target_kind: u8,
    pub flags: u16,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub mtime_ns: i64,
    pub atime_ns: i64,
    pub btime_ns: i64,
    pub key_a: u64,
    pub key_b: u64,
    pub mime_id: u32,
    pub ext_off: u32,
    pub blocks: u64,
}

impl EntryRecord {
    pub fn new(name_off: u32, name_len: u32) -> Self {
        EntryRecord {
            name_off,
            name_len,
            link_off: NONE_U32,
            link_len: 0,
            kind: FileKind::Unknown.to_u8(),
            target_kind: 0,
            flags: 0,
            mode: NONE_U32,
            uid: NONE_U32,
            gid: NONE_U32,
            size: 0,
            mtime_ns: NONE_I64,
            atime_ns: NONE_I64,
            btime_ns: NONE_I64,
            key_a: 0,
            key_b: 0,
            mime_id: 0,
            ext_off: name_len,
            blocks: NONE_U64,
        }
    }

    pub fn encode_into(&self, out: &mut [u8]) {
        debug_assert!(out.len() >= ENTRY_STRIDE);
        out[0..4].copy_from_slice(&self.name_off.to_le_bytes());
        out[4..8].copy_from_slice(&self.name_len.to_le_bytes());
        out[8..12].copy_from_slice(&self.link_off.to_le_bytes());
        out[12..16].copy_from_slice(&self.link_len.to_le_bytes());
        out[16] = self.kind;
        out[17] = self.target_kind;
        out[18..20].copy_from_slice(&self.flags.to_le_bytes());
        out[20..24].copy_from_slice(&self.mode.to_le_bytes());
        out[24..28].copy_from_slice(&self.uid.to_le_bytes());
        out[28..32].copy_from_slice(&self.gid.to_le_bytes());
        out[32..40].copy_from_slice(&self.size.to_le_bytes());
        out[40..48].copy_from_slice(&self.mtime_ns.to_le_bytes());
        out[48..56].copy_from_slice(&self.atime_ns.to_le_bytes());
        out[56..64].copy_from_slice(&self.btime_ns.to_le_bytes());
        out[64..72].copy_from_slice(&self.key_a.to_le_bytes());
        out[72..80].copy_from_slice(&self.key_b.to_le_bytes());
        out[80..84].copy_from_slice(&self.mime_id.to_le_bytes());
        out[84..88].copy_from_slice(&self.ext_off.to_le_bytes());
        out[88..96].copy_from_slice(&self.blocks.to_le_bytes());
    }

    pub fn encode(&self) -> [u8; ENTRY_STRIDE] {
        let mut b = [0u8; ENTRY_STRIDE];
        self.encode_into(&mut b);
        b
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < ENTRY_STRIDE {
            return None;
        }
        Some(EntryRecord {
            name_off: get_u32(buf, 0),
            name_len: get_u32(buf, 4),
            link_off: get_u32(buf, 8),
            link_len: get_u32(buf, 12),
            kind: buf[16],
            target_kind: buf[17],
            flags: get_u16(buf, 18),
            mode: get_u32(buf, 20),
            uid: get_u32(buf, 24),
            gid: get_u32(buf, 28),
            size: get_u64(buf, 32),
            mtime_ns: get_i64(buf, 40),
            atime_ns: get_i64(buf, 48),
            btime_ns: get_i64(buf, 56),
            key_a: get_u64(buf, 64),
            key_b: get_u64(buf, 72),
            mime_id: get_u32(buf, 80),
            ext_off: get_u32(buf, 84),
            blocks: get_u64(buf, 88),
        })
    }

    pub fn kind(&self) -> FileKind {
        FileKind::from_u8(self.kind)
    }

    pub fn target_kind(&self) -> FileKind {
        FileKind::from_u8(self.target_kind)
    }

    pub fn has_link(&self) -> bool {
        self.link_off != NONE_U32
    }

    pub fn name<'a>(&self, arena: &'a [u8]) -> Option<&'a [u8]> {
        let off = self.name_off as usize;
        let end = off.checked_add(self.name_len as usize)?;
        arena.get(off..end)
    }

    pub fn link<'a>(&self, arena: &'a [u8]) -> Option<&'a [u8]> {
        if !self.has_link() {
            return None;
        }
        let off = self.link_off as usize;
        let end = off.checked_add(self.link_len as usize)?;
        arena.get(off..end)
    }

    pub fn is_err(&self) -> bool {
        self.flags & ENTRY_ERR != 0
    }
}

// ---------------------------------------------------------------------------
// 7.5.2 job snapshot

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct JobSnapshot {
    pub job_id: u64,
    pub seq: u64,
    pub kind: u8,
    pub state: u8,
    pub phase: u8,
    pub flags: u8,
    pub question_id: u32,
    pub files_total: u64,
    pub files_done: u64,
    pub bytes_total: u64,
    pub bytes_done: u64,
    pub skipped: u64,
    pub errors: u64,
    pub started_ms: u64,
    pub rate_bps: u64,
    pub current_name_off: u32,
    pub current_name_len: u32,
    pub last_error_code: i32,
}

impl JobSnapshot {
    pub fn encode(&self) -> [u8; SNAPSHOT_LEN] {
        let mut b = [0u8; SNAPSHOT_LEN];
        b[0..8].copy_from_slice(&self.job_id.to_le_bytes());
        b[8..16].copy_from_slice(&self.seq.to_le_bytes());
        b[16] = self.kind;
        b[17] = self.state;
        b[18] = self.phase;
        b[19] = self.flags;
        b[20..24].copy_from_slice(&self.question_id.to_le_bytes());
        b[24..32].copy_from_slice(&self.files_total.to_le_bytes());
        b[32..40].copy_from_slice(&self.files_done.to_le_bytes());
        b[40..48].copy_from_slice(&self.bytes_total.to_le_bytes());
        b[48..56].copy_from_slice(&self.bytes_done.to_le_bytes());
        b[56..64].copy_from_slice(&self.skipped.to_le_bytes());
        b[64..72].copy_from_slice(&self.errors.to_le_bytes());
        b[72..80].copy_from_slice(&self.started_ms.to_le_bytes());
        b[80..88].copy_from_slice(&self.rate_bps.to_le_bytes());
        b[88..92].copy_from_slice(&self.current_name_off.to_le_bytes());
        b[92..96].copy_from_slice(&self.current_name_len.to_le_bytes());
        b[96..100].copy_from_slice(&self.last_error_code.to_le_bytes());
        b
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < SNAPSHOT_LEN {
            return None;
        }
        Some(JobSnapshot {
            job_id: get_u64(buf, 0),
            seq: get_u64(buf, 8),
            kind: buf[16],
            state: buf[17],
            phase: buf[18],
            flags: buf[19],
            question_id: get_u32(buf, 20),
            files_total: get_u64(buf, 24),
            files_done: get_u64(buf, 32),
            bytes_total: get_u64(buf, 40),
            bytes_done: get_u64(buf, 48),
            skipped: get_u64(buf, 56),
            errors: get_u64(buf, 64),
            started_ms: get_u64(buf, 72),
            rate_bps: get_u64(buf, 80),
            current_name_off: get_u32(buf, 88),
            current_name_len: get_u32(buf, 92),
            last_error_code: {
                i32::from_le_bytes(buf[96..100].try_into().unwrap())
            },
        })
    }
}

// ---------------------------------------------------------------------------
// 7.5.3 question

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuestionRecord {
    pub question_id: u32,
    pub kind: u8,
    pub allowed_answers: u16,
    pub src: EntryRecord,
    pub dst: Option<EntryRecord>,
    pub error_code: i32,
    pub error_message: Vec<u8>,
    pub suggested_name: Vec<u8>,
    pub payload: Vec<u8>,
    /// Names are carried as blobs because 7.5.3 does not define an arena for
    /// the two embedded entry records.
    pub src_name: Vec<u8>,
    pub dst_name: Vec<u8>,
}

impl QuestionRecord {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(QUESTION_HEADER_LEN + 64);
        put_u32(&mut out, self.question_id);
        put_u8(&mut out, self.kind);
        put_u16(&mut out, self.allowed_answers);
        put_u8(&mut out, if self.dst.is_some() { 1 } else { 0 });
        out.extend_from_slice(&self.error_code.to_le_bytes());
        out.extend_from_slice(&self.src.encode());
        out.extend_from_slice(&self.dst.unwrap_or_default().encode());
        put_blob(&mut out, &self.error_message);
        put_blob(&mut out, &self.suggested_name);
        put_blob(&mut out, &self.payload);
        put_blob(&mut out, &self.src_name);
        put_blob(&mut out, &self.dst_name);
        out
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        let mut r = WireReader::new(buf);
        let question_id = r.u32()?;
        let kind = r.u8()?;
        let allowed_answers = r.u16()?;
        let has_dst = r.u8()? != 0;
        let error_code = i32::from_le_bytes(r.take(4)?.try_into().ok()?);
        let src = EntryRecord::decode(r.take(ENTRY_STRIDE)?)?;
        let dst_raw = r.take(ENTRY_STRIDE)?;
        let dst = if has_dst { Some(EntryRecord::decode(dst_raw)?) } else { None };
        let error_message = r.blob()?.to_vec();
        let suggested_name = r.blob()?.to_vec();
        let payload = r.blob()?.to_vec();
        let src_name = r.blob()?.to_vec();
        let dst_name = r.blob()?.to_vec();
        Some(QuestionRecord {
            question_id,
            kind,
            allowed_answers,
            src,
            dst,
            error_code,
            error_message,
            suggested_name,
            payload,
            src_name,
            dst_name,
        })
    }
}

// ---------------------------------------------------------------------------
// Listing accessors over a whole buffer

/// A parsed listing buffer.  Borrows the encoded bytes.
pub struct ListingView<'a> {
    pub header: ListingHeader,
    pub buf: &'a [u8],
    pub arena: &'a [u8],
}

impl<'a> ListingView<'a> {
    pub fn parse(buf: &'a [u8]) -> Option<Self> {
        let header = ListingHeader::decode(buf)?;
        let count = header.entry_count as usize;
        let entries_end = count
            .checked_mul(ENTRY_STRIDE)?
            .checked_add(LISTING_HEADER_LEN)?;
        let arena_start = header.arena_off as usize;
        let arena_end = arena_start.checked_add(header.arena_len as usize)?;
        if arena_start != entries_end || arena_end > buf.len() {
            return None;
        }
        let order_end = (header.order_count as usize)
            .checked_mul(4)?
            .checked_add(header.order_off as usize)?;
        if order_end > buf.len() {
            return None;
        }
        Some(ListingView { header, buf, arena: &buf[arena_start..arena_end] })
    }

    pub fn entry(&self, index: usize) -> Option<EntryRecord> {
        if index >= self.header.entry_count as usize {
            return None;
        }
        let off = index.checked_mul(ENTRY_STRIDE)?.checked_add(LISTING_HEADER_LEN)?;
        let end = off.checked_add(ENTRY_STRIDE)?;
        EntryRecord::decode(self.buf.get(off..end)?)
    }

    pub fn entries(&self) -> impl Iterator<Item = EntryRecord> + '_ {
        (0..self.header.entry_count as usize).filter_map(move |i| self.entry(i))
    }

    /// One element of the sort order array, bounds-checked.
    pub fn order_at(&self, pos: usize) -> Option<u32> {
        if pos >= self.header.order_count as usize {
            return None;
        }
        let off = pos
            .checked_mul(4)?
            .checked_add(self.header.order_off as usize)?;
        let end = off.checked_add(4)?;
        Some(get_u32(self.buf.get(off..end)?, 0))
    }

    /// The sort order array: indices into the entry table.
    pub fn order(&self) -> Vec<u32> {
        (0..self.header.order_count as usize)
            .map(|i| self.order_at(i).unwrap_or(0))
            .collect()
    }

    /// One entry by its position in the order array (no full order rebuild).
    pub fn entry_by_order(&self, pos: usize) -> Option<EntryRecord> {
        let idx = self.order_at(pos)? as usize;
        if idx >= self.header.entry_count as usize {
            return None;
        }
        self.entry(idx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_roundtrip_and_validation() {
        let h = ListingHeader {
            flags: LIST_FLAG_PARTIAL,
            entry_count: 3,
            entry_stride: ENTRY_STRIDE as u32,
            arena_off: 32 + 3 * 96,
            arena_len: 9,
            order_off: 32 + 3 * 96 + 9,
            order_count: 3,
        };
        let b = h.encode();
        assert_eq!(b.len(), 32);
        assert_eq!(ListingHeader::decode(&b), Some(h));

        let mut bad = b;
        bad[0] ^= 0xff;
        assert_eq!(ListingHeader::decode(&bad), None);
        let mut bad = b;
        bad[12] = 0;
        assert_eq!(ListingHeader::decode(&bad), None);
    }

    #[test]
    fn entry_roundtrip_sentinels() {
        let mut e = EntryRecord::new(0, 5);
        e.kind = FileKind::Symlink.to_u8();
        e.target_kind = FileKind::Dir.to_u8();
        e.flags = ENTRY_HIDDEN | ENTRY_NAME_NOT_UTF8;
        e.size = 42;
        e.mtime_ns = -5;
        e.blocks = 8;
        e.key_a = 1;
        e.key_b = 2;
        let b = e.encode();
        assert_eq!(b.len(), 96);
        let d = EntryRecord::decode(&b).unwrap();
        assert_eq!(d, e);
        assert_eq!(d.mode, NONE_U32);
        assert_eq!(d.atime_ns, NONE_I64);
        assert_eq!(d.blocks, 8);
        assert!(!d.has_link());
    }

    #[test]
    fn snapshot_roundtrip() {
        let s = JobSnapshot {
            job_id: 9,
            seq: 7,
            kind: JOB_COPY,
            state: STATE_RUNNING,
            phase: PHASE_TRANSFER,
            flags: SNAP_FLAG_CANCELLABLE,
            question_id: 0,
            files_total: 10,
            files_done: 4,
            bytes_total: 100,
            bytes_done: 40,
            skipped: 1,
            errors: 2,
            started_ms: 1234,
            rate_bps: 5,
            current_name_off: 128,
            current_name_len: 3,
            last_error_code: -7,
        };
        let b = s.encode();
        assert_eq!(b.len(), 128);
        assert_eq!(JobSnapshot::decode(&b), Some(s));
    }

    #[test]
    fn question_roundtrip() {
        let mut src = EntryRecord::new(0, 3);
        src.kind = FileKind::File.to_u8();
        let q = QuestionRecord {
            question_id: 3,
            kind: Q_CONFLICT,
            allowed_answers: A_CONFLICT_ALL,
            src,
            dst: Some(EntryRecord::new(3, 4)),
            error_code: 0,
            error_message: b"boom".to_vec(),
            suggested_name: b"a (1).txt".to_vec(),
            payload: Vec::new(),
            src_name: b"a.txt".to_vec(),
            dst_name: b"b.txt".to_vec(),
        };
        let b = q.encode();
        assert_eq!(QuestionRecord::decode(&b), Some(q.clone()));

        let q2 = QuestionRecord { dst: None, error_code: 6, ..q };
        let b2 = q2.encode();
        assert_eq!(QuestionRecord::decode(&b2), Some(q2));
    }

    #[test]
    fn listing_view() {
        // Build a tiny listing by hand.
        let names: &[&[u8]] = &[b"b", b"a"];
        let mut arena = Vec::new();
        let mut entries = Vec::new();
        for n in names {
            let off = arena.len() as u32;
            arena.extend_from_slice(n);
            entries.push(EntryRecord::new(off, n.len() as u32).encode());
        }
        let entry_count = entries.len() as u32;
        let arena_off = (LISTING_HEADER_LEN + entries.len() * ENTRY_STRIDE) as u32;
        let order_off = arena_off + arena.len() as u32;
        let h = ListingHeader {
            flags: 0,
            entry_count,
            entry_stride: ENTRY_STRIDE as u32,
            arena_off,
            arena_len: arena.len() as u32,
            order_off,
            order_count: 2,
        };
        let mut buf = h.encode().to_vec();
        for e in &entries {
            buf.extend_from_slice(e);
        }
        buf.extend_from_slice(&arena);
        buf.extend_from_slice(&1u32.to_le_bytes());
        buf.extend_from_slice(&0u32.to_le_bytes());

        let view = ListingView::parse(&buf).unwrap();
        assert_eq!(view.header.entry_count, 2);
        assert_eq!(view.order(), vec![1, 0]);
        let e = view.entry(0).unwrap();
        assert_eq!(e.name(view.arena).unwrap(), b"b");
        assert_eq!(view.entry_by_order(0).unwrap(), view.entry(1).unwrap());
    }

    #[test]
    fn reader_bounds() {
        let mut r = WireReader::new(b"\x01\x02");
        assert_eq!(r.u8(), Some(1));
        assert_eq!(r.u8(), Some(2));
        assert_eq!(r.u8(), None);
        assert_eq!(WireReader::new(&[]).u32(), None);
        assert_eq!(WireReader::new(&[1, 0, 0, 0, b'x']).blob(), Some(&b"x"[..]));
        assert_eq!(WireReader::new(&[9, 0, 0, 0]).blob(), None);
    }
}
