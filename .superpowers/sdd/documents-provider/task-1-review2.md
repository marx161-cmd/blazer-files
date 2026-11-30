# Task 1 re-review (fix wave 1) — F1, F2, F3, F4

Reviewer: independent re-review of `.superpowers/sdd/documents-provider/review-phase1-fix1.diff`
(whole task since the pre-task snapshot) against `task-1-brief.md`, my own
`task-1-review.md` (F1–F4) and `task-1-fix1-report.md`.
Date of this review: 2026-11-29 21:33–21:45.

## Verdicts

1. **Spec compliance: MET.** The phase-1 brief still holds in full, and every fix-wave
   instruction except one literal wording ("skipped before any stat") is implemented
   as asked; the *observable* requirement behind that wording — no out-of-root
   metadata reaches a caller — is met (N1 below is a report-accuracy item, not a
   behaviour gap).
2. **Code quality: ACCEPTABLE — accept phase 1.** No blocking finding. F1 is fixed in
   the only construction that is actually airtight (decode → re-encode compare), and I
   could not construct a bypass: 17.0 M candidate spellings tested, 0 non-canonical
   accepted, 0 duplicate ids. F2 is fixed at the *right* level (one `encode(doc)`
   entry point, so the trap cannot come back by forgetting a branch). F3 is now one
   shared containment rule used by both `fileFor` and the listing; out-of-root
   symlinks produce no row.
3. **Phase 1: ACCEPTED.** Only two cosmetic/housekeeping items remain (N1, N2/F4).

## What I ran (all commands from `/home/comrade/builds/android/blazer-documentsui/android`)

Diff-tree identity first — the diff I was given is the live tree, not a stale export:

```
$ diff -ruN -x build -x target -x .gradle -x .kotlin -x vendor -x jniLibs -x docs -x .superpowers -x study -x STATE.md /tmp/opencode/snap-phase1/android ./android > /tmp/opencode/regen2.diff
$ diff /tmp/opencode/regen2.diff .superpowers/sdd/documents-provider/review-phase1-fix1.diff
IDENTICAL: diff file matches live tree exactly
```

Forced test run (21:33:08 start):

```
$ nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test

BUILD SUCCESSFUL in 20s
58 actionable tasks: 58 executed
```

Result XML written by that run (`timestamp="2026-11-29T20:33:20Z"` = 21:33 local):

```
testDevDebugUnitTest     tests=149 failures=0 errors=0 skipped=1
  DocIdsTest             26 tests  0 failures  0 errors  0 skipped
  NetBridgeTest          7 tests   0 failures  0 errors  1 skipped  (liveLocalSshdIfAvailable)
testSystemDebugUnitTest  tests=149 failures=0 errors=0 skipped=1
  DocIdsTest             26 tests  0 failures  0 errors  0 skipped
  NetBridgeTest          7 tests   0 failures  0 errors  1 skipped  (liveLocalSshdIfAvailable)
```

So the report's 149 / 26 numbers reproduce exactly, and both new test names really
ran (`nonCanonicalBase64AliasesAreRejected`, `encodeHandlesEveryDocForm` are in the
executed list); nothing was deleted — all 24 phase-1 tests are still there.

Build + lint, since the fix touched main sources:

```
$ nice -n 15 ./gradlew assembleSystem
> Task :app:lintVitalSystemRelease
> Task :app:assembleSystemRelease UP-TO-DATE
> Task :app:assembleSystem UP-TO-DATE
BUILD SUCCESSFUL in 11s
94 actionable tasks: 2 executed, 92 up-to-date
```

`lintVitalAnalyzeSystemRelease` reported UP-TO-DATE with a report file from a day
earlier, so I did not trust it and forced it:

```
$ nice -n 15 ./gradlew :app:lintVitalAnalyzeSystemRelease --rerun-tasks
> Task :app:lintVitalAnalyzeSystemRelease
BUILD SUCCESSFUL in 40s
17 actionable tasks: 17 executed
report: "No issues found."
```

