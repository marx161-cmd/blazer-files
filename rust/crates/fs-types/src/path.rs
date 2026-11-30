//! Byte-exact path type.
//!
//! A [`BPath`] is an absolute path held as a list of raw byte segments.  It is
//! normalised on construction: no empty segments, no `.`/`..`, no NUL bytes and
//! no `/` inside a segment.  Names are never decoded: a file name that is not
//! valid UTF-8 round-trips unchanged.

use std::fmt;

use crate::error::FsError;

/// Absolute, normalised byte path.
///
/// The root path is the empty segment list.  The textual form always begins
/// with `/` and uses `/` between segments.
#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct BPath(Vec<Vec<u8>>);

impl fmt::Debug for BPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "BPath({:?})", self.display_lossy())
    }
}

impl BPath {
    /// The filesystem root, `/`.
    pub fn root() -> Self {
        BPath(Vec::new())
    }

    /// Parse an absolute byte path, collapsing empty and `.` segments.
    ///
    /// `..` is **rejected**: lexical resolution (`/a/link/../b`) differs from
    /// the kernel's, so a UI path containing `..` must be fixed at the
    /// boundary instead of guessed here.
    pub fn parse(bytes: &[u8]) -> Result<Self, FsError> {
        if bytes.first() != Some(&b'/') {
            return Err(FsError::invalid_name("path must be absolute"));
        }
        let mut segs: Vec<Vec<u8>> = Vec::new();
        for seg in bytes.split(|b| *b == b'/') {
            match seg {
                b"" | b"." => {}
                b".." => {
                    return Err(FsError::invalid_name("`..` is not allowed in a path"));
                }
                s => {
                    if s.contains(&0) {
                        return Err(FsError::invalid_name("NUL in path"));
                    }
                    segs.push(s.to_vec());
                }
            }
        }
        Ok(BPath(segs))
    }

    /// Lenient parser that resolves `.` and `..` lexically.  Only for internal
    /// paths built from already-trusted relative link targets and tests; never
    /// for UI input.
    pub fn parse_normalizing(bytes: &[u8]) -> Result<Self, FsError> {
        if bytes.first() != Some(&b'/') {
            return Err(FsError::invalid_name("path must be absolute"));
        }
        let mut segs: Vec<Vec<u8>> = Vec::new();
        for seg in bytes.split(|b| *b == b'/') {
            match seg {
                b"" | b"." => {}
                b".." => {
                    segs.pop();
                }
                s => {
                    if s.contains(&0) {
                        return Err(FsError::invalid_name("NUL in path"));
                    }
                    segs.push(s.to_vec());
                }
            }
        }
        Ok(BPath(segs))
    }

    /// Build from already-normalised segments.
    pub fn from_segments(segs: Vec<Vec<u8>>) -> Result<Self, FsError> {
        for s in &segs {
            validate_segment(s)?;
        }
        Ok(BPath(segs))
    }

    /// Whether this is `/`.
    pub fn is_root(&self) -> bool {
        self.0.is_empty()
    }

    /// Path segments (raw bytes).
    pub fn segments(&self) -> &[Vec<u8>] {
        &self.0
    }

    /// Last segment, if not the root.
    pub fn file_name(&self) -> Option<&[u8]> {
        self.0.last().map(|s| s.as_slice())
    }

    /// Last segment as a lossy string, for display only.
    pub fn file_name_lossy(&self) -> String {
        String::from_utf8_lossy(self.file_name().unwrap_or_default()).into_owned()
    }

    /// Parent path; `None` for the root.
    pub fn parent(&self) -> Option<BPath> {
        if self.is_root() {
            None
        } else {
            let mut v = self.0.clone();
            v.pop();
            Some(BPath(v))
        }
    }

    /// Append one validated name.
    pub fn join(&self, name: &[u8]) -> Result<BPath, FsError> {
        validate_segment(name)?;
        let mut v = self.0.clone();
        v.push(name.to_vec());
        Ok(BPath(v))
    }

    /// Append all segments of another absolute path.
    pub fn join_path(&self, other: &BPath) -> BPath {
        let mut v = self.0.clone();
        v.extend(other.0.iter().cloned());
        BPath(v)
    }

    /// Whether `self` is `other` or below it.  Segment-wise, so `/a` is not a
    /// prefix of `/ab`.
    pub fn starts_with(&self, other: &BPath) -> bool {
        if other.0.len() > self.0.len() {
            return false;
        }
        self.0[..other.0.len()] == other.0[..]
    }

