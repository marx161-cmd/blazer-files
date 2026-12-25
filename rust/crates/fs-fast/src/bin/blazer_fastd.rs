//! `blazer-fastd`: the desktop end of Blazer Files' fast transfer.
//!
//! Normally started by systemd socket activation (`blazer-fastd.socket`,
//! `Accept=yes`, bound to the Tailscale interface): fd 3 is one knock
//! connection, the process serves that one file and exits.  With a listening
//! socket on fd 3 (`Accept=no`) it serves until 60 s pass without a knock.
//!
//! For tests: `blazer-fastd --listen 127.0.0.1:PORT [--any-peer]` (an accept
//! loop; `--any-peer` drops the Tailscale-only check).

use std::net::{TcpListener, TcpStream};
use std::os::fd::FromRawFd;
use std::time::Duration;

use fs_fast::server::{serve, ServeOpts};

fn listen_fd() -> Option<i32> {
    let pid: u32 = std::env::var("LISTEN_PID").ok()?.parse().ok()?;
    let n: u32 = std::env::var("LISTEN_FDS").ok()?.parse().ok()?;
    (pid == std::process::id() && n >= 1).then_some(3)
}

fn is_listening(fd: i32) -> bool {
    let mut v: libc::c_int = 0;
    let mut len = std::mem::size_of::<libc::c_int>() as libc::socklen_t;
    // SAFETY: fd 3 is ours (systemd passed it); plain getsockopt into an int.
    let r = unsafe {
        libc::getsockopt(fd, libc::SOL_SOCKET, libc::SO_ACCEPTCONN, &mut v as *mut _ as *mut libc::c_void, &mut len)
    };
    r == 0 && v != 0
}

fn accept_loop(l: TcpListener, opts: ServeOpts, idle_exit: Option<Duration>) {
    if idle_exit.is_some() {
        l.set_nonblocking(true).expect("nonblocking listener");
    }
    let mut last = std::time::Instant::now();
    loop {
        match l.accept() {
            Ok((s, _)) => {
                last = std::time::Instant::now();
                let _ = s.set_nonblocking(false);
                let opts = opts.clone();
                std::thread::spawn(move || serve(s, &opts));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if idle_exit.is_some_and(|d| last.elapsed() >= d) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => {
                fs_fast::log::line(&format!("accept: {e}"));
                std::thread::sleep(Duration::from_millis(200));
            }
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut opts = ServeOpts::from_env();
    if args.iter().any(|a| a == "--any-peer") {
        opts.require_tailscale = false;
    }
    if let Some(i) = args.iter().position(|a| a == "--listen") {
        let addr = args.get(i + 1).expect("--listen ADDR:PORT");
        let l = TcpListener::bind(addr).expect("bind");
        fs_fast::log::line(&format!("listening on {} (test mode, tailscale check {})", l.local_addr().unwrap(), opts.require_tailscale));
        accept_loop(l, opts, None);
        return;
    }
    let Some(fd) = listen_fd() else {
        eprintln!("blazer-fastd: no socket from systemd (LISTEN_FDS); for a test use --listen ADDR:PORT");
        std::process::exit(2);
    };
    if is_listening(fd) {
        // SAFETY: systemd handed us this listening socket as fd 3.
        let l = unsafe { TcpListener::from_raw_fd(fd) };
        accept_loop(l, opts, Some(Duration::from_secs(60)));
    } else {
        // SAFETY: systemd handed us this connected socket as fd 3 (Accept=yes).
        let s = unsafe { TcpStream::from_raw_fd(fd) };
        serve(s, &opts);
    }
}
