# Task 2a brief — root-backed provider roots (read-only) + provider IO

Project: `/home/comrade/builds/android/blazer-documentsui` (not git; do not initialise).
Plan: `docs/superpowers/plans/2026-11-29-documents-provider.md` (v2, phases 1-2).
Review history: `study/16_review_plan_documents_provider.md`.
Phase 1 (accepted) shows the shape: `provider/DocIds.kt`,
`provider/BlazerDocumentsProvider.kt`, `DocIdsTest.kt`.
This brief is the only requirements source. Where it disagrees with the plan, this brief
wins; if something here is impossible, stop and report rather than improvising.

## Goal

The provider gains four more roots — `termux`, `apps`, `root`, `tmp` — readable through
the Rust core and the root daemon, with `openDocument` served as a **seekable proxy fd**
(not a pipe). Read-only: writes, create, delete, rename, move stay unsupported in this
task.

## Non-goals

- No write support of any kind (`openDocument` with `w`/`rw`/`wt` still fails).
  Reason: the core's `WriteHandle` is sequential-only (`Write + finish/sync`), there is
  no positional `write_at`; positional writes are a phase-3 decision, do not invent one.
- No picker wiring (`PickActivity`, `LocalDoc`) — that is task 2b.
- No UI restyle, no icon work, no search/recent/thumbnails.
- Do not edit `rust/` (the core workspace). `android/rust-jni/` is in scope.

## Files

Add:

1. `android/rust-jni/src/doc.rs` — doc handles + JNI functions.
2. `android/app/src/main/java/dev/blazer/files/provider/ProviderIo.kt` — the provider's
   own native context and the proxy-fd plumbing.
3. `android/rust-jni/tests/doc.rs` — host tests for the new JNI crate surface (or the
   in-crate `#[cfg(test)]` style already used there, whichever fits the crate).

Edit:

4. `android/rust-jni/src/lib.rs` — module list.
5. `android/rust-jni/src/jni_bridge.rs` (or wherever the JNI exports live) — export the
   new functions with the existing ABI/error conventions.
6. `android/app/src/main/java/dev/blazer/files/NativeBridge.kt` — declare them.
7. `android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt` —
   publish the four roots, route queries/open by root kind, keep `sd`/`dl` as they are.
8. `android/app/src/main/java/dev/blazer/files/ui/RootSupport.kt` — allow configuring
   **a given context** (default stays `Core.ctx`), so the provider can point its own
   context at the same daemon path. Keep the existing public behaviour intact.
9. `android/app/src/main/java/dev/blazer/files/ui/PaneFragment.kt` — `Termux home` row
   becomes `kind = 2`; add an `Apps` row (`kind = 2`, path `/data/data`). Labels/icons
   for apps are not in this task.

## JNI API (exact)

```rust
nativeDocOpen(ctx: i64, location: &[u8], read_only: bool) -> i64   // handle id, 0 = error
nativeDocRead(handle: i64, offset: i64, buf: &mut [u8]) -> i32     // bytes, 0 = EOF, <0 = error
nativeDocSize(handle: i64) -> i64                                  // -1 = unknown
nativeDocClose(handle: i64) -> i32
```

- Handles go in a fresh `HandleTable<DocHandle>` (same module pattern as `handles.rs`);
  ids are never reused; a stale id is a typed error.
- `DocHandle` holds the backend from `ctx.registry.resolve(location)` (clone the `Arc`),
  the `Box<dyn ReadHandle>` and the known size.
- `nativeDocRead` uses `ReadHandle::read_at` (positional) and falls back to nothing else:
  if `read_at` is unsupported for a backend, return the typed error.
- Errors must set the existing last-error fields (`nativeLastError`, `nativeLastErrorCode`)
  the same way the other functions do; no panics across FFI.
- Locations come from Kotlin with the existing tag encoding (`PathBytes.localLocationOf`,
  `rootLocationOf`); no new location kinds.

## Provider IO (Kotlin)

`ProviderIo` object:

