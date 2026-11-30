//! A misbehaving daemon for the review-12 proofs.  Real framing (fs_root::proto).
//! Mode in env FAKE_MODE.  Exits by itself after 200 s so nothing is left behind.
//!   hang        : answers HELLO, then never answers anything
//!   die_on_open : OPEN_READ -> handle 42, then the process exits (a crash right
//!                 after the reply).  STAT -> a file record.  READ of any handle ->
//!                 "DATA FROM ANOTHER DAEMON INSTANCE".
use std::io::{self, Write};
use std::time::Duration;

use fs_root::proto::*;
use fs_types::{FileKind, Stat};

fn reply(w: &mut impl Write, op: u8, id: u32, body: &[u8]) {
    let mut out = vec![op];
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(body);
    let _ = write_frame(w, &out);
}

fn main() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(200));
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
            let mut b = Vec::new();
            put_u16(&mut b, PROTOCOL_VERSION);
            put_u32(&mut b, CHUNK as u32);
            reply(&mut w, OP_HELLO | 0x80, id, &b);
            continue;
        }
        match mode.as_str() {
            "hang" => loop {
                std::thread::sleep(Duration::from_secs(1));
            },
            "hang_read" => match op {
                OP_OPEN_READ => {
                    let mut b = Vec::new();
                    put_u32(&mut b, 7);
                    reply(&mut w, OP_OPEN_READ | 0x80, id, &b);
                }
                OP_STAT => {
                    let st = Stat { kind: FileKind::File, size: 1 << 20, ..Default::default() };
                    reply(&mut w, OP_STAT | 0x80, id, &stat_record(&st));
                }
                OP_READ => loop {
                    std::thread::sleep(Duration::from_secs(1));
                },
                _ => reply(&mut w, op | 0x80, id, &[]),
            },
            "die_on_open" => match op {
                OP_OPEN_READ => {
                    let mut b = Vec::new();
                    put_u32(&mut b, 42);
                    reply(&mut w, OP_OPEN_READ | 0x80, id, &b);
                    std::process::exit(0);
                }
                OP_STAT => {
                    let st = Stat { kind: FileKind::File, size: 12, ..Default::default() };
                    reply(&mut w, OP_STAT | 0x80, id, &stat_record(&st));
                }
                OP_READ => {
                    reply(&mut w, OP_READ | 0x80, id, b"DATA FROM ANOTHER DAEMON INSTANCE");
                }
                _ => {
                    reply(&mut w, op | 0x80, id, &[]);
                }
            },
            _ => reply(&mut w, op | 0x80, id, &[]),
        }
    }
}
