//! Streaming, cancellable name search.
//!
//! Matching is case-insensitive substring, or `*`/`?` wildcard over the whole
//! name when enabled.  Symlinks to directories are followed with loop
//! detection by file key (device + inode).  Per-directory listing errors are
//! counted and skipped; the walk never aborts because of one bad directory.

use std::collections::HashSet;
use std::ops::ControlFlow;

use fs_backend::{Backend, DirEntry, OpCtx};
use fs_types::{BPath, FileKey, FileKind, FsError, Stat};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchOpts {
    pub max_results: usize,
    pub max_depth: usize,
    /// Follow symlinks to directories (with loop detection).
    pub follow_links: bool,
    /// Treat `*` and `?` in the query as wildcards instead of a substring.
    pub wildcard: bool,
}

impl Default for SearchOpts {
    fn default() -> Self {
        SearchOpts { max_results: 5_000, max_depth: 64, follow_links: true, wildcard: false }
    }
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub path: BPath,
    pub name: Vec<u8>,
    pub stat: Stat,
    pub target_stat: Option<Stat>,
}

impl SearchHit {
    pub fn effective_kind(&self) -> FileKind {
        self.stat.effective_kind(self.target_stat.as_ref())
    }

    pub fn is_dir(&self) -> bool {
        self.effective_kind().is_dir()
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SearchStats {
    pub files_matched: u64,
    pub dirs_matched: u64,
    pub dirs_scanned: u64,
    pub errors: u64,
    pub truncated: bool,
}

/// Walk `root` depth-first and stream hits to `sink` (`Break` stops).
pub fn search(
    backend: &dyn Backend,
    root: &BPath,
    query: &[u8],
    opts: &SearchOpts,
    cx: &OpCtx<'_>,
    sink: &mut dyn FnMut(SearchHit) -> ControlFlow<()>,
) -> Result<SearchStats, FsError> {
    cx.check()?;
    let mut stats = SearchStats::default();
    if query.is_empty() {
        return Ok(stats);
    }
    let root_stat = backend.stat(root, true, cx)?;
    if !root_stat.kind.is_dir() {
        return Err(FsError::at(fs_types::FsErrorKind::NotDir, Some(root.clone())));
    }

    let mut visited: HashSet<FileKey> = HashSet::new();
    if let Some(k) = root_stat.key {
        visited.insert(k);
    }

    let mut stack: Vec<(BPath, usize)> = vec![(root.clone(), 0)];
    let mut matches = 0usize;

    while let Some((dir, depth)) = stack.pop() {
        cx.check()?;
        stats.dirs_scanned += 1;
        let mut children = Vec::new();
        let list_result = backend.list(&dir, cx, &mut |e| {
            children.push(e);
            ControlFlow::Continue(())
        });
        if list_result.is_err() {
            stats.errors += 1;
            continue;
        }

        for e in children {
            cx.check()?;
            if name_matches(&e.name, query, opts.wildcard) {
                let hit = SearchHit {
                    path: dir.join(&e.name).unwrap_or_else(|_| dir.clone()),
                    name: e.name.clone(),
                    stat: e.stat.clone(),
                    target_stat: e.target_stat.clone(),
                };
                if hit.is_dir() {
                    stats.dirs_matched += 1;
                } else {
                    stats.files_matched += 1;
                }
                matches += 1;
                if sink(hit).is_break() {
                    return Ok(stats);
                }
                if matches >= opts.max_results {
                    stats.truncated = true;
                    return Ok(stats);
                }
            }

            if depth >= opts.max_depth {
                continue;
            }
            if !descend(&e, opts.follow_links) {
                continue;
            }
            let child = match dir.join(&e.name) {
                Ok(p) => p,
                Err(_) => continue,
            };
            // Loop detection by the *target's* key for a symlink, the node's
            // own key otherwise.
            let key = if e.stat.kind == FileKind::Symlink {
                e.target_stat.as_ref().and_then(|t| t.key)
            } else {
                e.stat.key
            };
            if let Some(k) = key {
                if !visited.insert(k) {
                    continue; // loop or already visited
                }
            }
            stack.push((child, depth + 1));
        }
    }

    Ok(stats)
}

fn descend(e: &DirEntry, follow_links: bool) -> bool {
    match e.stat.kind {
        FileKind::Dir => true,
        FileKind::Symlink => {
            follow_links && e.target_stat.as_ref().map(|t| t.kind.is_dir()).unwrap_or(false)
        }
        _ => false,
    }
}

/// Case-insensitive name match: substring, or `*`/`?` glob over the whole name.
pub fn name_matches(name: &[u8], query: &[u8], wildcard: bool) -> bool {
    if query.is_empty() {
        return false;
    }
    match (std::str::from_utf8(name), std::str::from_utf8(query)) {
        (Ok(n), Ok(q)) => {
            let n: Vec<char> = n.chars().flat_map(|c| c.to_lowercase()).collect();
            let q: Vec<char> = q.chars().flat_map(|c| c.to_lowercase()).collect();
            if wildcard {
                glob_match(&n, &q)
            } else {
                contains(&n, &q)
            }
        }
        _ => {
            let n: Vec<u8> = name.iter().map(|b| b.to_ascii_lowercase()).collect();
            let q: Vec<u8> = query.iter().map(|b| b.to_ascii_lowercase()).collect();
            if wildcard {
                glob_match(&n, &q)
            } else {
                contains(&n, &q)
            }
        }
    }
}

fn contains<T: PartialEq>(hay: &[T], needle: &[T]) -> bool {
    if needle.len() > hay.len() {
        return false;
    }
    hay.windows(needle.len()).any(|w| w == needle)
}

fn glob_match<T: PartialEq + Copy + From<u8>>(hay: &[T], pat: &[T]) -> bool {
    let star = T::from(b'*');
    let qmark = T::from(b'?');
    let (mut h, mut p) = (0usize, 0usize);
    let mut backtrack: Option<(usize, usize)> = None;
    while h < hay.len() {
        if p < pat.len() && (pat[p] == qmark || pat[p] == hay[h]) {
            h += 1;
            p += 1;
        } else if p < pat.len() && pat[p] == star {
            backtrack = Some((p, h));
            p += 1;
        } else if let Some((sp, sh)) = backtrack {
            p = sp + 1;
            h = sh + 1;
            backtrack = Some((sp, sh + 1));
        } else {
            return false;
        }
    }
    while p < pat.len() && pat[p] == star {
        p += 1;
    }
    p == pat.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn substring_matching_is_case_insensitive() {
        assert!(name_matches(b"Hello.TXT", b"hello", false));
        assert!(name_matches(b"hello.txt", b"LLO", false));
        assert!(!name_matches(b"hello.txt", b"world", false));
        assert!(!name_matches(b"x", b"", false));
        // Non-ASCII case folding.
        assert!(name_matches("Ärger".as_bytes(), "ärg".as_bytes(), false));
        assert!(name_matches("ärger".as_bytes(), "ÄRG".as_bytes(), false));
    }

    #[test]
    fn wildcard_matching() {
        assert!(name_matches(b"photo-2024.jpg", b"*.jpg", true));
        assert!(name_matches(b"photo-2024.jpg", b"photo-????.jpg", true));
        assert!(!name_matches(b"photo-24.jpg", b"photo-????.jpg", true));
        assert!(name_matches(b"abc", b"*", true));
        assert!(name_matches(b"abc", b"a*c", true));
        assert!(name_matches(b"abc", b"a**c", true));
        assert!(!name_matches(b"abc", b"a?c?d", true));
        // Wildcard on invalid UTF-8 bytes.
        assert!(name_matches(b"\xff\xfe.txt", b"*.txt", true));
    }

    #[test]
    fn glob_edge_cases() {
        assert!(name_matches(b"", b"*", true));
        assert!(!name_matches(b"", b"?", true));
        assert!(name_matches(b"aXbXc", b"a*b*c", true));
        assert!(!name_matches(b"aXbXc", b"a*b*d", true));
    }
}
