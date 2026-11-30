# Task 2b report — the picker returns our provider URIs

Status: **done** — both verification commands green at the final tree state
(2026-11-30 01:30). No provider behaviour change beyond the two review findings,
no `rust/`, no `rust-jni/`, no manifest edits, no writes/create, no network
roots in the picker, nothing installed, no adb.

Brief: `.superpowers/sdd/documents-provider/task-2b-brief.md`
Project: `/home/comrade/builds/android/blazer-documentsui` (not a git repo; no
commits, nothing initialised).

## Files

Added:

1. `android/app/src/main/java/dev/blazer/files/provider/DocUri.kt` — the pure
   picker ↔ provider mapping (no Android imports).
2. `android/app/src/test/java/dev/blazer/files/DocUriTest.kt` — 15 host tests.

Edited:

3. `android/app/src/main/java/dev/blazer/files/picker/PickActivity.kt` — the
   three result sites + `computeInitialPath` + `treeBlockedFor`, plus the
   "cannot be returned" toast text (it said "shared volume only", now false).
4. `android/app/src/test/java/dev/blazer/files/provider/DocumentRowValuesTest.kt`
   — 2a review finding: dropped the "`DOCUMENT_COLUMNS` is asserted to match by
   name" claim and the hard-coded name list that pretended to be the check.
5. `android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt`
   — 2a review finding only: `addDocumentRow`'s `addRow` call now names its
   arguments (`mtimeMs`, `size` were two adjacent positional `Long?`s). No
   behaviour change; the file is otherwise untouched.

`LocalDoc.kt` and `strings.xml` are unchanged: the message that changed is a
Kotlin literal in `PickActivity`, not a string resource, and no helper belonged
in `LocalDoc` (its job is the primary volume only).

## The mapping as built (`DocUri`)

```kotlin
object DocUri {
    const val KIND_LOCAL = 0          // = Core.KIND_LOCAL
    const val KIND_ROOT = 2           // = Core.KIND_ROOT
    fun authority(applicationId: String): String = "$applicationId.doc"
    fun documentIdFor(kind: Int, path: ByteArray): String?
    fun treeDocumentIdFor(kind: Int, path: ByteArray): String? = documentIdFor(kind, path)
    fun pathOf(documentId: String): Pair<Int, ByteArray>?   // (Core kind, absolute path bytes)
    fun isPrimary(path: ByteArray): Boolean
}
```

- `authority` is the manifest's `${applicationId}.doc`; the picker passes
  `packageName`, so the same code serves `dev.blazer.files.doc` and
  `com.android.documentsui.doc`.
- `documentIdFor` accepts only `KIND_LOCAL`/`KIND_ROOT` (a SAF host tree and a
  network place are not paths and return null). The path is canonicalised with
  `PathRules.canonicalizeBytes` — relative, `.`/`..` and NUL are refused, `//`
  collapses — then the **longest** published path root from `DocIds.roots()`
  that contains it is chosen (SYNTHETIC/NETWORK roots never match), and the
  remainder is encoded with `DocIds.encodePath(rootId, rel)`. A path equal to a
  root gives that root's document id (`sd:`, `root:`, `tmp:`…). Any
  `IllegalArgumentException` from the codec maps to null, never a throw.
- `treeDocumentIdFor` is the same id today; kept separate because a tree grant
  may later need its own shape.
- `pathOf` decodes with `DocIds.decode` (the provider's trust boundary: unknown
  root, bad/non-canonical base64, `.`/`..`/NUL all fail), then rejects
  `pkg != null` (`apps:<pkg>`), `apps:` (a synthetic root has no single
  filesystem path) and `comrade` (a known root id, not a path root, not
  published). `root.path + rel` is joined bytewise (`/` + `rel` for the device
  root) and returned with the **Core** kind of the root: `sd`/`dl` → `KIND_LOCAL`,
  `termux`/`root`/`tmp` → `KIND_ROOT`.
- `isPrimary` is the `/storage/emulated/0` subtree, segment-aware on bytes and
  after the same canonicalisation, so `/storage/emulated/0x` and
  `/storage/emulated/1/x` are false.

Nothing in this file touches an Android type. `HostRegistry.PREFIX` is pulled in
as a `const` (compile-time inlined, no class init) and used to reject the
picker's `/__host/<id>/…` pseudo-paths: they are not filesystem paths, and since
the `root` root is `/`, every one of them would otherwise map to a `root:` id
naming a file that does not exist.

