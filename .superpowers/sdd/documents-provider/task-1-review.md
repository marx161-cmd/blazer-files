# Task 1 review — provider skeleton, DocIds, local roots

Reviewer: independent review of `.superpowers/sdd/documents-provider/review-phase1.diff`
against `.superpowers/sdd/documents-provider/task-1-brief.md`.
Files read in the tree, diff cross-checked against the tree (identical, 5 files, nothing else touched).

## Verdicts

1. **Spec compliance: MET.** Every explicit requirement in the brief is present and
   behaves as specified. No requirement is missed, weakened or reinterpreted in a way
   that changes behaviour. (One *report* claim about the codec is false — finding F1 —
   but it is not a brief requirement.)
2. **Code quality: ACCEPTABLE, ship as phase 1.** Four minor findings, none of which
   violate the brief or expose a path outside the published roots. F1 (non-canonical
   base64url) should be a one-line follow-up in phase 2; F2 is a landmine for the phase
   that publishes `apps`.

## Verification I ran myself

`cd /home/comrade/builds/android/blazer-documentsui/android`

Plain `nice -n 15 ./gradlew test` came back fully cached, so I forced a real run:

```
$ nice -n 15 ./gradlew test
> Task :app:testDevDebugUnitTest UP-TO-DATE
> Task :app:testSystemDebugUnitTest UP-TO-DATE
> Task :app:test UP-TO-DATE

BUILD SUCCESSFUL in 4s
58 actionable tasks: 2 executed, 56 up-to-date
```

```
$ nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test

BUILD SUCCESSFUL in 48s
58 actionable tasks: 58 executed
```

Result XML from that run (mtime 2026-11-29 21:23:47 / 21:23:53, i.e. the forced run):

```
testDevDebugUnitTest    147 tests  0 failures  0 errors  1 skipped
  DocIdsTest             24 tests  0 failures  0 errors  0 skipped
testSystemDebugUnitTest 147 tests  0 failures  0 errors  1 skipped
  DocIdsTest             24 tests  0 failures  0 errors  0 skipped
```

The single skip is `NetBridgeTest` (`skipped="1"` in
`.../test-results/testDevDebugUnitTest/TEST-dev.blazer.files.NetBridgeTest.xml`), i.e.
pre-existing and unrelated. So the report's test numbers (147/0/0/1 per flavour, 24
DocIds tests) reproduce exactly. `assembleSystem` output I did not rerun (report's
APKs exist with mtime 21:20/21:21 and the merged manifests confirm authority
`com.android.documentsui.doc`); the brief's required command is `test`, which I reran.

Extra probe I wrote and ran (compiled the shipped `DocIds` class, `/tmp/opencode/probe/DocIdsProbe.java`,
classpath `app/build/intermediates/built_in_kotlinc/devDebug/.../classes` + kotlin-stdlib
2.2.10). Output quoted in F1 below.

## Spec compliance, requirement by requirement

