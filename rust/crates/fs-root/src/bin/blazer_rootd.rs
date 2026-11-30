//! `blazer-rootd`: the root daemon.
//!
//! Reads length-framed requests on stdin and answers on stdout; exits when
//! stdin closes.  It opens no socket and listens on nothing, and no path is
//! ever handed to a shell.
//!
//! `serve` reads stdin on its own thread so that a `CANCEL` frame (or the EOF
//! that means "the app is gone") is obeyed in the middle of a long delete or
//! listing, not after it (review N1).
//!
//! Note: the copy that ships in the APK is
//! `android/rust-jni/src/bin/blazer_rootd.rs`, not this one.  That copy enters
//! init's mount namespace (`/proc/1/ns/mnt`, best effort) before the handshake
//! when it runs as uid 0, because the app spawns it through `su` from the zygote
//! mount namespace where `/data/data` is a reduced view.  This core copy stays
//! as it is: tests run it as the invoking user, where there is nothing to
//! switch to and `/proc/1` is not the phone's init.

use std::io::{self, BufWriter};

fn main() {
    // A closed stdin ends the daemon; a broken pipe ends it too.
    let stdout = io::stdout();
    let mut writer = BufWriter::new(stdout.lock());
    match fs_root::serve(io::stdin(), &mut writer) {
        Ok(()) => {}
        Err(e) => {
            // Never a panic: a protocol error simply ends the child.
            eprintln!("blazer-rootd: {e}");
            std::process::exit(2);
        }
    }
}
