# Task 2a review — root-backed provider roots (read-only) + provider IO

Reviewed: `.superpowers/sdd/documents-provider/review-phase2a.diff` (1708 lines) against
`task-2a-brief.md`; report `task-2a-report.md`; phase-1 `DocIds.kt`,
`BlazerDocumentsProvider.kt`, `task-1-review2.md`. Read-only review; no phone access.

## Verdicts

**Spec compliance: FAIL as delivered — one blocking requirement missing.** Everything the
brief lists is implemented and behaves as specified *except* that the shipped daemon is not
made to enter init's mount namespace, which makes two of the four new roots (`termux`, and
all but the visible apps under `apps`) unusable on the phone. The reviewed diff contains no
namespace handling at all (`grep -rn 'setns|ns/mnt|CLONE_NEWNS'` over the split: no hits).
A fix round has since landed `enter_init_mount_namespace()` in
`android/rust-jni/src/bin/blazer_rootd.rs:31-60`; the tree I re-tested and cross-compiled
below includes it, and it looks correct (see B1).

**Code quality: acceptable with findings.** One requirement was softened rather than met
(per-child `PackageManager` lookups), one lifetime hole is reachable in normal use (open
document vs. idle daemon reaper), and the rest is minor. The JNI/ABI layer is careful
(typed errors, no cursor fallback, no panic paths in the read path, scratch-buffer copy-back)
and the read-only guarantee is genuinely layered, not just promised.

**Is 2a acceptable?** Not as delivered (B1). With the namespace fix in place and the device
re-check of `termux:` / `apps:` / `root:` / `tmp:` passing, and I1/I2 either fixed or
explicitly accepted in the ledger, yes — the phase is sound enough to carry into 2b.

## Evidence I ran myself (current tree, 2026-11-29 23:2x)

```
cd android/rust-jni && nice -n 15 cargo test
test result: ok. 5 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.00s
     Running tests/doc.rs ... running 3 tests
test reads_at_offsets_and_reports_size ... ok / open_errors_are_typed_and_never_panic ... ok
test root_daemon_documents_read_positionally ... ok
test result: ok. 3 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.12s
     Running tests/host_fixtures.rs ... running 9 tests
test result: ok. 9 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.51s
```

```
cd android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
BUILD SUCCESSFUL in 19s
58 actionable tasks: 58 executed
```

Counts rebuilt from `app/build/test-results/*/TEST-*.xml` (not from the report):

```
testDevDebugUnitTest:    tests=155 failures=0 errors=0 skipped=1
testSystemDebugUnitTest: tests=155 failures=0 errors=0 skipped=1
   DocBridgeTest        tests 4  skip 0 fail 0     (the tag-2 daemon test ran, not skipped)
   DocIdsTest           tests 26 skip 0 fail 0     (unchanged, still green)
   PackageNamesTest     tests 2  skip 0 fail 0
   the 1 skip is NetBridgeTest.liveLocalSshdIfAvailable (pre-existing)
```

The one test gap in the report is real but not a report error: the Kotlin provider/IO path has
no host test beyond `PackageNames`, so B1 could not have been caught by any of these runs. That
is what the device step is for.

I also cross-compiled the daemon the Gradle build ships, because the fix changed only that
binary and no host test covers it:

```
ANDROID_NDK_HOME=.../ndk/28.2.13676358 cargo ndk -t arm64-v8a build --bin blazer-rootd
   Finished `dev` profile [unoptimized + debuginfo] target(s) in 1m 10s
```

No Kotlin file changed after 22:40, so the gradle run above covers the same Kotlin tree the
diff shows.

## Blocking

### B1 — The daemon never leaves the app's reduced mount namespace, so `termux:` and most of `apps:` cannot work

`android/rust-jni/src/bin/blazer_rootd.rs:58-70` (as delivered: only `fs_root::serve`), and
nothing else in the diff touches namespaces. Not a code-reading deduction — proven on the
phone by the controller:

