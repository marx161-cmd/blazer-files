//! Generic single-node copy and move: the Rust counterpart of Material Files'
//! `PathExtensions` / `ForeignCopyMove`.
//!
//! The job engine owns the recursion.  This layer handles one node:
//!
//! - regular files: fast path through the destination backend when both paths
//!   live on the same backend instance, else an 1 MiB buffered stream;
//! - directories: `mkdir` only (merge when `replace` is set); created with the
//!   owner-write bit so read-only sources still get their children copied;
//! - symlinks: recreated verbatim, never followed unless asked;
//! - special files: refused with a clear error (never opened: a FIFO read
//!   blocks forever).
//!
//! Every file and symlink is written to a hidden temp name in the target
//! directory and published with a rename (`NOREPLACE` unless replacing), so a
//! failed or racing copy never touches a target it did not create.  Metadata
//! is applied to the temp node before publishing.  Metadata failures (times,
//! mode, owner, xattrs) are counted in [`CopyStats`] and never fail the
//! operation.

use std::io::{Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;

use fs_types::{BPath, ErrorDetail, FileKind, FsError, FsErrorKind, Stat, TimeSpec};

use crate::cancel::OpCtx;
use crate::traits::{
    Backend, CopyOpts, CopyStats, Create, NativeCopy, Preserve, RenameFlags, SetAttrs, WriteOpts,
};

const STREAM_BUF: usize = 1024 * 1024;
const MAX_SYMLINK_HOPS: usize = 40;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Hidden temp name in `parent`, short enough for any `NAME_MAX`.
pub fn temp_name() -> Vec<u8> {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!(".blazer-tmp-{}-{}-{}", std::process::id(), seq, now).into_bytes()
}

/// A hidden temp path next to `target`.
pub fn temp_path_for(target: &BPath) -> Result<BPath, FsError> {
    let parent = target
        .parent()
        .ok_or_else(|| FsError::invalid_name("cannot replace the root"))?;
    parent.join(&temp_name())
}

/// Remove a partial temp/target after a failure or cancel.  Cleanup must not be
/// aborted by the cancel token that caused it, and a network backend may need a
/// moment before the server lets go of a closed handle.
pub fn remove_partial(dst: &dyn Backend, path: &BPath) {
    let token = crate::CancelToken::new();
    let cx = OpCtx::new(&token);
    // Two immediate attempts: when the failure was a transport error the
    // backend has already dropped its cached session, so the second call is a
    // retry on a fresh connection (H1).
    let _ = dst.remove(path, false, &cx);
    let _ = dst.remove(path, false, &cx);
    for _ in 0..100 {
        if dst.stat(path, false, &cx).is_err() {
            return;
        }
        let _ = dst.remove(path, false, &cx);
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Whether two trait objects are the same backend instance.
pub fn same_backend(a: &dyn Backend, b: &dyn Backend) -> bool {
    let a = a as *const dyn Backend as *const ();
    let b = b as *const dyn Backend as *const ();
    std::ptr::eq(a, b)
}

/// Effective uid, used to decide whether an ownership copy can succeed.
fn effective_uid() -> u32 {
    static UID: OnceLock<u32> = OnceLock::new();
    *UID.get_or_init(|| {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("Uid:") {
                return rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            }
        }
        0
    })
}

fn effective_gid() -> u32 {
    static GID: OnceLock<u32> = OnceLock::new();
    *GID.get_or_init(|| {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        for line in s.lines() {
            if let Some(rest) = line.strip_prefix("Gid:") {
                return rest
                    .split_whitespace()
                    .next()
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
            }
        }
        0
    })
}

/// An xattr error that just means "this storage does not do xattrs".
fn xattr_unsupported(e: &FsError) -> bool {
    matches!(e.kind, FsErrorKind::NotSupported)
        || matches!(
            e.kind,
            FsErrorKind::Io { errno: 95 | 38 | 61 | 25 | 1 }
        )
}

fn is_security_xattr(name: &[u8]) -> bool {
    name.starts_with(b"security.")
}

// ---------------------------------------------------------------------------
// Real-path resolution (symbolic links), used for "into itself"

/// Resolve every symlink component of `p` with backend calls.  Missing tail
/// components are kept as they are (the target may not exist yet).
pub fn resolve_path(
    backend: &dyn Backend,
    p: &BPath,
    cx: &OpCtx<'_>,
) -> Result<BPath, FsError> {
    let mut resolved = BPath::root();
    let mut pending: Vec<Vec<u8>> = p.segments().to_vec();
    let mut hops = 0usize;
    while let Some(seg) = pending.first().cloned() {
        pending.remove(0);
        if seg == b"." {
            continue;
        }
        if seg == b".." {
            resolved = resolved.parent().unwrap_or_else(BPath::root);
            continue;
        }
        let candidate = resolved.join(&seg)?;
        match backend.stat(&candidate, false, cx) {
            Ok(st) if st.kind == FileKind::Symlink => {
                hops += 1;
                if hops > MAX_SYMLINK_HOPS {
                    return Err(FsError::at(FsErrorKind::Loop, Some(p.clone())));
                }
                let target = backend.read_link(&candidate, cx)?;
                let mut expanded: Vec<Vec<u8>> = if target.first() == Some(&b'/') {
                    resolved = BPath::root();
                    target.split(|b| *b == b'/').map(|s| s.to_vec()).collect()
                } else {
                    target.split(|b| *b == b'/').map(|s| s.to_vec()).collect()
                };
                expanded.retain(|s| !s.is_empty());
                expanded.extend(pending);
                pending = expanded;
            }
            _ => resolved = candidate,
        }
    }
    Ok(resolved)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelfTarget {
    /// The destination directory is inside the source tree.
    IntoItself,
    /// The destination is the source file itself (same device + inode).
    OverItself,
}

/// Decide whether a copy is "into itself" or "over itself".
///
/// Symlinks in the destination's path are resolved first, so a target reached
/// through an alias that points into the source is still caught.  Comparison is
/// by file key (device + inode), never by path prefix; the prefix check is only
/// a fallback for backends without keys.
pub fn self_target(
    src: &dyn Backend,
    sp: &BPath,
    dst: &dyn Backend,
    dp: &BPath,
    cx: &OpCtx<'_>,
) -> Result<Option<SelfTarget>, FsError> {
    let s = match src.stat(sp, false, cx) {
        Ok(s) => s,
        Err(e) if e.is_not_found() => return Ok(None),
        Err(e) => return Err(e),
    };
    let same = same_backend(src, dst);

    if same && sp == dp {
        return Ok(Some(SelfTarget::OverItself));
    }
    if let Ok(d) = dst.stat(dp, false, cx) {
        if let (Some(a), Some(b)) = (s.key, d.key) {
            if a == b {
                return Ok(Some(SelfTarget::OverItself));
            }
        }
    }

    if s.kind != FileKind::Dir {
        return Ok(None);
    }

    // Resolve the destination's symlinks before walking its ancestors.  If the
    // resolution fails (for example a missing tail), fall back to the lexical
    // path; the key comparisons below still protect us when keys are present.
    let real = resolve_path(dst, dp, cx).unwrap_or_else(|_| dp.clone());
    let src_key = s.key;
    let mut cur = real;
    loop {
        if same && cur == *sp {
            return Ok(Some(SelfTarget::IntoItself));
        }
        if let Ok(st) = dst.stat(&cur, true, cx) {
            if let (Some(a), Some(b)) = (src_key, st.key) {
                if a == b {
                    return Ok(Some(SelfTarget::IntoItself));
                }
            }
        }
        match cur.parent() {
            Some(p) => cur = p,
            None => break,
        }
    }
    if same && src_key.is_none() && dp.starts_with(sp) {
        return Ok(Some(SelfTarget::IntoItself));
    }
    Ok(None)
}

/// Whether two paths name the same directory (by file key).
pub fn same_dir(
    backend_a: &dyn Backend,
    a: &BPath,
    backend_b: &dyn Backend,
    b: &BPath,
    cx: &OpCtx<'_>,
) -> Option<bool> {
    if !same_backend(backend_a, backend_b) {
        return Some(false);
    }
    let ka = backend_a.stat(a, true, cx).ok()?.key?;
    let kb = backend_b.stat(b, true, cx).ok()?.key?;
    Some(ka == kb)
}

// ---------------------------------------------------------------------------
// Copy

/// Copy one node.  The destination must not be a directory that exists unless
/// `o.replace` is set (merge).
pub fn copy_node(
    src: &dyn Backend,
    sp: &BPath,
    dst: &dyn Backend,
    dp: &BPath,
    o: &CopyOpts,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
) -> Result<CopyStats, FsError> {
    cx.check()?;
    let s = src.stat(sp, o.follow_links, cx)?;
    let mut stats = CopyStats::default();

    match s.kind {
        FileKind::Symlink if !o.follow_links => {
            copy_symlink(src, sp, dst, dp, o, cx, &mut stats)?;
            copy_metadata(src, sp, dst, dp, &s, o, cx, &mut stats);
        }
        FileKind::Dir => {
            let existing = dst.stat(dp, false, cx).ok();
            match existing {
                Some(st) if !st.kind.is_dir() => {
                    return Err(FsError::at(FsErrorKind::IsDir, Some(sp.clone()))
                        .other(dp.clone())
                        .message("cannot merge a directory onto a non-directory"));
                }
                Some(_) => {
                    if !o.replace {
                        return Err(FsError::at(FsErrorKind::Exists, Some(dp.clone())));
                    }
                }
                None => {
                    // W1: keep the owner-write bit while the children are
                    // copied; the exact mode is applied post-order by
                    // `refresh_dir_metadata` (and by copy_metadata below for
                    // times/owner/user xattrs).
                    let mode = s.mode.map(|m| (m & 0o7777) | 0o700);
                    dst.mkdir(dp, mode, cx)?;
                    if o.fsync {
                        if let Some(parent) = dp.parent() {
                            let _ = dst.sync_dir(&parent, cx);
                        }
                    }
                    copy_metadata_impl(src, sp, dst, dp, &s, o, cx, &mut stats, false);
                }
            }
        }
        FileKind::File => {
            stats = copy_file(src, sp, dst, dp, &s, o, cx, prog, None)?;
        }
        FileKind::Fifo | FileKind::Socket | FileKind::Chr | FileKind::Blk => {
            return Err(FsError::at(FsErrorKind::NotSupported, Some(sp.clone()))
                .message("special files are not copied"));
        }
        FileKind::Unknown | FileKind::Symlink => {
            return Err(FsError::at(FsErrorKind::NotSupported, Some(sp.clone()))
                .message("cannot copy an unknown file type"));
        }
    }
    cx.check()?;
    Ok(stats)
}

fn copy_symlink(
    src: &dyn Backend,
    sp: &BPath,
    dst: &dyn Backend,
    dp: &BPath,
    o: &CopyOpts,
    cx: &OpCtx<'_>,
    _stats: &mut CopyStats,
) -> Result<(), FsError> {
    let target = src.read_link(sp, cx)?;
    let exists = dst.stat(dp, false, cx).is_ok();
    if exists && !o.replace {
        return Err(FsError::at(FsErrorKind::Exists, Some(dp.clone())));
    }

    if o.atomic_replace {
        let tmp = temp_path_for(dp)?;
        let _ = dst.remove(&tmp, false, cx);
        if let Err(e) = dst.symlink(&target, &tmp, cx) {
            // A cancel would abort a `remove` that used the same token.
            remove_partial(dst, &tmp);
            return Err(e);
        }
        if let Err(e) = dst.rename(&tmp, dp, RenameFlags { no_replace: !o.replace }, cx) {
            remove_partial(dst, &tmp);
            return Err(e);
        }
    } else {
        if exists {
            dst.remove(dp, false, cx)?;
        }
        dst.symlink(&target, dp, cx)?;
    }
    if o.fsync {
        if let Some(parent) = dp.parent() {
            let _ = dst.sync_dir(&parent, cx);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn copy_file(
    src: &dyn Backend,
    sp: &BPath,
    dst: &dyn Backend,
    dp: &BPath,
    s: &Stat,
    o: &CopyOpts,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
    guard: Option<&Stat>,
) -> Result<CopyStats, FsError> {
    let mut stats = CopyStats::default();

    let existing = dst.stat(dp, false, cx).ok();
    if existing.is_some() && !o.replace {
        return Err(FsError::at(FsErrorKind::Exists, Some(dp.clone())));
    }

    // Every file is written under a temp name and published with a rename, so
    // cleanup can only ever remove our own node (D1) and a race becomes a
    // clean Exists instead of a half-visible file.
    let atomic = o.atomic_replace;
    let write_to = if atomic { temp_path_for(dp)? } else { dp.clone() };
    if atomic || existing.is_some() {
        let _ = dst.remove(&write_to, false, cx);
    }

    let mut counted = 0u64;
    let mut count_prog = |delta: u64| {
        counted = counted.saturating_add(delta);
        prog(delta);
    };

    let result = (|| -> Result<(), FsError> {
        let native = if same_backend(src, dst) {
            let opts = CopyOpts {
                replace: false,
                atomic_replace: false,
                fsync: o.fsync,
                ..o.clone()
            };
            dst.copy_native(sp, &write_to, &opts, cx, &mut count_prog)?
        } else {
            NativeCopy::Unsupported
        };
        match native {
            NativeCopy::Done => {}
            NativeCopy::Unsupported => {
                if !fast_copy(src, sp, dst, &write_to, s, cx, &mut count_prog)? {
                    let started = std::time::Instant::now();
                    let r = stream_copy(src, sp, dst, &write_to, s, o, cx, &mut count_prog);
                    if s.size >= TRANSFER_LOG_MIN {
                        transfer_log_line("stream", sp, s.size, started, &r.as_ref().map(|_| ()));
                    }
                    r?;
                }
            }
        }
        Ok(())
    })();

    if let Err(e) = result {
        if atomic || !e.is_exists() {
            // Only remove a final-name target when our own exclusive create
            // could have made it.  An EEXIST means somebody else owns it.
            remove_partial(dst, &write_to);
        }
        return Err(e);
    }

    // S1: a move publishes its copy only while the source is still the
    // file that was copied.  A changed source (a writer that paused, then
    // appended) means the copy is short: it is removed unpublished and the
    // source stays.  A source that vanished leaves this copy the only one:
    // it is published.
    //
    // Only a stat that SUCCEEDS and shows a difference counts as a change.
    // A stat error is not a change: a transient one (a network blip) is
    // retried a few times ([`stat_source`]); if it still fails, the temp is
    // removed and that error is returned as it is (nothing was published,
    // the source is untouched).
    if let Some(base) = guard {
        match stat_source(src, sp, cx) {
            Ok(now) if source_changed(base, &now) => {
                remove_partial(dst, &write_to);
                return Err(source_changed_error(sp, dp));
            }
            Ok(_) => {}
            Err(e) if e.is_not_found() => {}
            Err(e) => {
                remove_partial(dst, &write_to);
                return Err(e);
            }
        }
    }

    copy_metadata(src, sp, dst, &write_to, s, o, cx, &mut stats);

    if atomic {
        if let Err(e) = dst.rename(&write_to, dp, RenameFlags { no_replace: !o.replace }, cx) {
            remove_partial(dst, &write_to);
            return Err(e);
        }
    }

    if o.fsync {
        if let Some(parent) = dp.parent() {
            if let Err(e) = dst.sync_dir(&parent, cx) {
                stats.warn(e);
            }
        }
    }

    stats.bytes = counted;
    Ok(stats)
}

/// Files at least this big get one line in the transfer log.
const TRANSFER_LOG_MIN: u64 = 1 << 20;

static TRANSFER_LOG: OnceLock<fn(&str)> = OnceLock::new();

/// Where the one-line-per-transfer log goes (the app: logcat).  Without a
/// sink nothing is logged.  The first call wins.
pub fn set_transfer_log(sink: fn(&str)) {
    let _ = TRANSFER_LOG.set(sink);
}

fn transfer_log_line(route: &str, p: &BPath, bytes: u64, started: std::time::Instant, r: &Result<(), &FsError>) {
    let Some(sink) = TRANSFER_LOG.get() else { return };
    let secs = started.elapsed().as_secs_f64();
    let rate = if secs > 0.0 { bytes as f64 / secs / 1e6 } else { 0.0 };
    let result = match r {
        Ok(()) => "ok".to_string(),
        Err(e) => format!("error: {e}"),
    };
    sink(&format!(
        "copy route={route} path={} bytes={bytes} secs={secs:.2} MB/s={rate:.1} result={result}",
        String::from_utf8_lossy(&p.to_bytes())
    ));
}

/// The fast data path of a network backend (2026-12-25): the destination
/// takes the bytes straight from our reader, or the source pushes them
/// straight into our writer.  `Ok(false)` = neither offers it: stream.
/// Each side logs its own transfer line.
#[allow(clippy::too_many_arguments)]
fn fast_copy(
    src: &dyn Backend,
    sp: &BPath,
    dst: &dyn Backend,
    dp: &BPath,
    s: &Stat,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
) -> Result<bool, FsError> {
    if let Some(out) = dst.fast_store(dp, s.size, cx)? {
        let mut input = src.open_read(sp, cx)?;
        out.send(&mut input, cx, prog)?;
        return Ok(true);
    }
    if let Some(inc) = src.fast_fetch(sp, cx)? {
        let mut output = dst.open_write(
            dp,
            WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None, in_place: false },
            cx,
        )?;
        inc.receive(&mut output, cx, prog)?;
        output.sync()?;
        output.finish()?;
        return Ok(true);
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
fn stream_copy(
    src: &dyn Backend,
    sp: &BPath,
    dst: &dyn Backend,
    dp: &BPath,
    _s: &Stat,
    o: &CopyOpts,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
) -> Result<u64, FsError> {
    let mut input = src.open_read(sp, cx)?;
    let mut output = dst.open_write(
        dp,
        WriteOpts { create: Create::Exclusive, truncate: true, append: false, mode: None, in_place: false },
        cx,
    )?;
    let mut buf = vec![0u8; STREAM_BUF];
    let mut total = 0u64;
    loop {
        cx.check()?;
        let n = match input.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(stream_error(&e, sp.clone(), cx));
            }
        };
        output
            .write_all(&buf[..n])
            .map_err(|e| stream_error(&e, dp.clone(), cx))?;
        total += n as u64;
        prog(n as u64);
    }
    output.sync()?;
    if o.fsync {
        // `finish` also fsyncs in the local backend.
    }
    output.finish()?;
    Ok(total)
}

/// The exact `ErrorKind::Other` text a handle uses for a cancel: a handle must
/// never return `Interrupted`, because `std::io::Write::write_all` retries it
/// without end (H1).
const CANCEL_MARKER: &str = "blazer-cancelled";

/// Map one stream I/O error.  A cancel arrives as the marker (or as any error
/// once the job's token is set) and is reported as `Interrupted`.
fn stream_error(e: &std::io::Error, p: BPath, cx: &OpCtx<'_>) -> FsError {
    if cx.cancel.is_cancelled()
        || (e.kind() == std::io::ErrorKind::Other && e.to_string() == CANCEL_MARKER)
    {
        return FsError::interrupted();
    }
    FsError::from_io(e, Some(p))
}

// ---------------------------------------------------------------------------
// Metadata

/// Apply mode, times, owner and xattrs from `s` to `dp`.  Returns the metadata
/// warnings (also recorded in `stats`).  Never fails the copy.
#[allow(clippy::too_many_arguments)]
pub fn copy_metadata(
    src: &dyn Backend,
    sp: &BPath,
    dst: &dyn Backend,
    dp: &BPath,
    s: &Stat,
    o: &CopyOpts,
    cx: &OpCtx<'_>,
    stats: &mut CopyStats,
) -> Vec<FsError> {
    copy_metadata_impl(src, sp, dst, dp, s, o, cx, stats, true)
}

#[allow(clippy::too_many_arguments)]
fn copy_metadata_impl(
    src: &dyn Backend,
    sp: &BPath,
    dst: &dyn Backend,
    dp: &BPath,
    s: &Stat,
    o: &CopyOpts,
    cx: &OpCtx<'_>,
    stats: &mut CopyStats,
    include_mode: bool,
) -> Vec<FsError> {
    let mut warnings = Vec::new();

    let mut attrs = SetAttrs::default();
    if include_mode {
        if let Some(mode) = s.mode {
            if !s.kind.is_symlink() {
                attrs.mode = Some(mode & 0o7777);
            }
        }
    }
    if let Some(m) = s.mtime_ns {
        attrs.mtime = Some(TimeSpec::from_nanos(m));
    }
    if o.preserve == Preserve::All {
        if let Some(a) = s.atime_ns {
            attrs.atime = Some(TimeSpec::from_nanos(a));
        }
        // chown is only attempted when it can succeed.  As a normal app every
        // attempt would just produce an EPERM warning per file (W5).
        if effective_uid() == 0 {
            attrs.uid = s.uid;
            attrs.gid = s.gid;
        } else if let (Some(uid), Some(gid)) = (s.uid, s.gid) {
            if uid != effective_uid() || gid != effective_gid() {
                // Ownership differs and cannot be changed; not a per-file
                // warning, the caller asked for All but the process cannot.
            }
        }
    }

    // xattrs: user.* always; everything except security.* only with All.
    // Values are read from the SOURCE.  security.* is never copied: the target
    // directory's label must apply (W5).
    match src.list_xattrs(sp, o.follow_links, cx) {
        Ok(names) => {
            for name in names {
                if is_security_xattr(&name) {
                    continue;
                }
                if o.preserve != Preserve::All && !name.starts_with(b"user.") {
                    continue;
                }
                match src.get_xattr(sp, &name, o.follow_links, cx) {
                    Ok(value) => attrs.xattrs.push((name, value)),
                    Err(e) if xattr_unsupported(&e) => {}
                    Err(e) => {
                        stats.warn(e.clone());
                        warnings.push(e);
                    }
                }
            }
        }
        Err(e) if xattr_unsupported(&e) => {}
        Err(e) => {
            stats.warn(e.clone());
            warnings.push(e);
        }
    }

    if attrs.is_empty() {
        return warnings;
    }
    if let Err(e) = dst.set_attrs(dp, &attrs, o.follow_links, cx) {
        // Ownership refusal is expected for a non-root process; only count it
        // when the operation actually asked for an ownership change.
        if !(matches!(e.kind, FsErrorKind::AccessDenied) && effective_uid() != 0) {
            stats.warn(e.clone());
            warnings.push(e);
        }
    }
    warnings
}

/// Re-apply a directory's own metadata after its children were copied (child
/// creation bumps mtime, and the owner-write bit kept it usable).
pub fn refresh_dir_metadata(
    src: &dyn Backend,
    sp: &BPath,
    dst: &dyn Backend,
    dp: &BPath,
    o: &CopyOpts,
    cx: &OpCtx<'_>,
    stats: &mut CopyStats,
) -> Result<(), FsError> {
    let s = src.stat(sp, false, cx)?;
    copy_metadata(src, sp, dst, dp, &s, o, cx, stats);
    Ok(())
}

// ---------------------------------------------------------------------------
// Move

#[derive(Debug, Clone, Default)]
pub struct MoveStats {
    pub copy: CopyStats,
    /// True when the source was renamed in place (same filesystem).
    pub renamed: bool,
}

/// Move one node.
///
/// Renames when possible.  On `CrossDevice` (or across backends) a file is
/// copied, fsynced, and only then is the source removed.  If the source removal
/// fails after an atomic replace, the new target and the source are both left
/// in place (the old target cannot be restored, and deleting the new copy would
/// destroy the only remaining copy); without a replace the copied target is
/// removed again.
///
/// S1: a file's copy is published only if the source still has the size,
/// mtime and key it had when the move began, and the source is checked once
/// more before it is deleted; see [`is_source_changed`] for the error when
/// it changed before the publish and [`is_copied_source_kept`] for one after
/// it (the source is always kept).  Only a successful stat that shows a
/// difference counts as a change; a stat error is retried when transient
/// and otherwise returned as it is (before the publish) or reported as
/// "copied, source not deleted" (after it).
pub fn move_node(
    src: &dyn Backend,
    sp: &BPath,
    dst: &dyn Backend,
    dp: &BPath,
    o: &CopyOpts,
    cx: &OpCtx<'_>,
    prog: &mut dyn FnMut(u64),
) -> Result<MoveStats, FsError> {
    cx.check()?;
    let s = src.stat(sp, false, cx)?;

    if same_backend(src, dst) {
        if sp == dp {
            return Ok(MoveStats { renamed: true, ..Default::default() });
        }
        match src.rename(sp, dp, RenameFlags { no_replace: !o.replace }, cx) {
            Ok(()) => {
                if o.fsync {
                    if let Some(p) = dp.parent() {
                        let _ = dst.sync_dir(&p, cx);
                    }
                }
                return Ok(MoveStats { renamed: true, ..Default::default() });
            }
            Err(e) if e.is_cross_device() => {}
            Err(e) if matches!(e.kind, FsErrorKind::NotSupported) => {}
            Err(e) => return Err(e),
        }
    }

    if s.kind == FileKind::Dir {
        return Err(FsError::at(FsErrorKind::CrossDevice, Some(sp.clone()))
            .other(dp.clone())
            .message("directory requires recursive move"));
    }
    if s.kind.is_special() {
        return Err(FsError::at(FsErrorKind::NotSupported, Some(sp.clone()))
            .message("special files are not moved"));
    }

    let target_existed = dst.stat(dp, false, cx).is_ok();
    let move_opts = CopyOpts { fsync: true, ..o.clone() };
    let copy = if s.kind == FileKind::File {
        // S1: the copy is checked against the source before it is published
        // and the source is checked again before it is deleted.  A source
        // that changed during the first copy is copied once more (its new
        // state is the baseline); if it changes again the move fails, the
        // source stays, and nothing is published.
        let mut base = s.clone();
        let mut attempt = 0;
        // Progress across the one re-copy: only bytes past the most any
        // attempt reached are reported, so the job's total never counts the
        // file twice.
        let mut reported = 0u64;
        let copy = loop {
            let mut this_attempt = 0u64;
            let mut once = |d: u64| {
                this_attempt = this_attempt.saturating_add(d);
                if this_attempt > reported {
                    prog(this_attempt - reported);
                    reported = this_attempt;
                }
            };
            match copy_file(src, sp, dst, dp, &base, &move_opts, cx, &mut once, Some(&base)) {
                Err(e) if is_source_changed(&e) && attempt == 0 => {
                    attempt += 1;
                    base = stat_source(src, sp, cx)?;
                    if base.kind != FileKind::File {
                        return Err(e);
                    }
                }
                r => break r?,
            }
        };
        // The copy is published.  From here on it is complete: whatever
        // happens, it is never removed, and the source is deleted only after
        // a SUCCESSFUL stat shows it unchanged.
        match stat_source(src, sp, cx) {
            Ok(now) if !source_changed(&base, &now) => {}
            Err(e) if e.is_not_found() => return Ok(MoveStats { copy, renamed: false }),
            Err(e) if e.is_interrupted() => return Err(e),
            // Changed between the publish and this check: the published copy
            // is the complete file as it was copied, the source keeps what
            // came after.  Keep both.
            Ok(_) => {
                return Err(source_changed_error(sp, dp)
                    .message(SOURCE_CHANGED_AFTER_PUBLISH)
                    .detail(ErrorDetail::CopiedSourceKept))
            }
            // Cannot be checked: the source is not deleted on a guess.
            Err(e) => return Err(copied_source_kept(sp, dp, &e)),
        }
        copy
    } else {
        copy_node(src, sp, dst, dp, &move_opts, cx, prog)?
    };

    match src.remove(sp, false, cx) {
        Ok(()) => Ok(MoveStats { copy, renamed: false }),
        Err(e) if e.is_not_found() => {
            // The source is already gone: the move is complete.  Never remove
            // the target here.
            Ok(MoveStats { copy, renamed: false })
        }
        Err(e) => {
            // Undo only when the target was new (no replace): then removing it
            // loses nothing.  After a replace the old target is gone and the
            // new copy must stay (D3): it is reported as copied with the
            // source kept, so a retry never copies it again.
            if !target_existed {
                let _ = dst.remove(dp, false, cx);
                return Err(e);
            }
            Err(copied_source_kept(sp, dp, &e))
        }
    }
}

/// The message of the error a move returns when its source changed while
/// it was copied (S1).
pub const SOURCE_CHANGED: &str =
    "the source changed during the move (still being written?); it was kept and nothing was written at the destination";

/// The message when the source changed after the copy was published (S1):
/// both are kept ([`ErrorDetail::CopiedSourceKept`]).
pub const SOURCE_CHANGED_AFTER_PUBLISH: &str =
    "the source changed during the move (still being written?); both the source and the copy were kept";

/// The prefix of the message when a move's copy is complete but its source
/// could not be checked or deleted ([`ErrorDetail::CopiedSourceKept`]).
pub const COPIED_SOURCE_KEPT: &str = "copied, source not deleted";

/// How often, and after which pauses, a stat of a move's source is retried
/// on a transient error (S1).  About one second in all.
const STAT_RETRY_BACKOFF: [std::time::Duration; 3] = [
    std::time::Duration::from_millis(50),
    std::time::Duration::from_millis(200),
    std::time::Duration::from_millis(800),
];

/// Errors a stat of the source is retried on: a timeout, a dropped
/// connection, and the raw errnos of a network blip (EAGAIN, ENETRESET,
/// ECONNABORTED, ECONNRESET, ETIMEDOUT, EHOSTDOWN, EHOSTUNREACH).  Never
/// `Interrupted`: in this engine that is the cancel signal (EINTR maps to it
/// too).
fn is_transient(e: &FsError) -> bool {
    matches!(
        e.kind,
        FsErrorKind::Timeout
            | FsErrorKind::Disconnected
            | FsErrorKind::Io { errno: 11 | 102 | 103 | 104 | 110 | 112 | 113 }
    )
}

/// A no-follow stat of a move's source, retried [`STAT_RETRY_BACKOFF`] on a
/// transient error; a cancel during a pause ends it at once.
fn stat_source(src: &dyn Backend, sp: &BPath, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
    let mut pauses = STAT_RETRY_BACKOFF.iter();
    loop {
        match src.stat(sp, false, cx) {
            Err(e) if is_transient(&e) => {
                let Some(pause) = pauses.next() else { return Err(e) };
                let until = std::time::Instant::now() + *pause;
                while std::time::Instant::now() < until {
                    cx.check()?;
                    std::thread::sleep(std::time::Duration::from_millis(10));
                }
            }
            r => return r,
        }
    }
}

/// True when `now` is not the file `before` described: size, mtime or file
/// key (where both have one) differ, or it is no longer the same kind.
pub fn source_changed(before: &Stat, now: &Stat) -> bool {
    before.kind != now.kind
        || before.size != now.size
        || before.mtime_ns != now.mtime_ns
        || matches!((before.key, now.key), (Some(a), Some(b)) if a != b)
}

fn source_changed_error(sp: &BPath, dp: &BPath) -> FsError {
    FsError::at(FsErrorKind::Busy, Some(sp.clone()))
        .other(dp.clone())
        .message(SOURCE_CHANGED)
        .detail(ErrorDetail::SourceChanged)
}

/// The copy at `dp` is complete; the source was kept because of `e`.
fn copied_source_kept(sp: &BPath, dp: &BPath, e: &FsError) -> FsError {
    FsError::at(e.kind.clone(), Some(sp.clone()))
        .other(dp.clone())
        .message(format!("{COPIED_SOURCE_KEPT}: {e}"))
        .detail(ErrorDetail::CopiedSourceKept)
}

/// True for the error [`move_node`] returns when the source changed during
/// the move and nothing was published (S1); the source is always kept.
pub fn is_source_changed(e: &FsError) -> bool {
    e.detail == ErrorDetail::SourceChanged
}

/// True for the error [`move_node`] returns when the copy is complete and
/// published but the source was kept (changed after the publish, could not
/// be checked, could not be deleted after a replace).  The item is not done;
/// a retry must never copy it again.
pub fn is_copied_source_kept(e: &FsError) -> bool {
    e.detail == ErrorDetail::CopiedSourceKept
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_names_are_hidden_and_short() {
        let t = temp_name();
        assert!(t.starts_with(b".blazer-tmp-"));
        assert!(t.len() < 64);
        assert_ne!(temp_name(), temp_name());
    }

    #[test]
    fn temp_path_is_sibling() {
        let p = BPath::parse(b"/a/b/c.txt").unwrap();
        let t = temp_path_for(&p).unwrap();
        assert_eq!(t.parent().unwrap().to_bytes(), b"/a/b");
        assert!(t.file_name().unwrap().starts_with(b".blazer-tmp-"));
    }

    #[test]
    fn security_xattrs_are_never_copied() {
        assert!(is_security_xattr(b"security.selinux"));
        assert!(!is_security_xattr(b"user.selinux"));
    }

    #[test]
    fn xattr_unsupported_is_silent() {
        assert!(xattr_unsupported(&FsError::not_supported()));
        assert!(xattr_unsupported(&FsError::from_errno(
            95,
            Some(BPath::root())
        )));
        assert!(!xattr_unsupported(&FsError::from_errno(
            28,
            Some(BPath::root())
        )));
    }
}
