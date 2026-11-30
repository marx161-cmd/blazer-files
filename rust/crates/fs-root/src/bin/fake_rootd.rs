//! A deliberately misbehaving daemon for the client's timeout and framing
//! tests.  It is a test fixture only: Gradle copies `blazer-rootd`, never this.
//!
//! The mode comes from `FAKE_MODE` or from the program's own file name
//! (`fake-rootd-<mode>`, the form the tests use so parallel tests cannot race on
//! one process-wide env var):
//!
//! `FAKE_MODE`:
//!   hang        — reads frames, never answers
//!   bad_id      — answers HELLO, then replies with a wrong id
//!   list_err    — answers HELLO, then sends one list batch, then an error frame
//!   err_hello   — answers HELLO with an error
//!   wrong_hello — answers HELLO with an older protocol version (review 3a F3:
//!                 a v3 daemon must be refused loudly, never parsed as v4)
//!   cancel_aware — HELLO and every request after the first are answered; the
//!                  first request is held until an OP_CANCEL for its id, which
//!                  it answers as Interrupted (review N8: a request that is
//!                  abandoned must not take the session down)
//!   close_stdout — answers HELLO, closes stdout and stays alive reading stdin
//!                  (review 14, S4: a live child with a dead pipe)
//!   logger      — logs every received frame to `$FAKE_ROOTD_LOG/<pid>.log`,
//!                  answers HELLO and any request, but never answers a request
//!                  whose path ends in `/hang` (review 14, S1: a stale waiter
//!                  must not send OP_CANCEL to a new session)

use std::io::{Read, Write};

use fs_root::proto::*;

/// `FAKE_MODE`, or the suffix of a program name like `fake-rootd-hang`.
fn mode() -> String {
    if let Ok(m) = std::env::var("FAKE_MODE") {
        if !m.is_empty() {
            return m;
        }
    }
    let arg0 = std::env::args().next().unwrap_or_default();
    match arg0.rfind("fake-rootd-") {
        Some(pos) => arg0[pos + "fake-rootd-".len()..].to_string(),
        None => String::new(),
    }
}

fn main() {
    let mode = mode();
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut input = stdin.lock();
    let mut out = stdout.lock();

    if mode == "cancel_aware" {
        return cancel_aware(&mut input, &mut out);
    }
    if mode == "logger" {
        return logger(&mut input, &mut out);
    }
    if mode == "close_stdout" {
        return close_stdout(&mut input, &mut out);
    }

    let reply = |out: &mut std::io::StdoutLock<'_>, op: u8, id: u32, body: &[u8]| {
        let mut b = Vec::new();
        put_u8(&mut b, op);
        put_u32(&mut b, id);
        b.extend_from_slice(body);
        let _ = write_frame(out, &b);
    };

    loop {
        let frame = match read_frame(&mut input) {
            Ok(f) => f,
            Err(_) => return,
        };
        if frame.len() < 5 {
            return;
        }
        let op = frame[0];
        let id = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
        match mode.as_str() {
            "hang" => {
                // Read and ignore; never answer.
                if op == OP_BYE {
                    return;
                }
            }
            "bad_id" => {
                if op == OP_HELLO {
                    let mut b = Vec::new();
                    put_u16(&mut b, PROTOCOL_VERSION);
                    put_u32(&mut b, CHUNK as u32);
                    reply(&mut out, OP_HELLO | 0x80, id, &b);
                } else {
                    let mut b = Vec::new();
                    put_blob(&mut b, b"/");
                    reply(&mut out, OP_STAT | 0x80, id.wrapping_add(7), &b);
                }
            }
            "list_err" => {
                if op == OP_HELLO {
                    let mut b = Vec::new();
                    put_u16(&mut b, PROTOCOL_VERSION);
                    put_u32(&mut b, CHUNK as u32);
                    reply(&mut out, OP_HELLO | 0x80, id, &b);
                } else if op == OP_LIST {
                    let mut b = Vec::new();
                    put_u8(&mut b, 1); // more
                    put_u32(&mut b, 0); // count 0
                    reply(&mut out, OP_LIST | 0x80, id, &b);
                    let mut e = Vec::new();
                    put_u32(&mut e, 20);
                    put_blob(&mut e, b"fake error");
                    put_blob(&mut e, b"/tmp");
                    reply(&mut out, OP_ERROR, id, &e);
                    return;
                } else {
                    let mut b = Vec::new();
                    put_u8(&mut b, 1);
                    put_u32(&mut b, 0);
                    reply(&mut out, OP_LIST | 0x80, id, &b);
                }
            }
            "err_hello" => {
                let mut e = Vec::new();
                put_u32(&mut e, 19);
                put_blob(&mut e, b"fake error");
                put_blob(&mut e, b"");
                reply(&mut out, OP_ERROR, id, &e);
                if op == OP_BYE {
                    return;
                }
            }
            // Review 3a F3: a daemon built from an older tree speaks an older
            // protocol.  The opcode set changed in v4, so a v4 client that kept
            // using such a session would send `OP_WRITE_AT` frames a v3 daemon
            // reads as `OP_WRITE` data — offset bytes written into the file.
            // The handshake must refuse it and tear the session down.
            "wrong_hello" => {
                if op == OP_HELLO {
                    let mut b = Vec::new();
                    put_u16(&mut b, PROTOCOL_VERSION - 1);
                    put_u32(&mut b, CHUNK as u32);
                    reply(&mut out, OP_HELLO | 0x80, id, &b);
                    continue;
                }
                // Refused the handshake: nothing after it is answered.
                if op == OP_BYE {
                    return;
                }
            }
            _ => return,
        }
    }
}

