# Task 2a, fix round 2 — the reviewer's four remaining findings

Status: **done**.  Every item is implemented and proven; the `// TEMP DIAG`
instrumentation stays for the verification round as instructed.  Nothing
installed, no adb.

## I1 — `apps` labels: one sweep, not one query per package

**Changed** (`provider/BlazerDocumentsProvider.kt`):

- `appLabel(pkg)` is now `labels()[pkg]` — a map lookup.
- `labels()` builds the map once per invalidation: `labelCache.cache` read
  outside the monitor, then a double-checked `synchronized(labelCache)` around
  `sweepLabels()` (binder threads run concurrently).
- `sweepLabels()` makes **one** `packageManager.getInstalledApplications(0)`
  call, maps `packageName -> getApplicationLabel(info)`, and returns an empty map
  on any exception (a refused or wedged `PackageManager` must not break the
  listing — every package then shows its entry name, exactly as before).
- `queryRoots()` calls `invalidateLabels()`, so a picker refresh is the moment a
  newly installed package gets its label on the next `apps:` query.
- `displayNameOf` is untouched: a package root shows the label, a document
  *inside* a package shows its file name, and an unknown package falls back to
  the entry name.

**Proven:** the change removes the per-child call by construction (one call site,
`getInstalledApplications`, and one `getApplicationLabel` per *info from that
list* — no `getApplicationInfo(pkg)` anywhere: `grep -c getApplicationInfo` is 0).
Not unit-testable on the host: the sweep needs a real `PackageManager`, and a
fake would test the fake.  The device check is one `apps:` listing (should show
labels and be visibly faster on a cold provider).

## I2 — a document handle survives the daemon's idle reaper

**Changed** (`android/rust-jni/src/doc.rs`):

- `DocHandle` now keeps `ctx: Arc<Ctx>`, `location: Location`, the `backend: Arc`,
  and the `path`; `open` takes `&Arc<Ctx>` (the ABI call site is unchanged).
- `read_at` = one `read_once`; on `Err(first)` where `is_session_loss(&first)`:
  `reopen()` once, then `read_once` the **same offset into the same buffer**.
  A failed reopen or a failed retry returns `first` — the original cause is never
  masked by the secondary failure, and no short read is invented.
- `reopen()` resolves the stored location through the same context (the registry
  is per context) and falls back to the pinned backend if it no longer resolves;
  the fresh `ReadHandle` replaces the stale one in place, so every later read
  uses the new session.
- The module doc no longer claims a handle "cannot be evicted"; it says the
  opposite and describes the reopen.
- The reported `size` is deliberately **not** refreshed by a reopen: the proxy fd
  was handed out with that size, so a later change would lie to the reader.

**Detecting the class** — worth attacking (below): the core types these as
`FsErrorKind::Disconnected`, but a *read* goes through
`ReadHandle::read_at`, whose `io::Error` has already stringified the core error.
So `is_session_loss` matches `Disconnected`, and also `Io { errno: 0 }` whose
message starts with `"disconnected: "` (the `FsError` display prefix for that
kind).  A real `NotFound`, `AccessDenied`, `Io { errno: 5 }`, `Interrupted` or
`NotSupported` never matches.

**Proven** by a new host test that really kills the session
(`tests/doc.rs::a_handle_survives_the_daemons_idle_reaper`): it registers a
`RootBackend` with `with_idle_shutdown(100 ms)` in the live context's registry,
opens a tag-2 document, reads 4 bytes, sleeps 400 ms, **asserts the daemon pid
changed** (so the session really went away — the test cannot pass vacuously),
then reads at offset 4 through the *same handle* and gets `4567`.  Red first: on
the unfixed code the second read returned
`io: …/payload.bin: disconnected: the root daemon was restarted; this handle
belongs to the old session (errno 0)` (code `-20`), which is exactly the phone
symptom the reviewer described.

Kotlin needs no change: the provider's `DocCallback` never sees the typed error
now, it gets bytes.

## 3 — the no-op re-root is gone

`android/rust-jni/src/bin/blazer_rootd.rs`: `chroot("/")` and `chdir("/")` are
deleted, `NsOutcome` is down to `setns`, and the doc comment says why they were
wrong (the kernel re-roots `fs->root` with `setns`; the real defect was
`RootBackend::local_route`).  Kept: `setns`, `BLAZER_ROOTD_NO_SETNS=1`, and the
startup `pid/setns/mnt_ns` + `startup statx` diagnostics.

The diag line's shape changed with it: **`chroot=…` is gone** from the startup
line (there is no such step any more).  Anyone grepping the old format should
use `pid=… setns=… mnt_ns=…`.

**Proven:** `strings … libblazer_rootd.so | grep -c chroot` on the shipped APK is
`0`, while `BLAZER_ROOTD_NO_SETNS`, `/proc/1/ns/mnt` and `startup statx` are
still there.

## 4 — minors

**4a, `ProviderIo.error` is per call.**  The shared `@Volatile var error` is
gone.  `list`/`stat` return `ProviderIo.IoResult<T>` (the value, or *this call's*
failure text, plus `reason` = `": <text>"`), and the provider builds its
`FileNotFoundException` messages from that result.  Two binder threads can no
longer read each other's text; `openRead` already threw its own message and is
unchanged.

