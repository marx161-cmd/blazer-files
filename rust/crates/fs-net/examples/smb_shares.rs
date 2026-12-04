//! Live check of the NDR32 srvsvc share listing against comrade's Samba.
//! Reads the credentials from /home/comrade/.config/blazer-files/smb.env and
//! never prints them.
//!
//! Run with: cargo run -p fs-net --example smb_shares [host]

use std::time::Duration;

fn creds() -> (String, String) {
    let text = std::fs::read_to_string("/home/comrade/.config/blazer-files/smb.env").expect("smb.env");
    let mut user = String::new();
    let mut pass = String::new();
    for line in text.lines() {
        if let Some(v) = line.strip_prefix("SMB_USER=") {
            user = v.trim().to_string();
        }
        if let Some(v) = line.strip_prefix("SMB_PASSWORD=") {
            pass = v.trim().to_string();
        }
    }
    (user, pass)
}

fn main() {
    let host = std::env::args().nth(1).unwrap_or_else(|| "100.108.8.60".into());
    let (user, pass) = creds();
    match fs_net::srvsvc::list_shares(&host, 445, &user, &pass, Duration::from_secs(5), Duration::from_secs(15)) {
        Ok(shares) => {
            for s in &shares {
                println!("{:<20} type=0x{:08x} disk={} remark={:?}", s.name, s.share_type, s.is_disk(), s.remark);
            }
        }
        Err(e) => {
            eprintln!("error: {e:?}");
            std::process::exit(1);
        }
    }
}
