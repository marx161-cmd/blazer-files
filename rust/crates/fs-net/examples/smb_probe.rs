//! SMB read-throughput probe used to validate the TCP_NODELAY patch and read
//! chunk sizes.  Reads the credentials from
//! /home/comrade/.config/blazer-files/smb.env and never prints them.
//!
//! Run with: cargo run --release -p fs-net --example smb_probe

use std::io::Write;
use std::time::Instant;

use fs_types::{BPath, Caps, FsError};
use smb::{
    Client, ClientConfig, FileAccessMask, FileCreateArgs, GetLen, ReadAt, UncPath,
};

fn creds() -> (String, String) {
    let text = std::fs::read_to_string("/home/comrade/.config/blazer-files/smb.env")
        .expect("smb.env");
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
    let host = "100.108.8.60";
    let share = "comrade";
    let rel = "tmp_blazer_nettest/big.bin";
    let local = format!("/home/comrade/{rel}");
    let size: u64 = 128 * 1024 * 1024;

    std::fs::create_dir_all("/home/comrade/tmp_blazer_nettest").unwrap();
    if !std::path::Path::new(&local).exists() {
        let mut f = std::fs::File::create(&local).unwrap();
        let block: Vec<u8> = (0..1024 * 1024).map(|i| (i % 251) as u8).collect();
        for _ in 0..size / (1024 * 1024) {
            f.write_all(&block).unwrap();
        }
        f.sync_all().unwrap();
    }

    let (user, pass) = creds();
    let client = Client::new(ClientConfig::default());
    let root = UncPath::new(host).unwrap().with_share(share).unwrap();
    client.share_connect(&root, &user, pass).unwrap();
    let path = root.with_path(rel);

    for chunk in [64 * 1024usize, 1 << 20, 4 << 20, 8 << 20] {
        let file = client
            .create_file(
                &path,
                &FileCreateArgs::make_open_existing(
                    FileAccessMask::new().with_generic_read(true),
                ),
            )
            .unwrap()
            .unwrap_file();
        let len = file.get_len().unwrap();
        let mut buf = vec![0u8; chunk];
        let mut off = 0u64;
        let mut calls = 0u64;
        let t = Instant::now();
        while off < len {
            let n = file.read_at(&mut buf, off).unwrap();
            if n == 0 {
                break;
            }
            if buf[0] == 0xFF {
                eprintln!("unexpected byte");
            }
            off += n as u64;
            calls += 1;
        }
        let dt = t.elapsed().as_secs_f64();
        file.close().unwrap();
        println!(
            "chunk {:>8} KiB: {:>8.1} MiB/s, {:>6.0} calls, {:.2} ms/call",
            chunk / 1024,
            (off as f64 / (1024.0 * 1024.0)) / dt,
            calls as f64,
            dt * 1000.0 / calls.max(1) as f64
        );
    }
    let _ = (BPath::root(), Caps::empty(), FsError::not_supported());
}
