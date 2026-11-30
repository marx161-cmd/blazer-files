//! Wire protocol between the app's `RootBackend` and `blazer-rootd`.
//!
//! One connection, strictly serialised request/reply (one request in flight at
//! a time), length-framed:
//!
//! ```text
//! frame   = u32le payload_len (5..=MAX_FRAME) + payload
//! payload = u8 op | u32le request_id | body
//! reply   = u8 (op | 0x80) | u32le request_id | body
//! error   = u8 0x7f        | u32le request_id | i32 code, blob message, blob path
//! ```
//!
//! LIST answers with repeated reply frames (same request id), each
//! `u8 more | u32 count | count × entry`, where an entry is
//! `96-byte lstat record | 96-byte target record (zeroed when absent) |
//!  blob name | blob link target`.
//!
//! `OP_CANCEL` carries the id of the request to stop.  The daemon may be in
//! the middle of a long operation when it arrives, so it is read on a separate
//! thread and only sets a flag; the running operation checks it between
//! entries and answers `Interrupted` (review N1).  A request id of 0 marks a
//! fire-and-forget frame (CLOSE_*): the client does not wait for an answer.
//!
//! `OP_PING` is answered with the number of open handles the daemon holds, so
//! a client can prove that its closes arrived (review N3).
//!
//! Nothing here is ever passed to a shell: paths are plain bytes, and the
//! daemon's only input is its own stdin.

use std::io::{self, Read, Write};

use fs_backend::{Create, DirEntry, SetAttrs, WriteOpts};
use fs_types::wire::{EntryRecord, NONE_I64, NONE_U32, NONE_U64};
use fs_types::{FileKind, Stat, StatFlags, TimeSpec};

pub const PROTOCOL_VERSION: u16 = 4;
pub const MAX_FRAME: usize = 8 * 1024 * 1024;
pub const CHUNK: usize = 256 * 1024;

// ops
pub const OP_HELLO: u8 = 0x01;
pub const OP_BYE: u8 = 0x02;
pub const OP_PING: u8 = 0x03;
/// Body: the request id to abort.  Never answered itself.
pub const OP_CANCEL: u8 = 0x04;
pub const OP_STAT: u8 = 0x10;
pub const OP_LIST: u8 = 0x11;
pub const OP_READLINK: u8 = 0x12;
pub const OP_OPEN_READ: u8 = 0x13;
pub const OP_READ: u8 = 0x14;
pub const OP_CLOSE_READ: u8 = 0x15;
pub const OP_OPEN_WRITE: u8 = 0x16;
pub const OP_WRITE: u8 = 0x17;
pub const OP_SYNC: u8 = 0x18;
pub const OP_FINISH: u8 = 0x19;
pub const OP_CLOSE_WRITE: u8 = 0x1a;
pub const OP_MKDIR: u8 = 0x1b;
pub const OP_REMOVE: u8 = 0x1c;
pub const OP_RENAME: u8 = 0x1d;
pub const OP_SETATTRS: u8 = 0x1e;
pub const OP_STATFS: u8 = 0x1f;
pub const OP_REMOVE_TREE: u8 = 0x20;
pub const OP_REMOVE_DIR_CHECKED: u8 = 0x21;
pub const OP_MKDIR_BENEATH: u8 = 0x22;
pub const OP_SYMLINK: u8 = 0x23;
pub const OP_LINK: u8 = 0x24;
pub const OP_SYNC_DIR: u8 = 0x25;
pub const OP_SYMLINK_BENEATH: u8 = 0x26;
/// Body: `u32 handle | u64 offset | data`.  Writes at `offset` without moving
/// the handle's sequential cursor; `OP_WRITE` stays the cursor write.
pub const OP_WRITE_AT: u8 = 0x27;
pub const OP_ERROR: u8 = 0x7f;

pub const LIST_BATCH: usize = 256;

// ---------------------------------------------------------------------------
// Frame I/O

pub fn write_frame<W: Write + ?Sized>(w: &mut W, payload: &[u8]) -> io::Result<()> {
    if payload.len() < 5 || payload.len() > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "frame size"));
    }
    w.write_all(&(payload.len() as u32).to_le_bytes())?;
    w.write_all(payload)?;
    w.flush()
}

