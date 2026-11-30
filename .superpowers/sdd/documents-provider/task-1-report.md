# Task 1 report — provider skeleton, DocIds, local roots

Status: **done**

Brief: `.superpowers/sdd/documents-provider/task-1-brief.md`
Project: `/home/comrade/builds/android/blazer-documentsui` (not a git repo; no commits,
nothing initialised, per the brief).

## Files added

- `android/app/src/main/java/dev/blazer/files/provider/DocIds.kt`
- `android/app/src/main/java/dev/blazer/files/provider/BlazerDocumentsProvider.kt`
- `android/app/src/test/java/dev/blazer/files/DocIdsTest.kt`

## Files changed

- `android/app/src/main/AndroidManifest.xml` — `<provider>` added inside `<application>`,
  exactly the element from the brief (`android:name=".provider.BlazerDocumentsProvider"`,
  `android:authorities="${applicationId}.doc"`, exported, grantUriPermissions,
  `android:permission="android.permission.MANAGE_DOCUMENTS"`, intent action
  `android.content.action.DOCUMENTS_PROVIDER`). Merged authorities verified:
  `dev.blazer.files.doc` (dev) and `com.android.documentsui.doc` (system).
- `android/app/src/main/java/dev/blazer/files/host/HostRegistry.kt` — skip our own
  authority when discovering hosts. Added `private const val DOC_AUTHORITY_SUFFIX = ".doc"`
  and, in `discover()`, `val ownAuthority = context.packageName + DOC_AUTHORITY_SUFFIX`
  with `if (authority == ownAuthority) continue` in **both** discovery loops (persisted
  tree grants and `DOCUMENTS_PROVIDER` intent providers). The `packageName` self-check,
  the trust gate, `idFor("tree:$uri")` / `idFor("root:$authority:$docId")` and all
  stable-id behaviour are untouched. `val authority` in the intent loop was moved one
  line above the trust check so the authority comparison happens before the query; a
  provider with a null authority is still skipped, same as before.

Not touched: `rust/`, `android/rust-jni/`, the phone (no adb, no install, nothing
started), `STATE.md`, the plan, the ledger, review files, picker code.

## The docId format, exactly

Base64 is `java.util.Base64` **URL encoder, padding stripped**, over raw bytes. Form:

| root | root doc | other docs |
|---|---|---|
| `sd`, `dl`, `termux`, `root`, `tmp` (path roots) | `<rootId>:` e.g. `sd:` | `<rootId>:<b64url(rel)>` |
| `apps` | `apps:` | `apps:<b64url(pkg)>` (package root)<br>`apps:<b64url(pkg)>:<b64url(rel)>` (inside, rel **must** be non-empty) |
| `comrade` | — | decode fails with `NotAPathRoot`; `encodePath` refuses it |

`rel` is bytes relative to the root path, no leading `/`; empty means the root
document. `root:` with `rel = "data/local/tmp/x"` is a normal nested document.

Enforced by the codec (decode returns `kotlin.Result`, never throws):

- unknown root id (case sensitive, closed set) → `DocIds.UnknownRoot`
- `comrade` → `DocIds.NotAPathRoot`
- field-count: path roots must have exactly 2 fields; apps 2 or 3 → else `Malformed`
- base64 alphabet is checked before decoding: only `[A-Za-z0-9_-]` accepted, so `+`,
  `/`, `=` (padding), whitespace and bad length are `Malformed`
- `rel` rejected when it starts with `/`, contains a NUL byte, contains a `.` or `..`
  segment after splitting on `/`, has an empty segment (including a trailing `/`), or
  is empty in the apps three-field form
- apps package field: non-empty, valid UTF-8 (round-trip checked), not `.`/`..`, no `/`
  or NUL. A `:` inside a package name is harmless — it is inside the base64 field, so
  `apps:<b64(pkg)>` keeps exactly one separator (tested).
- `displayName`: last `rel` segment decoded as UTF-8 (invalid bytes → U+FFFD); for an
  empty `rel` it is the root title, except an apps package root, which is the package name
- `isChild(parent, child)`: same `rootId`; for `apps` also same `pkg` (or parent is the
  apps root). Then: parent rel empty → child rel non-empty; otherwise child rel must be
  `parentRel + '/' + something`, i.e. byte compare on a **segment boundary**. No
  `java.io.File` anywhere in `DocIds`, no canonicalisation, comparison is bytes.
  Interpretation: descendant semantics at any depth (see decision 5).

