//! Byte-for-byte the shipped daemon's main (android/rust-jni/src/bin/blazer_rootd.rs).
use std::io::{self, BufWriter};
fn main() {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = BufWriter::new(stdout.lock());
    if fs_root::serve(&mut reader, &mut writer).is_err() {
        std::process::exit(2);
    }
}
