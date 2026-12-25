//! `blazer-fast`: the knocking side as a command, for tests without the app
//! (phone: `/data/local/tmp/blazer-fast`).
//!
//!   blazer-fast send  HOST LOCAL_FILE REMOTE_PATH [--tailscale] [--port N] [--user U]
//!   blazer-fast fetch HOST REMOTE_PATH LOCAL_FILE [--tailscale] [--port N] [--user U]
//!
//! The local file of a fetch must not exist.  Prints one result line.

use std::time::Instant;

use fs_backend::CancelToken;
use fs_fast::client::Client;
use fs_fast::tls::Ctl;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 4 {
        eprintln!("usage: blazer-fast send|fetch HOST FROM TO [--tailscale] [--port N] [--user U]");
        std::process::exit(2);
    }
    let flag = |name: &str| args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned();
    let port = flag("--port").and_then(|p| p.parse().ok()).unwrap_or(fs_fast::KNOCK_PORT);
    let user = flag("--user");
    let mut c = Client::new(&args[1], port, user.as_deref());
    c.force_tailscale = args.iter().any(|a| a == "--tailscale");
    let cancel = CancelToken::new();
    let ctl = Ctl { cancel: Some(cancel.clone()), deadline: None, stall: fs_fast::STALL_TIMEOUT };
    let t = Instant::now();
    let r: Result<(u64, &'static str), String> = match args[0].as_str() {
        "send" => (|| {
            let mut f = std::fs::File::open(&args[2]).map_err(|e| e.to_string())?;
            let size = f.metadata().map_err(|e| e.to_string())?.len();
            let out = c.store(&args[3], size, &cancel, None).map_err(|e| e.to_string())?;
            let route = out.route;
            out.send_from(&mut f, &ctl, &mut |_| {}).map(|n| (n, route)).map_err(|e| e.to_string())
        })(),
        "fetch" => (|| {
            let inc = c.fetch(&args[2], 0, &cancel, None).map_err(|e| e.to_string())?;
            let route = inc.route;
            let f = std::fs::File::options().write(true).create_new(true).open(&args[3]).map_err(|e| e.to_string())?;
            let mut w = std::io::BufWriter::with_capacity(fs_fast::CHUNK, f);
            let n = inc.receive_into(&mut w, &ctl, &mut |_| {}).map_err(|e| e.to_string())?;
            let f = w.into_inner().map_err(|e| e.to_string())?;
            f.sync_all().map_err(|e| e.to_string())?;
            Ok((n, route))
        })(),
        other => Err(format!("unknown command {other}")),
    };
    let secs = t.elapsed().as_secs_f64();
    match r {
        Ok((n, route)) => {
            println!("ok {} route={route} bytes={n} secs={secs:.2} MB/s={:.1}", args[0], n as f64 / secs / 1e6);
        }
        Err(e) => {
            println!("error {}: {e}", args[0]);
            std::process::exit(1);
        }
    }
}
