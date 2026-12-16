//! In-memory backend used by the crate's own tests.  It exercises the generic
//! copy/move layer without depending on `fs-local` (which would be a cycle).

use std::collections::HashMap;
use std::io::{self, Cursor, Read, Write};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use fs_types::{
    BPath, Caps, FileKey, FileKind, FsError, FsErrorKind, FsInfo, Stat, TimeSpec,
};

use crate::cancel::OpCtx;
use crate::traits::{
    Backend, CopyOpts, Create, DirEntry, NativeCopy, ReadHandle, RenameFlags, SetAttrs, WriteHandle,
    WriteOpts,
};

#[derive(Debug, Clone)]
pub struct Node {
    pub kind: FileKind,
    pub data: Vec<u8>,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub mtime_ns: i64,
    pub key: FileKey,
    pub link: Option<Vec<u8>>,
    pub xattrs: Vec<(Vec<u8>, Vec<u8>)>,
}

#[derive(Debug, Default)]
pub struct Mem {
    pub nodes: HashMap<BPath, Node>,
    next_key: u64,
}

/// A backend whose files live in a map.  Fault injection switches are public so
/// tests can drive the error paths of the generic layer.
pub struct MemBackend {
    pub mem: Arc<Mutex<Mem>>,
    pub cross_device_rename: AtomicBool,
    pub cross_device_once: AtomicBool,
    pub fail_write_after: AtomicUsize,
    pub fail_remove: AtomicBool,
    pub fail_set_attrs: AtomicBool,
    pub fail_list_xattrs: AtomicBool,
    pub fail_rename: AtomicBool,
    pub native_partial: AtomicUsize,
    /// stat() of this path reports NotFound once (models stat->open races).
    pub lie_once: Mutex<Option<BPath>>,
    /// `close_idle_session` calls, and whether they report a closed session.
    pub idle_closes: AtomicUsize,
    /// Stats carry no file key (like SFTP).
    pub no_keys: AtomicBool,
    /// `stat` of `.0`: the next `.1` calls succeed, the `.2` after them fail
    /// with `.3` (S1 stat-error injection).
    pub stat_fail: Mutex<Option<(BPath, usize, usize, FsErrorKind)>>,
}

impl Default for MemBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MemBackend {
    pub fn new() -> Self {
        let mut mem = Mem { nodes: HashMap::new(), next_key: 2 };
        mem.nodes.insert(
            BPath::root(),
            Node {
                kind: FileKind::Dir,
                data: Vec::new(),
                mode: 0o755,
                uid: 1000,
                gid: 1000,
                mtime_ns: 1_000_000_000,
                key: FileKey::new(1, 1),
                link: None,
                xattrs: Vec::new(),
            },
        );
        MemBackend {
            mem: Arc::new(Mutex::new(mem)),
            cross_device_rename: AtomicBool::new(false),
            cross_device_once: AtomicBool::new(false),
            fail_write_after: AtomicUsize::new(usize::MAX),
            fail_remove: AtomicBool::new(false),
            fail_set_attrs: AtomicBool::new(false),
            fail_list_xattrs: AtomicBool::new(false),
            fail_rename: AtomicBool::new(false),
            native_partial: AtomicUsize::new(0),
            lie_once: Mutex::new(None),
            idle_closes: AtomicUsize::new(0),
            no_keys: AtomicBool::new(false),
            stat_fail: Mutex::new(None),
        }
    }

    pub fn dir(&self, path: &[u8]) {
        self.insert(path, FileKind::Dir, Vec::new(), None);
    }

    pub fn file(&self, path: &[u8], data: &[u8]) {
        self.insert(path, FileKind::File, data.to_vec(), None);
    }

    pub fn symlink(&self, path: &[u8], target: &[u8]) {
        self.insert(path, FileKind::Symlink, Vec::new(), Some(target.to_vec()));
    }

