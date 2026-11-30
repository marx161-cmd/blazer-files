//! Memory proofs.  `mem gen <kind> <dir> <MiB>` writes a crafted archive;
//! `mem run <kind> <dir>` performs the operation and prints peak RSS.
//! Generation and measurement are separate processes so peak RSS is clean.

use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use fs_archive::{ArchiveBackend, ArchiveFormat};
use fs_backend::{Backend, CancelToken, OpCtx};
use fs_local::LocalBackend;
use fs_types::{BPath, Location};

fn maxrss_mib() -> f64 {
    let mut ru: libc::rusage = unsafe { std::mem::zeroed() };
    unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut ru) };
    ru.ru_maxrss as f64 / 1024.0
}

fn loc(p: &Path) -> Location {
    Location::local_bytes(p.to_string_lossy().as_bytes()).unwrap()
}

fn gen(kind: &str, dir: &Path, mib: usize) {
    std::fs::create_dir_all(dir).unwrap();
    let zeros = vec![0u8; 1 << 20];
    match kind {
        "zip" => {
            let mut w = zip::ZipWriter::new(std::fs::File::create(dir.join("big.zip")).unwrap());
            let o = zip::write::SimpleFileOptions::default().large_file(true);
            w.start_file("video.mp4", o).unwrap();
            for _ in 0..mib { w.write_all(&zeros).unwrap(); }
            w.start_file("tiny.txt", o).unwrap();
            w.write_all(b"hi").unwrap();
            w.finish().unwrap();
        }
        "tar" | "txz" => {
            let mut b = tar::Builder::new(Vec::new());
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o644);
            h.set_size((mib as u64) << 20);
            let big: Vec<u8> = vec![0u8; mib << 20];
            b.append_data(&mut h, "video.mp4", &big[..]).unwrap();
            let mut h = tar::Header::new_gnu();
            h.set_mode(0o644);
            h.set_size(2);
            b.append_data(&mut h, "tiny.txt", &b"hi"[..]).unwrap();
            let bytes = b.into_inner().unwrap();
            if kind == "tar" {
                std::fs::write(dir.join("big.tar"), bytes).unwrap();
            } else {
                let mut out = Vec::new();
                lzma_rs::xz_compress(&mut std::io::Cursor::new(bytes), &mut out).unwrap();
                std::fs::write(dir.join("big.tar.xz"), out).unwrap();
            }
        }
        "symbomb" => {
            // A zip "symlink" whose link target decompresses to <mib> MiB.
            // start_file with S_IFLNK in the unix mode: deflated, ~1000:1.
            let mut w = zip::ZipWriter::new(std::fs::File::create(dir.join("bomb.zip")).unwrap());
            let o = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Deflated)
                .unix_permissions(0o120777)
                .large_file(true);
            w.start_file("innocent_link", o).unwrap();
            for _ in 0..mib { w.write_all(&zeros).unwrap(); }
            w.finish().unwrap();
            // Patch the central directory: made-by = unix, external attrs = S_IFLNK|0777.
            let p = dir.join("bomb.zip");
            let mut d = std::fs::read(&p).unwrap();
            let cd = d.windows(4).rposition(|w| w == b"PK\x01\x02").unwrap();
            d[cd + 5] = 3;
            d[cd + 38..cd + 42].copy_from_slice(&((0o120777u32) << 16).to_le_bytes());
            std::fs::write(&p, d).unwrap();
        }
        "declared" => {
            // One tiny zip64 entry whose central directory claims 1 TiB.
            let p = dir.join("declared.zip");
            let mut w = zip::ZipWriter::new(std::fs::File::create(&p).unwrap());
            let o = zip::write::SimpleFileOptions::default()
                .compression_method(zip::CompressionMethod::Stored)
                .large_file(true);
            w.start_file("x.bin", o).unwrap();
            w.write_all(b"tiny").unwrap();
            w.finish().unwrap();
            let mut d = std::fs::read(&p).unwrap();
            let cd = d.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
            let name_len = u16::from_le_bytes([d[cd + 28], d[cd + 29]]) as usize;
            let extra_len = u16::from_le_bytes([d[cd + 30], d[cd + 31]]) as usize;
            let mut e = cd + 46 + name_len;
            let end = e + extra_len;
            let mut patched = false;
            while e + 4 <= end {
                let tag = u16::from_le_bytes([d[e], d[e + 1]]);
                let len = u16::from_le_bytes([d[e + 2], d[e + 3]]) as usize;
                if tag == 1 {
                    // the uncompressed size is the first u64 when present
                    let csz = u32::from_le_bytes(d[cd + 24..cd + 28].try_into().unwrap());
                    assert_eq!(csz, 0xFFFF_FFFF, "zip64 sizes expected");
                    d[e + 4..e + 12].copy_from_slice(&(1u64 << 40).to_le_bytes());
                    patched = true;
                }
                e += 4 + len;
            }
            assert!(patched, "zip64 extra not found");
            std::fs::write(&p, d).unwrap();
        }
        "packsrc" => {
            let mut f = std::fs::File::create(dir.join("video.mp4")).unwrap();
            for i in 0..mib {
                let block: Vec<u8> = (0..(1 << 20)).map(|j: usize| ((i * 31 + j * 7) % 251) as u8).collect();
                f.write_all(&block).unwrap();
            }
        }
        _ => panic!("unknown kind"),
    }
}

