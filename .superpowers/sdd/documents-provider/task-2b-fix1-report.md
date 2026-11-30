# Task 2b fix round 1 — picker crash on a non-primary initial URI, root rows back in the picker

Status: **done** — both verification commands green at the final tree state
(2026-11-30 01:41; see the quoted runs). No install, no adb, nothing else changed:
provider behaviour, `DocIds.kt`, manifest, `rust/`, `rust-jni/` and the
`createDocument` refusal are exactly as 2b left them.

Project: `/home/comrade/builds/android/blazer-documentsui` (not a git repo; no
commits, nothing initialised).

Inputs: the controller's device run of 2b (the `UninitializedPropertyAccessException`
stack below) and `.superpowers/sdd/documents-provider/task-2b-brief.md`.

## Fix 1 — the crash: initial navigation before the pane view exists

Reproduced stack (controller's phone):

```
Caused by: kotlin.UninitializedPropertyAccessException: lateinit property adapter has not been initialized
  at PaneFragment.rebuildRows(PaneFragment.kt:528)
  at PaneFragment.ensureDir(PaneFragment.kt:582)
  at PaneFragment.goTo(PaneFragment.kt:705/711)
  at PickActivity.setupPicker(PickActivity.kt:192)
  at PaneActivity.onCreate(PaneActivity.kt:141)
```

`setupPicker()` runs inside `PaneActivity.onCreate` and called
`activeFragment().goTo(start)`, which lists the folder and rebuilds rows through
the pane's `lateinit adapter`. 2b made this reachable: until then a non-primary
initial URI fell back to the default path.

Changed (all in `ui/PaneFragment.kt`, plus the two call sites in `picker/PickActivity.kt`):

1. **`startAt(path: PathBytes, kind: Int = -1)`** (`PaneFragment.kt:754`) — the
   one entry point a caller may use at any time. It canonicalises the bytes
   (`PathRules.canonicalizeBytes`, as `goTo` does), and:
   - view ready (`ready()`: `::adapter.isInitialized && isAdded && view != null && !destroyed`)
     → a normal `goTo`;
   - not ready → stores the folder as `pendingStart` (and `pendingStartKind` when
     a kind is given) and points `currentDir` at it.
   The existing `onViewCreated` flow then expands and lists `currentDir` once —
   no second listing, no second pass. `onCreate` also consumes `pendingStart`
   (for a call that somehow arrives before `onCreate`) and `onViewCreated`
   consumes it again idempotently, so either ordering works.
2. **`goTo` is now total** (`:776`): when `ready()` is false it defers instead of
   navigating, so a future caller cannot repeat the crash; `startAt`'s ready
   branch calls `goTo`, whose guard is false there — no recursion.
3. **`ensureDir` guard** (`:632`, exactly as asked):
   `if (path == currentDir && ::adapter.isInitialized) rebuildRows()`.
4. **`rebuildRows` backstop** (`:535`): returns immediately when `adapter` is not
   initialised. This also covers the async path (`finishLoad` → `rebuildRows`
   when a listing completes before the view exists), which the `ensureDir` guard
   alone would not have: the stated goal is that no future caller can crash it
   the same way.
5. `PickActivity.setupPicker` (`:212`) now calls
   `panes().forEach { it.startAt(target, initialKind) }` instead of
   `activeFragment().goTo(start)`. Both panes are given the same start folder
   because both are created with `initialPath()` as their argument; a dual-pane
   pick therefore cannot leave the hidden pane on the wrong folder (the picker's
   pane toggle was the only way to expose that).

### The kind that travels with the initial URI (decision, brief silent)

`DocUri.pathOf` returns the **Core kind** of the root, and 2b discarded it.
`termux:`, `tmp:` and `root:` name paths the picker's own UID cannot read, so
deferring the navigation would have moved the crash into "this folder is not
readable". `setupPicker` now passes that kind to `startAt`, which applies it the
same way a restored kind is applied (`openedRootKind[currentRootFor(...)]` in
`onViewCreated`, `:283-285`), i.e. exactly what tapping the matching root row
does — and, when the view is already up, a `resetTree()` + kind bookkeeping
first, so the folder is not listed with a stale kind. `sd:`/`dl:` initial URIs
carry kind 0 and change nothing.

## Fix 2 — the picker keeps the root rows

- `PaneFragment.hideRootRows()` → **`hideNetRows()`** (`:1466`): it now drops only
  `Core.KIND_NET` sources and keeps every root row.  Root rows are intentional
  since 2b: `resolveUri` returns our own provider's URIs for Termux home, `/`,
  `/data/local/tmp` and the app list.
- Because the picker calls it during `onCreate` — before (or after) this
  fragment's view exists — the decision is now **stateful**: `netRowsHidden`
  (`:151`) is set by the call and the roots list is filtered where it is built
  (`onViewCreated`, `:280`: `if (netRowsHidden) sources = sources.filter { it.kind != Core.KIND_NET }`).
  The old code filtered `sources` at call time, which is the empty list before
  `onViewCreated`; the crash above proves that ordering is real, so whether the
  old rule ever applied depended on fragment-view timing. It is deterministic now.
- `pickHandler.enabled(row)` (`PickActivity.kt:185`) returns true for
  `row.isRootRow` (and for directories): `mimeOf(rootRow)` is `null`, which
  `MimeMatch.matchesAny` rejects, so without this every root row would have been
  drawn dimmed (alpha 0.45) in a picker with a type filter.
- **Unchanged on purpose:** `resolveUri`'s `LocalDoc.isPrivateAppPath` guard, the
  whole primary-volume branch (`LocalDoc.treeBlocked`, `DocUri.isPrimary`,
  `externalstorage` URIs), `treeBlockedFor`'s primary rules, `createDocument`,
  and the network rows staying hidden.

Net effect on the picker's roots list (`localSources()` order): **Internal
storage, Termux home, Device root, Root (uid 0), Apps** — no network place.

## What else assumed root rows are hidden (checked, with verdicts)

Grepped `hideRootRows`, `kind != 2`, `kind == 2`, `hiddenRoot`, `uid 0` across
`app/src` and the project docs.

| Site | Assumption / behaviour | Verdict |
|---|---|---|
| `PickActivity.setupPicker` (`:196`) | the only caller of the old `hideRootRows` | changed to `hideNetRows` |
| `PaneFragment.hideRootRows` | dropped kinds 2 and NET | renamed + NET only |
| `TreeAdapter.bind` `rowEnabled` → `pickHandler.enabled` | root rows took the MIME filter | fixed: root rows enabled |
| `PaneFragment.applyPickFilter` / `TreeBuilder` | filter drops non-matching **files**; root rows are `isDir()`, so they stay | fine, no change |
| `PickActivity.finishDocuments` / `onClick` | a root row is handled by `openRoot` before `pickHandler.onFile`; the checkbox is hidden for root rows (`TreeAdapter`) | no root row can become a result |
| `PaneFragment.showRowMenu` (`:821`) | with a `pickHandler` it offers **properties only** — no delete/rename/copy/move | a visible uid-0 row gets no destructive action in a picker |
| `PaneActivity` strip/menu guards (`isPicker()` at `:315/363/408`) + hidden strip buttons | copy/move/delete/rename absent in a picker | untouched |
| `DeleteConfirm` / `JobSources` root-kind handling | full-path `root:` confirmations, kind 0/2/3 sources | unreachable from the picker (actions absent); no change needed |
| `PaneFragment.ensureDir` kind 2 → `RootSupport.configure` | a uid-0 listing needs su; not configured → the row shows `root_unavailable` and `treeBlockedFor` blocks the tree | intended; the device step must show whether the picker holds su |
| `PaneFragment:861/873/880` path bar + row icon | uid-0 paths render with a `root:` prefix and the daemon icon/colour | fine, and useful in a picker |
| `PaneState.restoreCurrent` | accepts kinds 0 and 2 only | unchanged, still correct |
| `study/11_review_root_and_fixes2.md:254` | "**Picker:** never shows root rows … results are limited to primary-volume ExternalStorageProvider URIs" | **superseded** by the plan's phase-2b acceptance and risk 3 ("Publishing `/` through the picker … Accepted by the user"); historical study note, left as written |
| `docs/superpowers/plans/2026-11-29-documents-provider.md` acceptance | "Markor/Acode can read and write through URIs the picker returns for Termux home, `/data/local/tmp` and `/`" | this round removes the last code obstacle to that; writes stay phase 3 |

Nothing in the tests or in `logic/` assumed hidden root rows.

## Tests

No host test was added for this round: both fixes are Android-lifecycle behaviour
(`setupPicker` ordering, `lateinit` view state) and this project's unit tests are
plain JVM JUnit without Robolectric — a test could only restate the code. The 2b
mapping tests (`DocUriTest`, 15) still cover the logic that the initial URI and
`resolveUri` use, and the full suite is green in both flavors.

## Verification (quoted, final tree state)

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
> Task :app:testSystemDebugUnitTest
> Task :app:test

BUILD SUCCESSFUL in 26s
58 actionable tasks: 58 executed
testDevDebugUnitTest tests=173 failures=0 errors=0 skipped=1
testSystemDebugUnitTest tests=173 failures=0 errors=0 skipped=1
```

(The one skip per flavor is the pre-existing opt-in live SFTP test.)

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
> Task :app:assembleSystem

BUILD SUCCESSFUL in 11s
94 actionable tasks: 12 executed, 82 up-to-date
```

## What the device test should show

1. **The reproducer command** (same intent):
   ```
   adb shell am force-stop com.android.documentsui
   adb shell am start -a android.intent.action.OPEN_DOCUMENT -t text/plain \
       -c android.intent.category.OPENABLE \
       --eu android.provider.extra.INITIAL_URI 'content://com.android.documentsui.doc/document/termux:'
   ```
   No crash; the picker opens **inside Termux home** (that folder's contents
   listed through `blazer-rootd`, APatch may prompt once for
   `com.android.documentsui`), with the **Termux home** row marked open and the
   path bar showing `/data/data/com.termux/files/home` with the uid-0 icon.
   If su is not granted to the picker package, the pane must show the daemon's
   "root unavailable" error instead of crashing — that is the honest failure.
2. **Roots list**: Internal storage, Termux home, Device root, Root (uid 0),
   Apps — and **no** network row. Rows are full-opacity (not dimmed) even with a
   `text/plain` filter.
3. **Pick result**: tapping a file in Termux home returns
   `content://com.android.documentsui.doc/document/termux:<b64>` with READ (+
   WRITE/PERSISTABLE as before), and the caller (Markor) can read the bytes.
   Primary-volume picks still return `com.android.externalstorage.documents`
   URIs.
4. **Tree**: `OPEN_DOCUMENT_TREE` at Termux home, `/data/local/tmp` and `/` is
   enablable ("Use this folder" active); at `/sdcard` the volume root, `Download`
   and `Android` stay blocked.
5. **Initial URI variants** to confirm the kind rule: `…/document/tmp:`,
   `…/document/root:` and `…/tree/root:` start at `/data/local/tmp` and `/` **as
   uid 0** (Root (uid 0) row open); `…/document/sd:` starts at internal storage
   unchanged; `…/document/comrade:` and a malformed id fall back to the default
   folder.

## Residual risks

- A picker process without su cannot browse Termux home / `/` (listing error,
  tree blocked). Unchanged by design, now visible in the roots list.
- A root grant on `/` (or on `/data/data` via Apps) is a persistent uid-0 tree
  grant; that is the accepted full-parity decision (plan risk 3).
- An initial URI naming a **file** (not a folder) still lands the pane in a
  path that lists nothing; pre-existing for both providers, not touched.
