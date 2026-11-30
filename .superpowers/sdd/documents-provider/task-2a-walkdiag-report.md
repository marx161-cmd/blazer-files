# Task 2a, walk-diagnostics round — and the answer it produced

Status: **done** (investigation only; the defect is **located and proven**, not
yet fixed).  Diagnostics are `// TEMP DIAG` throughout and must be stripped
before promotion.

## The answer: the daemon is never asked for that path

`RootBackend::local_route` (`rust/crates/fs-root/src/client.rs:444-455`) sends a
hard-coded list of byte prefixes to the **client's own** `LocalBackend` instead
of the daemon:

```rust
const PREFIXES: &[&[u8]] = &[
    b"/storage/", b"/sdcard/", b"/mnt/user/", b"/mnt/runtime/",
    b"/data/data/com.termux/files/home",      // <- this one
    b"/data/user/0/com.termux/files/home",    // <- and this one
];
```

So every request for `/data/data/com.termux/files/home` — including our
`termux:` root document, `apps:<com.termux>`, and any `root:` navigation into
that same path — is served by the **app process** (uid 10251, zygote mount
namespace, where `com.termux` does not exist) and never reaches `blazer-rootd`.
`fs-local` opens the *parent* first and puts the parent path on the error, hence
`not-found: /data/data/com.termux/files`.  That is the phone's symptom exactly,
and it explains why every daemon-side experiment (setns, chroot, statx) showed a
healthy daemon.

Proof, on the host, with the same code and **no daemon involved at all**
(`/tmp/opencode/netproof` client, daemon path deliberately nonexistent):

```
$ … netproof /nonexistent/blazer-rootd /data/data/com.termux/files/home
marker                                   <- succeeded: served by the client's LocalBackend
$ … netproof /nonexistent/blazer-rootd /data/data/com.termux/files/homework
w-marker                                 <- also hijacked: a raw *byte* prefix, "home" matches "homework"
$ … netproof /nonexistent/blazer-rootd /data/data/com.termux/files/hom
error: not-found: root daemon binary missing: /nonexistent/blazer-rootd
                                         <- control: not matching, so it goes to the daemon
```

The new walk log makes the same point from the other side: it fires for
`/data/data/com.termux/files` and `/data/data/does.not.exist`, and is **silent**
for `/data/data/com.termux/files/home` — because the daemon never saw that
request (see the quoted log lines below).

Suggested fix, **not applied** (this round is diagnostics only, and the brief
forbids a fix claim): drop those two prefixes from `local_route`; the app is
`com.android.documentsui` now, not the Termux uid it was written for.  If the
pane ever runs as Termux again, gate the route on a successful `stat` instead of
a constant.

## What I added (all `// TEMP DIAG — remove before promotion`)

1. `rust/crates/fs-root/src/diag.rs` (**new**) — the one log gate used by
   everything below: `enabled()` = `/data/local/tmp/blazer-rootd.debug` exists;
   `line()` appends to `/data/local/tmp/blazer-rootd.log` (best effort, `let _ =`,
   never prints); `hex()`; `statx_result()` for one path.
2. `rust/crates/fs-root/src/lib.rs` — `pub mod diag;` (with a TEMP DIAG comment).
3. `rust/crates/fs-root/src/strict.rs` — `open_dir_strict` logs one line per
   **failed** component (`index`, hex bytes, lossy text, errno); the root open
   failure logs too.  `open_dir_read_strict` logs its final `openat` failure and
   its root failure the same way.  Success paths log nothing; the error values
   returned are unchanged (`errno_err(e, p)` exactly as before).
4. `android/rust-jni/src/bin/blazer_rootd.rs` — one startup line with
   `statx(AT_FDCWD, …)` for `/`, `/data/data`, `/data/data/com.termux`,
   `/data/data/com.termux/files`, `/data/data/com.termux/files/home`, written
   after setns/chroot and before the handshake.  The existing ns line now goes
   through the same writer (one gate, not two).

No behaviour change: every log call sits on an error path the code was already
taking, or at startup before serving; nothing is sent to the client, no exit
code changed, no return value changed.

## What the controller should expect on the device

With `/data/local/tmp/blazer-rootd.debug` present, each daemon start appends:

```
pid=<pid> setns=<ok|skipped|errno=N> chroot=<ok|skipped|errno=N> mnt_ns=mnt:[<inode>]
startup statx | /=mnt_id:<n> dev:<maj>:<min> ino:<n> mode:<octal> mask:0x<hex> | /data/data=… | /data/data/com.termux=… | /data/data/com.termux/files=… | /data/data/com.termux/files/home=…
```

and every failing strict walk appends:

```
open_dir_strict path=<full path> seg[<i>]=<hex> ("<lossy>") errno=<n> (<text>)
open_dir_read_strict path=<full path> seg[<i>]=<hex> ("<lossy>") errno=<n> (<text>)
```

