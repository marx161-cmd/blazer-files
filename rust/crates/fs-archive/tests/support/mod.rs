//! A "remote-like" backend for the review-07 regressions: LocalBackend without
//! `write_beneath`, so fs-archive takes its SMB/SFTP extraction path, with
//! deterministic fault injection.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::Write;
use std::path::Path;
use std::sync::{Arc, Mutex};

use fs_backend::{
    Backend, CancelToken, DirEntry, OpCtx, ReadHandle, RenameFlags, SetAttrs, WriteHandle,
    WriteOpts,
};
use fs_local::LocalBackend;
use fs_types::{BPath, Caps, FsError, Location, Stat};

pub fn bp(p: &Path) -> BPath {
    BPath::parse(p.to_string_lossy().as_bytes()).unwrap()
}

pub fn loc(p: &Path) -> Location {
    Location::local_bytes(p.to_string_lossy().as_bytes()).unwrap()
}

#[derive(Default)]
pub struct Faults {
    pub fail_write_after: HashMap<Vec<u8>, u64>,
    /// Apply to every write handle (the archive now writes a temp name).
    pub fail_write_after_any: Option<u64>,
    pub stat_size_minus: HashMap<Vec<u8>, u64>,
    /// open_read yields at most this many bytes (a file that shrank).
    pub read_limit: HashMap<Vec<u8>, u64>,
    /// Fail a write handle whose file name starts with this prefix (M1: the
    /// archive writes a temp sibling, so the fault must target it).
    pub fail_write_prefix: Option<(Vec<u8>, u64)>,
    /// Emulate OpenSSH's sftp-server: mkdir of an existing directory returns a
    /// generic Failure, not Exists.
    pub sftp_mkdir_failure: bool,
    /// Reported by statfs instead of the real volume (free-space floor test).
    pub fake_statfs: Option<fs_types::FsInfo>,
}

pub struct Remoteish {
    pub inner: LocalBackend,
    pub faults: Mutex<Faults>,
}

impl Remoteish {
    pub fn new() -> Self {
        Remoteish {
            inner: LocalBackend::new(),
            faults: Mutex::new(Faults::default()),
        }
    }
}

struct LimitedRead {
    inner: Box<dyn ReadHandle>,
    left: u64,
}

impl std::io::Read for LimitedRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.left == 0 {
            return Ok(0);
        }
        let want = (buf.len() as u64).min(self.left) as usize;
        let n = self.inner.read(&mut buf[..want])?;
        self.left -= n as u64;
        Ok(n)
    }
}

impl ReadHandle for LimitedRead {
    fn size(&self) -> Option<u64> {
        self.inner.size()
    }
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
        let want = (buf.len() as u64).min(self.left) as usize;
        let n = self.inner.read_at(offset, &mut buf[..want])?;
        self.left -= n as u64;
        Ok(n)
    }
}

struct FailingWrite {
    inner: Box<dyn WriteHandle>,
    left: Option<u64>,
}

impl Write for FailingWrite {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(left) = self.left.as_mut() {
            if *left == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::ConnectionReset,
                    "injected: connection dropped",
                ));
            }
            let n = (buf.len() as u64).min(*left) as usize;
            let w = self.inner.write(&buf[..n])?;
            *left -= w as u64;
            return Ok(w);
        }
        self.inner.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

impl WriteHandle for FailingWrite {
    fn finish(self: Box<Self>) -> Result<(), FsError> {
        self.inner.finish()
    }
    fn sync(&mut self) -> Result<(), FsError> {
        self.inner.sync()
    }
}

