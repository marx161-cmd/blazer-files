//! Host copy of the root daemon, built into this workspace so the JNI tests
//! and the Gradle host build can start the daemon without touching the core
//! workspace.
//!
//! Note (review R24): the Gradle `cargoNdkArm64` task copies **this** binary
//! into the APK as `lib/arm64-v8a/libblazer_rootd.so`; `rust/crates/fs-root`'s
//! `blazer-rootd` is the same program built by the core workspace.  Keep the
//! two in step — both are ten lines around `fs_root::serve`.
//!
//! `serve` reads stdin on its own thread so that CANCEL (and the EOF that means
//! the app is gone) is obeyed in the middle of a long delete or listing
//! (review N1); that is why stdin is moved in rather than borrowed.

use std::io::{self, BufWriter};

fn main() {
    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    match fs_root::serve(io::stdin(), &mut writer) {
        Ok(()) => {}
        Err(e) => {
            eprintln!("blazer-rootd: {e}");
            std::process::exit(2);
        }
    }
}