**4b, the gate is per context.**  `RootSupport` now keeps
`configuredContexts: HashSet<Long>` and `configure()` records the context it
succeeded for; `isConfigured(ctx: Long)` answers for one context and the no-arg
`isConfigured()` = `isConfigured(Core.ctx)`, i.e. the pane's own.  The provider no
longer depends on the global: `ProviderIo.isConfigured()` is its own state
(`handle != 0L && rootConfigured`), and root-kind failures append
"(the provider's root session is not configured)" only when *its* session is the
missing one.  Effect: the provider configuring first no longer makes the pane
believe `Core.ctx` is configured (that was the reviewer's point).

**4c, the single callback thread — stated, not changed.**  It cannot block on
anything the pane holds:

- the pane uses `Core.ctx`, the provider its own `Ctx`; each `Ctx` has its own
  `Registry`, hence its own `RootBackend` instances, connection mutexes, pending
  queues and (separate) daemon processes.  Nothing in `blazer_doc_read` takes a
  lock that `Core.at(...)`/`Core.io(...)` work also takes;
- the JNI handle table (`handles::docs()`) is process-global but only the
  `blazer_doc_*` calls touch it, and only provider code calls those; its lock is
  a map lookup, never held across I/O;
- the callback thread *can* block on the provider's own work: one `read_at` may
  wait up to one request deadline (`READ` uses `REQUEST_TIMEOUT = 30 s`) for the
  daemon, and `reopen` may spawn `su` (bounded by the same handshake deadline).
  That delays other provider reads and nothing else, which is the designed
  trade — so I did not add a second thread or a timeout of my own.

## Results (quoted)

```
cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
   binaries 42, passed 353, failed 0        (exit 0)
```

```
cd /home/comrade/builds/android/blazer-documentsui/android/rust-jni && nice -n 15 cargo test
running 5 tests   … 5 passed        (unittests src/lib.rs)
running 4 tests   … 4 passed        (tests/doc.rs — includes the new idle-reaper test)
running 9 tests   … 9 passed        (tests/host_fixtures.rs)
   total passed 18, failed 0          (exit 0; 17 before + the new test)
```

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
nice -n 15 ./gradlew assembleSystem
> Task :app:cargoNdkArm64
> Task :app:lintVitalSystemRelease
> Task :app:assembleSystem
BUILD SUCCESSFUL in 11s
```

APK: `android/app/build/outputs/apk/system/release/app-system-release.apk` —
15,002,517 B, 2026-11-30 00:38:57, md5 `5b27c42d2291bf59ddb4576f1797a641`
(2,784 B smaller than the previous build: the `chroot`/`chdir` code left).

## What a reviewer should attack

- **The reopen's error detection is partly a string match.**  `is_session_loss`
  needs the `"disconnected: "` prefix because `RootRead::read_at` stringifies the
  typed error before `doc.rs` sees it; that is *our* display format
  (`FsErrorKind::Disconnected.name()` + `": "`), but it is a coupling between two
  crates that a future `Display` change would silently break.  The clean fix is
  in core (`ReadHandle::read_at` would need a typed error), which this round is
  not allowed to touch.  A cheap guard exists: the `--test` above fails loudly if
  the class is ever missed again.
- **Reopen loop / masking.**  Exactly one retry, only for that class, and the
  original error is returned when the retry fails.  Not retried: `NotFound`,
  `AccessDenied`, `Io`, `Interrupted`, `NotSupported`.  A repeated idle-stop
  during the retry returns the first error rather than looping.
- **`DocHandle` now holds `Arc<Ctx>`.**  A handle keeps its context (and that
  context's worker threads) alive until the fd is released; the provider never
  frees its context, so this only matters for a caller that frees a context with
  handles still open.  Also: `resolve` on reopen can hand back a *different*
  backend instance than the one that served the open (same spec, same path), so a
  document cannot silently change backend — but the fallback pinned `Arc` is what
  gets used if the registry no longer resolves at all.
- **The reopen's size.**  A file that grew while the fd sat idle still reports
  the old size, because the fd was created with it.  Reads past it get short/0
  reads; that is the proxy-fd contract, not a new bug.
- **The label sweep's staleness.**  Labels are rebuilt only on `queryRoots`; a
  package installed between two `queryRoots` calls shows its entry name until the
  next one.  A package *uninstalled* meanwhile keeps its stale row (the listing
  still shows the entry, because `/data/data/<pkg>` can linger).  One extra
  binder call per `queryRoots` is the cost; `getInstalledApplications(0)` on a
  400-package device is a few tens of ms, on a binder thread, not the main one.
- **Per-call error plumbing.**  `IoResult` is a new public shape inside the
  provider package; `openRead` still throws instead of returning one (it has a
  single failure mode and the fd has to be created or not).  If a caller ever
  needs the typed code as well as the text, that belongs in `IoResult`, not in a
  revived shared field.
- **`RootSupport.isConfigured()` still evaluates `Core.ctx`** for its no-arg
  form, which creates the pane's native context as a side effect on first call.
  That is unchanged from before, and the provider never uses the no-arg form.
- **TEMP DIAG is untouched** (`fs-root/src/diag.rs`, the `strict.rs` walk logging,
  the startup `ns`/`statx` lines, the provider's `BlazerProvIo`/`BlazerProvDoc`
  logs) and comes out in the separate cleanup round, per the brief.
