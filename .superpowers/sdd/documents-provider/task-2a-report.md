# Task 2a report — root-backed provider roots (read-only) + provider IO

Status: **done** — all four verification commands green at the final tree state
(2026-11-29 22:37). Read-only scope respected: no writes, no create/delete/
rename/move, no picker changes, no edits inside `rust/`, nothing installed, no
adb, no phone access.

Brief: `.superpowers/sdd/documents-provider/task-2a-brief.md`
Project: `/home/comrade/builds/android/blazer-documentsui` (not a git repo; no
commits, nothing initialised).

## Files

Added:

1. `android/rust-jni/src/doc.rs` — `DocHandle` (backend `Arc`, `Box<dyn
   ReadHandle>`, resolved size) + the read-error mapping.
2. `android/rust-jni/tests/doc.rs` — 3 host tests over the C ABI (local reads,
   typed errors, root daemon reads).
3. `android/app/src/main/java/dev/blazer/files/provider/ProviderIo.kt` — the
   provider's own native context, listing/stat, proxy-fd plumbing.
4. `android/app/src/main/java/dev/blazer/files/provider/PackageNames.kt` — the
   `/data/data` "looks like a package" predicate (pure Kotlin, no Android).
5. `android/app/src/test/java/dev/blazer/files/provider/PackageNamesTest.kt` —
   2 tests (accept/reject tables).
6. `android/app/src/test/java/dev/blazer/files/DocBridgeTest.kt` — 4 tests
   through `NativeBridge` (real JNI glue: declaration, arg mapping, byte-array
   copy-back, plus the root-daemon path from the host).

Edited:

7. `android/rust-jni/src/lib.rs` — `pub mod doc;`.
8. `android/rust-jni/src/handles.rs` — `docs()`: a fresh
   `HandleTable<DocHandle>`, same rules as `searches()`/`watches()`.
9. `android/rust-jni/src/abi.rs` — `blazer_doc_open` / `_read` / `_size` /
   `_close`, plus a `bytes_out` twin of `bytes_in`.
10. `android/rust-jni/src/jni_bridge.rs` — the four `Java_..._nativeDoc*`
    exports.
11. `android/app/src/main/java/dev/blazer/files/NativeBridge.kt` — the four
    declarations.
12. `android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt`
    — six roots published, dispatch by root kind, apps tree, proxy-fd opens.
13. `android/app/src/main/java/dev/blazer/files/ui/RootSupport.kt` —
    `configure(context, ctx: Long = Core.ctx)`; the daemon file logic is
    unchanged, the path is now set on the given context.
14. `android/app/src/main/java/dev/blazer/files/ui/PaneFragment.kt` — `Termux
    home` row becomes `kind = Core.KIND_ROOT` (2); new `Apps` row (kind 2,
    `/data/data`).
15. `android/app/src/main/res/values/strings.xml` — `browse_apps` = "Apps".

Not touched: `rust/`, the manifest, `DocIds.kt`, picker/`PickActivity`,
`STATE.md`, the plan, the ledger, review files, the phone.

## The JNI contract as built

Plain C ABI (host-testable, `src/abi.rs`):

```rust
blazer_doc_open(ctx: *mut Ctx, loc: *const u8, loc_len: usize, read_only: bool) -> i64
    // handle id > 0, or -code (always negative).  read_only == false is refused
    // with NotSupported (12): there is no positional write handle in this phase.
blazer_doc_read(handle: i64, offset: i64, buf: *mut u8, cap: usize) -> i32
    // bytes read (>= 0; 0 = EOF and also a 0-length read), or -code.
    // offset < 0 is InvalidName (9).  read_at only: no cursor fallback.
blazer_doc_size(handle: i64) -> i64
    // size, or -1 when unknown.  A failure is -code, so NotFound also reads -1;
    // the last-error channel disambiguates (see below).
blazer_doc_close(handle: i64) -> i32
    // 0, or -NotFound on a second/stale close.
```

JNI (`src/jni_bridge.rs`, class `dev.blazer.files.NativeBridge`):

```kotlin
external fun nativeDocOpen(ctx: Long, location: ByteArray, readOnly: Boolean): Long
external fun nativeDocRead(handle: Long, offset: Long, buf: ByteArray): Int
external fun nativeDocSize(handle: Long): Long
external fun nativeDocClose(handle: Long): Int
```

Conventions kept from the rest of the crate:

