# Task 2a, routing fix — the Termux local route is now conditional and segment-aware

Status: **done**.  One core behaviour change, in the one sanctioned place
(`rust/crates/fs-root/src/client.rs`), plus five unit tests.  The `// TEMP DIAG`
instrumentation stays (see the last section) until the device verification
round.  Nothing installed, no adb.

## The change

`RootBackend::local_route` (`client.rs:463`) is now a thin wrapper:

```rust
fn local_route(p: &BPath) -> bool {
    Self::local_route_with(p, termux_home_is_readable())
}
```

1. **The Termux prefixes are conditional on this process's own access.**  New
   private probe `termux_home_is_readable()` (`client.rs:817`) does
   `std::fs::metadata("/data/data/com.termux/files/home").is_ok()`, memoised in a
   `OnceLock` so the whole route is one atomic load after the first decision.
   The `dev` flavour shares uid 1000 with Termux and can read it → the route
   stays exactly as it was.  The `system` flavour is uid 10251, `metadata` fails
   with EACCES on the `0700 system:system` directory → those paths go to the
   daemon.  That is the phone defect: the app was answering from its own zygote
   mount namespace, where `/data/data/com.termux` does not exist, and the
   `not-found` came from `fs-local` in the app process.

2. **Segment-aware matching.**  `local_route_with(p, allow_termux_local)`
   (`client.rs:470`) normalises each prefix to the directory itself and matches
   `path == dir || path.starts_with(dir) && path[dir.len()] == '/'`.  So
   `/data/data/com.termux/files/homework` is no longer Termux home, and
   `/storageX` is no longer shared storage.  The other four prefixes keep their
   routes (`/storage`, `/sdcard`, `/mnt/user`, `/mnt/runtime` — every path under
   them, plus the mount directory itself, which the trailing-slash form missed).

3. The R10 comment on `local_route` (and the module doc sentence that described
   R10) now says why the Termux route is conditional, what the `system` flavour
   looked like, and that the match is segment-wise.

## Why conditional, not removal