## `PickActivity` sites changed

1. `resolveUri(path)` (document results, all modes): unchanged order — private
   app path, then host tree (`HostSource.uriFor`) — then
   `DocUri.isPrimary` → `LocalDoc.documentUri` (stock `externalstorage`, so
   already-persisted grants stay valid), else
   `DocUri.documentIdFor(Core.KIND_LOCAL, path.bytes)` and
   `DocumentsContract.buildDocumentUri(DocUri.authority(packageName), docId)`.
   Null still propagates, so the "cannot return" toast still fires.
2. `pickTree()`: primary volume keeps `LocalDoc.treeUri`; otherwise
   `DocumentsContract.buildTreeDocumentUri(authority, DocUri.treeDocumentIdFor(...))`.
   The grant flags are unchanged (`READ|WRITE|PERSISTABLE|PREFIX`).
3. `computeInitialPath()`: a new branch after the `externalstorage` one accepts
   **our** authority — `DocUri.pathOf(docId)`, then the existing
   `isPrivateAppPath` guard, then the path. Unknown docIds and docIds we do not
   publish fall back to the mode's default path, as before. The primary-volume
   branch (including the `Android/data|obb|sandbox` initial-URI restriction) is
   untouched.
4. `treeBlockedFor(path)`: host paths still blocked. The primary volume keeps
   `LocalDoc.treeBlocked` (stock's volume root / `Download` / `Android`
   `Android/data|obb|sandbox` blocks plus the stock provider's
   `FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE`). Everything outside the volume is now
   blocked only when `DocUri.treeDocumentIdFor` returns null — so Termux home,
   `/` and `/data/local/tmp` are grantable (the intended full parity), while a
   path the codec cannot express is still refused. The pane's own listing error
   still blocks, as before.
5. The `finishDocuments` toast "Only files on the shared volume can be returned
   yet" now reads "This file cannot be returned as a document" — it is reached
   only when nothing in the selection could be mapped. `createDocument` /
   `createNamed` are untouched and still refuse outside the shared volume
   (phase 3).

## Decisions where the brief was silent

- **Kind passed from the picker is `Core.KIND_LOCAL`.** PickActivity only ever
  holds plain absolute paths (host trees are handled before this point, root
  rows are hidden, network rows are hidden), and the mapping is identical for
  `KIND_LOCAL`/`KIND_ROOT`; passing the literal keeps the call site honest
  instead of inventing a kind per row.
- **`pathOf` returns Core kinds, not `DocIds.Kind`.** Symmetry with
  `documentIdFor`'s parameter, and it is the taxonomy the pane uses.
- **`isPrimary`/`documentIdFor` canonicalise internally.** They are called on
  row paths that are already canonical, but the extra check costs nothing and
  makes them safe on the untrusted `EXTRA_INITIAL_URI` path.
- **A non-UTF-8 initial path falls back to the default.** `goTo` takes a
  `String`; returning a lossy `display` would land the pane on the U+FFFD
  look-alike. `DocUri.pathOf` itself stays byte-exact and the round trip is
  tested; only the `goTo` hand-off is refused.
- **`sd:`/`dl:` ids never leave the picker.** Primary paths are short-circuited
  to `externalstorage`, so the longest-root rule can only produce `sd:`/`dl:`
  ids for paths the picker never maps.

## Tests

`DocUriTest.kt` (15, host JVM, no Robolectric): kind constants equal
`Core.KIND_LOCAL`/`Core.KIND_ROOT` (compile-time); authority for both flavors;
`sd`/`dl`/`termux`/`tmp`/`root` ids including the root documents; longest-root
precedence (`tmp` over `root`, `tmpfoo` not under `tmp`, `dl` over `sd`);
`LOCAL` and `ROOT` kinds map alike; trailing slash / `//` collapse; null for
host kind, net kind, `/__host/…`, empty, relative, `..`, NUL; round trip through
`pathOf` for spaces and non-ASCII (`日本語/メモ.txt`, `Björk – Jóga.mp3`);
byte-exact round trip for a raw `0xFF` name; `pathOf` kinds and paths; `pathOf`
rejects `comrade:`, `apps:`, `apps:<pkg>`, unknown root, malformed and
non-canonical base64, one field, empty, `..`; `isPrimary`'s five cases from the
brief.

`DocumentRowValuesTest` (3): layout unchanged, claim corrected.

