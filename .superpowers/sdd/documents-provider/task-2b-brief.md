# Task 2b brief — picker returns our provider URIs

Project: `/home/comrade/builds/android/blazer-documentsui` (not git; do not initialise).
Plan: `docs/superpowers/plans/2026-11-29-documents-provider.md`, phase 2b.
Phase 2a is accepted: six roots are live, `termux:` lists 342 entries, reads are
byte-exact. This task is what makes them usable **by other apps**.

## Goal

`OPEN_DOCUMENT`, `OPEN_DOCUMENT_TREE` (and `EXTRA_INITIAL_URI`) work for locations
outside `/storage/emulated/0`. Today the picker can only return `com.android.externalstorage.documents`
URIs (`picker/LocalDoc.kt`), which is why `PickActivity` refuses everything else.

Out of scope (phase 3): `createDocument`, `delete`, `rename`, `move`; write-enabled
picks remain as they are and still refuse with the existing message. No network/`comrade`
roots in the picker yet (the net kind has no provider root).

## Files

Edit:
1. `android/app/src/main/java/dev/blazer/files/picker/PickActivity.kt` — the three result sites.
2. `android/app/src/main/java/dev/blazer/files/picker/LocalDoc.kt` — only if a helper
   genuinely belongs there (prefer a new file, see below).
3. `android/app/src/main/res/values/strings.xml` — the "shared volume only" message if
   its text changes.

Add:
4. `android/app/src/main/java/dev/blazer/files/provider/DocUri.kt` — pure mapping code
   (no Android imports; see below).
5. `android/app/src/test/java/dev/blazer/files/DocUriTest.kt`.

Do not touch: `provider/BlazerDocumentsProvider.kt`, the manifest, `DocIds.kt`, `rust/`,
`rust-jni/`, the pane UI.

## The mapping (pure part, testable on the host)

```kotlin
object DocUri {
    fun authority(applicationId: String): String            // "$applicationId.doc"
    fun documentIdFor(kind: Int, path: ByteArray): String?  // null = not ours
    fun treeDocumentIdFor(kind: Int, path: ByteArray): String? // usually the same
    fun pathOf(documentId: String): Pair<Int, ByteArray>?   // kind, absolute path bytes
    fun isPrimary(path: ByteArray): Boolean                 // /storage/emulated/0 subtree
}
```

- `documentIdFor`: only `Core.KIND_LOCAL` and `Core.KIND_ROOT` paths (keep `Core` out of
  this file — take the kind as an int or a small enum with the same values). Choose the
  **longest** matching published root from `DocIds.roots()` whose kind is not SYNTHETIC
  or NETWORK, then `DocIds.encodePath(rootId, path - rootPath)`. A path that is exactly a
  root gives the root document id. Return null for anything not covered (host/SAF
  `/__host/`, net, or a path outside every root).
- `pathOf`: the inverse, for `EXTRA_INITIAL_URI`: decode via `DocIds.decode`, then root
  path + rel; reject unknown/unpublished roots and any `DocIds` failure.
- `isPrimary`: `/storage/emulated/0` and below (segment-aware) — those keep returning
  `externalstorage` URIs for compatibility, exactly as today.

## `PickActivity` changes

- `resolveUri(path)` (`:274`): keep the private-path and host checks first; then
  `LocalDoc.documentUri` for the primary volume; otherwise `DocUri.documentIdFor(...)`
  and build `DocumentsContract.buildDocumentUri(authority, docId)`. Return null when the
  path is not ours, so the existing "cannot return" toast still fires.
- `pickTree()` (`:291`): primary volume keeps `LocalDoc.treeUri`; otherwise our
  `DocumentsContract.buildTreeDocumentUri(authority, docId)`. Callers still get
  `READ|WRITE|PERSISTABLE|PREFIX` flags.
- `computeInitialPath()` (`:89`): also accept **our** authority — decode the docId with
  `DocUri.pathOf`, keep the existing `isPrivateAppPath` guard, and return the path. Unknown
  docIds fall back to the default path, as today.
- The tree-blocked rules (`treeBlockedFor`) must not block Termux home, `/`, or
  `/data/local/tmp` any more — check what they do now and change only what is needed;
  the device root grant is intended (full parity, user decision).
- Do not change `createDocument`'s behaviour in this task; if its message says only the
  shared volume can be saved, leave it (phase 3 changes it).

## Tests (host)

`DocUriTest.kt`:
- primary paths → `isPrimary` true, and the picker would keep externalstorage
  (test the predicate; URI building is Android);
- `documentIdFor(KIND_LOCAL, "/storage/emulated/0/Music/x.mp3")` → `sd:` id;
  `/data/data/com.termux/files/home/.bashrc` → `termux:` id;
  `/data/local/tmp/x` → `tmp:`; `/system/build.prop` → `root:`; `/` → `root:` root doc;
- longest-root precedence (`/data/local/tmp` beats `/`);
- non-published / unknown → null (net kind, `/__host/...`, empty, relative);
- round-trip `pathOf(documentIdFor(...))` for a nested name with spaces and a non-ASCII
  name;
- `pathOf` rejects a docId from an unpublished root and malformed ids;
- `isPrimary`: `/storage/emulated/0`, `/storage/emulated/0/x`, `/storage/emulated/0x` (false),
  `/storage/emulated/1/x` (false).

## Verification you must run and quote

```
cd /home/comrade/builds/android/blazer-documentsui/android
nice -n 15 ./gradlew test --rerun-tasks
nice -n 15 ./gradlew assembleSystem
```

No install, no adb; the controller does the device step (Markor as the real consumer).

## Report

`.superpowers/sdd/documents-provider/task-2b-report.md`: the mapping as built, each
PickActivity site changed, the tests, quoted command output, decisions where this brief
was silent, and what the device step should exercise. Call out anything that could make a
pick silently return null (the most likely failure mode).
