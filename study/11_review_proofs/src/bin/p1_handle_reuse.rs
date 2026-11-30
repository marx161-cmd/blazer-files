//! P1 — daemon restart reuses handle ids: a MOVE reports success with a
//! truncated destination and the source deleted; a read handle returns
//! another file's bytes.
//!
//! Model of the interleaving on the phone: job A moves local -> root; while A
//! is between two chunks the daemon dies (crash/LMK/kill) and some other user
//! of the same `RootBackend` (a second job, or the UI listing a root folder)
//! makes a call, which restarts the daemon and opens a write handle.  The new
//! daemon numbers handles from 1 again (server.rs:28, :72-76) and the client
//! keeps sending A's stale id (client.rs:552-588, no generation check).
//!
//! The trap is in the SOURCE backend's read handle (a delegating wrapper over
//! the real `LocalBackend`), so the code under test is exactly
//! `fs_backend::move_node` -> `copy_node` -> `stream_copy` over a real
//! `RootBackend` speaking to the real daemon (`rootd`).
use std::fs;
use std::io::Read;
use std::ops::ControlFlow;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use fs_backend::*;
use fs_local::LocalBackend;
use fs_root::RootBackend;
use fs_types::{BPath, Caps, FsError, Stat};
use review11_proofs::{bp, fresh, sibling};

type Held = Arc<Mutex<Vec<Box<dyn WriteHandle>>>>;

struct TrapLocal {
    inner: LocalBackend,
    root: RootBackend,
    other_file: BPath,
    held: Held,
}

struct TrapRead {
    inner: Box<dyn ReadHandle>,
    reads: usize,
    root: RootBackend,
    other_file: BPath,
    held: Held,
}

impl Read for TrapRead {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.reads += 1;
        if self.reads == 2 {
            // Chunk 1 (1 MiB) has been written to the old daemon's temp file.
            eprintln!("  [trap] daemon dies between chunk 1 and 2; another caller opens a write handle");
            self.root.kill_for_test();
            let tok = CancelToken::new();
            let cx = OpCtx::new(&tok);
            let h = self
                .root
                .open_write(&self.other_file, WriteOpts::create_new(), &cx)
                .expect("other caller's open_write");
            self.held.lock().unwrap().push(h);
        }
        self.inner.read(buf)
    }
}

impl ReadHandle for TrapRead {
    fn size(&self) -> Option<u64> {
        self.inner.size()
    }
}