/// Reads one frame.  A declared length outside `5..=MAX_FRAME` is an error
/// before anything is allocated (review: no allocation bomb).
pub fn read_frame<R: Read + ?Sized>(r: &mut R) -> io::Result<Vec<u8>> {
    let mut len = [0u8; 4];
    r.read_exact(&mut len)?;
    let len = u32::from_le_bytes(len) as usize;
    if !(5..=MAX_FRAME).contains(&len) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame length"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    Ok(buf)
}

// ---------------------------------------------------------------------------
// Body building / parsing

pub struct Body<'a> {
    pub buf: &'a [u8],
    pub pos: usize,
}

impl<'a> Body<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Body { buf, pos: 0 }
    }

    pub fn u8(&mut self) -> Option<u8> {
        let v = *self.buf.get(self.pos)?;
        self.pos += 1;
        Some(v)
    }

    pub fn u16_le(&mut self) -> Option<u16> {
        if self.buf.len() - self.pos < 2 {
            return None;
        }
        let v = u16::from_le_bytes(self.buf[self.pos..self.pos + 2].try_into().ok()?);
        self.pos += 2;
        Some(v)
    }

    pub fn u32(&mut self) -> Option<u32> {
        if self.buf.len() - self.pos < 4 {
            return None;
        }
        let v = u32::from_le_bytes(self.buf[self.pos..self.pos + 4].try_into().ok()?);
        self.pos += 4;
        Some(v)
    }

    pub fn u64(&mut self) -> Option<u64> {
        if self.buf.len() - self.pos < 8 {
            return None;
        }
        let v = u64::from_le_bytes(self.buf[self.pos..self.pos + 8].try_into().ok()?);
        self.pos += 8;
        Some(v)
    }

    pub fn i64(&mut self) -> Option<i64> {
        self.u64().map(|v| v as i64)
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

    pub fn rest(&mut self) -> &'a [u8] {
        let s = &self.buf[self.pos..];
        self.pos = self.buf.len();
        s
    }
}