| Brief requirement | Met | Evidence |
|---|---|---|
| Closed root set, exact ids/titles/paths, order | yes | `provider/DocIds.kt:87-95`; test `DocIdsTest.kt:692-709` |
| `DocIds` pure Kotlin, no Android imports | yes | only `import java.util.Base64` (`DocIds.kt:3`); grep for `android.`/`java.io` in that file: no hits |
| path form `<rootId>:<b64url(rel)>`, root = `<rootId>:` | yes | `DocIds.kt:111-118`, `150-153` |
| apps forms `apps:` / `apps:<b64(pkg)>` / `apps:<b64(pkg)>:<b64(rel)>` | yes | `DocIds.kt:125-135`, `158-170` |
| `comrade` known, `decode` → "not a path root", not published | yes | `DocIds.kt:94`, `148`; `BlazerDocumentsProvider.kt:139` |
| unknown root → failure, not an escaping exception | yes | `DocIds.kt:140,145`; probe: `""`→`UnknownRoot`, `":"`→`UnknownRoot` |
| malformed base64 → failure | yes | `DocIds.kt:258-269` (alphabet gate + decoder catch); probe: `sd:é`→`Malformed` |
| rel rejected: leading `/`, `.`/`..` segment, NUL, empty where required | yes | `DocIds.kt:222-239`, `165`; also empty segment / trailing `/` (stricter than brief, harmless) |
| round-trip incl. invalid UTF-8, spaces, emoji, no `+`/`/`/`=` | yes | `DocIdsTest.kt:713-789` |
| `displayName` = last segment w/ U+FFFD, root = title | yes | `DocIds.kt:186-190`; tests `998-1022` |
| `isChild` segment-aware, `x`≠parent of `xy`, `tmpfoo`≠in `tmp` | yes | `DocIds.kt:197-211`; tests `898-939` |
| bytes only, no `java.io.File` canonicalisation in `DocIds` | yes | no `File` reference in `DocIds.kt`; normalisation lives in the provider (`BlazerDocumentsProvider.kt:157-182`) |
| Manifest element exactly as given, inside `<application>`, main manifest | yes | `android/app/src/main/AndroidManifest.xml:37-46`; merged authorities `dev.blazer.files.doc` / `com.android.documentsui.doc` |
| `queryRoots`: only `sd`/`dl`, ROOT_ID = DOCUMENT_ID = root docId, title, `FLAG_LOCAL_ONLY`, no create/thumb | yes | `BlazerDocumentsProvider.kt:34-52`, `PUBLISHED_ROOTS` `:236` |
| `queryDocument` path resolution, columns, MIME, size for files only, flags 0 | yes | `:54-61`, `:207-232` |
| `queryChildDocuments`: children only, dirs first then byte-wise, hidden included, no UI prefs | yes | `:63-95`, comparator `:259-270` |
| `openDocument` `"r"` only; other modes → `FileNotFoundException("writing is not enabled yet")` | yes | `:103` |
| `createDocument`/`delete`/`rename`/`move`/`querySearch`/`queryRecent`/`openDocumentThumbnail` not overridden | yes | only 6 overrides in the class (`onCreate`, `queryRoots`, `queryDocument`, `queryChildDocuments`, `openDocument`, `isChildDocument`) |
| `queryDocument`/`queryChildDocuments` throw FNF outside `sd`/`dl` | yes | `published()` `:135-144` |
| no async / no main-thread work of our own | yes | no threads, no coroutines in the file |
| SecurityException/IOException per call → FNF | yes in substance | `:72-76`, `:108-116`, `:167-176`. `file.exists()`/`isDirectory`/`length()` (`:57`, `:215`) sit outside a try, but those android `File` calls return false/0 instead of throwing; not a practical gap |
| HostRegistry: skip own authority, keep stable ids | yes | `host/HostRegistry.kt:97`, `:104` (persisted-grant loop — the one that mattered), `:123` |
| Tests: the six required groups, host JVM, no Robolectric | yes | `DocIdsTest.kt` 24 tests, 0 Robolectric imports, 0 `@Ignore` |
| Do not touch `rust/`, picker, phone, STATE/plan/ledger | yes | diff touches exactly the 5 listed files |

Report claims I re-checked and that hold: merged authorities, `termux` lint `SdCardPath`
being the only new warning (report §4), the "no provider-level test" limitation, and all
test counts.

## Code quality findings

### F1 — [minor] non-canonical base64url is accepted: one document has many docIds
`provider/DocIds.kt:258-269` (`DocIds.b64decode`).

`b64decode` gates the alphabet but never re-checks that the decoded bytes re-encode to
the same string. `java.util.Base64.getUrlDecoder()` ignores the unused trailing bits of
the final character, so several spellings decode to identical bytes. Proven by running
the shipped class:

```
== canonical encodings
encodePath(sd,[0x69])     = sd:aQ
encodePath(sd,[0x69,0x69]) = sd:aWk
encodePath(sd,[0x61,0x2f,0x62]) = sd:YS9i
== alias probes (same bytes, different id?)
sd:aQ                    DocIds$Doc       -> Doc pkg=null rel=69
sd:aa                    DocIds$Doc       -> Doc pkg=null rel=69
sd:aWl                   DocIds$Doc       -> Doc pkg=null rel=6969
== apps pkg alias
canonical pkg id = apps:Y29tLnRlcm11eA
apps:Y29tLnRlcm11eB      DocIds$Doc       -> Doc pkg=com.termux rel=
apps:Y29tLnRlcm11eA      DocIds$Doc       -> Doc pkg=com.termux rel=
```

