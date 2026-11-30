//! C/D/E — fd-based attribute changes (N2), the type check before open (N7),
//! ownership inheritance (N9/R10).  Real daemon over the real client, as this
//! user; the "victim" files are this user's own, the evidence is a changed
//! mode / mtime / group on a file the operation never named.
//!
//! C1  set_attrs(symlink, follow=false, mode+mtime+gid): the target untouched?
//! C2  set_attrs(symlink, follow=true) refused; set_attrs(directory) applied.
//! C3  live swap file <-> symlink->victim at the final name, set_attrs loop 10 s.
//! D1  live swap regular file <-> FIFO at the name, open_read loop: any hang,
//!     any FIFO handed out?
//! D2  the same for open_write (Create::Never).
//! E1  inheritance on a new SYMLINK: the writer of the folder swaps the new
//!     link for a hard link to another file between symlinkat and the
//!     by-name open in apply_inherit (strict.rs:432-440): does that file get
//!     the folder's group (and, on the phone, its owner and SELinux label)?
//! E2  the same for a new DIRECTORY (mkdir): a directory renamed over the new
//!     empty one.
use std::io::{Read, Write};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use fs_backend::*;
use fs_root::RootBackend;
use fs_types::TimeSpec;
use review14_proofs::*;

const GID2: u32 = 39; // a secondary group of this user (video)

fn rootd() -> PathBuf {
    sibling("rootd")
}

fn set_mtime(p: &Path, secs: i64) {
    let _ = std::process::Command::new("touch").arg("-h").arg("-d").arg(format!("@{secs}")).arg(p).status();
}

fn show(p: &Path) -> String {
    let m = std::fs::symlink_metadata(p).unwrap();
    format!("mode {:o} mtime {} gid {}", m.permissions().mode() & 0o7777, m.mtime(), m.gid())
}

fn c1c2(work: &Path) {
    println!("C1  set_attrs on a symlink, follow=false");
    let d = fresh(work, "c1");
    let victim = d.join("victim");
    std::fs::write(&victim, b"v").unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o600)).unwrap();
    set_mtime(&victim, 1_000_000);
    let link = d.join("link");
    std::os::unix::fs::symlink(&victim, &link).unwrap();
    let before = show(&victim);
    let b = RootBackend::direct(rootd());
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let mut a = SetAttrs::default();
    a.mode = Some(0o644);
    a.gid = Some(GID2);
    a.mtime = Some(TimeSpec { sec: 2_000_000, nsec: 0 });
    let r = b.set_attrs(&bp(&link), &a, false, &cx);
    println!("  result {:?}", r.map_err(|e| e.to_string()));
    println!("  victim before: {before}\n  victim after:  {}\n  link after:    {}", show(&victim), show(&link));
    let ok = before == show(&victim);
    println!("RESULT C1: {}", if ok { "the target is untouched; owner and times went to the link itself" } else { "CONFIRMED: the target changed" });

    println!("\nC2  follow=true on a symlink; and a directory");
    let r = b.set_attrs(&bp(&link), &a, true, &cx);
    println!("  follow=true on a symlink: {:?}", r.map_err(|e| e.to_string()));
    let dir = d.join("dir");
    std::fs::create_dir(&dir).unwrap();
    let mut a2 = SetAttrs::default();
    a2.mode = Some(0o710);
    a2.gid = Some(GID2);
    a2.mtime = Some(TimeSpec { sec: 3_000_000, nsec: 0 });
    let r = b.set_attrs(&bp(&dir), &a2, false, &cx);
    println!("  directory: {:?} -> {}", r.map_err(|e| e.to_string()), show(&dir));
}

