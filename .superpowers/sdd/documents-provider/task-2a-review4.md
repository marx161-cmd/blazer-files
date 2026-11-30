# Task 2a review 4 — cleanup round, gate

Reviewed: the current tree (2026-11-30 01:24), `.superpowers/sdd/documents-provider/task-2a-cleanup-report.md`,
`task-2a-review3.md` (the four conditions), and `/tmp/opencode/snap-phase2a/rust` as the
pre-task baseline. Read-only: no adb, nothing modified except this file. I re-ran all three
suites myself and re-diffed the tree against the snapshot; I did not take the report's
numbers on trust.

## Verdicts

**Spec compliance: PASS.** F1, F2 and F3 are all closed against the tree, and the
sanctioned `rust/` edits are recorded (below). Condition 4's *substance* is met; the only
outstanding item is that `progress.md` still carries the stale rows (`Cleanup + F1/F3
(round 5) running`, `Cleanup round … not started`). That is the controller's bookkeeping,
not a code finding — the record now exists in two durable places (the cleanup report and
§"`rust/` edit record" here).

**Code quality: acceptable with two minor findings.** Neither blocks 2b; both are the same
"two adjacent `Long?` values" hazard the fix was about, one in the test's claim and one in
`addDocumentRow`. The F1 fix itself is correct at every row-producing call site.

**Is 2a DONE? YES.** No code change is required for this gate. See the closing statement.

## F1 — positional `MatrixCursor` row (confirmed fixed)

`BlazerDocumentsProvider.kt:514-535` builds the row from one pure helper,
`documentRowValues` (`:625-643`), and writes it one value per slot:

```
val values = documentRowValues(
    documentId = DocIds.encode(doc), displayName = displayName, mime = mime,
    mtimeMs = mtimeMs, size = size,
)
for (value in values) row.add(value)
```

`DOCUMENT_COLUMNS` (`:573-579`) is `[ID, NAME, MIME, FLAGS, LAST_MODIFIED, SIZE]`; the
helper returns `listOf(documentId, displayName, mime, 0, mtimeMs, size)` — six values, same
order, nulls kept in their own slot (`Long?` → `Any?`). I checked every producer of a
document row: `addDocumentRow` (`:498`), the synthetic-root branch (`:87`), `addRootRow`
(`:105`), `appsChildren` (`:198`) and `rootChildren` (`:228`) all call `addRow`; there is
no other `newRow()`/`row.add` for `DOCUMENT_COLUMNS` (`rg newRow|\.add\(` → the root cursor
at `:55-61`, which uses *named* `Root.COLUMN_*` adds, and `:522-534`). `addDocumentRow`'s
two `Long?` arguments are in the right order (`size`, then `file.lastModified()`).

Wire mtimes already arrive as `null` at the call sites (`ListingModel.mtimeNs` /
`EntryView.mtimeNs` map `Long.MIN_VALUE` to null), so the exact failing shape (size present,
mtime null) reaches the helper as `mtimeMs = null, size = 4096` and now lands in slots 5
and 6 respectively.

**Is the test a real guard?** Yes for the defect it pins, no for column order. Pasted back
into `documentRowValues`, the pre-fix shape (add mtime only when non-null, then size)
produces a 5-value list for the size-only case and a 4-value list for the both-unknown case,
so `anUnknownMtimeKeepsItsSlotAndTheSizeStaysInItsOwn` (`values[4] == null`) and
`aRowWithNeitherTimeNorSizeStillHasSixSlots` (`size == 6`) both fail — the red-then-green
claim is sound **from reading**. It cannot catch a reorder of `DOCUMENT_COLUMNS`, because
the expected order is a hard-coded literal (`DocumentRowValuesTest.kt:24`), not derived from
the provider — see finding 1.

## F2 — TEMP DIAG (confirmed stripped)

