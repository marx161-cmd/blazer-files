//! Sorting rules from study section 5.
//!
//! Chain: directories first (by effective kind, unaffected by reverse), then
//! the selected primary key, then the "unimportant prefix" rule (`.`/`#` after
//! normal names), then the natural collation key.  `reverse` reverses the
//! primary/prefix/collation chain; directories stay first.

use fs_types::FileKind;

use crate::collate::Collator;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortKey {
    #[default]
    Name,
    /// Extension, case-insensitive; directories have no extension.
    Type,
    Size,
    MTime,
    /// The order the backend listed the entries in (an Immich search's
    /// relevance, a timeline's newest-first); directories still first.
    Listed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SortSpec {
    pub key: SortKey,
    pub reverse: bool,
    pub dirs_first: bool,
}

impl Default for SortSpec {
    fn default() -> Self {
        SortSpec { key: SortKey::Name, reverse: false, dirs_first: true }
    }
}

impl SortSpec {
    pub fn new(key: SortKey, reverse: bool) -> Self {
        SortSpec { key, reverse, dirs_first: true }
    }
}

/// The fields sorting needs from one entry.  Built from a `DirEntry` or from
/// the listing representation.
#[derive(Debug, Clone, Copy)]
pub struct Sortable<'a> {
    pub name: &'a [u8],
    /// Effective kind: the target's for a healthy symlink.
    pub kind: FileKind,
    /// Effective size.
    pub size: u64,
    pub mtime_ns: Option<i64>,
    /// Offset of the extension inside `name` (or `name.len()`).
    pub ext_off: usize,
}

impl<'a> Sortable<'a> {
    fn is_dir(&self) -> bool {
        self.kind.is_dir()
    }

    fn unimportant_prefix(&self) -> u8 {
        match self.name.first() {
            Some(b'.' | b'#') => 1,
            _ => 0,
        }
    }

    fn extension_lower(&self) -> Vec<u8> {
        let ext = &self.name[self.ext_off.min(self.name.len())..];
        ext.iter().map(|b| b.to_ascii_lowercase()).collect()
    }
}

struct Decorated {
    idx: u32,
    dir_rank: u8,
    prefix_rank: u8,
    primary_num: u64,
    primary_i64: i64,
    primary_bytes: Vec<u8>,
    coll: Vec<u8>,
    raw: Vec<u8>,
}

