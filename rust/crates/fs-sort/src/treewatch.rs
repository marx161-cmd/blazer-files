//! The arrival watcher's eyes: ONE inotify instance per rule that watches
//! each source folder and, for a source with "include subfolders", every
//! folder below it the rule's walk would enter ([`crate::list_rule_files`]:
//! same depth limit, never the trash, never an excluded folder, never a
//! hidden folder unless the rule takes hidden files, never a symlink) and
//! never the rule's own destination or trash.
//!
//! - Subfolders that appear later (created, or moved in) are watched at
//!   once, and the files already inside them are reported as arrivals (they
//!   came with the folder; the watch may have been added after they landed).
//! - The number of watched folders is bounded ([`WATCH_LIMIT`] per rule, and
//!   the kernel's own limit, ENOSPC): past it the rule keeps watching what it
//!   has and reports itself partial; files in unwatched folders are then left
//!   to the service's catch-up run (every 6 h, and at each start).
//! - The start-up walk that adds the subfolder watches runs on the watcher
//!   thread and stops at the next folder when the watcher is stopped.
//! - A kernel queue overflow is reported as `WatchMsg::Rescan`: the rule
//!   then looks at its whole tree once.
//! - Idle costs nothing: an untimed `poll` on the inotify fd and a wake fd.

use std::collections::{HashMap, HashSet};
use std::mem::MaybeUninit;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::thread::JoinHandle;

use fs_types::FsError;
use rustix::event::{poll, PollFd, PollFlags, Timespec};
use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;

use crate::{normalize_rule_path, CompiledMatcher, WatchMsg, TRASH_DIR};

/// Most folders one rule watches (each is one inotify watch).  Android's
/// kernel allows far more per app (`fs.inotify.max_user_watches`), but every
/// rule and every open pane shares that; a tree bigger than this is better
/// served by the catch-up scan than by thousands of watches.
pub const WATCH_LIMIT: usize = 4000;

/// One source root as the walk sees it.
pub(crate) struct RootCfg {
    pub path: String,
    pub recursive: bool,
    pub max_depth: u8,
}

pub(crate) struct TreeCfg {
    pub roots: Vec<RootCfg>,
    /// Folders never watched (normalised): the rule's destination and trash.
    pub skip: Vec<String>,
    pub matcher: Option<CompiledMatcher>,
    pub include_hidden: bool,
    pub limit: usize,
}

/// What a running tree watcher looks like from outside.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct WatchStatus {
    /// Folders watched now (source folders included).
    pub folders: usize,
    /// True once a folder could not be watched (limit reached): arrivals
    /// there wait for the catch-up run.
    pub partial: bool,
    /// The start-up walk has finished.
    pub ready: bool,
}

#[derive(Default)]
pub(crate) struct SharedStatus {
    folders: AtomicUsize,
    partial: AtomicBool,
    ready: AtomicBool,
}

impl SharedStatus {
    pub fn get(&self) -> WatchStatus {
        WatchStatus {
            folders: self.folders.load(Ordering::SeqCst),
            partial: self.partial.load(Ordering::SeqCst),
            ready: self.ready.load(Ordering::SeqCst),
        }
    }
}

pub(crate) struct TreeWatch {
    stop: Arc<AtomicBool>,
    wake: Arc<rustix::fd::OwnedFd>,
    join: Option<JoinHandle<()>>,
    pub status: Arc<SharedStatus>,
}

impl Drop for TreeWatch {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = rustix::io::write(&*self.wake, &1u64.to_ne_bytes());
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

#[derive(Clone)]
struct DirInfo {
    root: usize,
    abs: String,
    rel: String,
    depth: usize,
    ino: Option<(u64, u64)>,
}

fn dir_flags() -> WatchFlags {
    WatchFlags::CLOSE_WRITE
        | WatchFlags::MOVED_TO
        | WatchFlags::CREATE
        | WatchFlags::MODIFY
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
        | WatchFlags::ONLYDIR
        | WatchFlags::DONT_FOLLOW
        | WatchFlags::EXCL_UNLINK
}

fn err(e: Errno, what: &str) -> FsError {
    FsError::from_io(&std::io::Error::from_raw_os_error(e.raw_os_error()), None).with_context(what)
}

trait WithContext {
    fn with_context(self, what: &str) -> FsError;
}
impl WithContext for FsError {
    fn with_context(self, what: &str) -> FsError {
        let kind = self.kind.clone();
        FsError::with_message(kind, format!("{what}: {self}"))
    }
}

fn ino_of(path: &str) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt;
    std::fs::symlink_metadata(path).ok().filter(|m| m.is_dir()).map(|m| (m.dev(), m.ino()))
}

struct State {
    cfg: TreeCfg,
    inot: rustix::fd::OwnedFd,
    wds: HashMap<i32, DirInfo>,
    status: Arc<SharedStatus>,
    tx: Sender<WatchMsg>,
    stop: Arc<AtomicBool>,
}