Grep over the whole tree excluding `study/`, `docs/`, `.superpowers/` (and not excluding
`build/`/`target/`, which is stricter): `TEMP DIAG`, `blazer-rootd.log`,
`blazer-rootd.debug`, `BlazerProv` → **0 hits each** (`rg` exit 1). No `diag` identifier
remains under `rust/crates`, `android/rust-jni/src`, `android/app/src` (the only hit is the
word "diagnostics" in a `jni_bridge.rs` comment).

- `rust/crates/fs-root/src/diag.rs` is gone; `lib.rs` has no `mod diag`.
- `strict.rs` and `lib.rs` are **byte-identical** to
  `/tmp/opencode/snap-phase2a/rust/crates/fs-root/src/` (`diff` exit 0 for both).
- The whole `rust/` tree differs from the snapshot in exactly two source files
  (`client.rs`, `bin/blazer_rootd.rs`; plus `target/` build output and the pre-existing
  `vendor/smb-transport` that the snapshot does not contain). `Cargo.toml`/`Cargo.lock`
  are unchanged, so the module deletion did not move dependencies.
- Daemon: `android/rust-jni/src/bin/blazer_rootd.rs:32-56` still `setns`es to
  `/proc/1/ns/mnt` with `CLONE_NEWNS` before `fs_root::serve`, honours
  `BLAZER_ROOTD_NO_SETNS=1` (`:33-36`), skips when `geteuid() != 0`, and on the ns path
  emits exactly one line (the open-error and setns-error branches are mutually exclusive).
  `libc` still in `android/rust-jni/Cargo.toml:26`. Behavioural proof on device is the
  controller's (`mnt:[4026534301]`); I could not re-run it read-only.