fn c3(work: &Path) {
    println!("\nC3  live swap at the final name (file <-> symlink to victim), set_attrs loop for 10 s");
    let d = fresh(work, "c3");
    let victim = d.join("victim");
    std::fs::write(&victim, b"v").unwrap();
    std::fs::set_permissions(&victim, std::fs::Permissions::from_mode(0o600)).unwrap();
    set_mtime(&victim, 1_000_000);
    let before = show(&victim);
    let dest = d.join("dest");
    std::fs::create_dir(&dest).unwrap();
    let name = dest.join(".blazer-tmp-x");
    let stop = Arc::new(AtomicBool::new(false));
    let swaps = Arc::new(AtomicUsize::new(0));
    let (st, sw, nm, vc, dd) = (stop.clone(), swaps.clone(), name.clone(), victim.clone(), dest.clone());
    let attacker = std::thread::spawn(move || {
        let f = dd.join("f");
        let l = dd.join("l");
        while !st.load(Ordering::Relaxed) {
            let _ = std::fs::write(&f, b"own");
            let _ = std::fs::rename(&f, &nm);
            let _ = std::os::unix::fs::symlink(&vc, &l);
            let _ = std::fs::rename(&l, &nm);
            sw.fetch_add(1, Ordering::Relaxed);
        }
    });
    let b = RootBackend::direct(rootd());
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let mut a = SetAttrs::default();
    a.mode = Some(0o644);
    a.gid = Some(GID2);
    a.mtime = Some(TimeSpec { sec: 2_000_000, nsec: 0 });
    let s = Instant::now();
    let mut calls = 0;
    let mut oks = 0;
    while s.elapsed() < Duration::from_secs(10) {
        calls += 1;
        if b.set_attrs(&bp(&name), &a, false, &cx).is_ok() {
            oks += 1;
        }
        if show(&victim) != before {
            break;
        }
    }
    stop.store(true, Ordering::Relaxed);
    attacker.join().unwrap();
    println!("  {calls} calls ({oks} ok), {} swaps; victim before: {before}; after: {}", swaps.load(Ordering::Relaxed), show(&victim));
    println!("RESULT C3: {}", if show(&victim) == before { "not reproduced (N2 fixed for chmod/chown/utimens)" } else { "CONFIRMED: the victim changed" });
}

