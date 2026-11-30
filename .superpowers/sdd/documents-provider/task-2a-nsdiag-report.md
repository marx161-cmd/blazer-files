# Task 2a, namespace investigation round — chroot/chdir after setns + startup diagnostics

Status: **done** (investigation build, not a fix claim).  Only
`android/rust-jni/src/bin/blazer_rootd.rs` changed.  No core `rust/`, no
provider, no `DocIds`, no JNI library sources, nothing installed, no adb.

## What changed (one file)

`android/rust-jni/src/bin/blazer_rootd.rs`:

1. `enter_init_mount_namespace()` now runs three steps, in this order, when
   euid == 0 and `BLAZER_ROOTD_NO_SETNS=1` is **not** set — the escape hatch
   skips all three:

   ```
   setns(open("/proc/1/ns/mnt"), CLONE_NEWNS)
   chroot("/")
   chdir("/")
   ```

   Each failure prints one stderr line with its errno and the daemon carries on
   (`blazer-rootd: not entering init's mount namespace: …`,
   `blazer-rootd: chroot("/") failed: …`, `blazer-rootd: chdir("/") failed: …`).
   `chroot`/`chdir` are only attempted when `setns` succeeded.  The function
   returns a `NsOutcome { setns, chroot }` (0 = ok, -1 = skipped, else errno).

2. `write_ns_diag()` — `// TEMP DIAG`, to be removed.  When
   `/data/local/tmp/blazer-rootd.debug` exists (created by the controller with
   `touch`, and deleted to switch it off), the daemon appends one line to
   `/data/local/tmp/blazer-rootd.log`:

   ```
   pid=<pid> setns=<ok|skipped|errno=N> chroot=<ok|skipped|errno=N> mnt_ns=<readlink /proc/self/ns/mnt>
   ```

   Best effort and silent: a missing switch file, a missing/read-only
   `/data/local/tmp`, or an unwritable log are all ignored, and nothing is
   printed to stderr.  The line is written after the namespace step and before
   the handshake.

No behaviour change beyond the two steps above: the protocol, the serve loop,
the exit codes and the escape hatch are untouched.

## Local verification of the new binary (host, before the builds)

`fs_root::RootBackend::direct(<this daemon>)` driven from a throwaway client in
a private mount namespace (`/tmp/opencode/netproof`; client = the app, daemon =
uid 0):

```
host (init ns) content of nsX: outer-marker
A) uid 1000 (skipped):                          outer-marker
B) root, private mnt ns, setns+chroot+chdir:    outer-marker
C) same, escape hatch (control):                inner-marker
D) root, /proc/1/ns hidden (setns fails):        inner-marker
E) daemon with EOF stdin under root:            exit=0, no stderr
```

So the new steps do not regress the working paths, and the escape hatch still
reproduces the broken one.

### Mechanical finding you should weigh before the next round

Your `study/18_rootd_namespace_findings.md` hypothesis is "`setns` changes the
mount namespace but not `fs->root`".  I measured that directly, because it decides
whether `chroot("/")` can do anything at all: `chroot("/")` resolves `"/"`
against the process's **current** root, so it cannot re-anchor a process whose
root still lives in the old namespace — it would be a no-op.  `statx(STATX_MNT_ID)`
on `/` reports the mount the process's root directory belongs to:

```
inside a private mount namespace (the app's, recreated):
root mnt id before setns        = 745      <- the namespace's own clone
init's root mnt id              = 42       <- via /proc/1/root
root mnt id after  setns        = 42
root mnt id after  chroot+chdir = 42
```