## Verification (quoted, final tree state)

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 25s
== exit 0
testDevDebugUnitTest tests=173 failures=0 errors=0 skipped=1
testSystemDebugUnitTest tests=173 failures=0 errors=0 skipped=1
```

(The one skip in each flavor is the pre-existing opt-in live SFTP test:
`NetBridgeTest.liveLocalSshdIfAvailable` — `set BLAZER_NET_TESTS=1 to run the
live SFTP test`.)

TDD: the test was written first and run; it failed with
`Unresolved reference 'DocUri'` (18 errors) before `DocUri.kt` existed. After
the implementation, two of my own expectations were wrong and were fixed in the
test, not the code: the round trip returns the *root's* kind (Termux is
`KIND_ROOT`, not `KIND_LOCAL`), and `sd:aQ` is canonical base64 — `sd:aa` is the
non-canonical spelling.

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
> Task :app:assembleSystemRelease
> Task :app:assembleSystem
BUILD SUCCESSFUL in 3s
94 actionable tasks: 2 executed, 92 up-to-date
```

## What the device step should exercise (Markor as the consumer)

1. `OPEN_DOCUMENT` at a readable non-primary path (dev flavor, `Browse /` →
   `/system/build.prop`): the caller must receive
   `content://dev.blazer.files.doc/document/root:<b64>`, not a cancel, and read
   those bytes.
2. `OPEN_DOCUMENT_TREE` on `/data/local/tmp` and on `/` from inside the picker:
   the button must be enabled (previously "This folder cannot be granted") and
   the grant must persist; then `takePersistableUriPermission` from the
   consumer and a child read through `isChildDocument`/`openDocument`.
3. The same two through **our provider's** roots in the stock root list
   (Termux home) — that path does not go through the picker's own mapping and
   is the phase-2a behaviour, so it is the control case.
4. `OPEN_DOCUMENT` from Markor with an `EXTRA_INITIAL_URI` of
   `content://com.android.documentsui.doc/tree/termux:…` / `…/document/root:…`:
   the picker must start in that folder, and must start at the default folder
   for a `comrade:` or unknown docId.
5. Primary volume regression: pick a file and a tree under `/sdcard` — the
   result must still be `com.android.externalstorage.documents` (a persisted
   grant taken before this build must keep working).

## Anything that could make a pick silently return null

Ranked by what I would look at first on the device.

1. **The picker's own reading UID.** The picker browses as its own UID (`system`
   flavor com.android.documentsui has no `sharedUserId`; only the `dev` flavor is
   `android.uid.system`). It can *list* nothing under `/data` as that UID, so
   Termux home and `/data/local/tmp` are only reachable through an
   `EXTRA_INITIAL_URI` (or a pane listing that succeeds). If the listing fails,
   `treeBlockedFor` blocks with "This folder cannot be granted" — not silent,
   but the tree half of this task is device-untestable until that is resolved.
   Not changed here: the pane UI and the picker's root rows are out of scope
   (root-kind rows stay hidden by `hideRootRows`).
2. **Partial multi-select.** `finishDocuments` drops the rows `resolveUri`
   returns null for and returns the rest **without a message**. Pre-existing
   behaviour, but the surface is wider now: one unmappable file in a
   `EXTRA_ALLOW_MULTIPLE` pick is silently missing from the result. I did not
   change it (no brief line for it); it is the one true silent-null path left.
3. **`/__host/` paths.** `resolveUri` returns the host provider's URI before
   the mapping, so these are fine; if a future caller passes a host pseudo-path
   straight to `DocUri` it returns null by design (a `root:` id there would name
   a nonexistent file).
4. **Non-UTF-8 names are still refused** by the `nameIsUtf8` guard in
   `finishDocuments` even though our provider's ids are byte-exact and *could*
   carry them. Deliberate (review D2 residual) and untouched; it is a refusal
   with a toast, not a silent null.
5. **Two ids for one file.** The picker maps by the longest root, the provider's
   listing under a `root:` tree maps by the parent's rootId (`root:storage/…`
   vs `sd:…`). Both open the same file, and each grant is per-URI, so a pick is
   unaffected; a caller that mixes a `/`-tree grant with a picker-mapped id from
   another root branch would see `isChildDocument == false`.
6. **`createDocument` still refuses outside the shared volume** and says
   "Saving is only supported on the shared volume yet" — correct for phase 3,
   and on purpose not touched.

STATE.md was not edited: the brief's file list does not include it and the
controller owns the ledger; this report is the input for that update.