    /// Insert a special node (fifo/socket/device) for refusal tests.
    pub fn special(&self, path: &[u8], kind: FileKind) {
        self.insert(path, kind, Vec::new(), None);
    }

    fn insert(&self, path: &[u8], kind: FileKind, data: Vec<u8>, link: Option<Vec<u8>>) {
        let p = BPath::parse(path).unwrap();
        let mut mem = self.mem.lock().unwrap();
        if let Some(parent) = p.parent() {
            let parent_ok = mem
                .nodes
                .get(&parent)
                .map(|n| n.kind == FileKind::Dir)
                .unwrap_or(false);
            assert!(parent_ok, "parent of {} does not exist", p.display_lossy());
        }
        let key = FileKey::new(1, mem.next_key);
        mem.next_key += 1;
        mem.nodes.insert(
            p,
            Node {
                kind,
                data,
                mode: if kind == FileKind::Dir { 0o755 } else { 0o644 },
                uid: 1000,
                gid: 1000,
                mtime_ns: 1_000_000_000,
                key,
                link,
                xattrs: Vec::new(),
            },
        );
    }

    pub fn exists(&self, path: &[u8]) -> bool {
        let p = BPath::parse(path).unwrap();
        self.mem.lock().unwrap().nodes.contains_key(&p)
    }

    pub fn content(&self, path: &[u8]) -> Option<Vec<u8>> {
        let p = BPath::parse(path).unwrap();
        let mem = self.mem.lock().unwrap();
        mem.nodes.get(&p).map(|n| n.data.clone())
    }

    pub fn set_xattr(&self, path: &[u8], name: &[u8], value: &[u8]) {
        let p = BPath::parse(path).unwrap();
        let mut mem = self.mem.lock().unwrap();
        let n = mem.nodes.get_mut(&p).unwrap();
        n.xattrs.push((name.to_vec(), value.to_vec()));
    }

    pub fn node(&self, path: &[u8]) -> Option<Node> {
        let p = BPath::parse(path).unwrap();
        self.mem.lock().unwrap().nodes.get(&p).cloned()
    }

    pub fn temp_leftovers(&self) -> Vec<String> {
        let mem = self.mem.lock().unwrap();
        mem.nodes
            .keys()
            .filter(|p| {
                p.file_name()
                    .map(|n| n.starts_with(b".blazer-tmp-"))
                    .unwrap_or(false)
            })
            .map(|p| p.display_lossy())
            .collect()
    }

    #[allow(dead_code)]
    pub fn names(&self, dir: &[u8]) -> Vec<Vec<u8>> {
        let d = BPath::parse(dir).unwrap();
        let mem = self.mem.lock().unwrap();
        let mut v: Vec<Vec<u8>> = mem
            .nodes
            .keys()
            .filter(|p| p.parent().as_ref() == Some(&d))
            .filter_map(|p| p.file_name().map(|n| n.to_vec()))
            .collect();
        v.sort();
        v
    }

    fn resolve(mem: &Mem, path: &BPath, follow: bool) -> Result<(BPath, Node), FsError> {
        let mut cur = path.clone();
        for _ in 0..40 {
            let node = mem
                .nodes
                .get(&cur)
                .cloned()
                .ok_or_else(|| FsError::not_found(cur.clone()))?;
            if !follow || node.kind != FileKind::Symlink {
                return Ok((cur, node));
            }
            let target = node.link.clone().unwrap_or_default();
            cur = resolve_target(&cur, &target)?;
        }
        Err(FsError::at(FsErrorKind::Loop, Some(path.clone())))
    }

    fn stat_of(node: &Node) -> Stat {
        let size = if node.kind == FileKind::Symlink {
            node.link.as_ref().map(|l| l.len() as u64).unwrap_or(0)
        } else {
            node.data.len() as u64
        };
        Stat {
            kind: node.kind,
            size,
            mode: Some(node.mode),
            uid: Some(node.uid),
            gid: Some(node.gid),
            mtime_ns: Some(node.mtime_ns),
            atime_ns: Some(node.mtime_ns),
            key: Some(node.key),
            ..Default::default()
        }
    }
}