- every call `clear_last_error()` on entry and sets the thread-local
  last-error text + typed code (`nativeLastError`, `nativeLastErrorCode`) on
  failure, via the same `set_fs_error` / `set_last_error` helpers;
- `catch_unwind` guards on all four (`guarded!` in the ABI, `jguard` in the
  glue): no panic crosses FFI;
- ids come from `handles::docs()` (`HandleTable`), are never reused, and a stale
  id is a typed `NotFound` — never a dereference;
- `nativeDocRead` reads into a scratch `Vec<u8>` and copies back with
  `SetByteArrayRegion`, so a failed read never leaves half-written bytes in the
  caller's array (and the `jbyte`/`u8` reinterpretation is the only `unsafe`
  there).

`DocHandle::open` resolves the location through `ctx.registry.resolve`, clones
the backend `Arc`, opens `Box<dyn ReadHandle>` with a fresh `CancelToken`, and
takes the size from `ReadHandle::size()`, falling back to one `backend.stat` if
the backend cannot say. `read_at` is the only read path; the `ReadHandle`
default (`Unsupported`) is mapped to `NotSupported` (12), not to a generic
`Io{errno:0}`.

## How the root listing/open path works

1. `BlazerDocumentsProvider.onCreate` → `ProviderIo.attach(appContext)` (cheap;
   nothing extracted, no context created — the system creates the provider for a
   bare `queryRoots`).
2. First root operation → `ProviderIo.context()`: `nativeContextNew(2)` once
   (its own session, never `Core.ctx`), then `RootSupport.configure(app, handle)`
   once to point it at the same extracted `blazer-rootd`.
3. A docId is decoded by `DocIds`; root kinds map to an absolute path
   (`termux`/`root`/`tmp` = root path + rel, `apps:<pkg>[:<rel>]` =
   `/data/data/<pkg>[/<rel>]`) and to a **tag-2** location via
   `PathBytes.rootLocationOf`. No new location kinds; `sd`/`dl` stay tag-0 and
   keep using `java.io.File`.
4. List: `nativeList(loc, 0, reverse=false, hidden=true)` →
   `nativeListBytes` → `nativeListFree` in a `finally` → `ListingModel(bytes)`
   (the model owns its bytes, so the native cache entry is not kept).
5. Stat: `nativeProperties(loc, recursive=false)` →
   `PropertiesRecord.decode` (size, mtime, dir flag).
6. `openDocument`: `mode != "r"` refused first (phase-1 message); root kinds then
   stat once (a directory must fail as `FileNotFoundException`, not as a failing
   fd) and `ProviderIo.openRead` hands out
   `StorageManager.openProxyFileDescriptor(MODE_READ_ONLY, callback, handler)`.
7. Callback (all on the one `blazer-provider-io` HandlerThread):
   `onGetSize` = the size resolved at open; `onRead` = `nativeDocRead` into the
   caller's array (or a scratch when the array is larger than asked) and returns
   the byte count; a negative result becomes `ErrnoException(EIO)` so a failure
   is never mistaken for EOF; `onRelease` = `nativeDocClose` exactly once;
   `onWrite`/`onFsync` throw `ErrnoException(EBADF)`.

## Verification (exact commands, quoted)

```
cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
```
```
1) rust workspace exit=0
   binaries 42, passed 348, failed 0
```
(same as the phase-0 baseline: 42 binaries / 348 passed — `rust/` untouched. One
earlier run in this task hit a flake in the *untouched* tree,
`fs-root --test review14 a_daemon_whose_output_closed_is_restarted`
("four calls were all served by one daemon whose output is closed"), exit 101;
the same command then passed 3/3 in isolation and the full suite passed 348/0
twice after. No `rust/` file was edited.)

```
cd /home/comrade/builds/android/blazer-documentsui/android/rust-jni && nice -n 15 cargo test
```
```
2) rust-jni exit=0
   passed 17, failed 0
```
```
test result: ok. 5 passed; ...        (unittests src/lib.rs)
test result: ok. 3 passed; ...        (tests/doc.rs)
test result: ok. 9 passed; ...        (tests/host_fixtures.rs)
```

```
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
```
```
3) gradle test exit=0
BUILD SUCCESSFUL in 20s
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
Dev: 155 tests, 0 failures, 0 errors, 1 skipped
System: 155 tests, 0 failures, 0 errors, 1 skipped
```
(counts from `app/build/test-results/test*DebugUnitTest/TEST-*.xml`; phase-1
left 149/flavor, +2 `PackageNamesTest`, +4 `DocBridgeTest` = 155. `DocIdsTest`
26/flavor, 0 failures, unchanged. The 1 skipped is the pre-existing skip.)