Probes I compiled against the **shipped** classes
(`app/build/intermediates/built_in_kotlinc/devDebug/.../classes`, kotlin 2.2.10),
sources in `/tmp/opencode/probe2/`:

```
suffixes tested: accepted=16515842 nonCanonicalAccepted=0
sd:aa  -> FAIL Malformed: non-canonical base64url
sd:aQ  -> Doc(pkg=null, rel=105)
sd:aWl -> FAIL Malformed: non-canonical base64url
sd:aWk -> Doc(pkg=null, rel=105,105)
apps:Y29tLnRlcm11eB -> FAIL Malformed: non-canonical base64url
apps:Y29tLnRlcm11eA -> Doc(pkg=com.termux, rel=)
apps:Y29tLnRlcm11eA:aa  -> FAIL Malformed: non-canonical base64url
apps:Y29tLnRlcm11eA:aWl -> FAIL Malformed: non-canonical base64url
apps:Y29tLnRlcm11eB:aQ  -> FAIL Malformed: non-canonical base64url
emitted ids: 103, round-trip failures: 0
encode/decode/encode mismatches: 0
encode(sd:) = sd:  ok=true
encode(sd:YS9i) = sd:YS9i  ok=true
encode(apps:) = apps:  ok=true
encode(apps:Y29tLnRlcm11eA) = apps:Y29tLnRlcm11eA  ok=true
encode(apps:Y29tLnRlcm11eA:ZmlsZXMvaG9tZQ) = apps:Y29tLnRlcm11eA:ZmlsZXMvaG9tZQ  ok=true
single-byte round trips: ok=253 bad=0      (256 minus 0x00 NUL, '.' , '/')
two-byte round trips: ok=540 bad=0
n=3 round trips: ok=471 bad=0
n=4 round trips: ok=468 bad=0
```

Scope of the fix wave, from `diff review-phase1.diff review-phase1-fix1.diff`:
only `DocIds.kt` (+`encode`, +canonicality line), `BlazerDocumentsProvider.kt`
(`canonicalInside`, `documentIdOf` delegate, listing skip), `DocIdsTest.kt`
(+2 tests). Manifest and `HostRegistry.kt` hunks are byte-identical to phase 1
(same timestamps in both diffs); no rust source touched
(`find rust android/rust-jni -newermt '2026-11-29 21:15'` → nothing).

## Point-by-point on the four items I was asked to check

### F1 — non-canonical base64url: FIXED, and I could not bypass it

`provider/DocIds.kt:653-669` (tree numbering). The alphabet gate is unchanged; after
`decoder.decode(text)` it now does `if (b64(raw) != text) throw Malformed(...)`.

Why this is airtight and not just narrower: the accepted set is defined as
`{text : text is canonical output of b64}`, and on that set decode is exactly
`b64⁻¹`, so text→bytes is injective. There is no aliasing left by construction, not
by enumeration.

What I actually tried (probe output quoted above):
- **Exhaustive**: every 0–4 char suffix over the 64-char base64url alphabet appended
  to `sd:` → 17,043,521 candidates, 16,515,842 decode, **0** of them non-canonical,
  and no two accepted ids decode to the same byte string (map keyed by bytes).
- **The exact review-1 aliases**: `sd:aa`, `sd:aWl`,
  `apps:Y29tLnRlcm11eB` — all now `Malformed("non-canonical base64url")`, and the
  canonical spellings `sd:aQ`, `sd:aWk`, `apps:Y29tLnRlcm11eA` still decode to the
  same bytes.
- **All three decode sites**: path `rel` (`:172`), apps `pkg` (`decodePkg`), apps
  `rel` (`decodeApps`) all go through `b64decode`; `apps:<pkg>:aa` and
  `apps:<aliasPkg>:aQ` are rejected too, so the fix is not just the path-root case.
- **No false positives** (the risk the strict check introduces): every id the codec
  can emit must decode. 103 emitted ids across all five path roots (payloads
  0–8 bytes incl. high-bit `-`/`_` values) plus all apps forms → 0 failures; every
  single byte 0x00–0xFF → 253/253 accepted values round-trip; lengths 3 and 4 (the
  `len mod 3 == 0` and `== 1` boundary) → 0 failures.