- One lazily created native context of its own (`NativeBridge.nativeContextNew(2)`),
  never `Core.ctx`, so a document held open by another app cannot queue ahead of the
  pane's listings. Configure its root daemon path once via the refactored
  `RootSupport.configure(...)`.
- `fun list(location: ByteArray, sortKey: Int, reverse: Boolean, hidden: Boolean):
  ListingModel?` — call `nativeList`/`nativeListBytes`, **free the listing**, decode with
  the existing `ListingModel`. Return null + error on failure.
- `fun openRead(location: ByteArray): ParcelFileDescriptor` —
  `nativeDocOpen(..., read_only = true)`; if the size is -1, stat first (see below) and
  fail the open if it is still unknown; then
  `StorageManager.openProxyFileDescriptor(MODE_READ_ONLY, callback, handler)`.
- One `HandlerThread` named `blazer-provider-io`, started once, never stopped.
- The `ProxyFileDescriptorCallback` implements `onGetSize` (the resolved size),
  `onRead(offset, size, data)` (`nativeDocRead` into `data`, return the byte count) and
  `onRelease` (`nativeDocClose`). `onWrite`/`onFsync` must not be silently permissive:
  this phase is read-only.
- Every callback must be bounded: no UI-queue work, no Core (UI) calls, no lock that the
  pane holds. `Core`-style helper pools are off limits here.

## Provider behaviour

Publish, in addition to `sd`, `dl`:

| rootId | title | kind | lookup |
|---|---|---|---|
| `termux` | Termux home | root | `/data/data/com.termux/files/home` |
| `apps` | Apps | synthetic | `/data/data` children, package-name entries |
| `root` | Device root (uid 0) | root | `/` |
| `tmp` | tmp | root | `/data/local/tmp` |

- Root kinds list and stat through `ProviderIo` (root location), never `java.io.File`.
- `apps`: children of the root document are the `/data/data` entries whose name looks
  like a package name; display name = application label when `PackageManager` resolves
  it (the app holds `QUERY_ALL_PACKAGES`), else the entry name; MIME dir. A package
  document maps to `/data/data/<name>` and its children list normally through root.
  Do not query `PackageManager` per child — resolve labels lazily and cache them.
- Flags: directory roots get `SUPPORTS_CREATE` **only** if create is implemented — it is
  not, so keep flags 0. No thumbnails anywhere.
- `openDocument`: `"r"` → local real fd (existing code) or `ProviderIo.openRead` for root
  kinds; every other mode keeps failing with the existing message.
- Column set unchanged. `COLUMN_SIZE` for files only.
- Missing/error cases stay `FileNotFoundException`.
- `sd`/`dl` behaviour must not change; `DocIds` and its tests must keep passing unchanged.

## UI

- `Termux home` row: `kind = Core.KIND_ROOT` (2), same path.
- New `Apps` row: `kind = 2`, path `/data/data`, subtitle says root.
- No other UI change.

## Tests

- `android/rust-jni`: host tests that open a temp file through the local backend via the
  new API, read at offsets (including past EOF and a 0-length read), check size, double
  close, stale id, and an open of a missing path. Root-daemon coverage only if the
  existing test harness already supports `BLAZER_ROOTD_NO_SU` cheaply; otherwise say so.
- `android/app`: `DocIdsTest` must stay green unchanged; add a test only where the new
  logic is testable without Android (it mostly is not — say so in the report instead of
  writing a fake test).

## Verification you must run and quote

```
cd /home/comrade/builds/android/blazer-documentsui/rust && nice -n 15 cargo test
cd /home/comrade/builds/android/blazer-documentsui/android/rust-jni && nice -n 15 cargo test
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
```

Do not install, do not touch the phone. The controller does the device step.

## Report

`.superpowers/sdd/documents-provider/task-2a-report.md`: status, files, the JNI contract
as built, how the root listing/open path works, every command with quoted result lines,
decisions made where this brief was silent, and anything a reviewer should attack
(especially: lifetime of the second context, proxy-fd callback threading, listing
lifetime/free, apps label caching, and the read-only guarantee).