Real samples from the host run of this exact code (the fake `/data` tree had no
`files`):

```
pid=1074975 setns=skipped chroot=skipped mnt_ns=mnt:[4026531832]
startup statx | /=mnt_id:42 dev:0:36 ino:256 mode:40555 mask:0x9fff | /data/data=mnt_id:42 dev:0:36 ino:36149596 mode:40755 mask:0x9fff | /data/data/com.termux=mnt_id:42 dev:0:36 ino:36149597 mode:40755 mask:0x9fff | /data/data/com.termux/files=errno:2 (No such file or directory (os error 2)) | /data/data/com.termux/files/home=errno:2 (No such file or directory (os error 2))
open_dir_read_strict path=/data/data/com.termux/files seg[3]=66696c6573 ("files") errno=2 (No such file or directory (os error 2))
open_dir_read_strict path=/data/data/does.not.exist seg[2]=646f65732e6e6f742e6578697374 ("does.not.exist") errno=2 (No such file or directory (os error 2))
```

**The decisive observation to look for on the phone:** opening `termux:` should
produce **no new line at all** in that log (no daemon is contacted for a path
under the hijacked prefix), while `apps:`/`root:`/`tmp:` produce startup lines
normally.  If a `startup statx` line appears for the request that fails, then
`local_route` is not the whole story and the walk lines will name the component
and errno.

For the statx fields: `mnt_id` is only meaningful when `mask` contains
`0x1000` (kernels before 5.8 do not report it).  `dev:ino` is there so two paths
can be compared when they may be the same directory through different mounts.

## Build

```
cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
   binaries 42, passed 348, failed 0        (exit 0; only the pre-existing
                                            `unused variable: cx` warning in
                                            fs-root's root_backend test)
```

```
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 36s
   Dev: 155 tests, 0 failures, 0 errors, 1 skipped
   System: 155 tests, 0 failures, 0 errors, 1 skipped
```

```
nice -n 15 ./gradlew assembleSystem
> Task :app:cargoNdkArm64
> Task :app:lintVitalSystemRelease
> Task :app:assembleSystem
BUILD SUCCESSFUL in 4s
```

APK: `/home/comrade/builds/android/blazer-documentsui/android/app/build/outputs/apk/system/release/app-system-release.apk`
— 14,988,725 B, 2026-11-29 23:58:11, md5 `5bd05a8d6c8978c87a72726ebc118afc`.
The shipped daemon carries the new strings (`open_dir_strict`,
`open_dir_read_strict`, `startup statx`, `seg[<i>]`), checked with
`unzip -p … lib/arm64-v8a/libblazer_rootd.so | strings`.

## How to strip this (for the reviewer)

Delete `rust/crates/fs-root/src/diag.rs` and its `pub mod diag;` line; revert
`open_dir_strict` / `open_dir_read_strict` in `strict.rs` to the two-line
`map_err` forms shown in the diff (the `diag_walk` helper goes with them); in
`blazer_rootd.rs` drop `write_statx_diag`, the `fs_root::diag` calls and
`write_ns_diag` (the whole `NsOutcome`/`write_ns_diag` pair is diagnostic too).
Every touched line is marked `// TEMP DIAG — remove before promotion`.

## Host-side side effects (disclosed)

To exercise the diagnostics I used the pre-existing fake `/data` tree on comrade
(`/data/data/com.termux` already existed, empty): I created
`/data/data/com.termux/files/{home,homework}` and `/data/local/tmp` with the
switch file, ran the daemon and client, then removed exactly what I created
(`rmdir` of `files/home`, `files/homework`, `files`, `local/tmp`, `local`).  The
tree is back to its previous shape: `/data/data/{.built-packages,com.termux}`,
`com.termux` empty, `/data/local` gone.  No other host path was touched, no
btrfs operation, nothing installed, no adb.

## Concerns

- **The defect is not fixed** — the diagnosis says the fix is one constant in
  `client.rs::local_route`, but that is `rust/` *behaviour*, which this round is
  not allowed to change.  Until it is removed, no amount of daemon-side work
  (setns, chroot, diagnostics) can make `termux:` work, because the app answers
  from its own namespace.
- The hijack applies to every root that produces that absolute path
  (`termux:`, `apps:<com.termux>…`, `root:data/data/com.termux/…`), so the
  provider will keep failing on that subtree wherever the path comes from.
- The routing is a raw byte prefix: `/data/data/com.termux/files/homework` is
  hijacked too.  Worth fixing regardless of the namespace question.
- The walk diagnostics are silent for this particular failure — that silence is
  the signal, so do not read it as "the instrumentation did not work"; the host
  run above shows it firing normally for other paths.
- `diag::line` opens/appends/closes the log on every failing walk; on a device
  with a broken root operation that could be a lot of opens, and the log is
  unbounded.  It is meant for one debug session.