fn d_fifo(work: &Path, write: bool) {
    let tag = if write { "D2" } else { "D1" };
    println!("\n{tag}  live swap regular file <-> FIFO at the name, {} loop for 8 s", if write { "open_write" } else { "open_read" });
    let d = fresh(work, if write { "d2" } else { "d1" });
    let reg = d.join("reg");
    let fifo = d.join("fifo");
    let n = d.join("n");
    std::fs::write(&reg, b"REGULAR").unwrap();
    std::process::Command::new("mkfifo").arg(&fifo).status().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let (st, r2, f2, n2) = (stop.clone(), reg.clone(), fifo.clone(), n.clone());
    let attacker = std::thread::spawn(move || {
        while !st.load(Ordering::Relaxed) {
            let _ = std::fs::rename(&r2, &n2);
            let _ = std::fs::rename(&n2, &r2);
            let _ = std::fs::rename(&f2, &n2);
            let _ = std::fs::rename(&n2, &f2);
        }
    });
    let b = RootBackend::direct(rootd());
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let (mut ok_reg, mut refused, mut notfound, mut other, mut bad) = (0, 0, 0, 0, 0);
    let mut worst = Duration::ZERO;
    let mut samples = Vec::new();
    let s = Instant::now();
    while s.elapsed() < Duration::from_secs(8) {
        let c = Instant::now();
        let r: Result<(), fs_types::FsError> = if write {
            b.open_write(&bp(&n), WriteOpts { create: Create::Never, truncate: false, append: false, mode: None }, &cx)
                .map(|h| drop(h))
        } else {
            b.open_read(&bp(&n), &cx).and_then(|mut h| {
                let mut buf = [0u8; 16];
                let k = h.read(&mut buf).unwrap_or(0);
                if &buf[..k] != b"REGULAR" {
                    bad += 1;
                }
                Ok(())
            })
        };
        worst = worst.max(c.elapsed());
        match r {
            Ok(()) => ok_reg += 1,
            Err(e) => {
                let m = e.to_string();
                if m.contains("refusing") {
                    refused += 1;
                } else if matches!(e.kind, fs_types::FsErrorKind::NotFound) {
                    notfound += 1;
                } else {
                    other += 1;
                    if samples.len() < 3 {
                        samples.push(m);
                    }
                }
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    attacker.join().unwrap();
    println!(
        "  opened the regular file {ok_reg} | refused (FIFO) {refused} | not found {notfound} | other {other} {:?} | wrong content {bad} | slowest call {:.1} ms",
        samples,
        worst.as_secs_f64() * 1000.0
    );
    println!(
        "RESULT {tag}: {}",
        if worst < Duration::from_secs(1) && bad == 0 { "no call blocked, no FIFO was handed out" } else { "CONFIRMED: a FIFO blocked or was handed out" }
    );
}

fn e1(work: &Path) {
    println!("\nE1  new symlink in a folder whose writer swaps it for a hard link to another file (15 s max)");
    let d = fresh(work, "e1");
    let p = d.join("folder");
    std::fs::create_dir(&p).unwrap();
    std::os::unix::fs::chown(&p, None, Some(GID2)).unwrap();
    let victim = d.join("victim");
    std::fs::write(&victim, b"not the link").unwrap();
    let before = show(&victim);
    let ln = p.join("ln");
    let stop = Arc::new(AtomicBool::new(false));
    let swaps = Arc::new(AtomicUsize::new(0));
    let (st, sw, l2, v2, h2) = (stop.clone(), swaps.clone(), ln.clone(), victim.clone(), p.join(".h"));
    let attacker = std::thread::spawn(move || {
        while !st.load(Ordering::Relaxed) {
            if let Ok(m) = std::fs::symlink_metadata(&l2) {
                if m.file_type().is_symlink() {
                    let _ = std::fs::hard_link(&v2, &h2);
                    if std::fs::rename(&h2, &l2).is_ok() {
                        sw.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
    });
    let b = RootBackend::direct(rootd());
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let s = Instant::now();
    let mut calls = 0;
    while s.elapsed() < Duration::from_secs(15) && show(&victim) == before {
        let _ = std::fs::remove_file(&ln);
        calls += 1;
        let _ = b.symlink(b"some-target", &bp(&ln), &cx);
        std::thread::sleep(Duration::from_micros(200));
    }
    stop.store(true, Ordering::Relaxed);
    attacker.join().unwrap();
    println!(
        "  {calls} symlink calls, {} swaps won; victim before: {before}; after: {}",
        swaps.load(Ordering::Relaxed),
        show(&victim)
    );
    println!(
        "RESULT E1: {}",
        if show(&victim) != before { "CONFIRMED: a file the daemon never created took the folder's group (on the phone also its owner and SELinux label)" } else { "not reproduced in this run" }
    );
}

fn e2(work: &Path) {
    println!("\nE2  new directory in a folder whose writer renames another directory over it (15 s max)");
    let d = fresh(work, "e2");
    let p = d.join("folder");
    std::fs::create_dir(&p).unwrap();
    std::os::unix::fs::chown(&p, None, Some(GID2)).unwrap();
    let vdir = d.join("victimdir");
    std::fs::create_dir(&vdir).unwrap();
    std::fs::write(vdir.join("inside"), b"x").unwrap();
    let vino = std::fs::metadata(&vdir).unwrap().ino();
    let before = show(&vdir);
    let nd = p.join("nd");
    let stop = Arc::new(AtomicBool::new(false));
    let swaps = Arc::new(AtomicUsize::new(0));
    let (st, sw, n2, v2) = (stop.clone(), swaps.clone(), nd.clone(), vdir.clone());
    let attacker = std::thread::spawn(move || {
        while !st.load(Ordering::Relaxed) {
            if let Ok(m) = std::fs::symlink_metadata(&n2) {
                if m.is_dir() && m.ino() != vino && std::fs::rename(&v2, &n2).is_ok() {
                    sw.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    });
    let b = RootBackend::direct(rootd());
    let t = CancelToken::new();
    let cx = OpCtx::new(&t);
    let s = Instant::now();
    let mut calls = 0;
    let mut after = before.clone();
    while s.elapsed() < Duration::from_secs(15) {
        calls += 1;
        let _ = b.mkdir(&bp(&nd), Some(0o755), &cx);
        std::thread::sleep(Duration::from_micros(300));
        // put the victim back, or remove the new empty dir
        if let Ok(m) = std::fs::symlink_metadata(&nd) {
            if m.ino() == vino {
                after = show(&nd);
                let _ = std::fs::rename(&nd, &vdir);
                if after != before {
                    break;
                }
            } else {
                let _ = std::fs::remove_dir(&nd);
            }
        }
    }
    stop.store(true, Ordering::Relaxed);
    attacker.join().unwrap();
    if std::fs::symlink_metadata(&vdir).is_err() {
        let _ = std::fs::rename(&nd, &vdir);
    }
    println!(
        "  {calls} mkdir calls, {} swaps won; victim dir before: {before}; after: {}",
        swaps.load(Ordering::Relaxed),
        show(&vdir)
    );
    println!(
        "RESULT E2: {}",
        if show(&vdir) != before { "CONFIRMED: an existing directory renamed in took the folder's group (owner/label on the phone)" } else { "not reproduced in this run" }
    );
}

fn main() {
    let work = PathBuf::from(std::env::args().nth(1).expect("work dir"));
    let only = std::env::args().nth(2).unwrap_or_default();
    let run = |k: &str| only.is_empty() || only.split(',').any(|o| o == k);
    if run("c1") { c1c2(&work); }
    if run("c3") { c3(&work); }
    if run("d1") { d_fifo(&work, false); }
    if run("d2") { d_fifo(&work, true); }
    if run("e1") { e1(&work); }
    if run("e2") { e2(&work); }
    let _ = std::io::stdout().flush();
}