```
nsenter -t <documentsui pid> -m -- ls /data/data      -> com.android.documentsui, com.google.android.gms
nsenter -t <pid> -m -- nsenter -t 1 -m -- ls /data/data/com.termux -> the real directory
```

**Failing scenario:** the app (uid 10251) is given a per-app `/data/data` view by zygote;
`RootBackend` spawns `su -c "exec <daemon>"` (`rust/crates/fs-root/src/client.rs:594-598`),
so the daemon inherits that namespace and even uid 0 cannot see `com.termux` or the ~400 other
package dirs. `GET apps:` publishes only the entries the namespace shows (2 on this phone), and
any `termux:` docId resolves to `not-found: /data/data/com.termux`. Live, not hypothetical.

**One-line fix (already landed, and correct):** call
`enter_init_mount_namespace()` at the top of `main`, before `fs_root::serve`, best effort:
`setns(open("/proc/1/ns/mnt"), CLONE_NEWNS)` when `geteuid()==0`, log and continue on failure.

Assessment of the fix in the tree: it is in the right place (main, before the handshake, so the
first request already sees the real tree); stdin/stdout are inherited pipes so the protocol is
unaffected; `geteuid()!=0` keeps host tests and `Spawn::Direct` unchanged (my re-run above is
green with it); `BLAZER_ROOTD_NO_SETNS=1` is a sane escape hatch; the failure `eprintln!` only
reaches error text if the daemon fails its handshake (`client.rs:664-666`), so it is not noise.
It also builds for arm64 with the NDK (quoted above). Nothing in the diff makes it awkward —
in particular the fix does **not** need `rust/` edits: the binary Gradle ships is this copy
(`app/build.gradle.kts:74`, `cargoNdkArm64`), and `RootSupport` re-extracts on a new
`lastUpdateTime`, so the fixed daemon is picked up by a plain install. The pane's own session
benefits automatically: `Core.ctx` spawns the same binary.

Two follow-ups for the device step: (a) a daemon started before the install survives up to
`IDLE_SHUTDOWN` (600 s) or until the app process dies — restart the app before re-checking;
(b) confirm the *`root:`* listing is unchanged (the daemon now sees init's namespace, which is
the point, but it also means `/data/local/tmp` is now the real one).

## Important

### I1 — `apps` labels are still resolved per child on the first listing

`BlazerDocumentsProvider.kt:195-202` → `displayNameOf` (`:302-306`) → `appLabel` (`:314-327`),
one `getApplicationInfo` per uncached package. Brief line 111: "Do not query `PackageManager`
per child — resolve labels lazily and cache them."

**Failing scenario:** first `apps:` listing of ~400 packages issues ~400 `PackageManager`
binder calls inside one provider query on a binder thread (cold: hundreds of ms, possibly
worse), exactly the cost the brief ruled out. The hit-only cache (`:508`, an *instance* field,
so it is also lost when the system recreates the provider) does not bound the first pass.
Proven by reading; no test covers it.

**One-line fix:** build the label map once from a single `getInstalledApplications(0)` sweep
(or a `ConcurrentHashMap` filled from that sweep on first use) and look names up in it.

### I2 — An open document cannot keep the daemon alive; after 10 idle minutes every handle on it dies for good

`android/rust-jni/src/doc.rs:23-25` claims the `Arc<dyn Backend>` keeps the session from
being "evicted from under a document that is open". That is false: the idle reaper
(`rust/crates/fs-root/src/client.rs:52`, `:723-770`) tears the daemon down when no request
finished for `IDLE_SHUTDOWN = 600 s` and `in_flight == 0`; holding the `Arc` keeps the
*object* alive, not the process, and an idle open handle contributes nothing to `in_flight`.