/// Sort indices of `items`; the result is the order array.
pub fn sort_indices(
    items: &[Sortable<'_>],
    spec: &SortSpec,
    collator: &dyn Collator,
) -> Vec<u32> {
    let mut decorated: Vec<Decorated> = items
        .iter()
        .enumerate()
        .map(|(i, s)| {
            let (primary_num, primary_i64, primary_bytes) = match spec.key {
                SortKey::Name => (0, 0, Vec::new()),
                SortKey::Type => (0, 0, s.extension_lower()),
                SortKey::Size => (s.size, 0, Vec::new()),
                SortKey::MTime => (0, s.mtime_ns.unwrap_or(i64::MIN), Vec::new()),
                SortKey::Listed => (0, 0, Vec::new()),
            };
            Decorated {
                idx: i as u32,
                dir_rank: if s.is_dir() { 0 } else { 1 },
                prefix_rank: s.unimportant_prefix(),
                primary_num,
                primary_i64,
                primary_bytes,
                coll: collator.key(s.name),
                raw: s.name.to_vec(),
            }
        })
        .collect();

    decorated.sort_by(|a, b| {
        // Directories first is never reversed.
        let mut ord = a.dir_rank.cmp(&b.dir_rank);
        if ord != std::cmp::Ordering::Equal && spec.dirs_first {
            return ord;
        }
        if spec.key == SortKey::Listed {
            ord = a.idx.cmp(&b.idx);
            return if spec.reverse { ord.reverse() } else { ord };
        }
        ord = match spec.key {
            SortKey::Name | SortKey::Listed => std::cmp::Ordering::Equal,
            SortKey::Type => a.primary_bytes.cmp(&b.primary_bytes),
            SortKey::Size => a.primary_num.cmp(&b.primary_num),
            SortKey::MTime => a.primary_i64.cmp(&b.primary_i64),
        };
        if ord == std::cmp::Ordering::Equal {
            ord = a.prefix_rank.cmp(&b.prefix_rank);
        }
        if ord == std::cmp::Ordering::Equal {
            ord = a.coll.cmp(&b.coll);
        }
        if spec.reverse {
            ord = ord.reverse();
        }
        if ord == std::cmp::Ordering::Equal {
            // Stable, deterministic tie-break: the raw name ascending.
            ord = a.raw.cmp(&b.raw);
        }
        ord
    });

    decorated.into_iter().map(|d| d.idx).collect()
}

#[cfg(test)]
#[allow(clippy::type_complexity)]
mod tests {
    use super::*;
    use crate::collate::SimpleCollator;

    fn names(order: &[u32], items: &[Sortable<'_>]) -> Vec<String> {
        order
            .iter()
            .map(|i| String::from_utf8_lossy(items[*i as usize].name).into_owned())
            .collect()
    }

    fn items<'a>(v: &'a [(Vec<u8>, FileKind, u64, Option<i64>, usize)]) -> Vec<Sortable<'a>> {
        v.iter()
            .map(|(n, k, s, m, e)| Sortable {
                name: n,
                kind: *k,
                size: *s,
                mtime_ns: *m,
                ext_off: *e,
            })
            .collect()
    }

    #[test]
    fn name_sort_is_natural_and_dirs_first() {
        let data = [
            (b"file10".to_vec(), FileKind::File, 0, None, 4),
            (b"file2".to_vec(), FileKind::File, 0, None, 4),
            (b"zzz".to_vec(), FileKind::Dir, 0, None, 3),
            (b"#tmp".to_vec(), FileKind::File, 0, None, 4),
            (b".hidden".to_vec(), FileKind::File, 0, None, 7),
            (b"aaa".to_vec(), FileKind::File, 0, None, 3),
        ];
        let it = items(&data);
        let c = SimpleCollator;
        let order = sort_indices(&it, &SortSpec::default(), &c);
        assert_eq!(
            names(&order, &it),
            vec!["zzz", "aaa", "file2", "file10", "#tmp", ".hidden"]
        );
    }

    #[test]
    fn listed_keeps_the_backend_order_with_directories_first() {
        let data = [
            (b"zeta.jpg".to_vec(), FileKind::File, 0, Some(1), 4),
            (b"dir".to_vec(), FileKind::Dir, 0, None, 3),
            (b"alpha.jpg".to_vec(), FileKind::File, 0, Some(9), 5),
            (b"mid.jpg".to_vec(), FileKind::File, 0, Some(5), 3),
        ];
        let it = items(&data);
        let c = SimpleCollator;
        let order = sort_indices(&it, &SortSpec::new(SortKey::Listed, false), &c);
        assert_eq!(names(&order, &it), vec!["dir", "zeta.jpg", "alpha.jpg", "mid.jpg"]);
        let order = sort_indices(&it, &SortSpec::new(SortKey::Listed, true), &c);
        assert_eq!(names(&order, &it), vec!["dir", "mid.jpg", "alpha.jpg", "zeta.jpg"]);
    }

    #[test]
    fn reverse_keeps_directories_first() {
        let data = [
            (b"a".to_vec(), FileKind::File, 0, None, 1),
            (b"b".to_vec(), FileKind::Dir, 0, None, 1),
            (b"c".to_vec(), FileKind::File, 0, None, 1),
        ];
        let it = items(&data);
        let c = SimpleCollator;
        let spec = SortSpec { reverse: true, ..Default::default() };
        let order = sort_indices(&it, &spec, &c);
        assert_eq!(names(&order, &it), vec!["b", "c", "a"]);
    }

    #[test]
    fn size_and_type_and_mtime() {
        let data = [
            (b"big.txt".to_vec(), FileKind::File, 100, Some(5), 4),
            (b"small.rs".to_vec(), FileKind::File, 1, Some(9), 6),
            (b"mid.rs".to_vec(), FileKind::File, 50, Some(1), 4),
            (b"dir".to_vec(), FileKind::Dir, 4096, Some(0), 3),
        ];
        let it = items(&data);
        let c = SimpleCollator;

        let order = sort_indices(&it, &SortSpec::new(SortKey::Size, false), &c);
        assert_eq!(names(&order, &it), vec!["dir", "small.rs", "mid.rs", "big.txt"]);

        let order = sort_indices(&it, &SortSpec::new(SortKey::Type, false), &c);
        // Dir first, then empty/rs/rs/txt by extension.
        assert_eq!(names(&order, &it), vec!["dir", "mid.rs", "small.rs", "big.txt"]);

        let order = sort_indices(&it, &SortSpec::new(SortKey::MTime, true), &c);
        assert_eq!(names(&order, &it), vec!["dir", "small.rs", "big.txt", "mid.rs"]);
    }

    #[test]
    fn no_dirs_first() {
        let data = [
            (b"a".to_vec(), FileKind::File, 0, None, 1),
            (b"b".to_vec(), FileKind::Dir, 0, None, 1),
        ];
        let it = items(&data);
        let c = SimpleCollator;
        let spec = SortSpec { dirs_first: false, ..Default::default() };
        let order = sort_indices(&it, &spec, &c);
        assert_eq!(names(&order, &it), vec!["a", "b"]);
    }
}
