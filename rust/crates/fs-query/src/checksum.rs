//! BLAKE3 and SHA-256 checksums in a single pass over the file.

use std::io::Read;

use fs_backend::{Backend, OpCtx};
use fs_types::{BPath, FsError};
use sha2::Digest;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Algo {
    Blake3,
    Sha256,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Checksums {
    pub bytes: u64,
    pub blake3: Option<[u8; 32]>,
    pub sha256: Option<[u8; 32]>,
}

impl Checksums {
    pub fn blake3_hex(&self) -> Option<String> {
        self.blake3.map(hex)
    }

    pub fn sha256_hex(&self) -> Option<String> {
        self.sha256.map(hex)
    }
}

fn hex(bytes: [u8; 32]) -> String {
    let mut s = String::with_capacity(64);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Hash one regular file, feeding every requested algorithm from one read
/// stream.  Cancellation is checked between 1 MiB chunks.
pub fn checksum(
    backend: &dyn Backend,
    p: &BPath,
    algos: &[Algo],
    cx: &OpCtx<'_>,
) -> Result<Checksums, FsError> {
    cx.check()?;
    let want_blake3 = algos.contains(&Algo::Blake3);
    let want_sha256 = algos.contains(&Algo::Sha256);
    let mut out = Checksums::default();
    if !want_blake3 && !want_sha256 {
        return Ok(out);
    }

    let mut reader = backend.open_read(p, cx)?;
    let mut b3 = blake3::Hasher::new();
    let mut sha = sha2::Sha256::new();
    let mut buf = vec![0u8; 1024 * 1024];
    loop {
        cx.check()?;
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(FsError::from_io(&e, Some(p.clone()))),
        };
        if want_blake3 {
            b3.update(&buf[..n]);
        }
        if want_sha256 {
            sha.update(&buf[..n]);
        }
        out.bytes += n as u64;
    }
    if want_blake3 {
        out.blake3 = Some(*b3.finalize().as_bytes());
    }
    if want_sha256 {
        let d = sha.finalize();
        let mut a = [0u8; 32];
        a.copy_from_slice(&d);
        out.sha256 = Some(a);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_helper() {
        let mut a = [0u8; 32];
        a[0] = 0xab;
        a[31] = 0x01;
        let h = hex(a);
        assert_eq!(&h[..2], "ab");
        assert_eq!(&h[62..], "01");
        assert_eq!(h.len(), 64);
    }
}
