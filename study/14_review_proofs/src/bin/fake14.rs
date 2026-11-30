//! Misbehaving / instrumented daemons for the review-14 proofs.  Real framing
//! (fs_root::proto).  The mode is the program name: `fake14-<mode>`.  Every
//! instance exits by itself after 200 s so nothing is left behind.
//!
//!   shuffle      : every STAT is answered from its own thread after a random
//!                  0-20 ms delay, so replies arrive OUT OF ORDER.  The size in
//!                  the reply is fnv(path): a reply routed to the wrong request
//!                  is visible to the caller.
//!   logger       : logs every frame it receives (op, id, cancel target) to
//!                  $FAKE14_LOG/<pid>.log.  STAT ".../hang" is never answered,
//!                  ".../slow" after 400 ms, anything else at once (size fnv).
//!   close_stdout : answers HELLO, then closes its stdout but stays alive
//!                  (reading stdin until EOF).
//!   midframe     : answers HELLO; on the next request writes half a frame and
//!                  exits.
use std::io::{self, Write};
use std::os::fd::FromRawFd;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use fs_root::proto::*;
use fs_types::{FileKind, Stat};
use review14_proofs::{fnv, Rng};

fn reply(w: &Mutex<io::Stdout>, op: u8, id: u32, body: &[u8]) {
    let mut out = vec![op];
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(body);
    let mut g = w.lock().unwrap();
    let _ = write_frame(&mut *g, &out);
}

fn stat_body(path: &[u8]) -> Vec<u8> {
    let st = Stat { kind: FileKind::File, size: fnv(path), ..Default::default() };
    stat_record(&st).to_vec()
}

fn main() {
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(200));
        std::process::exit(0);
    });
    let argv0 = std::env::args().next().unwrap_or_default();
    let mode = argv0.rsplit('/').next().unwrap_or("").trim_start_matches("fake14-").to_string();
    let pid = std::process::id();
    let log = std::env::var("FAKE14_LOG").ok().map(|d| {
        Arc::new(Mutex::new(std::fs::File::create(format!("{d}/{pid}.log")).unwrap()))
    });
    let w = Arc::new(Mutex::new(io::stdout()));
    let mut r = io::stdin().lock();
    let mut rng = Rng(pid as u64 * 2654435761 + 1);
    let mut hello_done = false;
    loop {
        let f = match read_frame(&mut r) {
            Ok(f) => f,
            Err(_) => return,
        };
        let op = f[0];
        let id = u32::from_le_bytes([f[1], f[2], f[3], f[4]]);
        if let Some(l) = &log {
            let target = if op == OP_CANCEL && f.len() >= 9 {
                u32::from_le_bytes([f[5], f[6], f[7], f[8]]) as i64
            } else {
                -1
            };
            let path = if op == OP_STAT {
                Body::new(&f[5..]).blob().map(|b| String::from_utf8_lossy(b).into_owned()).unwrap_or_default()
            } else {
                String::new()
            };
            let _ = writeln!(l.lock().unwrap(), "{op:#04x} {id} {target} {path}");
        }
        if op == OP_HELLO {
            let mut b = Vec::new();
            put_u16(&mut b, PROTOCOL_VERSION);
            put_u32(&mut b, CHUNK as u32);
            reply(&w, OP_HELLO | 0x80, id, &b);
            hello_done = true;
            if mode == "close_stdout" {
                // Close fd 1 for real (not just Rust's handle), stay alive.
                drop(unsafe { std::fs::File::from_raw_fd(1) });
            }
            continue;
        }
        if !hello_done {
            continue;
        }
        if op == OP_CANCEL {
            continue; // never answered
        }
        let path: Vec<u8> = if op == OP_STAT {
            Body::new(&f[5..]).blob().map(|b| b.to_vec()).unwrap_or_default()
        } else {
            Vec::new()
        };
        match mode.as_str() {
            "shuffle" => {
                if op == OP_STAT {
                    let delay = rng.below(20);
                    let w = Arc::clone(&w);
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(delay));
                        reply(&w, OP_STAT | 0x80, id, &stat_body(&path));
                    });
                } else if op == OP_PING {
                    let mut b = Vec::new();
                    put_u32(&mut b, 0);
                    reply(&w, OP_PING | 0x80, id, &b);
                } else {
                    reply(&w, op | 0x80, id, &[]);
                }
            }
            "logger" => {
                if op == OP_STAT && path.ends_with(b"/hang") {
                    // never answered
                } else if op == OP_STAT && path.ends_with(b"/slow") {
                    let w = Arc::clone(&w);
                    std::thread::spawn(move || {
                        std::thread::sleep(Duration::from_millis(400));
                        reply(&w, OP_STAT | 0x80, id, &stat_body(&path));
                    });
                } else if op == OP_STAT {
                    reply(&w, OP_STAT | 0x80, id, &stat_body(&path));
                } else {
                    reply(&w, op | 0x80, id, &[]);
                }
            }
            "close_stdout" => {
                // stdout is gone; nothing can be answered.
            }
            "midframe" => {
                let mut g = w.lock().unwrap();
                let _ = g.write_all(&100u32.to_le_bytes());
                let _ = g.write_all(&[OP_STAT | 0x80, 0, 0, 0, 0, 1, 2, 3, 4, 5]);
                let _ = g.flush();
                std::process::exit(0);
            }
            _ => reply(&w, op | 0x80, id, &[]),
        }
    }
}