Public shape (slightly wider than the brief's sketch, needs `pkg` for apps):

```kotlin
object DocIds {
    enum class Kind { LOCAL, SYSTEM_ROOT, SYNTHETIC, NETWORK }
    data class Root(val id: String, val title: String, val kind: Kind, val path: String?)
    class Doc(val rootId: String, val rel: ByteArray, val pkg: String?)
    sealed class DocIdError : Exception
        class UnknownRoot, class NotAPathRoot, class Malformed
    fun roots(): List<Root>
    fun root(id: String): Root?
    fun encodePath(rootId: String, rel: ByteArray): String
    fun encodeApps(pkg: String?, rel: ByteArray?): String
    fun decode(docId: String): Result<Doc>
    fun displayName(doc: Doc): String
    fun isChild(parent: Doc, child: Doc): Boolean
}
```

## Provider behaviour implemented

- `queryRoots`: only `sd` and `dl`. `COLUMN_ROOT_ID` = `COLUMN_DOCUMENT_ID` = the root
  document docId (`sd:` / `dl:`), `COLUMN_TITLE` from `DocIds.roots()`,
  `COLUMN_FLAGS = Root.FLAG_LOCAL_ONLY`. No create, no thumbnail flag, no icon column.
- `queryDocument`: decode → publish check (`sd`/`dl` only) → absolute `File` →
  `COLUMN_DOCUMENT_ID`, `COLUMN_DISPLAY_NAME`, `COLUMN_MIME_TYPE`, `COLUMN_FLAGS = 0`,
  `COLUMN_LAST_MODIFIED`, and `COLUMN_SIZE` for files only.
- `queryChildDocuments`: directory only, `listFiles()` (hidden files included, no prefs),
  sorted directories first then unsigned byte-wise name order. Same columns.
- `openDocument`: `"r"` only, `ParcelFileDescriptor.open(file, MODE_READ_ONLY)`; any other
  mode → `FileNotFoundException("writing is not enabled yet")`. Missing / directory /
  `SecurityException` / `IOException` → `FileNotFoundException`.
- `isChildDocument` delegates to `DocIds.isChild`, fails closed (`false`) for anything
  not decodable or not published.
- `createDocument`, `deleteDocument`, `renameDocument`, `moveDocument`,
  `querySearchDocuments`, `queryRecentDocuments`, `openDocumentThumbnail`: **not**
  overridden.
- Everything runs on the calling Binder thread; no async (local files only).
- MIME: `MIME_TYPE_DIR` for directories; extension looked up lowercased in
  `MimeTypeMap.getSingleton()`; no extension, a leading-dot name, a trailing dot, or an
  unknown extension → `application/octet-stream`.

## Verification (commands run, quoted output)

All from `/home/comrade/builds/android/blazer-documentsui/android`.

1. TDD red step (test written before `DocIds` existed):
   `nice -n 15 ./gradlew testDevDebugUnitTest --tests "dev.blazer.files.DocIdsTest"`
   → failed for the expected reason, `Unresolved reference 'DocIds'` (compile error in
   the new test only). After the first implementation run one assertion of mine failed —
   my own test bug (`apps:<pkg>` has one `:` not two); test corrected, implementation
   unchanged in that respect.

2. `nice -n 15 ./gradlew test`
   ```
   > Task :app:testDevDebugUnitTest
   > Task :app:testSystemDebugUnitTest
   > Task :app:test
   BUILD SUCCESSFUL in 17s
   ```
   Result XML (both flavors):
   ```
   testDevDebugUnitTest:    tests=147 failures/errors=0 skipped=1
   testSystemDebugUnitTest: tests=147 failures/errors=0 skipped=1
   DocIdsTest [dev]:    tests=24 failures=0 errors=0 skipped=0
   DocIdsTest [system]: tests=24 failures=0 errors=0 skipped=0
   ```
   The single skip in each flavor is pre-existing and opt-in:
   `NetBridgeTest.liveLocalSshdIfAvailable — AssumptionViolatedException: set
   BLAZER_NET_TESTS=1 to run the live SFTP test`.

3. `nice -n 15 ./gradlew assembleSystem`
   ```
   > Task :app:lintVitalAnalyzeSystemRelease
   > Task :app:lintVitalSystemRelease
   > Task :app:assembleSystemRelease
   > Task :app:assembleSystem
   BUILD SUCCESSFUL in 18s
   ```
   APKs: `app/build/outputs/apk/system/release/app-system-release.apk` (14 960 149 bytes),
   `app/build/outputs/apk/system/debug/app-system-debug.apk` (16 941 431 bytes).

4. Extra, not required by the brief: `nice -n 15 ./gradlew lintDevDebug` →
   `BUILD SUCCESSFUL in 29s`. No lint errors. The only warning pointing at the new code
   is intentional: `Warning SdCardPath DocIds.kt:90 - Do not hardcode "/data/"` — the
   `termux` root path `/data/data/com.termux/files/home` is fixed by the brief.

## Decisions where the brief was silent

1. **`Doc` carries `pkg`.** The brief's sketch has `Doc(rootId, rel)`; the apps forms need
   the package, so `Doc` is `(rootId, rel, pkg: String?)`, `pkg == null` for path roots and
   the apps root. `Doc` has content-based `equals`/`hashCode` (a `data class` with a
   `ByteArray` would compare by reference).
2. **Two failure styles.** `encode*` treats bad input as a caller bug →
   `IllegalArgumentException`. `decode` is the untrusted path → `Result` with typed
   exceptions (`UnknownRoot`, `NotAPathRoot`, `Malformed`), so the provider maps all of
   them to `FileNotFoundException` with one `getOrElse`.
3. **One encoding per document.** `apps:<pkg>:` (empty third field) is rejected as
   `Malformed` rather than aliasing the two-field package root; empty segments and a
   trailing `/` in `rel` are rejected too (a filename cannot be empty, and aliases would
   break `isChild` and dedup). The brief listed only `.`/`..`/NUL/leading-`/`; this is
   stricter, never looser.
4. **Strict base64 alphabet.** Decoding accepts only canonical unpadded base64url, so
   `sd:ab=c` and `sd:+/8` are malformed instead of being leniently accepted as a second
   spelling of the same document.
5. **`isChild` = descendant.** The brief's formula (`parentRel + "/" + something`) and
   `DocumentsProvider.isChildDocument`'s own contract ("descendant (child, grandchild,
   etc)") both allow `something` to contain `/`; implemented that way. The required
   boundary cases (`x` vs `xy`, `tmp` vs `tmpfoo`) are covered either way.
