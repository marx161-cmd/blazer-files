//! Host copy of the root daemon, built into this workspace so the JNI tests
//! and the Gradle host build can start the daemon without touching the core
//! workspace.
//!
//! Note (review R24): the Gradle `cargoNdkArm64` task copies **this** binary
//! into the APK as `lib/arm64-v8a/libblazer_rootd.so`; `rust/crates/fs-root`'s
//! `blazer-rootd` is the same program built by the core workspace.  Keep the
//! two in step — both are a handful of lines around `fs_root::serve`, and this
//! copy carries one Android-only step (see `enter_init_mount_namespace`).
//!
//! `serve` reads stdin on its own thread so that CANCEL (and the EOF that means
//! the app is gone) is obeyed in the middle of a long delete or listing
//! (review N1); that is why stdin is moved in rather than borrowed.

use std::io::{self, BufWriter};
use std::os::fd::AsRawFd;

/// Escape hatch for host tests and for reproducing the old behaviour.
const NO_SETNS_ENV: &str = "BLAZER_ROOTD_NO_SETNS";

/// Enter init's mount namespace when this process runs as uid 0.
///
/// The app starts the daemon through `su` from inside the zygote mount
/// namespace, where uid 0 still cannot see other apps' data directories, so the
/// daemon inherits a reduced `/data/data`.  init (pid 1) has the full tree; one
/// `setns` to its mount namespace at startup, before the handshake, is enough —
/// the kernel re-roots `fs->root` onto the joined namespace with it.
///
/// stdin/stdout are inherited pipes and are unaffected.  Best effort, never
/// fatal: if the switch fails the daemon carries on with the namespace it has
/// (the previous behaviour) and says so on stderr once.
fn enter_init_mount_namespace() {
    // Host tests, and anyone who wants the old behaviour, turn this off.
    if std::env::var(NO_SETNS_ENV).as_deref() == Ok("1") {
        return;
    }
    // SAFETY: `geteuid` is a plain syscall wrapper with no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        return;
    }
    // Opened once; dropped (closed) either way.
    match std::fs::File::open("/proc/1/ns/mnt") {
        Ok(ns) => {
            // SAFETY: `ns` is an open mount-namespace file descriptor and
            // `setns` only reads it; CLONE_NEWNS is the flag a mount namespace
            // takes.  This changes only this process (and its children).
            if unsafe { libc::setns(ns.as_raw_fd(), libc::CLONE_NEWNS) } != 0 {
                eprintln!(
                    "blazer-rootd: not entering init's mount namespace: {}",
                    io::Error::last_os_error()
                );
            }
        }
        Err(e) => eprintln!("blazer-rootd: not entering init's mount namespace: {e}"),
    }
}

fn main() {
    // Before the handshake: the first request must already see the real tree.
    enter_init_mount_namespace();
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