/// Holds the first request (after HELLO) until somebody cancels it, and answers
/// every later request at once.  A client that abandons the held request by id
/// keeps the session; one that tears the session down gets a new fake, whose
/// first request would hang too.
fn cancel_aware(input: &mut impl std::io::Read, out: &mut impl Write) {    let mut held: Option<u32> = None;
    let mut held_once = false;
    let reply = |out: &mut dyn Write, op: u8, id: u32, body: &[u8]| {
        let mut b = Vec::new();
        put_u8(&mut b, op);
        put_u32(&mut b, id);
        b.extend_from_slice(body);
        let _ = write_frame(out, &b);
    };
    loop {
        let frame = match read_frame(input) {
            Ok(f) => f,
            Err(_) => return,
        };
        if frame.len() < 5 {
            return;
        }
        let op = frame[0];
        let id = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
        if op == OP_BYE {
            return;
        }
        if op == OP_CANCEL {
            let mut b = Body::new(&frame[5..]);
            let target = b.u32().unwrap_or(u32::MAX);
            if held == Some(target) {
                let mut e = Vec::new();
                put_u32(&mut e, fs_types::FsErrorKind::Interrupted.code() as u32);
                put_blob(&mut e, b"cancelled");
                put_blob(&mut e, b"");
                reply(out, OP_ERROR, target, &e);
                held = None;
            }
            continue;
        }
        if op == OP_HELLO {
            let mut b = Vec::new();
            put_u16(&mut b, PROTOCOL_VERSION);
            put_u32(&mut b, CHUNK as u32);
            reply(out, OP_HELLO | 0x80, id, &b);
            continue;
        }
        if held.is_none() && !held_once {
            // The first real request is held until it is cancelled.
            held = Some(id);
            held_once = true;
            continue;
        }
        match op {
            OP_STAT => reply(out, OP_STAT | 0x80, id, &[0u8; 96]),
            OP_PING => {
                let mut b = Vec::new();
                put_u32(&mut b, 0);
                reply(out, OP_PING | 0x80, id, &b);
            }
            _ => reply(out, op | 0x80, id, &[]),
        }
    }
}

