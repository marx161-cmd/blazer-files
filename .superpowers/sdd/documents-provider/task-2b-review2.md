# Task 2b review, round 2 — after fix round 3

Reviewed: `task-2b-review.md` (my first verdict), `task-2b-fix3-report.md`,
`review-phase2b-all.diff` (1230 lines, 2026-11-30 02:23), and the tree as it
stands (all five touched files re-read; `PathRules.kt`, `PathDanger.kt`,
`PickActivity.kt`, `PaneFragment.kt`, `PaneActivity.kt`, `TreeModel.kt`,
`TreeAdapter.kt`, `LocalDoc.kt`, `BlazerDocumentsProvider.kt`, `HostRegistry.kt`).
I confirmed the diff is the current tree, not a stale snapshot:

```
$ diff -ruN -x build … /tmp/opencode/snap-phase2b ./ | diff - review-phase2b-all.diff
DIFF-MATCHES-SNAPSHOT
```

Read-only. No adb, nothing installed. The device evidence below is the
controller's, not mine; I mark what is proven by a command and what is from
reading.

## Verdicts

| | |
|---|---|
| **Spec compliance** | **Satisfied.** F1, F2 (as behaviour), F3, F5, F6 are all implemented, the brief's mapping/URI/flag contract is unchanged, and the one defect that decides a result (F1) is closed at every call site — proven by running the compiled predicate. |
| **Code quality** | **Accept.** The fixes are local, the new tests are real tests, and the suite is green. Two minor inaccuracies remain (N1: a file `EXTRA_INITIAL_URI` is not scrolled to; N2: the F2 restore coercion is dead code and its comment states a mechanism that cannot run). Neither changes a result, neither is worth another round. |
| **Decision** | **ACCEPT.** |

