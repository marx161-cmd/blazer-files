//! File metadata shared by all backends.

use crate::error::FsError;

/// The kind of a filesystem object.
///
/// The numeric mapping (0..7) is part of the listing wire format and must not
/// change.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
#[repr(u8)]
pub enum FileKind {
    #[default]
    Unknown = 0,
    Dir = 1,
    File = 2,
    Symlink = 3,
    Fifo = 4,
    Socket = 5,
    Chr = 6,
    Blk = 7,
}

impl FileKind {
    pub fn to_u8(self) -> u8 {
        self as u8
    }

    pub fn from_u8(v: u8) -> FileKind {
        match v {
            1 => FileKind::Dir,
            2 => FileKind::File,
            3 => FileKind::Symlink,
            4 => FileKind::Fifo,
            5 => FileKind::Socket,
            6 => FileKind::Chr,
            7 => FileKind::Blk,
            _ => FileKind::Unknown,
        }
    }

    pub fn is_dir(self) -> bool {
        self == FileKind::Dir
    }

    pub fn is_regular(self) -> bool {
        self == FileKind::File
    }

    pub fn is_symlink(self) -> bool {
        self == FileKind::Symlink
    }

    /// Special files are never opened for reading by the job engine: a FIFO
    /// read blocks forever and a device read has side effects.
    pub fn is_special(self) -> bool {
        matches!(self, FileKind::Fifo | FileKind::Socket | FileKind::Chr | FileKind::Blk)
    }
}

/// Device + inode (or the protocol's closest equivalent) for one object.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FileKey {
    pub a: u64,
    pub b: u64,
}

impl FileKey {
    pub fn new(a: u64, b: u64) -> Self {
        FileKey { a, b }
    }
}

/// Optional metadata.  `None` means the backend does not know the value; it is
/// never guessed from another field.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Stat {
    pub kind: FileKind,
    /// Logical size in bytes.
    pub size: u64,
    /// Allocated size (`st_blocks * 512`), when known.
    pub blocks: Option<u64>,
    /// POSIX mode bits including the file type bits, when known.
    pub mode: Option<u32>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    pub mtime_ns: Option<i64>,
    pub atime_ns: Option<i64>,
    pub btime_ns: Option<i64>,
    pub ctime_ns: Option<i64>,
    pub key: Option<FileKey>,
    pub nlink: Option<u32>,
    pub flags: StatFlags,
    /// SELinux label bytes, only present when explicitly requested.
    pub selinux: Option<Vec<u8>>,
    /// MIME hint reported by the protocol (SAF, content providers).
    pub mime_hint: Option<String>,
}

impl Stat {
    pub fn dir() -> Self {
        Stat { kind: FileKind::Dir, ..Default::default() }
    }

    pub fn file(size: u64) -> Self {
        Stat { kind: FileKind::File, size, ..Default::default() }
    }

    pub fn symlink(target: &[u8]) -> Self {
        Stat { kind: FileKind::Symlink, size: target.len() as u64, ..Default::default() }
    }

    pub fn is_dir(&self) -> bool {
        self.kind.is_dir()
    }

    pub fn is_symlink(&self) -> bool {
        self.kind.is_symlink()
    }

    /// The kind the UI acts on: the target's kind for a healthy symlink, the
    /// link's own kind for a broken one.
    pub fn effective_kind(&self, target: Option<&Stat>) -> FileKind {
        if self.kind.is_symlink() {
            target.map(|t| t.kind).unwrap_or(FileKind::Symlink)
        } else {
            self.kind
        }
    }

    /// Effective size for the listing: target size for links.
    pub fn effective_size(&self, target: Option<&Stat>) -> u64 {
        if self.kind.is_symlink() {
            target.map(|t| t.size).unwrap_or(self.size)
        } else {
            self.size
        }
    }

    pub fn key_or_err(&self) -> Result<FileKey, FsError> {
        self.key.ok_or_else(|| FsError::not_supported().message("no file key"))
    }
}

/// Extra per-entry flags that backends may set.  These are advisory; the
/// listing assembly computes the wire `ENTRY_HIDDEN` from a leading dot itself
/// and ORs in [`StatFlags::HIDDEN`], and computes `NAME_NOT_UTF8` itself.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StatFlags(pub u32);

impl StatFlags {
    pub const ENCRYPTED: StatFlags = StatFlags(1 << 0);
    pub const HAS_THUMBNAIL: StatFlags = StatFlags(1 << 1);
    pub const IS_MOUNTPOINT: StatFlags = StatFlags(1 << 2);
    pub const APP_DATA_DIR: StatFlags = StatFlags(1 << 3);
    /// Backend-specific marker for a WebDAV redirect exposed as a link.
    pub const DAV_REDIRECT: StatFlags = StatFlags(1 << 4);
    /// The backend's own "hidden" attribute (SMB `FILE_ATTRIBUTE_HIDDEN`).
    /// A dot-name is hidden without it; this is for names that are not.
    pub const HIDDEN: StatFlags = StatFlags(1 << 5);

    pub fn empty() -> Self {
        StatFlags(0)
    }

    pub fn contains(self, other: StatFlags) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn insert(&mut self, other: StatFlags) {
        self.0 |= other.0;
    }

    pub fn remove(&mut self, other: StatFlags) {
        self.0 &= !other.0;
    }
}

impl std::ops::BitOr for StatFlags {
    type Output = StatFlags;
    fn bitor(self, rhs: StatFlags) -> StatFlags {
        StatFlags(self.0 | rhs.0)
    }
}

/// A timestamp with nanosecond precision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimeSpec {
    pub sec: i64,
    pub nsec: u32,
}

impl TimeSpec {
    pub fn new(sec: i64, nsec: u32) -> Self {
        TimeSpec { sec, nsec: nsec.min(999_999_999) }
    }

    pub fn from_nanos(ns: i64) -> Self {
        let sec = ns.div_euclid(1_000_000_000);
        let nsec = ns.rem_euclid(1_000_000_000) as u32;
        TimeSpec { sec, nsec }
    }

    pub fn to_nanos(self) -> i64 {
        self.sec.saturating_mul(1_000_000_000).saturating_add(self.nsec as i64)
    }
}

/// Capacity of a filesystem, from `statvfs` or the protocol.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FsInfo {
    pub block_size: u64,
    pub total_bytes: u64,
    pub free_bytes: u64,
    pub available_bytes: u64,
    pub total_inodes: u64,
    pub free_inodes: u64,
    pub read_only: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kind_roundtrip() {
        for v in 0u8..=8 {
            assert_eq!(FileKind::from_u8(v).to_u8(), if v > 7 { 0 } else { v });
        }
        assert!(FileKind::Fifo.is_special());
        assert!(!FileKind::File.is_special());
    }

    #[test]
    fn effective_kind_for_links() {
        let link = Stat::symlink(b"target");
        assert_eq!(link.effective_kind(None), FileKind::Symlink);
        assert_eq!(link.effective_kind(Some(&Stat::dir())), FileKind::Dir);
        let mut t = Stat::file(12);
        t.kind = FileKind::File;
        assert_eq!(link.effective_size(Some(&t)), 12);
        assert_eq!(link.effective_size(None), 6);
    }
}