- Truncation/`+`/`/`/`=`/space/lowercase-adjustment aliases: `sd:A` →
  `Malformed("malformed base64url")`; `sd:+/8`, `sd:ab=c`, `sd:a b` covered by the
  existing test and the alphabet gate.

The new test (`DocIdsTest.kt:911-926`) asserts exactly the three aliases and the
three canonical spellings, so it fails if the line is removed (review-1's probe
showed `sd:aa`/`sd:aWl`/`apps:…eB` decoding before the fix, which is what the test
now contradicts). Proven by test + probe.

The report's `red-then-green` claim I did not reproduce myself (read-only task, and
removing the line inside the tree would have modified a file); the assertion is
non-vacuous by the above, so the claim is plausible but unverified by me.

### F2 — one `encode(doc)` for all four forms, provider uses it, `apps` unpublished

`DocIds.kt:146-156`. `encode` dispatches on `Kind`: SYNTHETIC → `encodeApps`, NETWORK
→ throw, LOCAL/SYSTEM_ROOT → `require(pkg == null)` + `encodePath`. The apps root doc
(`rootId="apps", rel empty, pkg null`) now goes to `encodeApps(null, empty)` →
`"apps:"`. Verified from the shipped class for all four forms (probe lines above,
all `ok=true`), and the new test `encodeHandlesEveryDocForm` asserts the same four.

Provider: `BlazerDocumentsProvider.kt:237` is now `DocIds.encode(doc)`; the old
`pkg == null → encodePath` branch is gone, so the latent Binder-throwing path
(`queryChildDocuments("apps:")` reaching `addDocumentRow`) cannot come back by
forgetting a branch — the mapping now lives in the codec next to `decode`.

`apps` still unpublished: `PUBLISHED_ROOTS = listOf("sd", "dl")`
(`BlazerDocumentsProvider.kt:250`), and `published()` still rejects `rootId !in
PUBLISHED_ROOTS` (`:145`). The merged system manifest still shows authority
`com.android.documentsui.doc` only.

One residual, and it is *not* a defect: `queryChildDocuments` builds child ids with
`DocIds.encodePath` directly (`:91`). It is unreachable for `apps` because
`fileFor(parent)` (`:69`) already requires a root with a path, so an apps backend in
phase 2 will replace that line together with `fileFor`. Worth knowing, not worth
changing.

### F3 — shared `canonicalInside`, out-of-root symlinks unlisted, inside-root keep target metadata

`BlazerDocumentsProvider.kt:186-201` is now the single rule; `fileFor` ends with it
(`:172-173`) and the child loop applies it before building a row
(`:83-98`, check at `:87`). Consequences I checked by reading:
- Out-of-root symlink: `canonicalInside` returns `null` → `continue` → no cursor row,
  so `isDirectory`/`length`/`lastModified` of the target never reach a caller.
  `openDocument("sd:link")` and `queryDocument("sd:link")` still fail with FNF
  through the same helper — listing and open now agree, which is the whole point of
  F3.
- Inside-root symlink: `canonicalInside` returns non-null, the row is built from the
  **unresolved** `File` (`:98`, `addDocumentRow(... child)`), so type/size/mtime come
  from the target under the link's name — the `ls -L` behaviour that was explicitly
  to be kept.
- Containment is against the root, not the parent dir, so a symlinked subdirectory
  cannot be used to descend once and then list a foreign tree: `queryChildDocuments`
  on such a parent dies in `fileFor` first.
- Prefix test uses `base.path + File.separator`, so `/storage/emulated/0foo` is not
  "inside" `/storage/emulated/0`; the `base.path == "/"` special case is only
  reachable for the unpublished `root`.
Not provable on the host (the class extends `DocumentsProvider`; no Robolectric, per
the brief). **Proven by reading only**; the implementer correctly says the same and
the controller's device check also could not create a symlink on `/sdcard` (FUSE
ENOSYS).

