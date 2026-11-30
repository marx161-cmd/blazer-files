//! Recursive directory size.
//!
//! Reports both the apparent size (sum of `st_size`, directories included, as
//! Material Files does and as `du --apparent-size` does) and the allocated size
//! (sum of `st_blocks * 512`).  Hardlinked files are counted **once** in the
//! allocated figure, detected by file key.

use std::collections::HashSet;
use std::ops::ControlFlow;

use fs_backend::{Backend, DirEntry, OpCtx};
use fs_types::{BPath, FileKey, FsError};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DirSize {
    pub files: u64,
    pub dirs: u64,
    pub apparent: u64,
    pub allocated: u64,
    pub errors: u64,
    /// Entries skipped from `allocated` because their inode was already
    /// counted as a hardlink.
    pub hardlink_deduped: u64,
}

/// Walk `root` without following symlinks and sum sizes.  The root itself is
/// excluded, matching the properties screen.
pub fn dir_size(
    backend: &dyn Backend,
    root: &BPath,
    cx: &OpCtx<'_>,
    dedupe_hardlinks: bool,
    progress: &mut dyn FnMut(&DirSize),
) -> Result<DirSize, FsError> {
    cx.check()?;
    let st = backend.stat(root, false, cx)?;
    if !st.kind.is_dir() {
        return Err(FsError::at(fs_types::FsErrorKind::NotDir, Some(root.clone())));
    }

    let mut out = DirSize::default();
    let mut seen: HashSet<FileKey> = HashSet::new();
    let mut stack: Vec<BPath> = vec![root.clone()];
    let mut since_progress = 0usize;

    while let Some(dir) = stack.pop() {
        cx.check()?;
        let mut children: Vec<DirEntry> = Vec::new();
        let list = backend.list(&dir, cx, &mut |e| {
            children.push(e);
            ControlFlow::Continue(())
        });
        if list.is_err() {
            out.errors += 1;
            continue;
        }
        for e in children {
            cx.check()?;
            let is_dir = e.stat.kind.is_dir();
            if is_dir {
                out.dirs += 1;
            } else {
                out.files += 1;
            }
            out.apparent = out.apparent.saturating_add(e.stat.size);
            if let Some(blocks) = e.stat.blocks {
                let dedupe = dedupe_hardlinks
                    && e.stat.nlink.unwrap_or(1) > 1
                    && e.stat.key.is_some();
                if dedupe {
                    if seen.insert(e.stat.key.unwrap()) {
                        out.allocated = out.allocated.saturating_add(blocks);
                    } else {
                        out.hardlink_deduped += 1;
                    }
                } else {
                    out.allocated = out.allocated.saturating_add(blocks);
                }
            }
            if is_dir {
                if let Ok(p) = dir.join(&e.name) {
                    stack.push(p);
                }
            }
            since_progress += 1;
            if since_progress >= 256 {
                since_progress = 0;
                progress(&out);
            }
        }
    }

    Ok(out)
}

/// Convenience for a single file: apparent and allocated size.
pub fn file_size(backend: &dyn Backend, p: &BPath, cx: &OpCtx<'_>) -> Result<DirSize, FsError> {
    let st = backend.stat(p, false, cx)?;
    Ok(DirSize {
        files: u64::from(!st.kind.is_dir()),
        dirs: u64::from(st.kind.is_dir()),
        apparent: st.size,
        allocated: st.blocks.unwrap_or(0),
        errors: 0,
        hardlink_deduped: 0,
    })
}

#[cfg(test)]
mod tests {
    use fs_types::FileKind;

    #[test]
    fn classification_of_kinds() {
        // Only pure logic; the real walk is tested against fs-local.
        assert!(FileKind::Dir.is_dir());
        assert!(!FileKind::File.is_dir());
    }
}