    /// The full textual byte form, beginning with `/`.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.byte_len());
        self.write_bytes(&mut out);
        out
    }

    /// Append the textual byte form to `out`.
    pub fn write_bytes(&self, out: &mut Vec<u8>) {
        if self.0.is_empty() {
            out.push(b'/');
            return;
        }
        for s in &self.0 {
            out.push(b'/');
            out.extend_from_slice(s);
        }
    }

    /// Length in bytes of the textual form.
    pub fn byte_len(&self) -> usize {
        // One separator per segment plus one for the root slash.
        1 + self.0.iter().map(|s| s.len() + 1).sum::<usize>()
    }

    /// Lossy UTF-8 form, for display and logging only.
    pub fn display_lossy(&self) -> String {
        String::from_utf8_lossy(&self.to_bytes()).into_owned()
    }

    /// Number of segments.
    pub fn depth(&self) -> usize {
        self.0.len()
    }

    /// All ancestors, nearest first (not including `self`).
    pub fn ancestors(&self) -> impl Iterator<Item = BPath> + '_ {
        let mut i = self.0.len();
        std::iter::from_fn(move || {
            if i == 0 {
                None
            } else {
                i -= 1;
                Some(BPath(self.0[..i].to_vec()))
            }
        })
    }

    /// True when the last segment starts with `.` or `#`, the "unimportant
    /// prefix" rule from the sorting spec.
    pub fn has_unimportant_prefix(&self) -> bool {
        matches!(self.file_name(), Some([b'.', ..] | [b'#', ..]))
    }

    /// Byte offset of the extension inside the file name: just after the last
    /// `'.'`, if that dot is not the first character.  Returns the name length
    /// when there is no extension.
    pub fn ext_off(&self) -> usize {
        name_ext_off(self.file_name().unwrap_or_default())
    }
}

/// Extension offset rule used by the wire entry record and by sorting.
pub fn name_ext_off(name: &[u8]) -> usize {
    match name.iter().rposition(|b| *b == b'.') {
        Some(i) if i > 0 => i + 1,
        _ => name.len(),
    }
}

/// The extension bytes (after the last dot), or empty.
pub fn name_extension(name: &[u8]) -> &[u8] {
    &name[name_ext_off(name)..]
}

fn validate_segment(seg: &[u8]) -> Result<(), FsError> {
    if seg.is_empty() {
        return Err(FsError::invalid_name("empty path segment"));
    }
    if seg == b"." || seg == b".." {
        return Err(FsError::invalid_name("dot segment"));
    }
    if seg.contains(&b'/') || seg.contains(&0) {
        return Err(FsError::invalid_name("separator or NUL in segment"));
    }
    Ok(())
}

/// Bytes of a name are valid UTF-8.  Used for the `NAME_NOT_UTF8` flag.
pub fn is_valid_utf8(name: &[u8]) -> bool {
    std::str::from_utf8(name).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn root_and_parents() {
        let r = BPath::root();
        assert!(r.is_root());
        assert_eq!(r.to_bytes(), b"/");
        assert!(r.parent().is_none());
        assert!(r.file_name().is_none());

        let p = BPath::parse(b"/a/b/c").unwrap();
        assert_eq!(p.file_name().unwrap(), b"c");
        assert_eq!(p.parent().unwrap().to_bytes(), b"/a/b");
        assert_eq!(
            p.ancestors().map(|p| p.display_lossy()).collect::<Vec<_>>(),
            vec!["/a/b", "/a", "/"]
        );
    }

    #[test]
    fn normalises_dots_and_slashes() {
        assert_eq!(BPath::parse(b"//a/./b//c/").unwrap().to_bytes(), b"/a/b/c");
        assert_eq!(
            BPath::parse_normalizing(b"/a/b/../../c").unwrap().to_bytes(),
            b"/c"
        );
        assert_eq!(
            BPath::parse_normalizing(b"/../../x").unwrap().to_bytes(),
            b"/x"
        );
        assert_eq!(BPath::parse_normalizing(b"/..").unwrap().to_bytes(), b"/");
        // `..` is rejected at the strict boundary.
        assert!(BPath::parse(b"/a/../b").is_err());
        assert!(BPath::parse(b"/..").is_err());
    }

    #[test]
    fn rejects_relative_and_nul() {
        assert!(BPath::parse(b"a/b").is_err());
        assert!(BPath::parse(b"").is_err());
        assert!(BPath::parse(b"/a\0b").is_err());
    }

    #[test]
    fn join_and_prefix() {
        let a = BPath::parse(b"/a").unwrap();
        assert_eq!(a.join(b"b").unwrap().to_bytes(), b"/a/b");
        assert!(a.join(b"..").is_err());
        assert!(a.join(b"x/y").is_err());
        let ab = BPath::parse(b"/ab").unwrap();
        assert!(!ab.starts_with(&a));
        assert!(BPath::parse(b"/a/b/c").unwrap().starts_with(&a));
        assert!(a.starts_with(&BPath::root()));
    }

    #[test]
    fn invalid_utf8_name_survives() {
        let name = b"\xff\xfe.txt";
        let p = BPath::root().join(name).unwrap();
        assert_eq!(p.file_name().unwrap(), name);
        assert!(!is_valid_utf8(name));
        assert_eq!(p.to_bytes(), b"/\xff\xfe.txt");
        assert!(p.display_lossy().contains(".txt"));
    }

    #[test]
    fn extension_offset() {
        assert_eq!(name_ext_off(b"a.tar.gz"), 6);
        assert_eq!(name_extension(b"a.tar.gz"), b"gz");
        assert_eq!(name_ext_off(b"README"), 6);
        assert_eq!(name_ext_off(b".bashrc"), 7);
        assert_eq!(name_ext_off(b"dir.d"), 4);
        assert_eq!(name_ext_off(b"."), 1);
    }

    #[test]
    fn unimportant_prefix() {
        assert!(BPath::parse(b"/a/.x").unwrap().has_unimportant_prefix());
        assert!(BPath::parse(b"/a/#x").unwrap().has_unimportant_prefix());
        assert!(!BPath::parse(b"/a/x").unwrap().has_unimportant_prefix());
    }
}
