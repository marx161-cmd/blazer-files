# Task 2a, fix round 1 — the root daemon now enters init's mount namespace

Status: **done**.  All four verification commands green at the final tree state
(2026-11-29 23:33), and the fix is proven end-to-end with the real daemon
binary, both ways (disabled = today's defect, enabled = fixed).  Nothing
installed, no adb, no phone access, no `rust/` behaviour change.

Brief: the controller's fix dispatch for the 2a device defect.
Round-1 artefacts: `task-2a-report.md`, review files in this folder.

## The defect, restated

On the phone, `termux:` and most of `apps:` answer `not-found:
/data/data/com.termux`, while `root:` and `tmp:` work.  The app is uid 10251
(`com.android.documentsui`), so zygote hands it a mount namespace in which
`/data/data` is a reduced view (only its own dir and `com.google.android.gms`).
`blazer-rootd` is spawned by the app through `su` and therefore *inherits* that
namespace: uid 0 inside a reduced namespace still cannot see other apps' data
directories.  init (pid 1) has the full tree.

**Correction to my round-1 report:** I wrote that the app runs as
`android.uid.system`.  That is wrong for the installed build.  `android:sharedUserId
= "android.uid.system"` is declared only in `app/src/dev/AndroidManifest.xml`;
the **system** flavor's merged manifest (verified in
`build/intermediates/merged_manifest/systemRelease/.../AndroidManifest.xml`)
carries no `sharedUserId`, so the ROM build runs as its own uid.  The
controller's live finding is the correct one.

## What changed

1. `android/rust-jni/src/bin/blazer_rootd.rs` — new
   `enter_init_mount_namespace()`, called as the **first** statement of `main()`,
   i.e. before `fs_root::serve` and therefore before the handshake:

   ```rust
   if std::env::var("BLAZER_ROOTD_NO_SETNS").as_deref() == Ok("1") { return; }
   if unsafe { libc::geteuid() } != 0 { return; }
   match std::fs::File::open("/proc/1/ns/mnt") {
       Ok(ns) => {
           let rc = unsafe { libc::setns(ns.as_raw_fd(), libc::CLONE_NEWNS) };
           if rc != 0 { eprintln!("blazer-rootd: not entering init's mount namespace: {}", io::Error::last_os_error()); }
       }
       Err(e) => eprintln!("blazer-rootd: not entering init's mount namespace: {e}"),
   }
   ```

   Both the descriptor and the process are cleaned up by scope/process exit; the
   `File` is closed when the `match` arm ends.  No other behaviour change: one
   log line on failure, never an abort, no exit code change.  The module doc now
   says this copy carries one Android-only step that the core copy does not.

2. `android/rust-jni/Cargo.toml` — `libc = "0.2"` added to `[dependencies]`,
   with a comment pointing at the daemon.  It resolves **offline to the version
   already in the lockfile** (`libc 0.2.191`, previously a transitive
   dependency); `Cargo.lock` changed only by adding `"libc"` to the
   `blazer-fs-jni` package's dependency list — no new crate, no version move.
   No other new dependencies.

3. `rust/crates/fs-root/src/bin/blazer_rootd.rs` — **module doc comment only**:
   states that the shipped copy (`android/rust-jni/src/bin/blazer_rootd.rs`)
   enters init's mount namespace at startup when it runs as uid 0, and that this
   core copy stays as-is because tests run it as the invoking user.  No code
   change in `rust/`.

Not touched: any Kotlin/Android source, `DocIds`, the provider, the manifest,
`fs-root` code, `STATE.md`, the plan, the ledger.

## Why `setns` alone is enough (checked, not assumed)

I did not take "call setns" on faith, because a process keeps its `fs->root`
across a mount-namespace switch in some kernel versions, which would have made
the fix a no-op.  Probe (`/tmp/opencode/nsprobe/probe.c`, throwaway):

```
=== in child ns (no chdir):
before: opendir(/tmp/opencode/nsprobe/nsX) = ok -> inner-marker
setns ok (chdir=0)
after : opendir(/tmp/opencode/nsprobe/nsX) = ok -> outer-marker
```
i.e. one `setns(fd, CLONE_NEWNS)` re-roots path resolution; a following
`chdir("/")` changes nothing (`chdir` run also printed `outer-marker`).  The
brief's recipe (open, setns, close — no chroot/chdir) is correct as written.