6. **Fixed column cursors.** The caller's projection is ignored and a fixed superset of
   columns is returned (`MatrixCursor` throws if a column is added that the projection
   does not contain, and intersecting would just re-implement `resolveDocumentProjection`
   less safely). Superset columns are legal and the framework reads the ones it needs.
7. **`isChildDocument` override added.** It is not in the brief's "not overridden" list,
   and the codec rule is named after it, so the framework hook (used for tree grants) now
   answers with the same segment-aware rule and fails closed. No new capability.
8. **Symlink containment in the provider (not in `DocIds`).** The provider canonicalises
   the resolved `File` and refuses (FNF) anything whose canonical path is not inside the
   canonical root. `DocIds` stays pure bytes with no canonicalisation, as required.
9. **Any mode other than exactly `"r"`** gets `FileNotFoundException("writing is not
   enabled yet")` — the brief names `w`/`rw`/`wt`; an unknown mode gets the same answer
   rather than being treated as read.
10. **`HostRegistry` skips the own authority in the persisted-grant loop too**, not only
    among intent-discovered providers: a self-granted tree would list us just the same.
11. **Unlistable children are skipped**: `queryChildDocuments` re-encodes every child name
    through the codec and `continue`s on a refused name (cannot happen for a real
    filename; it just avoids publishing an id that would fail on open).

## Known limitations

- **Names that are not valid UTF-8 cannot be opened in phase 1.** `java.io.File` takes a
  `String`, and Android encodes it back to bytes as (modified) UTF-8, so
  `new String(bytes, ISO-8859-1)` is **not** reversible there (U+00FF becomes `C3 BF`, not
  `FF`) — I did not use it. The provider instead requires the root path bytes + `rel` to
  round-trip UTF-8 and throws `FileNotFoundException` when they do not: fail closed, never
  a lossy path that could address a different file. The codec itself is byte-exact and
  round-trips such names fine (tested), so the picker and phase-3 native byte paths lose
  nothing. Byte-path `open`/`stat` through `android.system.Os` is not public API
  (`Os.open`/`Os.stat` take `String`), so there is no clean workaround inside this task.
- **Consequence of the same limit on listings**: `File.listFiles()` gives names as strings
  decoded with replacement characters, and there is no public raw-bytes listing, so a child
  with invalid UTF-8 bytes in its name is listed under its replacement-character id and
  fails to open (see above). Not detectable from Kotlin without a byte listing.
- **Symlinked documents resolve to their target** when the target is inside the same root
  (and are refused when it is outside). That is deliberate; noted for the reviewer.
- **No provider-level host test.** `DocumentsProvider` needs a `Context`, and the brief
  rules out Robolectric, so provider behaviour is verified only by compilation, manifest
  merge and lint in this task. The decode logic it depends on is fully tested.

## For the reviewer

- Attack `DocIds.decode` first: field splitting is hand-rolled (`splitFields`) specifically
  so `"apps:"`/`"sd:"` keep their trailing empty field instead of collapsing to one field
  like `String.split` would.
- `fileFor` is the file-exposure surface: rel is already `..`/NUL/absolute-free, then the
  path is canonicalised and containment-checked against the canonical root (`/`-root case
  handled separately). If you want the symlink resolution dropped for phase 1, that is one
  line, but then a symlink inside `sd` can expose anything.
- `queryRoots` publishes `COLUMN_ROOT_ID` = the root docId, as the brief says; if any
  later phase assumes a short stable root id (like stock's `externalstorage`), that
  translation does not exist yet.
- `Root.COLUMN_ICON` is omitted (brief: optional); DocumentsUI renders a generic icon.