- APK agrees (I unpacked the controller's artefact): `lib/arm64-v8a/libblazer_rootd.so`
  contains `BLAZER_ROOTD_NO_SETNS`, `/proc/1/ns/mnt`, `blazer-rootd: not entering init's
  mount namespace: `; `startup statx`, `blazer-rootd.log|.debug`, `open_dir_strict path=`
  → 0 strings; `classes.dex` → 0 for `BlazerProvIo|BlazerProvDoc|TEMP DIAG|startup statx`.

## F3 — dead configuration state (confirmed gone)

`rg configuredFor|configuredPath` over the app source (excluding docs/study/superpowers) →
0 hits. `RootSupport.kt` keeps `configuredContexts` (`:40`), `isConfigured()` (`:48`),
per-context `isConfigured(ctx)` (`:52`) and the one add in `configure()` (`:113`). No
reader of the deleted fields anywhere; both flavours compile and the 158/158 tests pass.

## `rust/` edit record (sanctioned, verified against the snapshot)

`diff -rq /tmp/opencode/snap-phase2a/rust rust` → exactly:

```
crates/fs-root/src/client.rs             differ
crates/fs-root/src/bin/blazer_rootd.rs   differ
```

1. `client.rs` — `local_route` is now conditional (`termux_home_is_readable()`, a `OnceLock`
   probe) and segment-aware (`== dir` or `starts_with(dir + '/')`), with five new tests in
   `mod tests` (`client.rs:1871-1968`): `termux_home_is_local_only_when_the_probe_allows_it`,
   `termux_route_matches_on_a_segment_boundary`,
   `shared_storage_routes_stay_local_whatever_the_probe_says`,
   `shared_storage_is_not_matched_by_a_bare_byte_prefix`,
   `the_probe_is_stable_and_the_default_is_off_outside_a_device`. This is the sanctioned
   behaviour change from the routefix round. All five ran and passed (log lines quoted
   below).
2. `bin/blazer_rootd.rs` — the diff is a **module doc-comment addition only** (8 lines
   saying the APK copy is `android/rust-jni/src/bin/blazer_rootd.rs` and does the `setns`);
   no code change (`diff -u` shows only the `//!` block).
3. The temporary diag module (`diag.rs` + its hunks in `lib.rs`/`strict.rs`) is deleted;
   those two files are byte-identical to the snapshot again. **2b must still not assume
   `rust/` is the phase-0 baseline**: the two files above are deliberate, and
   `rust/vendor/smb-transport` is present in the tree but absent from the snapshot.

## Commands I ran (2026-11-30, current tree)

```
cd android/rust-jni && nice -n 15 cargo test          exit=0
  unittests src/lib.rs                     5 passed, 0 failed
  tests/doc.rs                             4 passed, 0 failed  (idle-reaper test included)
  tests/host_fixtures.rs                   9 passed, 0 failed
  18 passed, 0 failed
```

```
cd rust && nice -n 15 cargo test                       exit=0
  42 "test result: ok" lines; 353 passed, 0 failed
  test a_daemon_whose_output_closed_is_restarted ... ok   (tests/review14.rs)
  warning: unused variable: `cx`  crates/fs-root/tests/root_backend.rs:323  (pre-existing)
```

```
cd android && nice -n 15 ./gradlew test --rerun-tasks  exit=0
  BUILD SUCCESSFUL in 45s
  testDevDebugUnitTest:    158 tests, 0 failures, 0 errors, 1 skipped
  testSystemDebugUnitTest: 158 tests, 0 failures, 0 errors, 1 skipped
  DocumentRowValuesTest:   3 tests, 0 failures (both flavours)
  1 skip = pre-existing NetBridgeTest.liveLocalSshdIfAvailable
```

APK artefact: `android/app/build/outputs/apk/system/release/app-system-release.apk`,
14,994,181 B, md5 `2d0e642713a91d267ac3ebb2baf751f3` — the controller's `2d0e6427…`.

## Known flake (pre-existing, not this round)

`tests/review14.rs` is byte-identical to `/tmp/opencode/snap-phase2a/rust/crates/fs-root/tests/review14.rs`
(`diff -q` → identical). It passed in my full run. The reported parallel-load failure
(`a_daemon_whose_output_closed_is_restarted`) is pre-existing and unrelated; it must not be
counted against this round and needs no action here.

## Findings

### 1. `DocumentRowValuesTest` claims a `DOCUMENT_COLUMNS` check it does not perform (minor)

`android/app/src/test/java/dev/blazer/files/provider/DocumentRowValuesTest.kt:14-17` says
"`DOCUMENT_COLUMNS` is asserted to match by name", but the expected order is the literal
`listOf("id","name","mime","flags","mtime","size")` at `:24`; nothing reads the provider's
array. **Failing scenario:** reorder `DOCUMENT_COLUMNS` (e.g. put SIZE before
LAST_MODIFIED) and leave the helper — the three tests stay green while every document row
shifts, the exact class F1 was. **One-line fix:** drop the false claim from the KDoc, or
make the order testable by deriving both `DOCUMENT_COLUMNS` and the helper from one
host-visible name list. Proven from reading; the green side is the test run above.

### 2. `addDocumentRow` still passes `size` and `mtimeMs` positionally (minor)

`BlazerDocumentsProvider.kt:499-505`: `addRow(..., if (file.isDirectory) null else
file.length(), file.lastModified())` against `addRow(..., size: Long?, mtimeMs: Long?)`.
Both are `Long?`, so swapping the two arguments compiles and fills the date/size columns
wrong. It is currently correct; the named-argument mitigation stops at the inner call.
**One-line fix:** name them here too (`size = …, mtimeMs = …`). Proven from reading; no
test covers this call (it needs `MatrixCursor`).

## Closing statement

**Task 2a is DONE.** F1 is fixed with a guard that really fails on the old shape, F2's
diagnostics are gone from the tree and the shipped APK, F3's dead fields are gone, and the
`rust/` edits are recorded (two files, both listed above). 42/353/0, 18/0 and 158+158/0
confirm the tree; the only follow-up is the controller replacing the two stale `2a` rows in
`.superpowers/sdd/documents-provider/progress.md` with this outcome.
