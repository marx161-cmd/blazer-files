# Task 1 brief — provider skeleton, DocIds, local roots

Project: `/home/comrade/builds/android/blazer-documentsui` (not a git repo; do not
initialise one).
Plan: `docs/superpowers/plans/2026-11-29-documents-provider.md` (v2 + second pass).
Review history: `study/16_review_plan_documents_provider.md`.
This brief is the only requirements source for this task. Read the plan and review
only for context; where they disagree with this brief, this brief wins.

## Goal

Our own DocumentsProvider appears as a real provider with two working local roots
(`Internal storage`, `Download`). No root backend, no network, no picker wiring, no
write support. The point is the docId codec and the provider skeleton, correctly.

## Do not touch

- `rust/` and `android/rust-jni/` — any edit there is out of scope.
- The phone: do not install, do not run adb, do not start the app.
- `PickerActivity`, `PickActivity`, `LocalDoc`, pane UI, root/network code, anything
  not listed under "Files".
- No new third-party dependencies. No reformatting of untouched code.

## Files to add

1. `android/app/src/main/java/dev/blazer/files/provider/DocIds.kt`
2. `android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt`
3. `android/app/src/test/java/dev/blazer/files/DocIdsTest.kt`

## Files to edit

4. `android/app/src/main/AndroidManifest.xml` — add the provider element (below).
5. `android/app/src/main/java/dev/blazer/files/host/HostRegistry.kt` — skip our own
   authority when discovering provider roots (otherwise our roots list lists itself).

## Manifest

```xml
<provider
    android:name=".provider.BlazerDocumentsProvider"
    android:authorities="${applicationId}.doc"
    android:exported="true"
    android:grantUriPermissions="true"
    android:permission="android.permission.MANAGE_DOCUMENTS">
    <intent-filter>
        <action android:name="android.content.action.DOCUMENTS_PROVIDER" />
    </intent-filter>
</provider>
```

Place it in the `<application>` element of the **main** manifest.

## DocIds — exact specification

Closed set of root ids, in this order:

| id | title | absolute path |
|---|---|---|
| `sd` | Internal storage | `/storage/emulated/0` |
| `dl` | Download | `/storage/emulated/0/Download` |
| `termux` | Termux home | `/data/data/com.termux/files/home` |
| `apps` | Apps | synthetic (see below) |
| `root` | Device root (uid 0) | `/` |
| `tmp` | tmp | `/data/local/tmp` |
| `comrade` | comrade | network place (not a path) |

DocId forms (base64url without padding, on raw bytes):

- path roots: `<rootId>:<base64url(relative path bytes)>`; the root document itself is
  `<rootId>:` (empty relative path).
- `apps`:
  - apps root: `apps:`
  - package root: `apps:<base64url(package name)>`
  - inside a package: `apps:<base64url(package name)>:<base64url(relative path bytes)>`
- `comrade` is not resolvable in this task: `DocIds` may know the id but
  `decode` returns a "not a path root" result. The provider does not publish it yet.

Rules the codec must enforce and the tests must prove:

- unknown root id → failure result (never an exception escaping as something else)
- malformed base64 → failure
- relative path is rejected if: it starts with `/`, contains a `.` or `..` segment
  (after splitting on `/`), contains a NUL byte, or is empty when a path was expected
  in a context that needs one (child of a non-root document may be empty only for the
  root itself)
- round-trip: `encode(root, rel)` then `decode` returns the same root id and the same
  bytes, including names that are not valid UTF-8, names with spaces, emoji, and a
  single `-`/`_` character set (`+`/`/` in standard base64 must not appear)
- display name: last segment, UTF-8 with replacement characters for invalid bytes;
  root documents use the title
- `isChildDocument(parent, child)`: same root id, and child's relative path is
  `parentRel + "/" + something` where `something` is non-empty. A raw prefix match is
  wrong: relative `x` is **not** a child of `xy`; `tmpfoo` is not inside `tmp`.
- bytes only: no `java.io.File` canonicalisation inside `DocIds`; path comparison is
  byte-level, segment-aware.

Design the API so the provider and (later) the picker can share it:

```kotlin
object DocIds {
    data class Doc(val rootId: String, val rel: ByteArray)      // rel empty = root
    fun roots(): List<Root>                                     // id, title, kind, path?
    fun encodePath(rootId: String, rel: ByteArray): String
    fun encodeApps(pkg: String?, rel: ByteArray?): String
    fun decode(docId: String): Result<Doc>
    fun displayName(doc: Doc): String
    fun isChild(parent: Doc, child: Doc): Boolean
}
```

(Exact shape is yours; keep it pure Kotlin, no Android imports, so the host tests run
without Robolectric. `Result`/`sealed` is fine.)

## Provider behaviour (phase-1 scope)