## End-to-end proof with the real daemon binary

Client and daemon are separate processes on purpose: the client runs inside a
private mount namespace (the app), the daemon is uid 0 and does the switch.
`/tmp/opencode/netproof` is a throwaway crate outside the repo that lists one
directory through `fs_root::RootBackend::direct(<this daemon>)`, i.e. the real
protocol and the real binary from `android/rust-jni/target/debug/blazer-rootd`.

```
host (init ns) content of nsX: outer-marker

=== 1) as uid 1000, no namespaces (the normal host/test case):
outer-marker

=== 2) root, private mount namespace, WITHOUT the new setns (BLAZER_ROOTD_NO_SETNS=1):
inner-marker

=== 3) root, private mount namespace, WITH the new setns:
outer-marker
```

Case 2 reproduces the phone defect exactly (uid 0 in the app's namespace sees the
reduced view); case 3 is the fix.  Failure modes:

```
=== 4) root, but /proc/1/ns is hidden ...            (client output)
inner-marker                                        <- keeps working

=== 5a) root, /proc/1/ns hidden -> daemon stderr and exit code
blazer-rootd: not entering init's mount namespace: No such file or directory (os error 2)
exit=0

=== 5b) root, real /proc/1/ns -> no line at all
exit=0

=== 6) unprivileged user namespace: euid==0, setns denied (EPERM)
direct daemon stderr: blazer-rootd: not entering init's mount namespace: Permission denied (os error 13)
[exit=0]
listing through the daemon: inner-marker
```

So a denial (ENOENT, EPERM, SELinux, missing capability) is exactly today's
behaviour plus one stderr line, and the daemon never dies.

## Verification (exact commands, quoted)

```
cd /home/comrade/builds/android/blazer-documentsui/android/rust-jni && nice -n 15 cargo test
```
```
1) rust-jni exit=0
running 5 tests
test result: ok. 5 passed; 0 failed; ...
test result: ok. 3 passed; ...        (tests/doc.rs)
test result: ok. 9 passed; ...        (tests/host_fixtures.rs)
   total passed 17 failed 0
```
(the daemon still starts and answers for every test that uses it; as uid 1000
the new step returns immediately.)

```
cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
```
```
2) rust workspace exit=0
   binaries 42, passed 348, failed 0
```
(same numbers as the phase-0 baseline; the `rust/` change is a doc comment.)

```
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
```
```
3) gradle test exit=0
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 23s
   Dev: 155 tests, 0 failures, 0 errors, 1 skipped
   System: 155 tests, 0 failures, 0 errors, 1 skipped
```
(this task also rebuilds the arm64 daemon: `preBuild` depends on
`cargoNdkArm64`, "Finished `release` profile ... in 1.71s".)

```
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
```
```
4) assembleSystem exit=0
> Task :app:cargoNdkArm64
    Building arm64-v8a (aarch64-linux-android)
> Task :app:assembleSystem
BUILD SUCCESSFUL in 3s
-rw-r--r--. 1 comrade comrade 14977861 Nov 29 23:30 app/build/outputs/apk/system/release/app-system-release.apk
560807ad22f3530d42232e6e9c532591
```

Because a `.so` is opaque from the outside, I also checked the *content* of the
binary that actually ships, in the build tree and inside the APK:

```
strings app/build/rustJniLibs/arm64-v8a/libblazer_rootd.so | grep -i "mount namespace\|NO_SETNS"
... BLAZER_ROOTD_NO_SETNS /proc/1/ns/mnt blazer-rootd: not entering init's mount namespace:
unzip -p app/build/outputs/apk/system/release/app-system-release.apk lib/arm64-v8a/libblazer_rootd.so | strings | grep -i "mount namespace\|NO_SETNS"
... BLAZER_ROOTD_NO_SETNS /proc/1/ns/mnt blazer-rootd: not entering init's mount namespace:
```