pub fn put_u16(out: &mut Vec<u8>, v: u16) {
    out.extend_from_slice(&v.to_le_bytes());
}
pub fn put_u8(out: &mut Vec<u8>, v: u8) {
    out.push(v);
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

// ---------------------------------------------------------------------------
// Entry / stat records

pub const ENTRY_WIRE: usize = 96 * 2;

/// Encodes a `DirEntry` (own stat, optional target stat, name, link target).
pub fn encode_entry(out: &mut Vec<u8>, e: &DirEntry) {
    out.extend_from_slice(&stat_record(&e.stat));
    match &e.target_stat {
        Some(t) => out.extend_from_slice(&stat_record(t)),
        None => out.extend_from_slice(&[0u8; 96]),
    }
    put_blob(out, &e.name);
    put_blob(out, e.link_target.as_deref().unwrap_or(&[]));
    // Per-entry error: the client rebuilds a NotFound for flagged entries.
    put_u8(out, if e.error.is_some() { 1 } else { 0 });
}

pub fn stat_record(s: &Stat) -> [u8; 96] {
    let mut flags: u16 = 0;
    if s.flags.contains(StatFlags::ENCRYPTED) {
        flags |= fs_types::wire::ENTRY_ENCRYPTED;
    }
    if s.flags.contains(StatFlags::HAS_THUMBNAIL) {
        flags |= fs_types::wire::ENTRY_HAS_THUMBNAIL;
    }
    if s.flags.contains(StatFlags::IS_MOUNTPOINT) {
        flags |= fs_types::wire::ENTRY_IS_MOUNTPOINT;
    }
    if s.flags.contains(StatFlags::APP_DATA_DIR) {
        flags |= fs_types::wire::ENTRY_APP_DATA_DIR;
    }
    let rec = EntryRecord {
        name_off: 0,
        name_len: 0,
        link_off: NONE_U32,
        link_len: 0,
        kind: s.kind.to_u8(),
        target_kind: 0,
        flags,
        mode: s.mode.unwrap_or(NONE_U32),
        uid: s.uid.unwrap_or(NONE_U32),
        gid: s.gid.unwrap_or(NONE_U32),
        size: s.size,
        mtime_ns: s.mtime_ns.unwrap_or(NONE_I64),
        atime_ns: s.atime_ns.unwrap_or(NONE_I64),
        btime_ns: s.btime_ns.unwrap_or(NONE_I64),
        key_a: s.key.map(|k| k.a).unwrap_or(0),
        key_b: s.key.map(|k| k.b).unwrap_or(0),
        mime_id: 0,
        ext_off: 0,
        blocks: s.blocks.unwrap_or(NONE_U64),
    };
    let mut bytes = [0u8; 96];
    rec.encode_into(&mut bytes);
    bytes
}

pub fn decode_stat(bytes: &[u8]) -> Option<Stat> {
    let rec = EntryRecord::decode(bytes)?;
    let mut flags = StatFlags::empty();
    if rec.flags & fs_types::wire::ENTRY_ENCRYPTED != 0 {
        flags.insert(StatFlags::ENCRYPTED);
    }
    if rec.flags & fs_types::wire::ENTRY_HAS_THUMBNAIL != 0 {
        flags.insert(StatFlags::HAS_THUMBNAIL);
    }
    if rec.flags & fs_types::wire::ENTRY_IS_MOUNTPOINT != 0 {
        flags.insert(StatFlags::IS_MOUNTPOINT);
    }
    if rec.flags & fs_types::wire::ENTRY_APP_DATA_DIR != 0 {
        flags.insert(StatFlags::APP_DATA_DIR);
    }
    Some(Stat {
        kind: FileKind::from_u8(rec.kind),
        size: rec.size,
        blocks: if rec.blocks == NONE_U64 { None } else { Some(rec.blocks) },
        mode: if rec.mode == NONE_U32 { None } else { Some(rec.mode) },
        uid: if rec.uid == NONE_U32 { None } else { Some(rec.uid) },
        gid: if rec.gid == NONE_U32 { None } else { Some(rec.gid) },
        mtime_ns: if rec.mtime_ns == NONE_I64 { None } else { Some(rec.mtime_ns) },
        atime_ns: if rec.atime_ns == NONE_I64 { None } else { Some(rec.atime_ns) },
        btime_ns: if rec.btime_ns == NONE_I64 { None } else { Some(rec.btime_ns) },
        ctime_ns: None,
        key: if rec.key_a == 0 && rec.key_b == 0 {
            None
        } else {
            Some(fs_types::FileKey { a: rec.key_a, b: rec.key_b })
        },
        nlink: None,
        flags,
        selinux: None,
        mime_hint: None,
    })
}

pub fn decode_entry(body: &mut Body<'_>) -> Option<DirEntry> {
    let own = decode_stat(body.take(96)?)?;
    let target_bytes = body.take(96)?;
    let target = if target_bytes.iter().all(|b| *b == 0) {
        None
    } else {
        decode_stat(target_bytes)
    };
    let name = body.blob()?.to_vec();
    let link = body.blob()?.to_vec();
    let errored = body.u8()? != 0;
    let error = if errored {
        Some(fs_types::FsError::with_message(
            fs_types::FsErrorKind::EntryUnreadable,
            "the daemon could not stat this entry",
        ))
    } else {
        None
    };
    Some(DirEntry {
        name,
        stat: own,
        link_target: if link.is_empty() { None } else { Some(link) },
        target_stat: target,
        error,
    })
}

// ---------------------------------------------------------------------------
// Options

pub fn encode_write_opts(out: &mut Vec<u8>, o: &WriteOpts) {
    put_u8(
        out,
        match o.create {
            Create::Never => 0,
            Create::IfMissing => 1,
            Create::Exclusive => 2,
        },
    );
    put_u8(out, o.truncate as u8);
    put_u8(out, o.append as u8);
    put_u32(out, o.mode.unwrap_or(NONE_U32));
    // `WriteOpts::in_place` is deliberately not on the wire: it only changes
    // what the *client* does with an unfinished handle (never remove the
    // target).  The daemon's open/create/truncate behaviour is identical, so
    // encoding it would need a protocol bump for no gain.
}

pub fn decode_write_opts(b: &mut Body<'_>) -> Option<WriteOpts> {
    let create = match b.u8()? {
        0 => Create::Never,
        1 => Create::IfMissing,
        2 => Create::Exclusive,
        _ => return None,
    };
    let truncate = b.u8()? != 0;
    let append = b.u8()? != 0;
    let mode = b.u32()?;
    Some(WriteOpts {
        create,
        truncate,
        append,
        mode: if mode == NONE_U32 { None } else { Some(mode) },
        // Client-side only; the daemon never removes a target because a handle
        // was dropped.
        in_place: false,
    })
}

pub fn encode_attrs(out: &mut Vec<u8>, a: &SetAttrs) {
    let mut flags = 0u8;
    if a.mtime.is_some() {
        flags |= 1;
    }
    if a.atime.is_some() {
        flags |= 2;
    }
    if a.mode.is_some() {
        flags |= 4;
    }
    if a.uid.is_some() {
        flags |= 8;
    }
    if a.gid.is_some() {
        flags |= 16;
    }
    if a.selinux.is_some() {
        flags |= 32;
    }
    put_u8(out, flags);
    fn put_time(out: &mut Vec<u8>, t: Option<TimeSpec>) {
        let t = t.unwrap_or(TimeSpec::new(0, 0));
        put_i64(out, t.sec);
        put_u32(out, t.nsec);
    }
    put_time(out, a.mtime);
    put_time(out, a.atime);
    put_u32(out, a.mode.unwrap_or(NONE_U32));
    put_u32(out, a.uid.unwrap_or(NONE_U32));
    put_u32(out, a.gid.unwrap_or(NONE_U32));
    put_blob(out, a.selinux.as_deref().unwrap_or(&[]));
    put_u32(out, a.xattrs.len() as u32);
    for (k, v) in &a.xattrs {
        put_blob(out, k);
        put_blob(out, v);
    }
}

pub fn decode_attrs(b: &mut Body<'_>) -> Option<SetAttrs> {
    use fs_types::wire::NONE_U32;
    let flags = b.u8()?;
    let next_time = |b: &mut Body<'_>| -> Option<TimeSpec> {
        let sec = b.i64()?;
        let nsec = b.u32()?;
        Some(TimeSpec::new(sec, nsec))
    };
    let mtime = next_time(b);
    let atime = next_time(b);
    let mode = b.u32()?;
    let uid = b.u32()?;
    let gid = b.u32()?;
    let selinux = b.blob()?.to_vec();
    let xcount = b.u32()?;
    let mut xattrs = Vec::new();
    for _ in 0..xcount.min(1024) {
        let k = b.blob()?.to_vec();
        let v = b.blob()?.to_vec();
        xattrs.push((k, v));
    }
    Some(SetAttrs {
        mtime: if flags & 1 != 0 { mtime } else { None },
        atime: if flags & 2 != 0 { atime } else { None },
        mode: if flags & 4 != 0 && mode != NONE_U32 { Some(mode) } else { None },
        uid: if flags & 8 != 0 && uid != NONE_U32 { Some(uid) } else { None },
        gid: if flags & 16 != 0 && gid != NONE_U32 { Some(gid) } else { None },
        selinux: if flags & 32 != 0 && !selinux.is_empty() { Some(selinux) } else { None },
        xattrs,
    })
}

/// Longest text carried in an error reply.  A 5 MiB path would otherwise make
/// the reply exceed `MAX_FRAME` and kill the daemon (review R14).
pub const MAX_ERROR_TEXT: usize = 4096;

/// Error reply body (truncated so it always fits one frame).
pub fn encode_error(out: &mut Vec<u8>, e: &fs_types::FsError) {
    put_u32(out, e.kind.code() as u32);
    // Only the message: the path and the kind are sent beside it, so a client
    // that rebuilds the error does not print both twice (review N14).
    let mut msg = e.message.clone().into_bytes();
    if msg.is_empty() {
        if let fs_types::FsErrorKind::Io { errno } = e.kind {
            if errno != 0 {
                msg = format!("errno {errno}").into_bytes();
            }
        }
    }
    msg.truncate(MAX_ERROR_TEXT);
    put_blob(out, &msg);
    let mut path = e.path.as_ref().map(|p| p.to_bytes()).unwrap_or_default();
    path.truncate(MAX_ERROR_TEXT);
    put_blob(out, &path);
}