impl State {
    fn sync_count(&self) {
        self.status.folders.store(self.wds.len(), Ordering::SeqCst);
    }

    fn full(&self) -> bool {
        self.wds.len() >= self.cfg.limit
    }

    fn mark_partial(&self) {
        self.status.partial.store(true, Ordering::SeqCst);
    }

    /// True when the walk would enter `child` (a folder named `name` at
    /// `depth` below root `root`, `rel` below it).
    fn wanted(&self, root: usize, name: &str, rel: &str, abs: &str, depth: usize) -> bool {
        let r = &self.cfg.roots[root];
        if !r.recursive || depth >= r.max_depth as usize {
            return false;
        }
        if name == TRASH_DIR {
            return false;
        }
        if !self.cfg.include_hidden && name.starts_with('.') && name.len() > 1 {
            return false;
        }
        if self.cfg.matcher.as_ref().is_some_and(|m| m.excludes_dir(rel)) {
            return false;
        }
        let norm = normalize_rule_path(abs);
        !self.cfg.skip.iter().any(|s| crate::is_under(&norm, s))
    }

    /// Watches one folder; false when it could not (limit, gone, …).
    fn add(&mut self, info: DirInfo) -> bool {
        if self.full() {
            self.mark_partial();
            return false;
        }
        match inotify::add_watch(&self.inot, info.abs.as_str(), dir_flags()) {
            Ok(wd) => {
                // A folder moved inside the tree keeps its watch (same
                // inode, same wd): its record now names the new place.
                self.wds.insert(wd, info);
                self.sync_count();
                true
            }
            Err(Errno::NOSPC) => {
                self.mark_partial();
                false
            }
            Err(_) => false,
        }
    }

    /// Watches the folders below `from` (already watched) the walk would
    /// enter; with `report`, every file found is reported as an arrival.
    fn walk(&mut self, from: DirInfo, report: bool) {
        let mut stack = vec![from];
        while let Some(d) = stack.pop() {
            if self.stop.load(Ordering::SeqCst) {
                return;
            }
            let Ok(rd) = std::fs::read_dir(&d.abs) else { continue };
            for e in rd.flatten() {
                let Ok(ft) = e.file_type() else { continue };
                let name = e.file_name().to_string_lossy().into_owned();
                let abs = format!("{}/{}", d.abs, name);
                let rel = if d.rel.is_empty() { name.clone() } else { format!("{}/{}", d.rel, name) };
                if ft.is_dir() {
                    let depth = d.depth + 1;
                    if self.wanted(d.root, &name, &rel, &abs, depth) {
                        let info = DirInfo { root: d.root, abs: abs.clone(), rel, depth, ino: ino_of(&abs) };
                        if self.add(info.clone()) {
                            stack.push(info);
                        }
                    }
                } else if ft.is_file() && report {
                    let _ = self.tx.send(WatchMsg::File(abs, rel));
                }
            }
        }
    }

    /// A watched folder that went away (deleted, or moved out of the tree):
    /// forget it and every folder recorded below it.
    fn forget_below(&mut self, abs: &str) {
        let prefix = format!("{}/", abs.trim_end_matches('/'));
        let gone: Vec<i32> = self
            .wds
            .iter()
            .filter(|(_, d)| d.abs == abs || d.abs.starts_with(&prefix))
            .map(|(wd, _)| *wd)
            .collect();
        for wd in gone {
            let _ = inotify::remove_watch(&self.inot, wd);
            self.wds.remove(&wd);
        }
        self.sync_count();
    }
}

/// Starts watching.  The source folders themselves are watched before this
/// returns (an error if one cannot be: missing, not a folder); their
/// subfolders are added by the watcher thread.
pub(crate) fn start(cfg: TreeCfg, tx: Sender<WatchMsg>) -> Result<TreeWatch, FsError> {
    let inot = inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC).map_err(|e| err(e, "inotify"))?;
    let wake = Arc::new(
        rustix::event::eventfd(0, rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK)
            .map_err(|e| err(e, "eventfd"))?,
    );
    let status = Arc::new(SharedStatus::default());
    let stop = Arc::new(AtomicBool::new(false));
    let mut st = State { cfg, inot, wds: HashMap::new(), status: Arc::clone(&status), tx, stop: Arc::clone(&stop) };
    let mut roots = Vec::new();
    for (i, r) in st.cfg.roots.iter().enumerate() {
        let abs = r.path.trim_end_matches('/').to_string();
        let abs = if abs.is_empty() { "/".to_string() } else { abs };
        // A source folder may be named through a symlink (`/sdcard`): follow it.
        let wd = inotify::add_watch(&st.inot, abs.as_str(), dir_flags() - WatchFlags::DONT_FOLLOW)
            .map_err(|e| err(e, &abs))?;
        let info = DirInfo { root: i, abs: abs.clone(), rel: String::new(), depth: 0, ino: ino_of(&abs) };
        roots.push((wd, info));
    }
    for (wd, info) in &roots {
        st.wds.insert(*wd, info.clone());
    }
    st.sync_count();
    let wake_t = Arc::clone(&wake);
    let join = std::thread::Builder::new()
        .name("blazer-sort-tree".into())
        .spawn(move || {
            // The start-up walk: subfolder watches only, no arrivals.
            for (_, info) in roots {
                st.walk(info, false);
            }
            st.status.ready.store(true, Ordering::SeqCst);
            run(st, &wake_t);
        })
        .map_err(|e| FsError::with_message(fs_types::FsErrorKind::Internal, e.to_string()))?;
    Ok(TreeWatch { stop, wake, join: Some(join), status })
}