So on this kernel (comrade, 6.x) `setns` **does** move `fs->root` onto init's root
mount (745 → 42), and the two extra steps change nothing further.  They are
harmless and worth having in place in case the phone's kernel differs, but the
measurement argues the hypothesis is not the whole story — and your own matrix
row 3 (client in the app's namespace, daemon `setns` only, **ok, 342 entries**)
says the same: a daemon spawned from an app-namespace process already worked
there.  If `termux:` still fails after this build, the discriminating variable is
more likely *which process answered* than the mount table.

Two things that would settle it next, both cheap:

- the new log line's `pid=` — correlate it with the pid that served the failing
  request (two daemons exist: the pane's and the provider's; and one started
  before an install can outlive it);
- add `statx(STATX_MNT_ID)` on `/` and on `/proc/1/root` to the same diag line.
  That is the only reading that shows `fs->root`'s mount rather than the mount
  *namespace*'s, and it works across processes — verified here from inside a
  private namespace:

  ```
  /proc/self/root        mnt_id=745      <- this process's root mount (the clone)
  /proc/1/root           mnt_id=42       <- init's root mount
  /                      mnt_id=745
  ```

  So you can test the hypothesis **against the daemon that is installed right
  now**, no build needed: `statx(STATX_MNT_ID)` on `/proc/<daemon-pid>/root` and
  on `/proc/1/root`; equal ids mean the daemon's root really is init's, and the
  hypothesis is dead for that process.

A related clarification of the error text: `not-found: /data/data/com.termux/files`
does **not** mean the `files` component was missing.  `LocalBackend` opens the
parent directory first (`open_parent` → `open_dir_search(parent)`) and attaches
the *parent* path to the error, so for the document
`/data/data/com.termux/files/home` the message names
`/data/data/com.termux/files` even when the failure is at the very first segment,
`com.termux`.  (Your harness reproduced exactly this with the escape hatch, and
`apps:` counting 654 entries shows `/data/data` itself resolves after `setns` —
so the message alone cannot tell us how far the walk got; only a failing `stat`
of each prefix can.)

## Build

```
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 26s
   Dev: 155 tests, 0 failures, 0 errors, 1 skipped
   System: 155 tests, 0 failures, 0 errors, 1 skipped
```

```
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
> Task :app:cargoNdkArm64
> Task :app:lintVitalSystemRelease
> Task :app:assembleSystem
BUILD SUCCESSFUL in 3s
```

APK: `/home/comrade/builds/android/blazer-documentsui/android/app/build/outputs/apk/system/release/app-system-release.apk`
— 14,981,381 B, 2026-11-29 23:51:36, md5 `3fe05b53cdcd327012e7994991be459b`
(+3,520 B over the previous diagnostic build).  The shipped daemon really
carries the new code:

```
unzip -p …app-system-release.apk lib/arm64-v8a/libblazer_rootd.so | strings | grep -E "chroot|rootd.debug"
… blazer-rootd: chroot("/") failed: | blazer-rootd: chdir("/") failed:
… /data/local/tmp/blazer-rootd.debug | /data/local/tmp/blazer-rootd.log
```

## What the log line will tell us

```
pid=12345 setns=ok chroot=ok mnt_ns=mnt:[4026532000]
```

- **`pid=`** — the daemon that logged this startup.  Two lines with different
  pids mean two sessions (the pane's and the provider's) both started; a line
  whose pid is *not* the process that served the failing request would prove a
  stale/other daemon is answering.  Correlate with
  `adb shell su -c 'readlink /proc/<pid>/ns/mnt /proc/<pid>/root; ls -l /proc/<pid>/exe'`
  at the moment `termux:` fails.
- **`setns=…`** — did the mount-table switch happen, and if not, with what
  errno (2 = no `/proc/1/ns/mnt`, 13 = EPERM/CAP_SYS_ADMIN).  `skipped` means
  the escape hatch or a non-root uid.
- **`chroot=…`** — whether CAP_SYS_CHROOT was available and the re-anchor
  (attempt) went through.  `ok` together with a still-failing `termux:`
  localises the problem away from capabilities.
- **`mnt_ns=`** — compare with `adb shell su -c 'readlink /proc/1/ns/mnt'`;
  equal means the process is demonstrably in init's mount namespace, which is
  the controller's claim and the reason I measured the `fs->root` question
  above.

What it does **not** tell us: which mount `fs->root` belongs to.  If the first
line is all-`ok`, same `mnt_ns`, and `termux:` still fails, the next diagnostic
step is to log `statx(STATX_MNT_ID)` on `/` next to `mnt_ns` (a `readlink` of
`/proc/self/root` would not do: it prints the path string `"/"` either way), and
— if the root mount turns out not to be init's — to re-anchor
through `/proc/1/root` instead of `"/"`:

```rust
chdir("/proc/1/root"); chroot("."); chdir("/");
```

`/proc/1/root` is a magic link into init's *root mount*, so this forces
`fs->root` onto a mount that belongs to init's namespace even on a kernel where
`chroot("/")` cannot.  That is one line and I have not applied it, because the
brief specified `chroot("/")` and I will not improvise past it.

## Reviewer notes

- The two extra steps only run for uid 0 with the escape hatch unset; every
  host test runs as uid 1000, so the suite exercises the skip path
  (`BLAZER_ROOTD_NO_SETNS` is still honoured).
- The diagnostics are file-switched: on a device without
  `/data/local/tmp/blazer-rootd.debug` the daemon behaves exactly as the last
  build and writes nothing.
- `chroot` on Android needs SELinux permission for the `su` domain as well as
  CAP_SYS_CHROOT; a denial shows up as `chroot=errno=13` in the log and does not
  stop the daemon.
- The core copy (`rust/crates/fs-root/src/bin/blazer_rootd.rs`) is untouched and
  still does neither the switch nor the chroot, by design (tests run it as the
  invoking user).