(i.e. `sd:aa` is a second spelling of `sd:aQ`, `sd:aWl` of the canonical `sd:aWk`, and
`apps:Y29tLnRlcm11eB` of `apps:Y29tLnRlcm11eA`.)

Concrete failing scenario: a caller holds/requests `sd:aa`; `queryDocument("sd:aa")`
succeeds but returns `COLUMN_DOCUMENT_ID = "sd:aQ"` (`BlazerDocumentsProvider.kt:209`
re-encodes via `documentIdOf`), i.e. the row disagrees with the id that was asked for,
and any docId-keyed cache/grant bookkeeping in a later phase sees two keys for one file.
This also makes report decision 3 ("One encoding per document … only canonical unpadded
base64url") **false**: the alphabet gate stops `+`, `/`, `=`, but not bit aliases.
One-line fix in `b64decode`: after decoding, `if (b64(raw) != text) throw Malformed("non-canonical base64url")`.
Severity notes: no security impact — aliases decode to the same bytes, so `isChild`,
containment and `published()` all decide identically. Proven by the probe above.

### F2 — [minor, latent] `documentIdOf` throws for the `apps` root document
`provider/BlazerDocumentsProvider.kt:218-223`.

`documentIdOf` sends every `pkg == null` doc through `encodePath`, but the `apps` root
doc is exactly `(rootId="apps", rel=empty, pkg=null)`, and `encodePath` refuses a
`SYNTHETIC` root (`DocIds.kt:113-115`). Scenario the day `apps` is added to
`PUBLISHED_ROOTS` (phase 2): `queryChildDocuments("apps:")` reaches
`addDocumentRow` for the parent/root form and throws `IllegalArgumentException` out of a
Binder call instead of returning `"apps:"`. Unreachable today only because
`published()` (`:139-142`) rejects `apps` first. One-line fix: branch on
`doc.rootId == "apps"` before `pkg == null`, i.e.
`if (doc.pkg == null && doc.rootId != "apps") encodePath(...) else encodeApps(doc.pkg, doc.rel)`.
From reading; not provable by test while `apps` is unpublished (and the brief's own
test scope excludes the provider).

### F3 — [minor] listing leaks metadata of out-of-root symlink targets
`provider/BlazerDocumentsProvider.kt:81-92` and `:214-215`.

`queryChildDocuments` lists every entry without the containment check that `fileFor`
applies on open, and `addDocumentRow` then reads `isDirectory` / `lastModified()` /
`length()`, which follow symlinks. Scenario: with `/storage/emulated/0/link` →
`/data/local/tmp/secret` (adbd/root can create it; this device has both),
`queryChildDocuments("sd:")` returns a row for `link` carrying the size, mtime and
"is a directory" of `/data/local/tmp/secret`, while `openDocument("sd:link")` correctly
returns `FileNotFoundException`. So the listing is the one place a caller learns
something about a path outside the root. Low impact (caller must hold MANAGE_DOCUMENTS,
content is not readable) and the report flags symlink resolution, but not this
asymmetry. One-line fix: reuse the containment test in the child loop and `continue`
when `it.canonicalFile` leaves the root. From reading; no provider test exists to prove it.

### F4 — [minor] symlinked document gets display name from the docId, MIME/size from the target
`provider/BlazerDocumentsProvider.kt:181` with `:210-211`.

`fileFor` returns the canonical file, so `mimeOf(file)` uses the *target's* name while
`displayName` comes from the docId. Scenario: `notes.txt` → `photo.bin` inside `sd`:
`queryDocument("sd:notes.txt")` reports `DISPLAY_NAME = "notes.txt"` and
`MIME_TYPE = application/octet-stream` (or `image/*` if the target has a known
extension), and type-ahead/opening in DocumentsUI then disagrees with the name the user
sees. One-line fix: pass the unresolved `File(absolute path)` to `mimeOf` (or derive the
extension from the docId's last segment) and keep the canonical only for the open.
From reading.

### Non-findings I checked and dismissed (so the controller does not re-open them)
- `HostRegistry.kt:123` (authority skip inside the intent loop) is *redundant* —
  `:121` already skips our own package. Harmless belt-and-braces; the meaningful new
  check is `:104` in the persisted-grant loop, which is correct and does not disturb
  `idFor(...)`/`StableIdMap`.
- `isChild`'s `apps` branch (`DocIds.kt:199`) keys on the literal `"apps"` rather than
  `Kind.SYNTHETIC`; with exactly one synthetic root the answers are right
  (`apps:` ∋ `apps:<pkg>` ∋ `apps:<pkg>:rel`, cross-package and cross-root false), so it
  is only a future-maintenance wart.
- `pkgProblem` allows `"..com.foo"`; harmless (no `/`, no NUL, not `"."`/`".."`).
- Root ids being the docIds (`sd:`) rather than short stable ids: exactly what the brief
  asks; report flags the future translation.
- Empty cursor projection ignored / fixed superset columns: legal, framework reads by
  column name; `MatrixCursor` row order matches `DOCUMENT_COLUMNS`.
- Overlapping `sd`/`dl` roots give two docIds for the same file (`sd:Download/x` vs
  `dl:x`) — mandated by the brief, not a defect.

## Explicit answers to the four attack points

1. **`DocIds.decode`** — fails closed on everything I could construct. No non-`DocIdError`
   escaped in the probe (`""`, `":"`, `"sd"`, `"comrade:"`, `"apps::"`, `"sd:é"`, 1-char
   and 5-char base64, `+`/`=`/space). Splitting keeps trailing empty fields, so
   `"sd:"`→rel empty and `"apps:"`→apps root are right, and `"apps:<pkg>:"` is rejected
   rather than aliasing the package root. Contamination paths (`/`, `.`, `..`, NUL) are closed by
   `relProblem`, and `:` cannot appear inside a rel because it is base64. The only hole is canonicality (F1), which changes nothing
   about *which* file a docId names.
2. **Provider file resolution / path exposure** — no traversal found. `published()`
   restricts to `sd`/`dl` and `pkg == null`; `rel` is already `.`/`..`/absolute/NUL-free
   from the codec; `fileFor` re-checks UTF-8 round-trip and then requires the canonical
   path to equal or be under the canonical root, so a symlink cannot be walked out of the
   root (`/`-root special case is only reachable for `root`, which is unpublished). The
   exposure that remains is metadata-only and listing-side (F3) plus the name/MIME
   skew for symlinks (F4). TOCTOU between `canonicalFile` and `ParcelFileDescriptor.open`
   is theoretically present but needs write access inside the root, which is exactly the
   attacker who already has the file. Non-UTF-8 names fail closed as documented —
   one sharpening: in the corner where the *decoded* name of an invalid-bytes file
   collides with an existing U+FFFD-named file, the listed id opens the U+FFFD file, not
   the listed one (same root, so no exposure; report's "fails to open" is optimistic
   there). Reading-only; a device test would be needed and this is out of phase-1 scope.
3. **Apps docId forms** — correct as specified: three forms, colon-bearing package name
   kept inside the base64 field (test proves one separator), empty/`.`/`..`/`/`/NUL
   package rejected, empty three-field `rel` rejected, escaping `rel` rejected. Latent
   writer-side bug is F2, not the codec.
4. **`isChildDocument` semantics** — relChild is a strict segment-boundary prefix
   (`DocIds.kt:206-211`), so `x`∌`xy`, `tmp`∌`tmpfoo`, siblings false, self false, root
   contains any non-empty rel; descendant-at-any-depth matches both the brief's formula
   and `DocumentsProvider.isChildDocument`'s contract. The provider override
   (`BlazerDocumentsProvider.kt:125-130`) fails closed for unpublished/undecodable ids,
   which is a strict superset of the default `false` — no new capability.
5. **HostRegistry self-skip** — present and correct in both discovery loops; the one that
   actually matters (persisted tree grants, `:104`) is placed after the read/tree checks
   and before any provider query; stable-id keys untouched.

## Ship?

**Yes — ship this as phase 1**, with F1 fixed either now (one line in `b64decode`) or as
the first commit of phase 2, and F2 fixed before `apps` is ever added to
`PUBLISHED_ROOTS`. F3/F4 are listing cosmetics that phase 3's byte-path handle layer
will delete anyway. The phase-1 promise the brief makes — "the docId codec and the
provider skeleton, correctly", with nothing outside `sd`/`dl` reachable — holds as
reviewed.
