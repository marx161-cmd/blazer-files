# Task 1 fix wave 1 report — F1, F2, F3 (F4 recorded)

Status: **done**

Review: `.superpowers/sdd/documents-provider/task-1-review.md` (F1–F4).
Files touched: the same three files as phase 1 only — `provider/DocIds.kt`,
`provider/BlazerDocumentsProvider.kt`, `test/.../DocIdsTest.kt`. No `rust/`, no phone,
no STATE.md/plan/ledger/review edits, no new dependencies, no reformatting outside the
touched hunks. `DocIds` still imports only `java.util.Base64`.

## F1 (must) — non-canonical base64url rejected — DONE

`DocIds.kt:279-295` (`b64decode`): after the alphabet gate and decode, the bytes are
re-encoded and compared to the input text:

```kotlin
// The decoder ignores the unused low bits of the final character, so
// "sd:aa" and "sd:aQ" would otherwise be two ids for one document.
// Accept exactly the bytes' canonical spelling and nothing else.
if (b64(raw) != text) throw Malformed("non-canonical base64url")
```

Empty stays valid (`b64(empty) == ""`), so `<rootId>:` still decodes as the root.
Every decode path (`rel` for path roots, `rel` and `pkg` for apps) goes through this
one function, so all forms are covered.

Tests added (`DocIdsTest.nonCanonicalBase64AliasesAreRejected`, `DocIdsTest.kt:218`):

- `sd:aa` → `Malformed` (canonical spelling of those bytes is `sd:aQ`)
- `sd:aWl` → `Malformed` (canonical: `sd:aWk`)
- `apps:Y29tLnRlcm11eB` → `Malformed` (canonical: `apps:Y29tLnRlcm11eA`)
- and the three canonical spellings still return the same bytes / package.

Red-then-green for this one was verified by physically removing the new line and
re-running the single test (line restored afterwards, backup deleted):

```
> Task :app:testDevDebugUnitTest FAILED
DocIdsTest > nonCanonicalBase64AliasesAreRejected FAILED
    java.lang.AssertionError: expected 'sd:aa' to be rejected
BUILD FAILED in 7s
```

With the line back in place the test passes (full counts below). The reviewer's own
probe output (`sd:aa`, `sd:aWl`, `apps:Y29tLnRlcm11eB` aliasing) is exactly what the
test now asserts.

## F2 (must) — one `encode(doc)` for every form — DONE

`DocIds.kt:139-157`, new:

```kotlin
fun encode(doc: Doc): String {
    val root = byId[doc.rootId] ?: throw IllegalArgumentException("unknown root id: ${doc.rootId}")
    return when (root.kind) {
        Kind.SYNTHETIC -> encodeApps(doc.pkg, doc.rel)
        Kind.NETWORK -> throw IllegalArgumentException("not a path root: ${doc.rootId}")
        Kind.LOCAL, Kind.SYSTEM_ROOT -> {
            require(doc.pkg == null) { "path roots carry no package name" }
            encodePath(doc.rootId, doc.rel)
        }
    }
}
```

The `apps` root doc is `(rootId="apps", rel empty, pkg null)`, so `encodeApps(null, empty)`
returns `"apps:"` — the form `encodePath` used to refuse. `Kind.NETWORK` (comrade) still
has no encoding, and a package name on a path root is rejected rather than dropped.

Provider (`BlazerDocumentsProvider.kt:237`): `documentIdOf` is now a one-line delegate,
`DocIds.encode(doc)`. The `pkg == null → encodePath` trap is gone, so the day `apps`
joins `PUBLISHED_ROOTS`, `addDocumentRow` for the apps root returns `"apps:"` instead of
throwing `IllegalArgumentException` out of a Binder call. **`apps` is still not
published** (`PUBLISHED_ROOTS = listOf("sd", "dl")` untouched).

Test added (`DocIdsTest.encodeHandlesEveryDocForm`, `DocIdsTest.kt:262`) — all four
forms, re-encoded from decoded docs, must equal their canonical id:

- path root nested: `encode(decode(encodePath("sd", "a/b.txt"))) == encodePath(...)`
- path root document: `encode(decode("sd:")) == "sd:"`
- apps root: `encode(decode("apps:")) == "apps:"` (the form that used to throw)
- apps package root: `encode(decode(encodeApps("com.termux", null))) == …`
- apps nested: `encode(decode(encodeApps("com.termux", "files/home"))) == …`
- plus an explicit assertion that the apps-root doc is `pkg == null`, `rel` empty.

Red step: the test did not compile until `DocIds.encode` existed
(`Unresolved reference 'encode'` ×5, `compileDevDebugUnitTestKotlin FAILED`), then passed
with the implementation.

## F3 (must) — child listing applies the same containment rule — DONE

`BlazerDocumentsProvider.kt`:

- The containment test inside `fileFor` is extracted into one helper and reused:
  `private fun canonicalInside(rootPath: String, file: File): File?` (`:186`) — canonical
  of root and of the file, `File?` is `null` when the canonical path is not the root and
  not under it (the `/`-root special case is kept).
