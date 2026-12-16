//! Planned size of a copy/move (round 4): how many files and folders the
//! sources hold and how many bytes, counted before the user confirms.
//!
//! Bounded: the walk stops after `max_entries` nodes or `max_time`, and then
//! says so (`complete == false`: "more than N").  Limits and cancel are
//! checked between nodes AND inside every listing callback, so one huge or
//! endless folder cannot hold the count.  A backend call that hangs without
//! looking at the token cannot be interrupted from here: the caller caps how
//! many counts may be alive at once (`rust-jni` `prescan_start`).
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
    // A listing was cut at a limit: the count is not whole.
    let mut cut = false;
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
                // Why the listing was stopped from inside: cancel / a limit.
                let mut stopped: Option<bool> = None;
                let counted = r.entries();
                let listed = backend.list(&path, &cx, &mut |e| {
                    if cancel.is_cancelled() {
                        stopped = Some(true);
                        return std::ops::ControlFlow::Break(());
                    }
                    if counted + names.len() as u64 >= limits.max_entries
                        || start.elapsed() >= limits.max_time
                    {
                        stopped = Some(false);
                        return std::ops::ControlFlow::Break(());
                    }
                    names.push(e.name);
                    std::ops::ControlFlow::Continue(())
                });
                if stopped == Some(true) {
                    return Err(FsError::interrupted());
                }
                // Stopped at a limit: what was listed is queued like a whole
                // listing, and the check at the top of the walk ends it.
                if stopped == Some(false) {
                    cut = true;
                }
                let listed = if cut { Ok(()) } else { listed };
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
    r.complete = !cut;
    progress(&r);
    Ok(r)
}