## What I ran (quoted)

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testDevDebugUnitTest
> Task :app:testSystemDebugUnitTest
> Task :app:test
BUILD SUCCESSFUL in 19s
58 actionable tasks: 58 executed
```

Counted from `app/build/test-results/*` (the console prints no counts):

```
testDevDebugUnitTest:    tests=176 failures=0 errors=0 skipped=1
testSystemDebugUnitTest: tests=176 failures=0 errors=0 skipped=1
dev.blazer.files.PickerRulesTest  tests 10 failures 0 errors 0
dev.blazer.files.DocUriTest       tests 15 failures 0 errors 0
dev.blazer.files.TreeBuilderTest  tests 5  failures 0 errors 0
```

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
BUILD SUCCESSFUL in 2s
94 actionable tasks: 2 executed, 92 up-to-date
```

And I re-ran my own probe against the **compiled** `PathRules`/`PathDanger`
classes (`app/build/intermediates/built_in_kotlinc/devDebug/…`, a small Java
driver calling `PathRules.INSTANCE.isPrivateAppPath`), which is the same method
the first review used — this reads the built bytecode, not the source:

```
== system flavour, dataDir=/data/user/0/com.android.documentsui
REFUSED /data/data/com.android.documentsui/shared_prefs/com.android.documentsui_preferences.xml
REFUSED /data/user/0/com.android.documentsui/shared_prefs/x.xml
REFUSED /data/user_de/0/com.android.documentsui/shared_prefs/x.xml
REFUSED /data/data/com.android.documentsui
allowed /data/data/com.android.documentsui2/x
allowed /data/data/com.termux/files/home/x
allowed /data/data/com.google.android.gms/files/x
allowed /data/local/tmp/x
allowed /storage/emulated/0/DCIM/x
allowed /data/user/1/com.android.documentsui/x
== dev flavour, dataDir=/data/user/0/dev.blazer.files
REFUSED /data/data/dev.blazer.files/x
REFUSED /data/user/0/dev.blazer.files/x
REFUSED /data/user_de/0/dev.blazer.files/x
allowed /data/data/dev.blazer.files2/x
allowed /data/data/com.android.documentsui/x
REFUSED /data/data/dev.blazer.files
```

## Findings

### F1 — **confirmed fixed** (proven by running the compiled code)
`logic/PathRules.kt:124-131` now asks `PathDanger.appDirs(appDataDir)`
(`PathDanger.kt:171-188`, which derives `/data/data/<pkg>`, `/data/user/<n>/<pkg>`
and `/data/user_de/<n>/<pkg>` from the `dataDir`, `normalise`d so a trailing
slash cannot defeat the compare) and matches with a segment boundary
(`"$dir/"`). The three call sites that matter are:
`resolveUri` (`PickActivity.kt:345`), `treeBlockedFor` (`:257`, the new check
the first review asked for), and `computeInitialPath` (`:105`, `:112`).
My probe above reproduces the exact failing scenario from the first review —
`/data/data/<our pkg>/shared_prefs/...` is now refused on the system **and** dev
flavour — while `/data/data/com.termux/...`, `com.google.android.gms`,
`/data/local/tmp` and a sibling package name still pass. The first review's
`isPrivateAppPath=false` line is gone. The new test
`PickerRulesTest.everySpellingOfTheAppDataDirIsRefused` (`:110-148`) pins the
same set; the pre-fix code compared one string, so that test could not have
passed before the change. This finding is closed.

Residual, **not** a finding: a grant on an *ancestor* of our data dir
(`/data/data`, `/data/user/0`, `/`) still covers our prefs transitively. That is
the accepted uid-0 `/` tree grant of plan risk 3, unchanged by this round; the
fix closed the cheaper one-tap document pick, which is what F1 was.

### F2 — **behaviour confirmed; the stated mechanism for the restore case is wrong** (from reading)
Net rows cannot come back: `offered()` (`PaneFragment.kt:1550-1551`) is now the
only way `sources` is built — `:284` (`onViewCreated`), `:1388` (`refresh`),
`:1536` (`hideNetRows`), `:1609` (`reloadSources`). The one remaining append
`:314` (`sources = sources + hostRoots`) is safe: `HostRegistry.kt:56` builds
those `RootItem`s with the default `kind = 0` (`TreeModel.kt:9-18`), so nothing
of `KIND_NET` can enter there. "Add network place" is gone from the picker:
`toolbar.menu.removeItem(R.id.menu_add_place)` at `PaneActivity.kt:95` and the
early return in `showAddPlaceDialog` (`:781-783`); those are the only two entry
points in the tree. `resolveUri` refuses the row's own backend
(`PickActivity.kt:343`), and both result sites pass a real kind
(`pane.rowKind(row)` at `:293` → `kindOfSelection`, and `item.kind` at `:306`,
which `SelectionEntry` fills from `kindOfSelection` too — not a constant 0).
`treeBlockedFor` refuses every folder inside a place (`:254`).

**What is wrong**: fix3's item 4 ("a restored pane kind of NET is not restored
in a picker (`onViewCreated` coerces it to 0)") cannot fire.
`PaneActivity.onCreate` adds both fragments with `commitNow()` (`:118-126`), so
`onViewCreated` runs there and **before** `setupPicker()` (`:147`) calls
`hideNetRows()`. `netRowsHidden` is therefore still `false` when the coercion at
`PaneFragment.kt:290` is evaluated; the panes really are restored as NET, with
`netPlace` set, and `listChainTo`/`ensureDir` start net-backed listings (a
remote connect attempt). The picker still ends up clean, but by the *later*
mechanism: `hideNetRows()` sets `netPlace = null`, filters `sources` and
`goTo(DEFAULT_DIR)` when `currentKind() == NET` (`:1533-1540`), and
`rebuildRows` renders only `sources`, so no remote row can be shown. Today the
window is unreachable anyway — a picker can never have been in a net place, so
it can never restore that kind — which is why I rate this minor, not important.

**Severity: minor** (`PaneFragment.kt:287-296`, `:1533-1540`).
**Fix (one line):** in `hideNetRows`, also neutralise stale keys —
`openedRootKind.replaceAll { _, k -> if (k == Core.KIND_NET) 0 else k }` — and
correct the comment to say the guard is `hideNetRows`, not `onViewCreated`.

### F3 — **confirmed fixed** (mechanism from reading; device outcome is the controller's)
`scrollToPath` now has exactly one caller, `rebuildRows` (`:632-640`), reached
through `pendingScroll`, which is set by both start paths
(`onViewCreated :335`, `goTo :866`) and cleared once a matching row exists or
the target's listing failed. `finishLoad` (`:777`) rebuilds on *every* listing
completion, not just the current folder's, so an ancestor landing later still
triggers the scroll — the race the report claims to have removed is genuinely
removed. For `tmp:`: `startAt` takes the ready branch at runtime (views exist
from `commitNow`), sets `openedRootKind["/"] = 2`, `goTo` lists the chain
`/ → /data → /data/local`, and the `/data/local/tmp` row is scrolled to index 0
when `/data/local` lands. That matches the controller's device evidence
(`tmp:` opens on `tmp`, children `qs_shader`, `orrery-brain`, …, summary
`/data/local/tmp`, confirm enabled). I cannot re-run the device step
(read-only), so the device half is the controller's; the code half is verified.

**N1 — minor, F3 residual:** the scroll predicate requires a **directory** row
(`:634` `rows.any { it.isDir() && it.pathBytes == target }`). An initial URI that
names a *file* — legal for our authority now that `pathOf` accepts any docId —
is never scrolled to, and `goTo` additionally makes that file the current
folder, so `ensureDir(file)` fails and `rebuildRows` shows the error view
(`:620-623`). Concrete scenario: a caller passes
`content://<appId>.doc/document/sd:<b64 "Music/x.mp3">`; the picker shows the
tree with the file row present, an error banner, and no scroll. Not blocking —
stock handles this by opening the file's *parent*, and the brief itself
prescribes "return the path" for `computeInitialPath` — but it should be known.
**Fix:** drop `isDir()` from the predicate and, for a non-directory target,
start at `target.parent`.

### F5 — **confirmed fixed** (from reading)
`startAt`'s ready branch sets only its own key and no longer calls
`openedRootKind.clear()` (`:810-823`); `resetTree()` (`:563-576`) clears
`dirs`/`expanded`, **not** `openedRootKind`, so the comment's "other keys are
left alone" is true. The deferred path applies `pendingStartKind` **after**
`pendingKindRestore` (`:297-303`), so the caller's explicit kind wins. At
runtime the ready branch is what runs, and it also applies the kind after any
restore — both orders now agree. The device evidence for `tmp:` (kind 2 applied,
root row shown with uid-0 children) is consistent with that.

### F6 — **confirmed fixed** (from reading)
`listChainTo` returns before anything else when
`HostRegistry.treeOf(target.display) >= 0` (`:509`), and `PREFIX` is
`"/__host/"` with the trailing slash (`HostRegistry.kt:22`, `:80-84`), so
`/__host/<id>` is skipped while a look-alike name cannot match. The local `/`
and `/__host` ancestors are no longer listed as our own UID. Host starts still
list the tree itself through `ensureDir` (`hostTreeOf` → SAF bridge), unchanged
by this diff.

## Re-checks the dispatch asked for

- **Root rows still cannot become a file result.** Unchanged and still true:
  `Row.isDir()` is true for `root != null` (`TreeModel.kt:134`), the checkbox is
  `GONE` (`TreeAdapter.kt:159`), `onCheck` returns and `onLongClick` refuses
  (`PaneFragment.kt:912-919`), `onClick` routes a root row to `openRoot` before
  `onFile` (`:873-890`), and `finishDocuments` skips `row.isDir()`/`item.isDir`
  (`PickActivity.kt:292`, `:297`). The `enabled()` change (`:185`) still only
  removes dimming — `isDir()` already returned true for root rows, so it is a
  no-op on the predicate; `applyPickFilter` still keeps directories. A root row
  can only make a *tree* grant, which is the intended full-parity decision.
- **Nothing pretends writes work.** No `FLAG_SUPPORTS_WRITE|CREATE|DELETE|RENAME`
  anywhere in `app/src/main/java`, `documentRowValues` still fills flags 0,
  `openDocument` still throws for `mode != "r"`
  (`BlazerDocumentsProvider.kt:246`), `createDocument` is untouched. The
  `MODE_OPEN` grant is still `READ|WRITE|PERSISTABLE` and a write on it still
  fails at the provider, as the brief requires for phase 3.
- **Brief's "do not touch" list.** F4 from the first review still stands as a
  process note (named arguments in `BlazerDocumentsProvider.kt:498-509`, the
  `DocumentRowValuesTest` slot-count change). Behaviour-neutral, tests green,
  recorded in fix3's report and in the ledger — no action, as before.

## What the device step should still check

1. F1: pick a file under `/data/data/<our pkg>/` (both flavours) → "This file
   cannot be returned as a document"; `OPEN_DOCUMENT_TREE` there → "This folder
   cannot be granted". Termux home and `/data/local/tmp` unchanged.
2. F2: the picker overflow has no "Add network place"; a place added in the
   normal Files app does not appear in the picker after a refresh or re-open.
3. F3: `document/tmp:` and a deep primary `document/sd:Download/…` start with
   the target in the viewport (controller: already confirmed for `tmp:`).
   Optional, per N1: a file `document/sd:…x.mp3` — currently no scroll.
4. Unchanged: the `termux:` probe read (27 bytes) and a primary pick still
   returning `com.android.externalstorage.documents`.