fn run(kind: &str, dir: &Path) {
    let local: Arc<dyn Backend> = Arc::new(LocalBackend::new());
    let token = CancelToken::new();
    let cx = OpCtx::new(&token);
    let (file, entry): (PathBuf, &[u8]) = match kind {
        "zip" => (dir.join("big.zip"), b"/video.mp4"),
        "tar" => (dir.join("big.tar"), b"/video.mp4"),
        "txz" => (dir.join("big.tar.xz"), b"/tiny.txt"),
        "symbomb" => (dir.join("bomb.zip"), b""),
        "declared" => (dir.join("declared.zip"), b"/x.bin"),
        "packsrc" => {
            let src = BPath::parse(dir.join("video.mp4").to_string_lossy().as_bytes()).unwrap();
            let out = BPath::parse(dir.join("out.tar.zst").to_string_lossy().as_bytes()).unwrap();
            let before = maxrss_mib();
            let bytes = ArchiveBackend::pack(&[(Arc::clone(&local), src)], &out, ArchiveFormat::TarZst, &cx, &mut |_| {}).unwrap();
            println!("pack tar.zst: output {} MiB in memory, peak RSS {:.0} MiB (before {:.0})", bytes.len() >> 20, maxrss_mib(), before);
            return;
        }
        _ => panic!(),
    };
    let ab = ArchiveBackend::new(loc(&file), Arc::clone(&local));
    let before = maxrss_mib();
    let entries = ab.entries(&cx);
    println!("{kind}: entries() -> {:?} items, peak RSS {:.0} MiB (before {:.0})",
        entries.as_ref().map(|e| e.len()), maxrss_mib(), before);
    if entry.is_empty() {
        return;
    }
    let st = ab.stat(&BPath::parse(entry).unwrap(), false, &cx).unwrap();
    println!("{kind}: declared size of {} = {}", String::from_utf8_lossy(entry), st.size);
    let mut h = ab.open_read(&BPath::parse(entry).unwrap(), &cx).unwrap();
    let mut buf = [0u8; 4];
    let n = h.read_at(0, &mut buf).unwrap();
    println!("{kind}: open_read + read {n} bytes of {}: peak RSS {:.0} MiB", String::from_utf8_lossy(entry), maxrss_mib());
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(&a[3]);
    match a[1].as_str() {
        "gen" => gen(&a[2], &dir, a.get(4).map(|s| s.parse().unwrap()).unwrap_or(1)),
        "run" => run(&a[2], &dir),
        _ => panic!(),
    }
}