impl Backend for TrapLocal {
    fn caps(&self, at: &BPath) -> Caps {
        self.inner.caps(at)
    }
    fn stat(&self, p: &BPath, follow: bool, cx: &OpCtx<'_>) -> Result<Stat, FsError> {
        self.inner.stat(p, follow, cx)
    }
    fn list(&self, d: &BPath, cx: &OpCtx<'_>, s: &mut dyn FnMut(DirEntry) -> ControlFlow<()>) -> Result<(), FsError> {
        self.inner.list(d, cx, s)
    }
    fn read_link(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Vec<u8>, FsError> {
        self.inner.read_link(p, cx)
    }
    fn open_read(&self, p: &BPath, cx: &OpCtx<'_>) -> Result<Box<dyn ReadHandle>, FsError> {
        Ok(Box::new(TrapRead {
            inner: self.inner.open_read(p, cx)?,
            reads: 0,
            root: self.root.clone(),
            other_file: self.other_file.clone(),
            held: Arc::clone(&self.held),
        }))
    }
    fn open_write(&self, p: &BPath, o: WriteOpts, cx: &OpCtx<'_>) -> Result<Box<dyn WriteHandle>, FsError> {
        self.inner.open_write(p, o, cx)
    }
    fn mkdir(&self, p: &BPath, m: Option<u32>, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.mkdir(p, m, cx)
    }
    fn remove(&self, p: &BPath, d: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.remove(p, d, cx)
    }
    fn rename(&self, a: &BPath, b: &BPath, f: RenameFlags, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.rename(a, b, f, cx)
    }
    fn set_attrs(&self, p: &BPath, a: &SetAttrs, f: bool, cx: &OpCtx<'_>) -> Result<(), FsError> {
        self.inner.set_attrs(p, a, f, cx)
    }
}

fn size(p: &PathBuf) -> String {
    match fs::metadata(p) {
        Ok(m) => format!("{} bytes", m.len()),
        Err(_) => "MISSING".into(),
    }
}

fn main() {
    let work = PathBuf::from(std::env::args().nth(1).expect("work dir"));
    let dir = fresh(&work, "p1");
    let src_dir = dir.join("local");
    let dst_dir = dir.join("rootside");
    fs::create_dir_all(&src_dir).unwrap();
    fs::create_dir_all(&dst_dir).unwrap();

    // ---- A: move local -> root ------------------------------------------------
    let src = src_dir.join("photo.raw");
    let data: Vec<u8> = (0..3 * 1024 * 1024u32).map(|i| (i % 251) as u8).collect();
    fs::write(&src, &data).unwrap();
    let dst = dst_dir.join("photo.raw");
    let other = dst_dir.join("other-job.tmp");

    let root = RootBackend::direct(sibling("rootd"));
    let trap = TrapLocal {
        inner: LocalBackend::new(),
        root: root.clone(),
        other_file: bp(&other),
        held: Arc::new(Mutex::new(Vec::new())),
    };
    let tok = CancelToken::new();
    let cx = OpCtx::new(&tok);
    // The options the engine uses for a cross-backend file move
    // (engine.rs:672-679 / move_node's own fsync=true).
    let opts = CopyOpts { preserve: Preserve::Basic, replace: false, fsync: true, follow_links: false, atomic_replace: true };
    println!("P1a  move {} (3 MiB, local) -> {} (root backend)", src.display(), dst.display());
    let r = move_node(&trap, &bp(&src), &root, &bp(&dst), &opts, &cx, &mut |_| {});
    println!("  move_node returned: {:?}", r.as_ref().map(|s| (s.renamed, s.copy.bytes)));
    println!("  source       {}: {}", src.display(), size(&src));
    println!("  destination  {}: {}", dst.display(), size(&dst));
    println!("  other job's  {}: {}", other.display(), size(&other));
    let got = fs::read(&dst).unwrap_or_default();
    let ok_prefix = got.len() <= data.len() && got[..] == data[..got.len()];
    if r.is_ok() && !src.exists() && got.len() < data.len() {
        println!(
            "RESULT P1a: CONFIRMED data loss: success reported, source deleted, destination has {} of {} bytes (prefix intact: {ok_prefix}); the rest went into the other job's file",
            got.len(),
            data.len()
        );
    } else {
        println!("RESULT P1a: not reproduced (r={:?})", r.err());
    }
    drop(trap);

    // ---- B: read handle reuse ------------------------------------------------------
    let public = dst_dir.join("public.txt");
    let secret = dst_dir.join("secret.key");
    fs::write(&public, b"public data\n").unwrap();
    fs::write(&secret, b"PRIVATE KEY MATERIAL\n").unwrap();
    root.kill_for_test();
    let mut ra = root.open_read(&bp(&public), &cx).unwrap();
    root.kill_for_test(); // the daemon dies
    let _rb = root.open_read(&bp(&secret), &cx).unwrap(); // another caller restarts it
    let mut buf = vec![0u8; 64];
    let n = ra.read_at(0, &mut buf).unwrap_or(0);
    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
    println!("\nP1b  handle opened on public.txt, daemon restarted, another caller opened secret.key");
    println!("  read through the public.txt handle: {:?}", text);
    if text.contains("PRIVATE") {
        println!("RESULT P1b: CONFIRMED a stale read handle silently reads ANOTHER file (wrong data copied, reported as success)");
    } else {
        println!("RESULT P1b: not reproduced");
    }
}
