//! A misbehaving daemon for P3: speaks the real framing (fs_root::proto) but
//! answers the way a daemon that hits an error, hangs, or dies would.
//! Mode in env FAKE_MODE.  Exits by itself after 20 s in every mode so no
//! process is left behind.
use std::io::{self, Write};
use std::time::Duration;

use fs_backend::DirEntry;
use fs_root::proto::*;
use fs_types::{FileKind, Stat};

fn reply(w: &mut impl Write, op: u8, id: u32, body: &[u8]) {
    let mut out = vec![op];
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(body);
    let _ = write_frame(w, &out);
}

fn error(w: &mut impl Write, id: u32, code: u32) {
    let mut body = Vec::new();
    put_u32(&mut body, code);
    put_blob(&mut body, b"fake error");
    put_blob(&mut body, b"");
    reply(w, OP_ERROR, id, &body);
}

fn main() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(20));
        std::process::exit(0);
    });
    let mode = std::env::var("FAKE_MODE").unwrap_or_default();
    let mut r = io::stdin().lock();
    let mut w = io::stdout().lock();
    loop {
        let f = match read_frame(&mut r) {
            Ok(f) => f,
            Err(_) => return,
        };
        let op = f[0];
        let id = u32::from_le_bytes([f[1], f[2], f[3], f[4]]);
        if op == OP_HELLO {
            if mode == "err_hello" {
                error(&mut w, id, 19);
                continue;
            }
            let mut b = Vec::new();
            put_u16(&mut b, PROTOCOL_VERSION);
            put_u32(&mut b, CHUNK as u32);
            reply(&mut w, OP_HELLO | 0x80, id, &b);
            continue;
        }
        match mode.as_str() {
            "list_err" if op == OP_LIST => {
                // one batch with more=1 (as a big directory sends), then the
                // listing fails (EIO from getdents) -> error frame.
                let mut b = Vec::new();
                put_u8(&mut b, 1);
                put_u32(&mut b, 1);
                let st = Stat { kind: FileKind::File, ..Default::default() };
                encode_entry(&mut b, &DirEntry::new(b"first".to_vec(), st));
                reply(&mut w, OP_LIST | 0x80, id, &b);
                error(&mut w, id, 20);
            }
            "hang" => loop {
                // e.g. the daemon is stuck in a syscall on a hung FUSE mount
                std::thread::sleep(Duration::from_secs(1));
            },
            "die_mid_write" if op == OP_OPEN_WRITE => {
                let mut b = Vec::new();
                put_u32(&mut b, 7);
                reply(&mut w, OP_OPEN_WRITE | 0x80, id, &b);
            }
            "die_mid_write" if op == OP_WRITE => {
                // half a reply frame, then the process dies
                let _ = w.write_all(&[9, 0, 0]);
                let _ = w.flush();
                std::process::exit(1);
            }
            "bad_id" => {
                let mut b = Vec::new();
                b.extend_from_slice(&[0u8; 96]);
                reply(&mut w, op | 0x80, id.wrapping_add(1), &b);
            }
            "err_hello" => error(&mut w, id, 19),
            _ => error(&mut w, id, 12),
        }
    }
}