fn run(mut st: State, wake: &rustix::fd::OwnedFd) {
    let mut buf = vec![MaybeUninit::<u8>::uninit(); 64 * 1024];
    loop {
        if st.stop.load(Ordering::SeqCst) {
            return;
        }
        {
            let mut fds = [PollFd::new(&st.inot, PollFlags::IN), PollFd::new(wake, PollFlags::IN)];
            let _ = poll(&mut fds, None::<&Timespec>);
        }
        if st.stop.load(Ordering::SeqCst) {
            return;
        }
        // Collect this drain's events first (the reader borrows the fd),
        // then act: one message per file per drain.
        let mut files: Vec<(String, String)> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut new_dirs: Vec<(i32, String)> = Vec::new();
        let mut moved_self: Vec<i32> = Vec::new();
        let mut ignored: Vec<i32> = Vec::new();
        let mut overflow = false;
        {
            let mut reader = inotify::Reader::new(&st.inot, &mut buf);
            loop {
                match reader.next() {
                    Ok(ev) => {
                        let m = ev.events();
                        if m.contains(ReadFlags::QUEUE_OVERFLOW) {
                            overflow = true;
                            continue;
                        }
                        let wd = ev.wd();
                        if m.contains(ReadFlags::IGNORED) {
                            ignored.push(wd);
                            continue;
                        }
                        if m.contains(ReadFlags::MOVE_SELF) || m.contains(ReadFlags::DELETE_SELF) {
                            moved_self.push(wd);
                            continue;
                        }
                        let Some(name) = ev.file_name().map(|c| c.to_string_lossy().into_owned()) else { continue };
                        if name.is_empty() {
                            continue;
                        }
                        if m.contains(ReadFlags::ISDIR) {
                            if m.intersects(ReadFlags::CREATE | ReadFlags::MOVED_TO) {
                                new_dirs.push((wd, name));
                            }
                            continue;
                        }
                        let Some(d) = st.wds.get(&wd) else { continue };
                        let abs = format!("{}/{}", d.abs, name);
                        let rel = if d.rel.is_empty() { name } else { format!("{}/{}", d.rel, name) };
                        if seen.insert(abs.clone()) {
                            files.push((abs, rel));
                        }
                    }
                    Err(Errno::INTR) => continue,
                    Err(_) => break, // AGAIN: drained
                }
            }
        }
        for (abs, rel) in files {
            let _ = st.tx.send(WatchMsg::File(abs, rel));
        }
        for (wd, name) in new_dirs {
            let Some(parent) = st.wds.get(&wd).cloned() else { continue };
            let abs = format!("{}/{}", parent.abs, name);
            let rel = if parent.rel.is_empty() { name.clone() } else { format!("{}/{}", parent.rel, name) };
            let depth = parent.depth + 1;
            if !st.wanted(parent.root, &name, &rel, &abs, depth) {
                continue;
            }
            let Ok(m) = std::fs::symlink_metadata(&abs) else { continue };
            if !m.is_dir() {
                continue;
            }
            let info = DirInfo { root: parent.root, abs: abs.clone(), rel, depth, ino: ino_of(&abs) };
            if st.add(info.clone()) {
                // Files may have landed before the watch: report them, and
                // watch (and report) its own subfolders the same way.
                st.walk(info, true);
            }
        }
        for wd in moved_self {
            let Some(d) = st.wds.get(&wd).cloned() else { continue };
            if d.depth == 0 {
                continue; // a source folder: IGNORED follows if it is gone
            }
            // Moved within the tree, its record was renewed by the MOVED_TO
            // (same inode at the recorded place): keep it.  Else forget it.
            if d.ino.is_some() && ino_of(&d.abs) == d.ino {
                continue;
            }
            st.forget_below(&d.abs);
        }
        for wd in ignored {
            st.wds.remove(&wd);
        }
        st.sync_count();
        if overflow {
            let _ = st.tx.send(WatchMsg::Rescan);
        }
    }
}
