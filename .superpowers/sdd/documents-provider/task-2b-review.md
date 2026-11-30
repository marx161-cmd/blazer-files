# Task 2b review — the picker returns our provider URIs

Reviewed: brief `task-2b-brief.md`, reports `task-2b-report.md`, `task-2b-fix1-report.md`,
`task-2b-fix2-report.md`, diff `review-phase2b.diff` (984 lines, 2026-11-30 02:09),
plus the current tree (`PickActivity.kt`, `DocUri.kt`, `DocIds.kt`, `LocalDoc.kt`,
`PathRules.kt`, `PaneFragment.kt`, `TreeBuilder.kt`, `TreeAdapter.kt`, `TreeModel.kt`,
`PaneActivity.kt`, `BlazerDocumentsProvider.kt`, both manifests, the plan).
Read-only; no adb; nothing installed.

## Verdicts

| | |
|---|---|
| **Spec compliance** | **Partly satisfied.** The deliverable itself works (controller's probe read 27 bytes through `com.android.documentsui.doc/document/termux:…`), and every mapping/test item in the brief is present. But three claims the task rests on do not hold: the "private-path guard still refuses our own data dir" claim (F1), the "no network rows in the picker" claim (F2), and "the picker starts at the `EXTRA_INITIAL_URI` folder" for a deep path (F3). Two files on the brief's *do not touch* list were edited (F4). |
| **Code quality** | **Do not accept as-is.** `DocUri` itself is good: pure, byte-exact, segment-aware, fail-closed, and pinned by 15 real tests. The three defects are small and local (one guard predicate, one filter applied in two places instead of one, one missing callback). Nothing needs redesign. |
| **Decision** | **DO NOT ACCEPT** until F1–F3 are fixed and the suite is re-run. |

## What I ran (quoted)

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 22s
58 actionable tasks: 58 executed
```
Counted from `app/build/test-results/*` (not from the console, which prints no counts):

```
test-results/testDevDebugUnitTest    tests=175 failures=0 errors=0 skipped=1
test-results/testSystemDebugUnitTest tests=175 failures=0 errors=0 skipped=1
TEST-dev.blazer.files.DocUriTest.xml                    tests 15 failures 0
TEST-dev.blazer.files.TreeBuilderTest.xml               tests 5  failures 0
TEST-dev.blazer.files.PickerRulesTest.xml               tests 9  failures 0
TEST-dev.blazer.files.provider.DocumentRowValuesTest.xml tests 3 failures 0
```
Green, and the new tests really execute. `assembleSystem` also still builds
(`BUILD SUCCESSFUL in 4s`).

I also executed the **compiled** `DocUri`/`PathRules` classes from
`build/intermediates/built_in_kotlinc/devDebug/...` against the paths that matter for F1:

```
/data/user/0/com.android.documentsui/shared_prefs/x.xml -> isPrivateAppPath=true
/data/data/com.android.documentsui/shared_prefs/x.xml    -> isPrivateAppPath=false
/data/data/dev.blazer.files/shared_prefs/x.xml           -> isPrivateAppPath=false

/data/data/com.android.documentsui/shared_prefs/com.android.documentsui_preferences.xml
  -> docId=root:ZGF0YS9kYXRhL2NvbS5hbmRyb2lkLmRvY3VtZW50c3VpL3NoYXJlZF9wcmVmcy9jb20uYW5kcm9pZC5kb2N1bWVudHN1aV9wcmVmZXJlbmNlcy54bWw
tree of /data/data/com.android.documentsui -> root:ZGF0YS9kYXRhL2NvbS5hbmRyb2lkLmRvY3VtZW50c3Vp
/data/local/tmp/x        -> tmp:eA
/data/local/tmpfoo/x     -> root:ZGF0YS9sb2NhbC90bXBmb28veA      (segment-aware: good)
/__host/3/name           -> null                                  (good)
/storage/emulated/0/Music/x.mp3 -> sd:TXVzaWMveC5tcDM
```

## Findings

### F1 — important — the private-app-path guard does not match the spelling the picker actually browses
`PickActivity.kt:333` (and `:112`), `PathRules.kt:114-118`; **proven by running the compiled code** (output above) plus reading.

(The comment this contradicts is `PickActivity.kt:191-194`.)

`isPrivateAppPath` compares the picked path against `applicationInfo.dataDir`, which on this
device is `/data/user/0/<pkg>` — the project's own device-derived study says so and records the
hole: *"the app's own dir as `/data/data/dev.blazer.files` … (only `/data/user/0/dev.blazer.files`
matches)"* (`study/12_review_root_fixes.md:230`). The pane's roots browse **`/data/data`**
(`PaneFragment.kt:429-437`, the Apps row), and the picker now shows that row
(`hideNetRows`, fix1). So:

- `resolveUri("/data/data/com.android.documentsui/shared_prefs/…")` → guard false → not host →
  not primary → `DocUri.documentIdFor` → `root:…` → the calling app gets a **read grant on the
  picker's own private prefs**. Any app can pre-position the picker there
  (`EXTRA_INITIAL_URI = content://com.android.documentsui.doc/document/root:<b64 of
  "data/data/com.android.documentsui/shared_prefs">`, accepted by `computeInitialPath:108-115`
  because the same guard is false there) and the user needs one tap.
- `treeBlockedFor` (`PickActivity.kt:248-262`) has **no** private check at all for non-primary
  paths, so `OPEN_DOCUMENT_TREE` on our own data dir is grantable too.

The diff's own comment (`PickActivity.kt:191-194`, "The private-path guard in resolveUri still
refuses this app's own data dir") and fix1's "Unchanged on purpose: resolveUri's
`LocalDoc.isPrivateAppPath` guard" are therefore false statements.

Before 2b this was latent: nothing outside the primary volume could be returned at all, so the
guard was never the last line. 2b makes it the last line.

Not critical only because the accepted decision (plan risk 3, "Publishing `/` … accepted by the
user") already gives any app that asks a uid-0 tree grant over the same bytes; the marginal
exposure is our own prefs through a cheaper route, not a new class of secret.

**Fix (one line, one helper):** make the guard cover the device's three spellings — reuse
`PathDanger`'s existing alias derivation (`/data/data/<pkg>`, `/data/user/<n>/<pkg>`,
`/data/user_de/<n>/<pkg>`, `PathDanger.kt:184`) instead of the single `dataDir` string, and call
the same predicate in `treeBlockedFor`.

### F2 — important — a pick inside a network place silently returns our URI for a local path that does not exist
`PaneFragment.kt:1562-1566` (`reloadSources`) and `:1345-1357` (`refresh`), `PickActivity.kt:343`;
**from reading** (no test covers it).

`netRowsHidden` is applied in two places (`onViewCreated:280` and `hideNetRows:1501`) but not
where `sources` is rebuilt: `reloadSources()` does `sources = localSources()` and `refresh()` does
`sources = localSources() + roots`, both ignoring the flag. `reloadSources` is reachable in a
picker: the overflow menu always contains "Add network place" (`PaneActivity.kt:96-98`, no
`isPicker()` guard; only the strip buttons and destination bar are hidden), and adding a place
calls `paneA.reloadSources(); paneB.reloadSources()` (`PaneActivity.kt:816-817`).

Failing scenario: open the picker, overflow → Add network place, connect, tap a remote
`/home/comrade/notes.txt` → `resolveUri` → not private, not `/__host/`, not primary →
`documentIdFor(KIND_LOCAL, "/home/comrade/notes.txt")` → `root:aG9tZS9jb21yYWRlL25vdGVzLnR4dA`
→ the caller receives a URI that opens the **phone's** `/home/comrade/notes.txt` (missing → the
grant fails on first use; if such a local path existed, the caller would read a different file
than the one shown). Before this diff the same sequence produced the refusal toast, because
`LocalDoc.documentUri` returned null outside primary — so the silent-success is new in 2b.

**Fix (two lines):** one `filterSources()` helper applied in `onViewCreated`, `reloadSources` and
`refresh` (`if (netRowsHidden) filter { it.kind != Core.KIND_NET }`), or refuse a path whose
pane context is a network place in `resolveUri`/`pickTree`.

### F3 — important — a deep `EXTRA_INITIAL_URI` renders its tree but is never scrolled into view
`PaneFragment.kt:317-319` vs `:823`; **from reading**, consistent with the controller's `tmp:` case.

The deferred start path (`startAt` → `pendingStart` → `onViewCreated`) lists the chain and the
target but calls `ensureDir(currentDir, force = true)` **without** the `then` that scrolls;
`scrollToPath` is reachable only from `goTo`'s ready branch (`:823`, the only caller). So:

- `termux:` looked right only because the target *is* a root row at the top of the list;
- `tmp:` / `root:` deep starts show the root rows with `/data`'s children in the viewport and
  the target further down — exactly what the controller saw. Same for a **primary-volume** deep
  initial URI.

The path bar and summary are correct, so this is not silent, but "the picker starts at that
folder" (the brief's own `EXTRA_INITIAL_URI` goal, and the whole subject of fix round 2) is only
half met, and whether you get the scrolled or the unscrolled variant depends on fragment-view
timing (`ready()`), which is the kind of inconsistency this round was supposed to remove.

**Ruling for 2b: fix it here.** It is one line and it is the user-visible half of the symptom
that triggered fix round 2.
**Fix:** `ensureDir(currentDir, force = true) { if (!destroyed) scrollToPath(currentDir) }` at
`:319` (capture the path in a local first if you dislike reading `currentDir` in the callback).

### F4 — minor — two files on the brief's "do not touch" list were edited
`provider/BlazerDocumentsProvider.kt:498-509`, `test/.../DocumentRowValuesTest.kt:14-37`; **from reading the diff**.

The brief forbids `provider/BlazerDocumentsProvider.kt` explicitly. The change is the 2a
named-argument finding: behaviour-neutral (I checked `addRow`'s parameter order
`size, mtimeMs` against `documentRowValues`'s `mtimeMs, size` — the names now bind correctly, and
the old positional order was also correct), tests green. It is a controller-process question, not
a code defect, but it is untracked in the brief and should be recorded as such in the ledger
rather than left as an unexplained diff line in a file the brief protects.

### F5 — minor — the two kind bookkeeping sources can disagree, and `startAt` wipes unrelated state
`PaneFragment.kt:283-296` and `:782-791`; **from reading**.

`onViewCreated` applies `pendingStartKind` and then overwrites it with `pendingKindRestore`
(R15) for the same key. Both are set only when the picker activity is restored from a saved
instance *and* carries an initial URI, and in practice they agree — but when they disagree the
restored kind wins silently over the caller's explicit one, with no note anywhere. And
`startAt`'s ready branch does `openedRootKind.clear()` when the kind changes, which discards the
other root row's bookkeeping (harmless today: `setupPicker` runs once, before anything else is
open). Nothing to change for 2b; worth a comment or an explicit "restore wins" line.

### F6 — minor — a host-tree initial URI now also lists `/` and `/__host` as local paths
`PaneFragment.kt:317` → `listChainTo` → `TreeBuilder.chain("/", "/__host/3")`; **from reading**.

At `onViewCreated` the host roots are not yet in `sources` (they are appended later off the main
thread), so `currentRootFor("/__host/3")` falls back to `/` and the chain adds `/`, `/__host`,
`/__host/3`; the two non-existent local ancestors get an `ensureDir` attempt (error `DirNode`,
one wasted listing) and the Device root row is left expanded showing `/`'s children as the app's
own UID. Visible tree noise, not a functional break, and the expanded-anchor part already
happened before this diff. Skip unless F3 is being touched anyway.

## Attack points I checked and found clean

- **`DocUri` mapping** (`DocUri.kt:55-167`): longest-root (with synthetic/network skipped),
  segment-aware prefixes (`tmpfoo` → `root:`, proven above), `/` → `root:`, empty rel → the root
  document, canonicalisation via `PathRules.canonicalizeBytes` (rejects relative, `..`, NUL;
  collapses `.`/`//`), `/__host/…` refused by the trimmed `HostRegistry.PREFIX` check with
  segment awareness (`/__hostile` does not match), and only `LOCAL`/`ROOT` kinds accepted.
  Every id it emits is in the provider's `PUBLISHED_ROOTS`, so no URI can be built that the
  provider will refuse for an unknown root. `pathOf` fails closed on `comrade:`, `apps:`,
  `apps:<pkg>`, malformed/non-canonical base64, one field, `..` — 15 tests, all passing, plus my
  probes.
- **Grants per mode** (`PickActivity.kt:317-322`, `:368-376`): unchanged, exactly as the brief
  and the plan demand. `MODE_OPEN` = READ|WRITE|PERSISTABLE, `MODE_GET` = READ (stock), trees =
  READ|WRITE|PERSISTABLE|PREFIX. The WRITE grant on a read-only provider is a phase-3 debt the
  brief explicitly keeps; the caller's failed write is the honest outcome.
- **Nothing pretends writes work**: no `FLAG_SUPPORTS_WRITE|CREATE|DELETE|RENAME` anywhere,
  `documentRowValues` fills flags = 0, `openDocument` still throws for `mode != "r"`
  (`BlazerDocumentsProvider.kt:246`), and `createNamed` still refuses outside the shared volume.
  Acode's "No write permission" is consistent with the code.
- **Root rows cannot become a file result**: `Row.isDir()` is true for `root != null`
  (`TreeModel.kt:134`), the checkbox is `GONE` for root rows (`TreeAdapter.kt:159`), `onCheck`
  returns early and `onLongClick` refuses (`PaneFragment.kt:879-887`), `onClick` routes a root row
  to `openRoot` before `onFile` (`:845-856`), and `finishDocuments` skips `item.isDir`. The
  `enabled()` change (`PickActivity.kt:185`) only removes the dimming — it opens no result path
  and does not affect the `applyPickFilter` predicate, which keeps directories.
- **`TreeBuilder.chain`** (`TreeBuilder.kt:56-72`): segment-aware via `PathBytes.startsWith`,
  inclusive of both ends, empty for siblings/ancestors/deeper-than-2×MAX_DEPTH, terminates at
  the filesystem root. The two new tests genuinely reproduce the device failure mode (0 rows with
  the parent unlisted, 2 with the chain listed, 1 without the target expanded) — not a restatement
  of the code.
- **Tree blocking** (`PickActivity.kt:248-262`): primary keeps stock's rules including the
  provider flag; outside primary, only unmappable paths are refused; host pseudo-paths still
  refused. Apart from F1's missing private check, correct and minimal.

## What the device step must re-check after the fixes

1. F1: after the guard fix, pick a file under `/data/data/com.android.documentsui/` (and under
   `dev.blazer.files`) — the "cannot be returned" toast, and `OPEN_DOCUMENT_TREE` there refused.
2. F2: overflow → add a place in the picker → **no** network row appears; if one ever does, a
   pick in it must refuse, not return `root:` for a local path.
3. F3: `document/tmp:` and a deep primary `document/sd:Download/…` start with the target visible
   in the list, not merely rendered.
4. Unchanged controls: the probe read of a `termux:` file (27 bytes) and a primary-volume pick
   still returning `com.android.externalstorage.documents`.