## Does the pane's own root session benefit automatically?

**Yes, with no Android-side change.**  Both sessions spawn the *same* extracted
binary: `RootSupport.configure` extracts `lib/arm64-v8a/libblazer_rootd.so` and
sets that path on `Core.ctx` and on `ProviderIo`'s context, and the switch
happens *inside* the daemon process at startup.  So the pane's `root:`/`tmp:`
rows and the provider's `termux:`/`apps:`/`root:`/`tmp:` roots all get the real
filesystem view on their next daemon start.  The extraction/verification logic is
untouched, so an APK update still re-extracts (`blazer-rootd-<lastUpdateTime>`),
and any daemon left over from before the update is a child of the old process,
which dies with the install.

## Anything a reviewer should check

- **`root:` and `tmp:` may now show a different (fuller) view.**  They work
  today *because* the daemon was in the app's namespace; after the fix they list
  the system's view of `/storage`, `/mnt`, etc.  That is the correct behaviour
  for a uid-0 root, but it is a visible change on the two roots the controller
  says currently work — worth one device look (`/storage/emulated/0` still
  lists; a copy into `/sdcard` through a root session still works, since the
  FUSE mount exists in init's namespace too).
- **SELinux / capability denial on the phone.**  `/proc/1/ns/mnt` needs
  `ptrace`-class read access and `CAP_SYS_ADMIN` in the right user namespace.
  Proven degradation if denied: one stderr line, old behaviour, no abort — but
  the device is the only place to learn which side of that line crDroid's `su`
  falls on.  Device check: after install, `termux:` children must list.
- **Where the log line lands.**  `RootBackend` pipes the daemon's stderr into a
  buffer and only surfaces it in error text (`stderr_suffix`), so the line
  appears attached to the next failure, not in logcat by itself.  If that is
  inconvenient for the device pass, `dmesg`/`logcat` will not show it either —
  the daemon is a plain pipe child.  (No change made; noted.)
- **`BLAZER_ROOTD_NO_SETNS` is not set by the Gradle test task.**  It does not
  need to be: the euid guard already skips every non-root run, and both test
  suites run as uid 1000.  The switch exists for a root-running CI or for
  bisecting on device.
- **The core copy of the daemon (`rust/crates/fs-root/src/bin/blazer_rootd.rs`)
  deliberately does not switch.**  Core tests run it as the invoking user; a
  setns there would be a no-op on comrade and a hazard in containers.  If
  someone later runs the core daemon *as root* for a real device experiment,
  they must use the shipped copy.
- **No new automated test.**  Setns cannot be observed without root and a second
  mount namespace, so an in-suite test would be a fake.  The regression cover is
  the existing 17 + 348 + 310 host/gradle tests (all green) plus the six
  out-of-band proofs above; if a permanent check is wanted, the honest form is a
  device-side one (list `termux:` children and compare against `su -c ls`).
- **Interaction with the fix-2 work (I2, handle survival across the idle
  reaper).**  The namespace switch is per *daemon process*, so a handle that is
  reopened after a 600 s idle shutdown gets a fresh daemon that re-enters init's
  namespace by itself — the reopen path needs no namespace handling of its own.
- **`libc` in the daemon only.**  The dependency is on the crate, so it is also
  linked into the host `libblazer_fs_core.so`; it adds no code path there (the
  `setns` call lives in the bin).  Size impact on the APK: +936 bytes versus
  round 1 (14,977,861 vs 14,976,925 — most of that is the new code, not libc).

## Suggested device step (controller)

Two precise checks:

```
# 1. Did the daemon actually switch?  (same mnt-ns inode = it did)
adb shell su -c 'for p in $(pidof blazer-rootd) 1; do readlink /proc/$p/ns/mnt; done'

# 2. Does the tree it serves match what uid 0 sees in init's namespace?
adb shell su -c 'ls -1 /data/data | wc -l'
```
Then open the pane's `Termux home` row (pane session) and the picker's `Apps`
root (provider session): two separate daemons, so both are worth one look.  If
`termux:` still fails, the daemon's stderr line ("not entering init's mount
namespace: ...") is attached to the error the UI shows and names the errno.