- `queryRoots` returns only `sd` and `dl`: `COLUMN_ROOT_ID` = the docId of the root
  document, `COLUMN_TITLE`, `COLUMN_DOCUMENT_ID` = same docId, `FLAGS` =
  `Root.FLAG_LOCAL_ONLY`, no `SUPPORTS_CREATE`, no thumbnail flag, `COLUMN_ICON`
  optional.
- `queryDocument`: for a path root, resolve `DocIds` → absolute path (root path +
  relative bytes) → `java.io.File` (use `sun.misc`-free code; `File(String)` decoded as
  UTF-8 is acceptable only for names that are valid UTF-8 — for invalid bytes use
  `File(String(bytes, ISO_8859_1))`? **Do not** invent a lossy path. The clean approach
  is to resolve bytes through `android.system.Os`/`libcore` byte paths; if that is not
  reasonable in this task, restrict phase 1 to the common case and record it as a
  limitation in the report. Prefer `File` with a byte-preserving
  `new String(bytes, Charset.forName("ISO-8859-1"))` only if you can prove the mapping
  is reversible on Android's UTF-8 filesystem calls — otherwise say so in the report
  and use the straightforward UTF-8 path.)
- `queryChildDocuments`: list the directory, children only, sorted: directories first,
  then byte-wise name order; hidden files included; no dependency on UI prefs.
- Columns: `COLUMN_DOCUMENT_ID`, `COLUMN_DISPLAY_NAME`, `COLUMN_MIME_TYPE`,
  `COLUMN_FLAGS`, `COLUMN_LAST_MODIFIED`, `COLUMN_SIZE` (files only).
- MIME: `DocumentsContract.Document.MIME_TYPE_DIR` for directories;
  `MimeTypeMap.getSingleton().getMimeTypeFromExtension(...)`, fallback
  `application/octet-stream`.
- Flags: directories `FLAG_DIR_PREFERS_GRID` is **not** wanted; use
  `Document.FLAG_DIR_SUPPORTS_CREATE`? No — phase 1 has no create, so flags are 0 for
  files and `Document.FLAG_DIR_PREFERS_LAST_MODIFIED` is not wanted either. Directories
  get no flags. Keep it minimal and say so in the report.
- `openDocument` supports mode `"r"` only: `ParcelFileDescriptor.open(file,
  MODE_READ_ONLY)` for local roots; `"w"`, `"rw"`, `"wt"` throw
  `FileNotFoundException("writing is not enabled yet")`. (Phase 3 replaces this.)
- `createDocument`, `deleteDocument`, `renameDocument`, `moveDocument`,
  `querySearchDocuments`, `queryRecentDocuments`, `openDocumentThumbnail` are **not**
  overridden (default behaviour) — except `queryChildDocuments`/`queryDocument` must
  throw `FileNotFoundException` for anything outside `sd`/`dl`.
- Do not run any DocumentsProvider work on the main thread beyond the framework's own
  Binder thread; no async needed for local files.
- Catch `SecurityException`/`IOException` per call and translate to
  `FileNotFoundException` so a caller gets a clean error.

## HostRegistry

Skip a discovered root whose authority equals our own provider authority
(`context.packageName + ".doc"`). Keep the existing stable-id behaviour intact.

## Tests (host JVM, `./gradlew test`)

`DocIdsTest.kt` must cover at least:

- round-trip per root, including `root` with nested relative paths
- non-UTF8 name bytes, spaces, emoji, and base64url-only output (no `+`, `/`, `=`)
- rejection: unknown root, malformed base64, leading `/`, `.` segment, `..` segment,
  NUL byte, empty rel where required
- `isChild` boundary cases (`x` vs `xy`, `tmpfoo` vs `tmp`)
- apps: three docId forms decode to the right (pkg, rel); a package name containing a
  colon is impossible by construction but a rel that escapes is rejected
- `displayName` for root documents and for a nested file

No Robolectric, no Android APIs in `DocIds`.

## Verification you must run and quote

```
cd /home/comrade/builds/android/blazer-documentsui/android
nice -n 15 ./gradlew test            # unit tests, both flavors
nice -n 15 ./gradlew assembleSystem  # system flavor APK must build
```

Quote the exact `BUILD SUCCESSFUL`/test-count lines. If anything fails, fix it before
reporting; a failing test must be in the report, never omitted.

## Report

Write `.superpowers/sdd/documents-provider/task-1-report.md` with:

- status (done / blocked)
- files added/changed (paths)
- what the docId format ended up being, exactly (so the reviewer can attack it)
- every test/command run, with the quoted result lines
- decisions you had to make where this brief was silent, and why
- known limitations (the invalid-UTF-8 path question above if it applies)
- anything you would flag to a reviewer

Do not modify `STATE.md`, the plan, the ledger or any review file; the controller
does that.