fn resolve_target(link_path: &BPath, target: &[u8]) -> Result<BPath, FsError> {
    if target.first() == Some(&b'/') {
        BPath::parse(target)
    } else {
        let mut bytes = link_path
            .parent()
            .map(|p| p.to_bytes())
            .unwrap_or_else(|| b"/".to_vec());
        bytes.push(b'/');
        bytes.extend_from_slice(target);
        BPath::parse_normalizing(&bytes)
    }
}

impl Backend for MemBackend {
    fn close_idle_session(&self, _idle_for: std::time::Duration) -> bool {
        self.idle_closes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        true
    }

    fn caps(&self, _at: &BPath) -> Caps {
        Caps::SYMLINKS
            | Caps::POSIX_MODE
            | Caps::SET_MTIME
            | Caps::SET_ATIME
            | Caps::XATTR
            | Caps::OWNERSHIP
            | Caps::RENAME_REPLACES
    }

    fn stat(&self, p: &BPath, follow: bool, _cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        {
            let mut lie = self.lie_once.lock().unwrap();
            if lie.as_ref() == Some(p) {
                *lie = None;
                return Err(FsError::not_found(p.clone()));
            }
        }
        {
            let mut script = self.stat_fail.lock().unwrap();
            if let Some((path, pass, fail, kind)) = script.as_mut() {
                if path == p {
                    if *pass > 0 {
                        *pass -= 1;
                    } else if *fail > 0 {
                        *fail -= 1;
                        return Err(FsError::at(kind.clone(), Some(p.clone())));
                    }
                }
            }
        }
        let mem = self.mem.lock().unwrap();
        let (_path, node) = MemBackend::resolve(&mem, p, follow)?;
        let mut st = MemBackend::stat_of(&node);
        if self.no_keys.load(Ordering::Relaxed) {
            st.key = None;
        }
        Ok(st)
    }

    fn list(
        &self,
        dir: &BPath,
        _cx: &OpCtx<'_>,
        sink: &mut dyn FnMut(DirEntry) -> ControlFlow<()>,
    ) -> Result<(), FsError> {
        let mem = self.mem.lock().unwrap();
        let (_, node) = MemBackend::resolve(&mem, dir, true)?;
        if node.kind != FileKind::Dir {
            return Err(FsError::at(FsErrorKind::NotDir, Some(dir.clone())));
        }
        let mut children: Vec<(Vec<u8>, BPath)> = mem
            .nodes
            .keys()
            .filter(|p| p.parent().as_ref() == Some(dir))
            .map(|p| (p.file_name().unwrap().to_vec(), p.clone()))
            .collect();
        children.sort();
        for (name, path) in children {
            let node = mem.nodes.get(&path).unwrap().clone();
            let mut e = DirEntry::new(name.clone(), MemBackend::stat_of(&node));
            if node.kind == FileKind::Symlink {
                e.link_target = node.link.clone();
                e.target_stat = match MemBackend::resolve(&mem, &path, true) {
                    Ok((_p2, n2)) => Some(MemBackend::stat_of(&n2)),
                    Err(_) => None,
                };
            }
            if sink(e).is_break() {
                break;
            }
        }
        Ok(())
    }

    fn read_link(&self, p: &BPath, _cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        let mem = self.mem.lock().unwrap();
        let (_, node) = MemBackend::resolve(&mem, p, false)?;
        node.link.ok_or_else(|| FsError::at(FsErrorKind::NotSupported, Some(p.clone())))
    }

    fn open_read(&self, p: &BPath, _cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        let mem = self.mem.lock().unwrap();
        let (_, node) = MemBackend::resolve(&mem, p, true)?;
        match node.kind {
            FileKind::File => {
                let size = node.data.len() as u64;
                Ok(Box::new(MemRead { data: Cursor::new(node.data), size }))
            }
            FileKind::Dir => Err(FsError::at(FsErrorKind::IsDir, Some(p.clone()))),
            _ => Err(FsError::at(FsErrorKind::NotSupported, Some(p.clone()))),
        }
    }