impl Backend for Remoteish {
    fn caps(&self, at: &BPath) -> Caps {
        self.inner.caps(at)
    }
    fn stat(&self, p: &BPath, follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        let mut st = self.inner.stat(p, follow, cx)?;
        if let Some(minus) = p
            .file_name()
            .and_then(|n| self.faults.lock().unwrap().stat_size_minus.get(n).copied())
        {
            st.size = st.size.saturating_sub(minus);
        }
        st.key = None;
        Ok(st)
    }
    fn list(
        &self,
        dir: &BPath,
        cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> std::ops::ControlFlow<()>,
    ) -> Result<(), FsError> {
        self.inner.list(dir, cx, sink)
    }
    fn read_link(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        self.inner.read_link(p, cx)
    }
    fn open_read(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        let inner = self.inner.open_read(p, cx)?;
        let left = p
            .file_name()
            .and_then(|n| self.faults.lock().unwrap().read_limit.get(n).copied());
        match left {
            Some(left) => Ok(Box::new(LimitedRead { inner, left })),
            None => Ok(inner),
        }
    }
    fn open_write(
        &self,
        p: &BPath,
        o: WriteOpts,
        cx: &OpCtx<'_>,
    ) -> Result<Box<dyn WriteHandle>, FsError> {
        let inner = self.inner.open_write(p, o, cx)?;
        let faults = self.faults.lock().unwrap();
        let name = p.file_name().unwrap_or_default();
        let mut left = faults
            .fail_write_after
            .get(name)
            .copied()
            .or(faults.fail_write_after_any);
        if let Some((prefix, after)) = &faults.fail_write_prefix {
            if name.starts_with(prefix) {
                left = Some(*after);
            }
        }
        Ok(Box::new(FailingWrite { inner, left }))
    }
    fn mkdir(&self, p: &BPath, mode: Option<u32>, cx: &OpCtx<'_>) -> Result<(), FsError> {
        if self.faults.lock().unwrap().sftp_mkdir_failure
            && self
                .inner
                .stat(p, false, cx)
                .map(|st| st.kind == fs_types::FileKind::Dir)
                .unwrap_or(false)
        {
            return Err(FsError::with_message(
                fs_types::FsErrorKind::Protocol("Failure".into()),
                "Failure",
            ));
        }
        self.inner.mkdir(p, mode, cx)
    }

    fn statfs(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<fs_types::FsInfo, FsError> {
        if let Some(fs) = self.faults.lock().unwrap().fake_statfs {
            return Ok(fs);
        }
        self.inner.statfs(p, cx)
    }
    fn remove(&self, p: &BPath, is_dir: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.remove(p, is_dir, cx)
    }
    fn rename(&self, a: &BPath, b: &BPath, f: RenameFlags, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.rename(a, b, f, cx)
    }
    fn set_attrs(
        &self,
        p: &BPath,
        a: &SetAttrs,
        follow: bool,
        cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        self.inner.set_attrs(p, a, follow, cx)
    }
    fn symlink(&self, target: &[u8], link: &BPath, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.symlink(target, link, cx)
    }
}

/// Extract with every question answered by `answer`; returns (result, asked).
pub fn extract_with(
    archive: &Path,
    dest: &dyn Backend,
    target: &Path,
    answer: fs_archive::ExtractConflict,
) -> (Result<fs_archive::ExtractStats, FsError>, usize) {
    let local: Arc<dyn Backend> = Arc::new(LocalBackend::new());
    let ab = fs_archive::ArchiveBackend::new(loc(archive), Arc::clone(&local));
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let mut asked = 0usize;
    let mut ask = |_e: &fs_archive::ArchiveEntry| {
        asked += 1;
        Ok(answer)
    };
    let mut control = || Ok(());
    let mut progress = |_d: u64| {};
    let mut ctx = fs_archive::ExtractCtx {
        ask: &mut ask,
        control: &mut control,
        progress: &mut progress,
    };
    let r = ab.extract(dest, &bp(target), &cx, &mut ctx);
    (r, asked)
}

pub fn extract_local(
    archive: &Path,
    target: &Path,
    answer: fs_archive::ExtractConflict,
) -> (Result<fs_archive::ExtractStats, FsError>, usize) {
    let local = LocalBackend::new();
    extract_with(archive, &local, target, answer)
}