/// Answers HELLO, then closes its own stdout and stays alive on stdin.  The
/// client's reader ends while the child is still running: the session must be
/// recognised as dead and restarted, not waited on (review 14, S4).
fn close_stdout(input: &mut impl Read, out: &mut impl Write) {
    let reply = |out: &mut dyn Write, op: u8, id: u32, body: &[u8]| {
        let mut b = Vec::new();
        put_u8(&mut b, op);
        put_u32(&mut b, id);
        b.extend_from_slice(body);
        let _ = write_frame(out, &b);
    };
    loop {
        let frame = match read_frame(input) {
            Ok(f) => f,
            Err(_) => return,
        };
        if frame.len() < 5 {
            return;
        }
        let op = frame[0];
        let id = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
        if op == OP_HELLO {
            let mut b = Vec::new();
            put_u16(&mut b, PROTOCOL_VERSION);
            put_u32(&mut b, CHUNK as u32);
            reply(out, OP_HELLO | 0x80, id, &b);
            // The daemon keeps running, but its output is gone.
            out.flush().ok();
            let fd = unsafe { <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(1) };
            drop(fd);
            return drain(input);
        }
    }
}

/// Reads and ignores the rest of stdin, so the process stays alive.
fn drain(input: &mut impl Read) {
    let mut buf = [0u8; 4096];
    while matches!(input.read(&mut buf), Ok(n) if n > 0) {}
}

/// Logs every received frame to `<dir of argv[0]>/<pid>.log` and answers HELLO
/// and requests, except a request whose path ends in `/hang`, which it never
/// answers.  Lets a test see exactly which ids a session was told to cancel
/// (review 14, S1).  The log lives next to the program-name symlink, not in a
/// process-wide environment variable, so parallel tests never mix up logs.
fn logger(input: &mut impl Read, out: &mut impl Write) {
    let arg0 = std::env::args().next().unwrap_or_default();
    let logdir = std::path::Path::new(&arg0)
        .parent()
        .map(|p| p.to_path_buf())
        .unwrap_or_default();
    let log_path = logdir.join(format!("{}.log", std::process::id()));
    let reply = |out: &mut dyn Write, op: u8, id: u32, body: &[u8]| {
        let mut b = Vec::new();
        put_u8(&mut b, op);
        put_u32(&mut b, id);
        b.extend_from_slice(body);
        let _ = write_frame(out, &b);
    };
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open(&log_path).ok();
    loop {
        let frame = match read_frame(input) {
            Ok(f) => f,
            Err(_) => return,
        };
        if frame.len() < 5 {
            return;
        }
        let op = frame[0];
        let id = u32::from_le_bytes([frame[1], frame[2], frame[3], frame[4]]);
        if let Some(f) = log.as_mut() {
            use std::io::Write as _;
            let _ = writeln!(f, "{op:02x} {id}");
            let _ = f.flush();
        }
        if op == OP_BYE {
            return;
        }
        if op == OP_CANCEL {
            continue;
        }
        if op == OP_HELLO {
            let mut b = Vec::new();
            put_u16(&mut b, PROTOCOL_VERSION);
            put_u32(&mut b, CHUNK as u32);
            reply(out, OP_HELLO | 0x80, id, &b);
            continue;
        }
        let mut body = Body::new(&frame[5..]);
        let path = body.blob().map(|s| s.to_vec()).unwrap_or_default();
        let text = String::from_utf8_lossy(&path);
        if text.ends_with("/hang") {
            continue;
        }
        if text.ends_with("/slow") {
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        match op {
            OP_STAT => reply(out, OP_STAT | 0x80, id, &[0u8; 96]),
            OP_PING => {
                let mut b = Vec::new();
                put_u32(&mut b, 0);
                reply(out, OP_PING | 0x80, id, &b);
            }
            _ => reply(out, op | 0x80, id, &[]),
        }
    }
}