    fn open_write(
        &self,
        p: &BPath,
        o: WriteOpts,
        _cx: &OpCtx<'_>,
    ) -> Result<Box<dyn WriteHandle>, FsError> {
        let mem = self.mem.lock().unwrap();
        let exists = mem.nodes.contains_key(p);
        match o.create {
            Create::Never if !exists => return Err(FsError::not_found(p.clone())),
            Create::Exclusive if exists => return Err(FsError::at(FsErrorKind::Exists, Some(p.clone()))),
            _ => {}
        }
        if let Some(parent) = p.parent() {
            let ok = mem.nodes.get(&parent).map(|n| n.kind == FileKind::Dir).unwrap_or(false);
            if !ok {
                return Err(FsError::at(FsErrorKind::NotDir, Some(parent)));
            }
        }
        let initial = if o.truncate || !exists {
            Vec::new()
        } else {
            mem.nodes.get(p).map(|n| n.data.clone()).unwrap_or_default()
        };
        Ok(Box::new(MemWrite {
            mem: Arc::clone(&self.mem),
            path: p.clone(),
            buf: initial,
            fail_after: match self.fail_write_after.load(Ordering::Relaxed) {
                usize::MAX => None,
                n => Some(n),
            },
            mode: o.mode.unwrap_or(0o644),
            finished: false,
        }))
    }

    fn mkdir(&self, p: &BPath, mode: Option<u32>, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        let mut mem = self.mem.lock().unwrap();
        if mem.nodes.contains_key(p) {
            return Err(FsError::at(FsErrorKind::Exists, Some(p.clone())));
        }
        let parent = p
            .parent()
            .ok_or_else(|| FsError::at(FsErrorKind::Exists, Some(p.clone())))?;
        if !mem.nodes.get(&parent).map(|n| n.kind == FileKind::Dir).unwrap_or(false) {
            return Err(FsError::at(FsErrorKind::NotDir, Some(parent)));
        }
        let key = FileKey::new(1, mem.next_key);
        mem.next_key += 1;
        mem.nodes.insert(
            p.clone(),
            Node {
                kind: FileKind::Dir,
                data: Vec::new(),
                mode: mode.unwrap_or(0o755),
                uid: 1000,
                gid: 1000,
                mtime_ns: 1_000_000_000,
                key,
                link: None,
                xattrs: Vec::new(),
            },
        );
        Ok(())
    }

    fn remove(&self, p: &BPath, is_dir: bool, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        if self.fail_remove.load(Ordering::Relaxed) {
            return Err(FsError::with_message(FsErrorKind::AccessDenied, "injected"));
        }
        let mut mem = self.mem.lock().unwrap();
        let node = mem
            .nodes
            .get(p)
            .cloned()
            .ok_or_else(|| FsError::not_found(p.clone()))?;
        if is_dir {
            if node.kind != FileKind::Dir {
                return Err(FsError::at(FsErrorKind::NotDir, Some(p.clone())));
            }
            if mem.nodes.keys().any(|k| k.parent().as_ref() == Some(p)) {
                return Err(FsError::at(FsErrorKind::NotEmpty, Some(p.clone())));
            }
        } else if node.kind == FileKind::Dir {
            return Err(FsError::at(FsErrorKind::IsDir, Some(p.clone())));
        }
        mem.nodes.remove(p);
        Ok(())
    }

