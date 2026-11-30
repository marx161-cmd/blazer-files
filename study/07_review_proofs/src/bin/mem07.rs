//! Peak-RSS of whole operations (not just "open + read 4 bytes").
//! `mem07 gen <dir> <MiB>` once, then `mem07 run <op> <dir>` per process.
//! ops: extract-zip extract-tar extract-txz extract-gz copyout-zip copyout-txz
//!      pack-tarzst pack-zip list-bomb

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_archive::{ArchiveBackend, ArchiveFormat, ExtractConflict, PackCtx};
use fs_backend::{Backend, CancelToken, CopyOpts, Create, OpCtx, Preserve, WriteOpts};
use fs_local::LocalBackend;
use fs_types::{BPath, Location};

fn maxrss_mib() -> f64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    ru.ru_maxrss as f64 / 1024.0
}

fn bp(p: &Path) -> BPath {
    BPath::parse(p.to_string_lossy().as_bytes()).unwrap()
}

fn block(i: usize) -> Vec<u8> {
    // incompressible-ish so the compressed file is big too
    let mut x = (i as u64).wrapping_mul(0x9e3779b97f4a7c15) | 1;
    (0..(1 << 20)).map(|_| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x as u8 }).collect()
}

fn gen(dir: &Path, mib: usize) {
    std::fs::create_dir_all(dir).unwrap();
    let mut f = std::fs::File::create(dir.join("video.mp4")).unwrap();
    for i in 0..mib {
        f.write_all(&block(i)).unwrap();
    }
    drop(f);
    // zip
    let mut w = zip::ZipWriter::new(std::fs::File::create(dir.join("big.zip")).unwrap());
    w.start_file("video.mp4", zip::write::SimpleFileOptions::default().large_file(true)).unwrap();
    for i in 0..mib {
        w.write_all(&block(i)).unwrap();
    }
    w.finish().unwrap();
    // tar + tar.xz (xz via the system tool, streaming)
    let st = std::process::Command::new("tar")
        .arg("-C").arg(dir).arg("-cf").arg(dir.join("big.tar")).arg("video.mp4")
        .status().unwrap();
    assert!(st.success());
    let st = std::process::Command::new("sh")
        .arg("-c").arg(format!("xz -T4 -1 -c '{0}/big.tar' > '{0}/big.tar.xz'", dir.display()))
        .status().unwrap();
    assert!(st.success());
    // gzip bomb: 4 GiB of zeros (~4 MiB compressed)
    let mut e = flate2::write::GzEncoder::new(
        std::fs::File::create(dir.join("zeros.bin.gz")).unwrap(),
        flate2::Compression::best(),
    );
    let z = vec![0u8; 1 << 20];
    for _ in 0..4096 {
        e.write_all(&z).unwrap();
    }
    e.finish().unwrap();
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(&a[a.len() - 1]);
    if a[1] == "gen" {
        gen(&PathBuf::from(&a[2]), a[3].parse().unwrap());
        return;
    }
    let op = a[2].as_str();
    let local: Arc<dyn Backend> = Arc::new(LocalBackend::new());
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let out = dir.join(format!("out-{op}"));
    let _ = std::fs::create_dir_all(&out);
    let before = maxrss_mib();
    let t0 = std::time::Instant::now();
    let archive = |name: &str| {
        ArchiveBackend::new(Location::local_bytes(dir.join(name).to_string_lossy().as_bytes()).unwrap(), Arc::clone(&local))
    };
    let mut bytes = 0u64;
    match op {
        "extract-zip" | "extract-tar" | "extract-txz" | "extract-gz" => {
            let name = match op {
                "extract-zip" => "big.zip",
                "extract-tar" => "big.tar",
                "extract-txz" => "big.tar.xz",
                _ => "zeros.bin.gz",
            };
            let ab = archive(name);
            let mut ask = |_e: &fs_archive::ArchiveEntry| Ok(ExtractConflict::Skip);
            let mut control = || Ok(());
            let mut progress = |d: u64| bytes += d;
            let mut ctx = fs_archive::ExtractCtx { ask: &mut ask, control: &mut control, progress: &mut progress };
            let r = ab.extract(local.as_ref(), &bp(&out), &cx, &mut ctx);
            println!("{op}: {:?}", r.map(|s| (s.written, s.bytes)));
        }
        "copyout-zip" | "copyout-txz" => {
            let ab = archive(if op == "copyout-zip" { "big.zip" } else { "big.tar.xz" });
            let o = CopyOpts { preserve: Preserve::Basic, replace: false, fsync: true, follow_links: false, atomic_replace: true };
            let r = fs_backend::copy_node(&ab, &BPath::parse(b"/video.mp4").unwrap(), local.as_ref(), &bp(&out.join("video.mp4")), &o, &cx, &mut |d| bytes += d);
            println!("{op}: {:?}", r.map(|s| s.bytes));
        }
        "pack-tarzst" | "pack-zip" => {
            let (fmt, name) = if op == "pack-zip" { (ArchiveFormat::Zip, "o.zip") } else { (ArchiveFormat::TarZst, "o.tar.zst") };
            let mut w = local
                .open_write(&bp(&out.join(name)), WriteOpts { create: Create::Exclusive, truncate: false, append: false, mode: None }, &cx)
                .unwrap();
            let mut control = || Ok(());
            let mut progress = |d: u64| bytes += d;
            let mut pctx = PackCtx { control: &mut control, progress: &mut progress };
            let r = fs_archive::pack_to(&[(Arc::clone(&local), bp(&dir.join("video.mp4")))], w.as_mut(), fmt, None, &cx, &mut pctx);
            w.finish().unwrap();
            println!("{op}: {r:?}, out {} MiB", std::fs::metadata(out.join(name)).unwrap().len() >> 20);
        }
        "list-bomb" => {
            let ab = ArchiveBackend::new(
                Location::local_bytes(b"/home/comrade/builds/android/blazer-documentsui/study/07_review_proofs/crafted/bomb.zip").unwrap(),
                Arc::clone(&local),
            );
            let r = ab.entries(&cx);
            println!("{op}: {:?}", r.map(|v| v.iter().map(|e| e.link.as_ref().map(|l| l.len())).collect::<Vec<_>>()));
        }
        _ => panic!("op"),
    }
    println!(
        "{op}: {:.1} s, {} MiB moved, peak RSS {:.0} MiB (baseline {:.0})",
        t0.elapsed().as_secs_f64(),
        bytes >> 20,
        maxrss_mib(),
        before
    );
}