Removal would break the `dev` flavour, which is what you run day to day on the
phone: there the app *is* uid 1000, so a local route gives files written under
Termux home the owner, group and SELinux label of the directory instead of
root-owned ones (that is R10's whole purpose), and it avoids a daemon round trip
for the app's own data.  The defect was never "the route exists"; it was "the
route exists where it cannot be served".  The probe asks exactly that question,
per process, and answers it the same way for the life of the process.

## Tests added (`rust/crates/fs-root/src/client.rs`, `mod tests`)

All five call `RootBackend::local_route_with(path, allow_termux_local)`, so no
test depends on the host's filesystem:

| test | asserts |
|---|---|
| `termux_home_is_local_only_when_the_probe_allows_it` | both spellings (`/data/data/…`, `/data/user/0/…`) are local iff the flag is true |
| `termux_route_matches_on_a_segment_boundary` | `…/homework`, `…/files`, `/data/data/com.termux` are never local; `…/home/x` follows the flag |
| `shared_storage_routes_stay_local_whatever_the_probe_says` | `/storage`, `/storage/emulated/0/DCIM/x.jpg`, `/sdcard`, `/mnt/user/0/x`, `/mnt/runtime/default/x` are local with the flag both ways |
| `shared_storage_is_not_matched_by_a_bare_byte_prefix` | `/storageX`, `/storagex/0`, `/sdcard0`, `/mnt/user0`, `/` are not local |
| `the_probe_is_stable_and_the_default_is_off_outside_a_device` | the `OnceLock` answers consistently, and is false on a host without the path |

Red-then-green check: with the previous matcher pasted back in (raw prefixes,
unconditional Termux), `termux_home_is_local_only_when_the_probe_allows_it`,
`termux_route_matches_on_a_segment_boundary` and
`shared_storage_routes_stay_local_whatever_the_probe_says` **fail**; with the fix
they pass.  `shared_storage_is_not_matched_by_a_bare_byte_prefix` passes either
way by design — it guards the naive "strip the trailing slash, then
`starts_with`" implementation, not the old one.

## Deviation you must confirm (one of the requested assertions is not implementable)

The brief asked for a test "`/storage/emulated/0xyz` is not matched by
`/storage/`".  That cannot be done without breaking shared storage: *every* path
under `/storage` must take the local route (R10: ownership/labels; and `caps()`
would otherwise report the daemon's caps for the sdcard).  `/storage/emulated/0xyz`
is a legitimately different path that is still inside `/storage`, so
segment-aware matching keeps it local — and the brief's own item 3 ("keep the
other prefixes exactly as they are") requires that.  I implemented
segment-boundary matching, asserted `/storage/emulated/0xyz` **is** local, and
asserted the boundary cases that actually matter (`/storageX`, `/sdcard0`,
`/mnt/user0` are not).  The only interpretation that would satisfy the literal
example is "the prefix must be the whole path or a strict ancestor one segment
deep", which has no meaning for a mount route.  If you really want
`/storage/emulated/0xyz` to go to the daemon, say so and I will implement it as
an explicit rule — but it is a regression for the sdcard.

## Behaviour check with the real client (host, both directions)

Rebuilt `netproof` (the throwaway client crate) against the new `fs-root` and
used a **nonexistent** daemon path, so any success is the client's own
`LocalBackend`:

```
probe false (system-flavour simulation, home absent):
/data/data/com.termux/files/home        -> root daemon binary missing: /nonexistent/blazer-rootd   (was: local)
/data/data/com.termux/files/home/x      -> root daemon binary missing: …
/data/data/com.termux/files/homework    -> root daemon binary missing: …   (no longer hijacked)
/storage/emulated/0xyz                  -> not-found: /storage/emulated     (still local, as required)
/storagex                               -> root daemon binary missing: …   (no longer matched)

probe true (dev-flavour simulation, readable home recreated):
/data/data/com.termux/files/home        -> dev-marker            (local again)
/data/data/com.termux/files/home/dev-marker -> not-a-directory: … (served locally)
/data/data/com.termux/files/homework    -> root daemon binary missing: …   (still the daemon)
```

The fake Termux home I created for the second half was removed afterwards;
`/data/data/com.termux` is empty again and `/data/local` does not exist.

## Results (quoted)

```
cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
   binaries 42, passed 353, failed 0        (exit 0; 348 before + 5 new routing
                                            tests; only the pre-existing
                                            `unused variable: cx` warning)
```

```
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 51s
   Dev: 155 tests, 0 failures, 0 errors, 1 skipped
   System: 155 tests, 0 failures, 0 errors, 1 skipped
```

```
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
> Task :app:cargoNdkArm64
> Task :app:lintVitalSystemRelease
> Task :app:assembleSystem
BUILD SUCCESSFUL in 5s
```

APK: `android/app/build/outputs/apk/system/release/app-system-release.apk` —
15,005,301 B, 2026-11-30 00:02:51, md5 `68a5a77dffbc6d3a9339c3cff3fec3cc`.

## Reviewer attack list

- **Probe staleness.**  `OnceLock` freezes the answer at first use.  The app's
  uid cannot change while the process lives, so that is sound for the shipped
  flavours — but it is wrong if (a) the app is ever given access to Termux home
  at runtime (a grant cannot change a DAC mode, so this needs a policy change,
  not an API call), or (b) someone runs the same binary in a container/chroot
  where the probe's answer differs from the daemon's view.  A per-instance
  probe at construction would be equivalent; a per-call `stat` would cost a
  syscall on every `caps`/`stat`/`list` decision.
- **`metadata` proves traversal, not read.**  It is what the brief specified and
  what distinguishes the flavours here (`0700 system:system`: owner in the dev
  flavour, "other" in the system flavour — both bits agree).  A setup where the
  app could traverse but not `readdir` would take the local route and fail the
  listing; nothing we ship looks like that, but a `read_dir` probe would be
  stricter.
- **Pairwise route checks.**  `rename` (`client.rs:1232`) and `hard_link`
  (`client.rs:1308`) compare the route of both endpoints and return
  `CrossDevice` when they differ, so a rename cannot be split between the local
  backend and the daemon — unchanged in shape, but the *set* of paths on each
  side moved for the Termux prefixes:
  - on the **system** flavour a rename inside Termux home is now daemon→daemon
    (was local→local, i.e. always failing in practice);
  - on the **dev** flavour a rename whose two ends are `…/homework` and `…/home`
    (or `…/home/x` and anything outside) is now a route boundary →
    `CrossDevice` → the caller falls back to copy+remove, where before it was a
    native rename.  That is the price of segment semantics and it only touches a
    path that was never inside Termux home to begin with.
- **`caps()` follows the same rule** (`client.rs:994`), so the pane's caps for a
  Termux path are the daemon's on the system flavour and the local backend's on
  the dev flavour.  If a future change makes `caps` use a different rule from
  `routed`, the two would disagree for exactly these paths.
- **Coarse mount probe by design.**  `/sdcard`, `/storage/emulated/0` and
  `/mnt/user/0` are the same files on two mounts (the daemon's `server.rs` even
  rewrites one to the other); routing both to the local backend where the app
  can read them is the existing R10 trade-off, not something this change alters
  — but the tests now pin it, so changing it is a visible decision.

## The TEMP DIAG code stays

Per the brief, `rust/crates/fs-root/src/diag.rs`, the `open_dir_strict` /
`open_dir_read_strict` failure logging in `strict.rs`, the `pub mod diag;` line
and the daemon's startup `ns`/`statx` lines in
`android/rust-jni/src/bin/blazer_rootd.rs` are **kept** for the verification
round.  They are unchanged by this fix (the routing change touches no diagnostic
call site) and every one is marked `// TEMP DIAG — remove before promotion`.

When the device round is done, the expected shape of the fix's device proof is:
opening `termux:` now spawns/uses the daemon, the log shows a `startup statx`
line, and the walk diagnostics stay silent because `open_dir_strict` succeeds on
`…/com.termux/files` (or name the component and errno if something else is
wrong).