    fn rename(
        &self,
        from: &BPath,
        to: &BPath,
        f: RenameFlags,
        _cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        if self.cross_device_rename.load(Ordering::Relaxed)
            || self.cross_device_once.swap(false, Ordering::Relaxed)
        {
            return Err(FsError::at(FsErrorKind::CrossDevice, Some(from.clone())));
        }
        if self.fail_rename.load(Ordering::Relaxed) {
            return Err(FsError::from_errno(5, Some(from.clone())));
        }
        let mut mem = self.mem.lock().unwrap();
        if !mem.nodes.contains_key(from) {
            return Err(FsError::not_found(from.clone()));
        }
        if mem.nodes.contains_key(to) && f.no_replace {
            return Err(FsError::at(FsErrorKind::Exists, Some(to.clone())));
        }
        let node = mem.nodes.remove(from).unwrap();
        // Move the subtree for directories.
        let old_prefix = from.to_bytes();
        let new_prefix = to.to_bytes();
        let children: Vec<BPath> = mem
            .nodes
            .keys()
            .filter(|k| {
                let kb = k.to_bytes();
                kb.len() > old_prefix.len()
                    && kb.starts_with(&old_prefix)
                    && kb.get(old_prefix.len()) == Some(&b'/')
            })
            .cloned()
            .collect();
        for c in children {
            let cb = c.to_bytes();
            let newp = BPath::parse(&[new_prefix.as_slice(), &cb[old_prefix.len()..]].concat()).unwrap();
            let n = mem.nodes.remove(&c).unwrap();
            mem.nodes.insert(newp, n);
        }
        mem.nodes.insert(to.clone(), node);
        Ok(())
    }

    fn copy_native(
        &self,
        from: &BPath,
        to: &BPath,
        _o: &CopyOpts,
        _cx: &OpCtx<'_>,
        _prog: &mut dyn FnMut(u64),
    ) -> Result<NativeCopy, FsError> {
        let n = self.native_partial.load(Ordering::Relaxed);
        if n > 0 {
            let data = self.content(&from.to_bytes()).unwrap_or_default();
            let mut mem = self.mem.lock().unwrap();
            let key = FileKey::new(1, mem.next_key);
            mem.next_key += 1;
            mem.nodes.insert(
                to.clone(),
                Node {
                    kind: FileKind::File,
                    data: data[..data.len().min(n)].to_vec(),
                    mode: 0o644,
                    uid: 1000,
                    gid: 1000,
                    mtime_ns: 1_000_000_000,
                    key,
                    link: None,
                    xattrs: Vec::new(),
                },
            );
            return Err(FsError::from_errno(5, Some(to.clone())));
        }
        Ok(NativeCopy::Unsupported)
    }

    fn set_attrs(
        &self,
        p: &BPath,
        a: &SetAttrs,
        follow: bool,
        _cx: &OpCtx<'_>,
    ) -> Result<(), FsError> {
        if self.fail_set_attrs.load(Ordering::Relaxed) {
            return Err(FsError::with_message(FsErrorKind::NotSupported, "injected"));
        }
        let mut mem = self.mem.lock().unwrap();
        let (_, mut node) = MemBackend::resolve(&mem, p, follow)?;
        if let Some(m) = a.mode {
            node.mode = m;
        }
        if let Some(t) = a.mtime {
            node.mtime_ns = TimeSpec::to_nanos(t);
        }
        if let Some(u) = a.uid {
            node.uid = u;
        }
        if let Some(g) = a.gid {
            node.gid = g;
        }
        for (n, v) in &a.xattrs {
            node.xattrs.retain(|(x, _)| x != n);
            node.xattrs.push((n.clone(), v.clone()));
        }
        // Re-resolve the path after following a link? Store at the real path.
        mem.nodes.insert(p.clone(), node);
        Ok(())
    }

    fn symlink(&self, target: &[u8], link: &BPath, _cx: &OpCtx<'_>) -> Result<(), FsError> {
        let mut mem = self.mem.lock().unwrap();
        if mem.nodes.contains_key(link) {
            return Err(FsError::at(FsErrorKind::Exists, Some(link.clone())));
        }
        let key = FileKey::new(1, mem.next_key);
        mem.next_key += 1;
        mem.nodes.insert(
            link.clone(),
            Node {
                kind: FileKind::Symlink,
                data: Vec::new(),
                mode: 0o777,
                uid: 1000,
                gid: 1000,
                mtime_ns: 1_000_000_000,
                key,
                link: Some(target.to_vec()),
                xattrs: Vec::new(),
            },
        );
        Ok(())
    }