```
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
```
```
4) assembleSystem exit=0
BUILD SUCCESSFUL in 9s
-rw-r--r--. 1 comrade comrade 14976925 Nov 29 22:37 app/build/outputs/apk/system/release/app-system-release.apk
```
(`assembleSystemRelease` and `lintVitalSystemRelease` both ran; lint did not
abort. The APK md5 differs run to run — it is not reproducible; 14,976,925 B.)

## Decisions where the brief was silent

1. **`-1` is both "unknown size" and `-NotFound`.** The brief fixes `-1 =
   unknown`, and the crate's scalar convention is `-code`. `blazer_doc_size`
   clears the error on entry, so `-1` with `lastErrorCode == 0` means unknown and
   `-1` with code `1` means a stale handle. `ProviderIo.openRead` checks
   `nativeLastErrorCode()` before applying the stat fallback; the Rust host test
   asserts both readings explicitly.
2. **`read_only = false` is refused at the ABI boundary** (`NotSupported`, text
   "writable document handles are not enabled yet") instead of being accepted and
   ignored — the read-only guarantee should not rest on the Kotlin caller.
3. **`ProviderIo.stat` added.** The behaviour table requires "list and stat
   through `ProviderIo`", the IO bullet list named only `list`/`openRead`. It
   uses the existing properties record; no new bridge call.
4. **The size fallback exists on both layers.** `DocHandle::open` stats when
   `ReadHandle::size()` is `None` (so the provider normally never needs a second
   round trip), and Kotlin still stats once through `nativeProperties` if
   `nativeDocSize` is still unknown, then fails the open.
5. **`PackageNames.kt` (new small file) + `PackageNamesTest`.** The package-name
   heuristic is the only new pure-Kotlin logic, so it got the test the brief
   allows ("add a test only where the new logic is testable without Android").
   Rule: ASCII, ≥ 2 dot-separated segments, each starting with a letter or `_`.
6. **`DocBridgeTest` (new small file).** The brief's app-side test bullet only
   named `DocIdsTest`; the *JNI glue* is also testable on the host (the same way
   `RootBridgeTest` does), and it is the layer a device would break first. 4
   tests: positional reads through `NativeBridge`, EOF/zero-length, double close,
   a refused writable open, a missing document, and a tag-2 daemon read.
7. **Root flags**: `Root.FLAG_LOCAL_ONLY` on all six roots (they are local files;
   keeps phase-1 behaviour). Document flags stay `0` everywhere; no
   `SUPPORTS_CREATE`, no thumbnails, no `FLAG_SUPPORTS_IS_CHILD` (not asked for).
8. **`apps` child order** is the core's name order of the `/data/data` entry
   names, not of the application labels — sorting by label would mean resolving
   every label in the list on the binder thread. Documented in the code.
9. **`apps` children are filtered to directories**, must be exact UTF-8, and must
   pass `PackageNames.looksLike`; anything else is skipped rather than published
   as a document id that would fail on open.
10. **Labels** are cached on a hit only (`ConcurrentHashMap`), so a package that
    gets installed later shows its label without a provider restart.
11. **Display names**: an apps *package root* (`apps:<pkg>`) shows the label; a
    document *inside* a package shows its file name (a label there would be
    wrong).
12. **`COLUMN_LAST_MODIFIED`** = `mtimeNs / 1_000_000`, omitted when the core has
    no time; `COLUMN_SIZE` for files only. Root and synthetic roots omit both.
13. **Child listings pass `hidden = true`**, matching phase 1 (which lists hidden
    files) and the pane.
14. **No `canonicalInside` containment check for root kinds.** It is a
    `java.io.File.canonicalFile` call, which under the system uid cannot even
    stat `/data/data/com.termux` — it would silently drop legitimate entries.
    The root kinds are explicitly "uid 0 sees everything", and any file reachable
    through `termux`/`tmp` is also reachable through the `root` root, so
    containment would not add a boundary. `sd`/`dl` keep phase 1's rule
    untouched.
15. **`RootSupport.configure` gained only the `ctx` parameter.** The extraction /
    size+CRC verification / old-copy cleanup logic is byte-for-byte unchanged
    (still re-verified on every call, as before); only `nativeSetRootdPath` now
    targets the given context. `isConfigured()` and `error` keep their meaning,
    so the pane's `loadProperties` gate behaves as before.
