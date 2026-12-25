//! The data phase on an authenticated connection: the door side sends, the
//! connecting side receives.  Bytes go straight through in 1 MiB pieces (no
//! per-piece request or answer; KDE's `sendPayload` loop / `UploadJob`), then
//! the BLAKE3 of the content, then the receiver's one-line answer.

use std::io::{self, Read, Write};
use std::time::Instant;

use crate::tls::{self, Ctl, Tls};

impl Ctl {
    /// Cancel / deadline between pieces (stalls are seen inside the waits).
    pub fn poll(&self) -> io::Result<()> {
        self.check(Instant::now())
    }
}

/// Send exactly `len` bytes from `input`, then the BLAKE3, then wait for the
/// receiver's `OK` (it comes after the receiver checked and published).
pub fn send_content(
    tls: &mut Tls,
    input: &mut dyn Read,
    len: u64,
    ctl: &Ctl,
    prog: &mut dyn FnMut(u64),
) -> io::Result<u64> {
    let mut buf = vec![0u8; crate::CHUNK];
    let mut hasher = blake3::Hasher::new();
    let mut sent = 0u64;
    while sent < len {
        ctl.poll()?;
        let want = ((len - sent) as usize).min(buf.len());
        let n = match input.read(&mut buf[..want]) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("the source ended at {sent} of {len} bytes"),
                ))
            }
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        hasher.update(&buf[..n]);
        tls.write_all(&buf[..n], ctl)?;
        sent += n as u64;
        prog(n as u64);
    }
    tls.write_all(hasher.finalize().as_bytes(), ctl)?;
    let answer_ctl = Ctl { stall: crate::FINAL_ANSWER_TIMEOUT, ..ctl.clone() };
    let line = tls.read_line(4096, &answer_ctl)?;
    if line == "OK" {
        Ok(sent)
    } else {
        let msg = line.strip_prefix("ER ").unwrap_or(&line).to_string();
        Err(io::Error::other(format!("the receiver refused the file: {msg}")))
    }
}

/// Receive exactly `len` bytes into `out` and check the BLAKE3 that follows.
/// The caller publishes and then calls [`answer`].
pub fn receive_content(
    tls: &mut Tls,
    out: &mut dyn Write,
    len: u64,
    ctl: &Ctl,
    prog: &mut dyn FnMut(u64),
) -> io::Result<u64> {
    let mut buf = vec![0u8; crate::CHUNK];
    let mut hasher = blake3::Hasher::new();
    let mut got = 0u64;
    while got < len {
        ctl.poll()?;
        let want = ((len - got) as usize).min(buf.len());
        // Fill the whole piece before writing it (TLS hands out ~16 KiB records).
        let mut fill = 0usize;
        while fill < want {
            let n = tls.read_some(&mut buf[fill..want], ctl)?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!("the sender stopped at {} of {len} bytes", got + fill as u64),
                ));
            }
            fill += n;
        }
        hasher.update(&buf[..fill]);
        out.write_all(&buf[..fill]).map_err(|e| {
            if tls::is_cancelled(&e) {
                e
            } else {
                io::Error::new(e.kind(), format!("writing the received data: {e}"))
            }
        })?;
        got += fill as u64;
        prog(fill as u64);
    }
    let mut theirs = [0u8; 32];
    tls.read_exact(&mut theirs, ctl)?;
    if !crate::constant_time_eq(&theirs, hasher.finalize().as_bytes()) {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "content check failed (BLAKE3 differs)"));
    }
    Ok(got)
}

/// The receiver's last word, then a clean close.
pub fn answer(mut tls: Tls, result: Result<(), String>, ctl: &Ctl) {
    let line = match result {
        Ok(()) => "OK\n".to_string(),
        Err(m) => format!("ER {}\n", m.replace('\n', " ")),
    };
    let _ = tls.write_all(line.as_bytes(), ctl);
    tls.close(ctl);
}