    fn list_xattrs(
        &self,
        p: &BPath,
        follow: bool,
        _cx: &OpCtx<'_>,
    ) -> Result<Vec<Vec<u8>>, FsError> {
        if self.fail_list_xattrs.load(Ordering::Relaxed) {
            return Err(FsError::from_errno(95, Some(p.clone())));
        }
        let mem = self.mem.lock().unwrap();
        let (_, node) = MemBackend::resolve(&mem, p, follow)?;
        Ok(node.xattrs.iter().map(|(n, _)| n.clone()).collect())
    }

    fn get_xattr(
        &self,
        p: &BPath,
        name: &[u8],
        follow: bool,
        _cx: &OpCtx<'_>,
    ) -> Result<Vec<u8>, FsError> {
        let mem = self.mem.lock().unwrap();
        let (_, node) = MemBackend::resolve(&mem, p, follow)?;
        node.xattrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
            .ok_or_else(|| FsError::not_found(p.clone()).message("no such xattr"))
    }

    fn statfs(&self, _p: &BPath, _cx: &OpCtx<'_>) -> Result<FsInfo, FsError> {
        Ok(FsInfo {
            block_size: 4096,
            total_bytes: 1 << 30,
            free_bytes: 1 << 29,
            available_bytes: 1 << 29,
            total_inodes: 1000,
            free_inodes: 500,
            read_only: false,
        })
    }
}

struct MemRead {
    data: Cursor<Vec<u8>>,
    size: u64,
}

impl Read for MemRead {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.data.read(buf)
    }
}

impl ReadHandle for MemRead {
    fn size(&self) -> Option<u64> {
        Some(self.size)
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize> {
        let pos = self.data.position();
        self.data.set_position(offset);
        let n = self.data.read(buf)?;
        self.data.set_position(pos);
        Ok(n)
    }
}

struct MemWrite {
    mem: Arc<Mutex<Mem>>,
    path: BPath,
    buf: Vec<u8>,
    fail_after: Option<usize>,
    mode: u32,
    finished: bool,
}

impl Write for MemWrite {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if let Some(limit) = self.fail_after {
            if self.buf.len() >= limit {
                return Err(io::Error::other("injected write failure"));
            }
            let n = data.len().min(limit - self.buf.len());
            self.buf.extend_from_slice(&data[..n]);
            if n < data.len() {
                return Err(io::Error::other("injected write failure"));
            }
            return Ok(n);
        }
        self.buf.extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl WriteHandle for MemWrite {
    fn finish(mut self: Box<Self>) -> Result<(), FsError> {
        let mut mem = self.mem.lock().unwrap();
        let existed = mem.nodes.get(&self.path).cloned();
        let key = existed
            .as_ref()
            .map(|n| n.key)
            .unwrap_or_else(|| {
                let k = FileKey::new(1, mem.next_key);
                mem.next_key += 1;
                k
            });
        let mtime = existed.as_ref().map(|n| n.mtime_ns).unwrap_or(1_000_000_000);
        mem.nodes.insert(
            self.path.clone(),
            Node {
                kind: FileKind::File,
                data: std::mem::take(&mut self.buf),
                mode: existed.as_ref().map(|n| n.mode).unwrap_or(self.mode),
                uid: 1000,
                gid: 1000,
                mtime_ns: mtime,
                key,
                link: None,
                xattrs: existed.map(|n| n.xattrs).unwrap_or_default(),
            },
        );
        self.finished = true;
        Ok(())
    }
}

impl Drop for MemWrite {
    fn drop(&mut self) {
        // Drop without finish = abort: nothing is written.
    }
}