### F4 — unchanged, recorded

Confirmed unchanged: `addDocumentRow` still does `mimeOf(file)` (`:230`) on the
canonical file from `fileFor` while `COLUMN_DISPLAY_NAME` comes from the docId
(`:229`), so a symlinked document reports the target's MIME/size under the link's
name. `COLUMN_SIZE`/`LAST_MODIFIED` semantics untouched. The fix report records it
(§F4) instead of changing it, as instructed.

## Findings

### N1 — [minor, report accuracy] "containment is checked … before any stat" is not true
`provider/BlazerDocumentsProvider.kt:80` vs `:83-87`; claim is `task-1-fix1-report.md`
§F3 ("containment is checked before the codec encode and before any stat").

`children.sortWith(CHILD_ORDER)` runs *before* the loop, and `CHILD_ORDER`
(`:273-284`) calls `a.isDirectory`/`b.isDirectory` — a `stat()` that follows symlinks
— for every child, including the out-of-root links the loop then drops. So the
out-of-root target **is** stat'ed; what the fix guarantees is that its type/size/mtime
are never put in a row.

Concrete scenario: `/storage/emulated/0/.link` → `/data/local/tmp/secret`. Listing
`sd:` performs `stat("/data/local/tmp/secret")` while sorting, then omits the row.
Nothing observable changes for the caller: the skipped entry contributes no row, and
a total-order comparator gives the surviving entries the same relative order whether
or not the dropped element was a dir (so "dirs first, then byte-wise" is preserved —
the report's own next sentence is right). Impact is therefore wording only; the
security property F3 asked for is met.
Fix (one line): correct the sentence in the report to "metadata reads happen after
the containment check; the sort's `isDirectory` does stat the link target". Proven by
reading; a test cannot reach it.

### N2 — [minor, accepted by instruction] F4 still present
`provider/BlazerDocumentsProvider.kt:230` (with `:172`, `:229`, `:233-234`).
`notes.txt` → `photo.bin` inside `sd`: `queryDocument("sd:notes.txt")` reports
`DISPLAY_NAME = "notes.txt"` but `MIME_TYPE`/`SIZE`/`LAST_MODIFIED` of `photo.bin`,
so DocumentsUI's type-ahead/open affordance disagrees with the visible name. No path,
no readability difference. Acknowledged, not fixed, recorded in the report — carry to
phase 3, where the byte-path handle layer replaces `fileFor`/`mimeOf`. From reading.

## Non-findings (checked so they are not re-opened)

- The `catch (IllegalArgumentException) { continue }` around `DocIds.encodePath` in
  the child loop (`:90-96`) is dead in practice (a `File` name cannot contain `/`,
  NUL, or be `.`/`..`); harmless belt-and-braces, keeps a future codec tightening from
  crashing a Binder call.
- Cost of the new check: `canonicalInside` re-canonicalises the root on every call
  (`:187-191`), i.e. two `realpath`s per listed entry instead of one. Not measured
  (no host provider test); for a few-thousand-entry directory on FUSE this is a
  low-thousands-of-syscalls overhead per listing, acceptable for phase 1 and gone in
  phase 3.
- The stricter decoder cannot invalidate anything already handed out: every id the
  provider publishes comes from the same encoder, and 103/103 emitted ids re-decode
  (probe).
- Non-UTF-8 *file names in a directory* are still listed under their U+FFFD spelling
  and then fail to open (brief-sanctioned phase-1 limitation, reported); unchanged by
  this wave.
- `DocIds` still imports only `java.util.Base64`; no `File`/`android.*` in it
  (`grep -n '^import' DocIds.kt` → one line). Provider overrides are unchanged (6).

## Ship?

Yes. Phase 1 is accepted as of this diff: the codec has exactly one spelling per
document and it is the one the codec emits, the provider publishes ids through that
single entry point, and listing and opening now agree about what is inside a root.
N1 is a sentence to correct in the record; N2/F4 is a known cosmetic carry into
phase 3.