**Failing scenario:** a media app opens a `termux:` video through the provider and pauses for
>10 min; the daemon exits; the next `onRead` runs against the *new* session, `RootRead::request_at`
sees `st.generation != self.generation` and returns `session_changed()`
(`client.rs:1440-1447`), `readInto` turns the negative into `ErrnoException(EIO)`
(`ProviderIo.kt:215-223`) — and it stays broken for that fd, because the generation never
matches again. A seek fails; the player sees EIO on a perfectly good file. Proven by reading
(the reaper's conditions and the generation check are explicit); no test.

**One-line fix:** core-side, hold an `Activity` (or `in_flight` pin) for the life of
`RootRead`, i.e. a `rust/` change — so either fold it into the phase-3 handle work or record
it as an accepted limitation with a comment that no longer overclaims. In this task's scope,
the honest minimum is to delete the false sentence in `doc.rs:23` and state the 10-minute bound.

### I3 — The report's shared-system-uid premise is wrong; it hid the actual dependency

Report lines 294-297: "the *system* flavour is `android.uid.system`". It is not.
`android/app/src/main/AndroidManifest.xml` has no `sharedUserId`, and
`app/build.gradle.kts:169` only mentions it in a comment; the installed app runs as an ordinary
uid (10251, live-checked by the controller). I checked every place that could depend on the
assumption:

- **Labels do not depend on it.** `QUERY_ALL_PACKAGES` is in the *main* manifest
  (`AndroidManifest.xml:10`), so `getApplicationInfo`/`getApplicationLabel` work for an
  ordinary-uid app. The risk in the report's last bullet ("whether `apps:` label lookups work
  with `android.uid.system`") is misdirected; the label path is fine, and I1 is the real cost.
- **The dropped containment check does not depend on it either.** `absPathBytes` can only
  produce descendants because `DocIds.relProblem` rejects a leading `/`, `..`, `.`, empty and
  trailing segments and NULs (`DocIds.kt:243-260`) and `pkgProblem` rejects `/`, `.`, `..`, NUL
  (`:262-270`). Since `root:` (`/`) is published anyway, dropping `canonicalInside` for root
  kinds adds no reachability. The report's *reason* is wrong but the conclusion holds.
- **What does depend on the ordinary uid is the thing that broke:** the app's *process* mount
  namespace is the reduced one, so any daemon it spawns inherits it — B1. The wrong premise is
  why the report checked the wrong risk ("one device query to confirm labels") instead of the
  namespace.
- No new code branches on the uid (`grep` for `myUid|geteuid|android.uid` in the new Kotlin:
  none; the only `geteuid` is the fix's guard).

**One-line fix:** correct the premise in the report/ledger — "uid 10251, ordinary app, reduced
mount namespace" — so the next phase does not re-derive the wrong model.

## Minor

### M1 — `ProviderIo.error` is one process-wide field written by concurrent binder threads

`ProviderIo.kt:64`, cleared at `:85`/`:122`, read through `reason()` (`BlazerDocumentsProvider.kt:343`)
and `lastErrorText()` (`ProviderIo.kt:297`). Two simultaneous root queries: the failing one can
have its text wiped by the succeeding one's `error = null`, so the `FileNotFoundException`
reads `": the operation failed"` or carries the other call's reason. Message-only; no behaviour
change. Fix: return `(result, message)` from `list`/`stat` instead of a shared field.

### M2 — `isConfigured()` stayed process-global while configuration became per-context

`RootSupport.kt:45` vs `:48`. The provider can set `configuredPath` while `Core.ctx` was never
pointed at the daemon, and the pane's gate `PaneFragment.kt:1393` then lets `loadProperties`
through with an unconfigured `Core.ctx` → the properties dialog shows nothing instead of the
"not configured" path. Practically unreachable (a root-kind listing at `PaneFragment.kt:592`
always configures first) and the observable result is the same empty dialog. Fix: remember the
configured context ids and gate on the caller's own context. Existing callers are otherwise
byte-identical — `configure` still always re-verifies and always calls `nativeSetRootdPath`,
so the default-argument refactor does not change pane behaviour.

### M3 — One `onRead` can stall every other document for up to 30 s

`ProviderIo.kt:194-239`, `:278-287`; one HandlerThread is what the brief mandates, so this is
by design — just record the bound: one request's deadline is `REQUEST_TIMEOUT = 30 s`
(`client.rs:49`), and a stuck read occupies the only callback thread, delaying all other open
documents (never the pane, which has its own context). `onGetSize` frozen at open and the
256 KiB short reads (`proto.rs:38`) are legal and documented.

## Attacked and held up (no finding)

- **Second native context lifetime.** Created once per process in `ProviderIo.context()`
  (`:255`), never freed; `ProviderIo` is an object, so a recreated provider does not add
  another. One extra `JobEngine` (2 workers) and one extra `blazer-rootd` are the cost; the
  brief and plan accept both. `context()` is `@Synchronized` and only marks `rootConfigured`
  after `RootSupport.configure` succeeds, so a failed extraction retries instead of poisoning
  the session.
- **Proxy-fd threading and `onRelease`.** Every callback is one bounded bridge call on
  `blazer-provider-io`; no UI queue, no `Core` pool, no pane lock (`ProviderIo.kt:194-239`).
  `onRelease` nulls the handle before closing (`:235-241`), so a second release is a no-op and
  a second `nativeDocClose` is a typed `NotFound`, not a second free; the `openRead` `finally`
  also zeroes `docHandle` before returning (`:174`) so a successful open is never closed twice
  and a thrown `openProxyFileDescriptor` closes exactly once. A failed read becomes `EIO`, never
  EOF (`:216-223`).
- **Read-only at every layer.** `mode != "r"` refused first (`BlazerDocumentsProvider.kt:242`),
  `read_only == false` refused at the ABI boundary with `NotSupported` (`abi.rs`, and both
  `tests/doc.rs` and `DocBridgeTest` assert code 12), the fd is `MODE_READ_ONLY`, and
  `onWrite`/`onFsync` throw `EBADF` instead of accepting bytes (`ProviderIo.kt:226-233`). No
  create/delete/rename/move/thumbnail overrides exist, and document flags are 0 everywhere
  (`addRow`), so the framework's own defaults refuse the rest.
- **Listing lifetime/free and error paths.** `nativeListFree` runs in `finally` around
  `nativeListBytes` (`:99-102`), `ListingModel` owns a JVM copy, so no cache id escapes; a
  decode failure returns null with text. An OOM in `nativeListBytes` still frees.
- **Traversal and docId forms.** `apps:` root = `encodeApps(null,null)`, package =
  `encodeApps(pkg,null)`, inside = `encodeApps(pkg, rel)`; `childDocId` validates through
  `encodeApps`/`encodePath` and returns null rather than publishing an unopenable id; listing
  names are rejected if they contain `/` or NUL (`:220`); the `apps` filter requires exact
  UTF-8 round-trip plus `PackageNames.looksLike` (`:183-193`). `DocIds` is untouched and its 26
  tests are green.
- **`RootSupport` existing callers.** `configure(context, ctx = Core.ctx)`: the only pane call
  site (`PaneFragment.kt:592`) keeps the old argument list, so it configures `Core.ctx` exactly
  as before; extraction/CRC/cleanup is unchanged; `error` semantics unchanged. Only the
  `isConfigured()` global (M2) is subtly weaker.
- **Error/ABI conventions.** `blazer_doc_read` only uses `read_at` (Unsupported →
  `NotSupported`, not `Io{0}`), negative offset → `InvalidName`, a 0-length read → 0 with no
  error, EOF → 0 with no error; `get`/`take` go through `HandleTable` so a stale id can never be
  a dereference. `blazer_doc_close` is the one new export without `guarded!` (`abi.rs:1236`) —
  that matches the crate's existing `blazer_ctx_free`/`blazer_search_free` and the only panic
  source (lock poisoning) is already absorbed, so I am not calling it a finding.

## Not proven by test (device step must cover)

Namespace under the ROM's SELinux (B1 fix), `/data/data` listing as uid 0, label resolution for
an ordinary-uid app, proxy-fd seek/short-read behaviour in DocumentsUI, `root:` and `tmp:`
regression, and a read-back md5 of a `tmp:` file through `content read`.
