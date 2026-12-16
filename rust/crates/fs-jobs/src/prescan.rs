//! Planned size of a copy/move (round 4): how many files and folders the
//! sources hold and how many bytes, counted before the user confirms.
//!
//! Bounded: the walk stops after `max_entries` nodes or `max_time`, and then
//! says so (`complete == false`: "more than N").  Cancellable between nodes.
//! Nothing is followed: a symlink counts as one entry of size 0 (a copy copies
//! the link, not its target).  Entries that cannot be read are counted in
//! `unreadable` and skipped; they never end the count.

use std::time::{Duration, Instant};

use fs_backend::{CancelToken, OpCtx, Registry};
use fs_types::{BPath, FileKind, FsError, Location};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrescanLimits {
    pub max_entries: u64,
    pub max_time: Duration,
}

impl Default for PrescanLimits {
    fn default() -> Self {
        PrescanLimits { max_entries: 50_000, max_time: Duration::from_secs(2) }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PrescanResult {
    /// Non-folder entries (files, links, special files).
    pub files: u64,
    /// Folders, the sources themselves included.
    pub dirs: u64,
    /// Bytes of regular files.
    pub bytes: u64,
    /// Entries that could not be read (stat or listing failed).
    pub unreadable: u64,
    /// Every entry was counted: neither limit was hit.
    pub complete: bool,
}

impl PrescanResult {
    pub fn entries(&self) -> u64 {
        self.files + self.dirs
    }
}

/// Counts `sources`.  `progress` sees the running totals now and then (at
/// most every 1,024 entries).  Errors only for a cancel (`Interrupted`).
pub fn prescan(
    registry: &Registry,
    sources: &[Location],
    limits: PrescanLimits,
    cancel: &CancelToken,
    progress: &mut dyn FnMut(&PrescanResult),
) -> Result<PrescanResult, FsError> {
    let start = Instant::now();
    let cx = OpCtx::new(cancel);
    let mut r = PrescanResult::default();
    let mut since = 0u32;
    for loc in sources {
        let (backend, root) = match registry.resolve(loc) {
            Ok(x) => x,
            Err(_) => {
                cx.check()?;
                r.unreadable += 1;
                continue;
            }
        };
        let mut stack: Vec<BPath> = vec![root.clone()];
        while let Some(path) = stack.pop() {
            cx.check()?;
            if r.entries() >= limits.max_entries || start.elapsed() >= limits.max_time {
                progress(&r);
                return Ok(r);
            }
            let st = match backend.stat(&path, false, &cx) {
                Ok(st) => st,
                Err(e) => {
                    if e.is_interrupted() {
                        return Err(e);
                    }
                    r.unreadable += 1;
                    continue;
                }
            };
            if st.kind.is_dir() {
                r.dirs += 1;
                let mut names: Vec<Vec<u8>> = Vec::new();
                let listed = backend.list(&path, &cx, &mut |e| {
                    names.push(e.name);
                    std::ops::ControlFlow::Continue(())
                });
                match listed {
                    Ok(()) => {
                        for n in names {
                            if let Ok(child) = path.join(&n) {
                                stack.push(child);
                            }
                        }
                    }
                    Err(e) if e.is_interrupted() => return Err(e),
                    Err(_) => r.unreadable += 1,
                }
            } else {
                r.files += 1;
                if st.kind == FileKind::File {
                    r.bytes = r.bytes.saturating_add(st.size);
                }
            }
            since += 1;
            if since >= 1024 {
                since = 0;
                progress(&r);
            }
        }
    }
    r.complete = true;
    progress(&r);
    Ok(r)
}