- `fileFor` (`:157-176`) now ends with
  `return canonicalInside(base, File(name)) ?: throw FileNotFoundException("outside the root: $doc")`.
  Behaviour is unchanged apart from the error text on a canonicalisation failure: the two
  old messages ("bad root path", "bad path") are now both "outside the root" — still
  `FileNotFoundException`.
- `queryChildDocuments` (`:71-88`) resolves the root path once
  (`DocIds.root(parent.rootId)?.path`, FNF if absent) and, in the child loop,
  `if (canonicalInside(rootPath, child) == null) continue` **before** any stat/encode.
  So a symlink whose target lies outside the root is not listed at all: its target's
  `isDirectory`/`length`/`lastModified` never reach the cursor, matching `openDocument`,
  which already refuses the same path.

Explicitly kept, as instructed: a symlink whose target is *inside* the root is listed
with the **target's** metadata under the **link's** name — standard `ls -L` behaviour
(the metadata reads in `addDocumentRow` still use the unresolved `File`, which follows
the link; only containment is decided on the canonical path). Symlink *documents* opened
through `openDocument` were already target-resolved; that is unchanged.

No host test for this: it lives in the `DocumentsProvider` subclass, needs a `Context`,
and the brief's "no Robolectric" rule still applies, so it is verified by compilation and
lint only (same limitation as phase 1, restated below).

## F4 (leave) — recorded as a known cosmetic limitation — NOT CHANGED

As instructed, no behaviour change. Recorded here: for a symlinked document inside a
root (`notes.txt` → `photo.bin`), `queryDocument` returns `COLUMN_DISPLAY_NAME =
"notes.txt"` (from the docId) but `COLUMN_MIME_TYPE`/`COLUMN_SIZE`/`LAST_MODIFIED` from
the canonical target (`photo.bin`'s extension). Cosmetic only — no path, no readability
difference; phase 3's byte-path layer replaces `fileFor`/`mimeOf` anyway. Phase 1's
`sd`/`dl` roots only contain such links if something with write access puts them there.

## Verification (exact commands and quoted output)

From `/home/comrade/builds/android/blazer-documentsui/android`:

```
$ nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test

BUILD SUCCESSFUL in 33s
58 actionable tasks: 58 executed
```

Result XML from that run (all tasks executed, nothing cached):

```
testDevDebugUnitTest:    tests=149 failures/errors=0 skipped=1
  DocIdsTest:            tests=26  failures=0 errors=0 skipped=0
testSystemDebugUnitTest: tests=149 failures/errors=0 skipped=1
  DocIdsTest:            tests=26  failures=0 errors=0 skipped=0
```

(Phase 1 was 147 / DocIdsTest 24 per flavour, so +2 tests per flavour: the two added
above. The single skip in each flavour is still the pre-existing opt-in
`NetBridgeTest.liveLocalSshdIfAvailable`.)

```
$ nice -n 15 ./gradlew assembleSystem
> Task :app:assembleSystemRelease
> Task :app:assembleSystem

BUILD SUCCESSFUL in 25s
94 actionable tasks: 12 executed, 82 up-to-date
```

Extra (not required): `nice -n 15 ./gradlew lintDevDebug` → `BUILD SUCCESSFUL in 41s`;
the only issue pointing at the new code is still the intentional
`Warning SdCardPath DocIds.kt:90` for the fixed `termux` path. No new warnings from the
fix, and `assembleSystem`'s `lintVitalSystemRelease` passed.

Nothing was installed on the phone; the device step is the controller's.

## What the reviewer should re-check

1. **`b64decode` is now strict on the *final* character only in effect** — `b64(raw) !=
   text` also rejects a misplaced case change (e.g. `sd:Yq` for bytes `b1`), which is what
   we want: only the canonical spelling. Confirm no legitimate id produced by
   `encodePath`/`encodeApps`/`encode` can fail its own decode; the four-form test plus the
   existing round-trip matrix (every root, invalid UTF-8, emoji, spaces) cover that.
2. **`DocIds.encode` trusts `Doc` consistency** (pkg only on synthetic roots). `Doc`'s
   constructor is `internal`, so only this module can build one; `decode` is the only
   producer in practice. A doc for `comrade` cannot exist (decode rejects), so the
   `Kind.NETWORK` branch is defensive.
3. **F3 ordering**: containment is checked before the codec encode and before any stat, so
   a refused child costs one `realpath` pair and contributes nothing to the cursor.
   Directory-first sorting still runs on the unfiltered array before the skip — sorting
   and skipping are independent, so the emitted order is still dirs-first then byte-wise.
4. **F3 is only reachable on device**: needs a symlink inside `sd`/`dl` pointing outside
   the root. If the controller has a device step, `sd` has no symlinks by default, so a
   manual check needs one created with root (e.g. `/storage/emulated/0/.f3probe` →
   `/data/local/tmp`), then `queryChildDocuments("sd:")` must not contain `.f3probe`
   while `openDocument("sd:.f3probe")` also fails.
5. **F4** is a report entry only; if the reviewer wants it fixed now it is a two-line
   change in `addDocumentRow` (pass the unresolved `File` to `mimeOf`), deliberately not
   done in this wave.