16. **Provider IO error text** (`ProviderIo.error`) is appended to the
    `FileNotFoundException` messages (`": <reason>"`) so a device-side failure
    says *why* (e.g. "the root daemon is not available").

## What a reviewer should attack

- **Lifetime of the second context.** `ProviderIo.handle` is created once and
  never freed (no `nativeContextFree`): the provider object can be destroyed and
  re-created by the system, and the process then holds one more context each
  time. Intended (process-scoped session, like `Core.ctx`), but it is a real
  choice to confirm. Note also that this is a *second* `blazer-rootd` process
  (the plan accepts that cost; idle shutdown is what keeps it bounded).
- **Proxy-fd callback threading.** One `blazer-provider-io` HandlerThread serves
  every open document, so a slow read of a big root file delays other documents'
  reads (never the pane's listings — different context and threads). There is no
  timeout of our own in `onRead`; the daemon's own deadline is the bound. Killing
  the thread is not implemented (deliberately: the brief says started once, never
  stopped).
- **`onGetSize` is frozen at open time.** A file that grows after the open is
  served up to the old size; a file that shrinks yields short reads (fine). This
  is inherent to "the resolved size" as specified.
- **Listing lifetime/free.** `nativeListFree` runs in a `finally`, and the
  `ListingModel` copies its bytes, so nothing holds a cache id. The one gap: if
  `NativeBridge.nativeListBytes` throws (OOM), the `finally` still frees — good —
  but `error` then says "the operation failed" rather than anything specific.
- **Apps label caching.** Hit-only cache: a listing of 400 packages still does up
  to 400 `getApplicationInfo` calls on the *first* query (then cached). If that
  is too much on a cold provider, the next step is a single
  `getInstalledApplications` sweep instead — not done here because the brief says
  "do not query per child; resolve lazily".
- **The read-only guarantee** has three independent layers: `mode != "r"`
  refused in `openDocument`; `read_only` refused in `blazer_doc_open`; the
  callback throws `EBADF` from `onWrite`/`onFsync`; the fd is opened
  `MODE_READ_ONLY`. Worth attacking from the protocol side (a caller passing
  `"rw"`, `"wt"`, `"wa"`) — all hit the first layer with the phase-1 message.
- **Two stats per root open** (`openRoot` stats, then `ProviderIo.openRead` opens
  and maybe stats again). Correctness-motivated (a directory must fail as
  `FileNotFoundException`); a reviewer may want the stat folded into the open.
- **`cargo clippy --all-targets` fails on this crate** — it already did before
  this task, with 9 `not_unsafe_ptr_arg_deref` errors on pre-existing `abi.rs`
  functions. My diff adds exactly one instance of the same lint class
  (`jni_bridge.rs::nativeDocRead`'s `jbyteArray`), which I silenced with
  `#[allow(clippy::not_unsafe_ptr_arg_deref)]` plus a comment. Clippy is not one
  of the four verification commands.
- **Device behaviour is unproven.** Nothing was installed and no adb was run
  (controller's step). In particular: whether `/data/data` lists under the ROM's
  SELinux policy as uid 0 through `su`, whether the `apps:` label lookups work
  with `android.uid.system`, and whether the proxy fd survives DocumentsUI
  seeking. The host tests cover the ABI, the JNI glue and the daemon, not those
  policy questions.
- **`apps` roots and `PackageManager`**: the provider holds `QUERY_ALL_PACKAGES`
  (main manifest, verified), but the *system* flavor is `android.uid.system` —
  worth one device query to confirm labels resolve rather than fall back to entry
  names.
- **No picker change**: `PickActivity`/`LocalDoc` still cannot return our URIs
  (task 2b), so the four new roots are reachable by external apps through the
  picker only as far as DocumentsUI itself enables them.

## Notes for the controller

- `STATE.md` was not updated (work-block state belongs to the controller's
  ledger); the durable facts to record are: six roots published, provider session
  separate, read-only, APK 14,976,925 B built at 22:37.
- Device step suggestions: `content query --uri
  content://<authority>.doc/root` should now show `sd:`, `dl:`, `termux:`,
  `apps:`, `root:`, `tmp:`; then `root:` children (needs su, APatch may prompt),
  `tmp:` children, `apps:` (labels), and a `tmp:` file read back through the
  provider (`content read`, or an app that opens the URI) compared by md5 with
  the on-device file.
