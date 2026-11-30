//! MIME type from extension, plus the string table the listing wire format
//! indexes with `mime_id`.

use std::collections::HashMap;

use fs_types::{name_ext_off, FileKind};

pub const OCTET_STREAM: &str = "application/octet-stream";
pub const DIRECTORY_MIME: &str = "vnd.android.document/directory";

/// Built-in extension table.  The real app will generate a larger one from the
/// data list; this is the step-1 set.
static EXTENSIONS: &[(&str, &str)] = &[
    ("txt", "text/plain"),
    ("text", "text/plain"),
    ("log", "text/plain"),
    ("md", "text/markdown"),
    ("markdown", "text/markdown"),
    ("csv", "text/csv"),
    ("tsv", "text/tab-separated-values"),
    ("json", "application/json"),
    ("xml", "application/xml"),
    ("html", "text/html"),
    ("htm", "text/html"),
    ("css", "text/css"),
    ("js", "text/javascript"),
    ("mjs", "text/javascript"),
    ("sh", "text/x-shellscript"),
    ("py", "text/x-python"),
    ("rs", "text/x-rust"),
    ("c", "text/x-c"),
    ("h", "text/x-c"),
    ("cpp", "text/x-c++"),
    ("java", "text/x-java"),
    ("kt", "text/x-kotlin"),
    ("toml", "text/plain"),
    ("yaml", "text/plain"),
    ("yml", "text/plain"),
    ("ini", "text/plain"),
    ("conf", "text/plain"),
    ("pdf", "application/pdf"),
    ("epub", "application/epub+zip"),
    ("zip", "application/zip"),
    ("gz", "application/gzip"),
    ("tgz", "application/gzip"),
    ("bz2", "application/x-bzip2"),
    ("xz", "application/x-xz"),
    ("zst", "application/zstd"),
    ("7z", "application/x-7z-compressed"),
    ("rar", "application/vnd.rar"),
    ("tar", "application/x-tar"),
    ("apk", "application/vnd.android.package-archive"),
    ("apks", "application/vnd.android.package-archive"),
    ("deb", "application/vnd.debian.binary-package"),
    ("rpm", "application/x-rpm"),
    ("doc", "application/msword"),
    ("docx", "application/vnd.openxmlformats-officedocument.wordprocessingml.document"),
    ("xls", "application/vnd.ms-excel"),
    ("xlsx", "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet"),
    ("ppt", "application/vnd.ms-powerpoint"),
    ("pptx", "application/vnd.openxmlformats-officedocument.presentationml.presentation"),
    ("odt", "application/vnd.oasis.opendocument.text"),
    ("ods", "application/vnd.oasis.opendocument.spreadsheet"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("jpeg", "image/jpeg"),
    ("gif", "image/gif"),
    ("webp", "image/webp"),
    ("bmp", "image/bmp"),
    ("svg", "image/svg+xml"),
    ("ico", "image/x-icon"),
    ("heic", "image/heic"),
    ("avif", "image/avif"),
    ("tif", "image/tiff"),
    ("tiff", "image/tiff"),
    ("mp3", "audio/mpeg"),
    ("m4a", "audio/mp4"),
    ("aac", "audio/aac"),
    ("flac", "audio/flac"),
    ("ogg", "audio/ogg"),
    ("oga", "audio/ogg"),
    ("opus", "audio/opus"),
    ("wav", "audio/wav"),
    ("mid", "audio/midi"),
    ("mp4", "video/mp4"),
    ("m4v", "video/mp4"),
    ("mkv", "video/x-matroska"),
    ("webm", "video/webm"),
    ("avi", "video/x-msvideo"),
    ("mov", "video/quicktime"),
    ("3gp", "video/3gpp"),
    ("mpg", "video/mpeg"),
    ("mpeg", "video/mpeg"),
    ("ttf", "font/ttf"),
    ("otf", "font/otf"),
    ("woff", "font/woff"),
    ("woff2", "font/woff2"),
    ("sqlite", "application/vnd.sqlite3"),
    ("db", "application/vnd.sqlite3"),
    ("iso", "application/x-iso9660-image"),
    ("bin", OCTET_STREAM),
];

/// A deduplicated string table; `mime_id` is an index into it.
#[derive(Debug, Clone)]
pub struct MimeTable {
    strings: Vec<String>,
    ids: HashMap<String, u32>,
}

impl Default for MimeTable {
    fn default() -> Self {
        Self::standard()
    }
}

impl MimeTable {
    pub fn standard() -> Self {
        let mut t = MimeTable { strings: Vec::new(), ids: HashMap::new() };
        t.intern(DIRECTORY_MIME);
        t.intern(OCTET_STREAM);
        for (_, mime) in EXTENSIONS {
            t.intern(mime);
        }
        for m in [
            "inode/chardevice",
            "inode/blockdevice",
            "inode/fifo",
            "inode/symlink",
            "inode/socket",
        ] {
            t.intern(m);
        }
        t
    }

    fn intern(&mut self, s: &str) -> u32 {
        if let Some(id) = self.ids.get(s) {
            return *id;
        }
        let id = self.strings.len() as u32;
        self.strings.push(s.to_string());
        self.ids.insert(s.to_string(), id);
        id
    }

    pub fn id_of(&self, mime: &str) -> Option<u32> {
        self.ids.get(mime).copied()
    }

    pub fn string(&self, id: u32) -> Option<&str> {
        self.strings.get(id as usize).map(|s| s.as_str())
    }

    pub fn strings(&self) -> &[String] {
        &self.strings
    }

    pub fn fallback_id(&self) -> u32 {
        self.id_of(OCTET_STREAM).unwrap_or(0)
    }

    /// MIME id for one name + effective kind.
    pub fn id_for(&self, name: &[u8], kind: FileKind) -> u32 {
        let mime = mime_for(name, kind);
        self.id_of(mime).unwrap_or_else(|| self.fallback_id())
    }

    /// The `mime_table()` wire form: u32 count, then length-prefixed strings.
    pub fn to_wire(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(&(self.strings.len() as u32).to_le_bytes());
        for s in &self.strings {
            out.extend_from_slice(&(s.len() as u32).to_le_bytes());
            out.extend_from_slice(s.as_bytes());
        }
        out
    }
}

/// MIME from extension and kind.  Order: POSIX special kinds, directory, then
/// the last extension lowercased, then `application/octet-stream`.
pub fn mime_for(name: &[u8], kind: FileKind) -> &'static str {
    match kind {
        FileKind::Dir => return DIRECTORY_MIME,
        FileKind::Chr => return "inode/chardevice",
        FileKind::Blk => return "inode/blockdevice",
        FileKind::Fifo => return "inode/fifo",
        FileKind::Socket => return "inode/socket",
        FileKind::Symlink => return "inode/symlink",
        FileKind::Unknown => return OCTET_STREAM,
        FileKind::File => {}
    }
    let off = name_ext_off(name).min(name.len());
    let ext = &name[off..];
    if ext.is_empty() {
        return OCTET_STREAM;
    }
    let lower: String = ext
        .iter()
        .map(|b| b.to_ascii_lowercase() as char)
        .collect();
    for (e, m) in EXTENSIONS {
        if *e == lower {
            return m;
        }
    }
    OCTET_STREAM
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_lookup_is_case_insensitive() {
        assert_eq!(mime_for(b"photo.JPG", FileKind::File), "image/jpeg");
        assert_eq!(mime_for(b"a.tar.gz", FileKind::File), "application/gzip");
        assert_eq!(mime_for(b"README", FileKind::File), OCTET_STREAM);
        assert_eq!(mime_for(b".bashrc", FileKind::File), OCTET_STREAM);
        assert_eq!(mime_for(b"x.rs", FileKind::File), "text/x-rust");
    }

    #[test]
    fn special_kinds_and_dirs() {
        assert_eq!(mime_for(b"x", FileKind::Dir), DIRECTORY_MIME);
        assert_eq!(mime_for(b"x", FileKind::Fifo), "inode/fifo");
        assert_eq!(mime_for(b"x", FileKind::Socket), "inode/socket");
        assert_eq!(mime_for(b"x", FileKind::Chr), "inode/chardevice");
        assert_eq!(mime_for(b"x", FileKind::Blk), "inode/blockdevice");
        assert_eq!(mime_for(b"x", FileKind::Symlink), "inode/symlink");
    }

    #[test]
    fn table_ids_are_stable_and_wire_roundtrips() {
        let t = MimeTable::standard();
        let id = t.id_for(b"a.txt", FileKind::File);
        assert_eq!(t.string(id), Some("text/plain"));
        let dir = t.id_for(b"d", FileKind::Dir);
        assert_eq!(t.string(dir), Some(DIRECTORY_MIME));
        let unknown = t.id_for(b"x.qqq", FileKind::File);
        assert_eq!(t.string(unknown), Some(OCTET_STREAM));
        assert_eq!(t.fallback_id(), unknown);

        let wire = t.to_wire();
        let count = u32::from_le_bytes(wire[0..4].try_into().unwrap()) as usize;
        assert_eq!(count, t.strings().len());
        let mut pos = 4;
        for expected in t.strings() {
            let len = u32::from_le_bytes(wire[pos..pos + 4].try_into().unwrap()) as usize;
            pos += 4;
            assert_eq!(&wire[pos..pos + len], expected.as_bytes());
            pos += len;
        }
        assert_eq!(pos, wire.len());
    }
}
