# Task 2b fix round 3 — F1/F2/F3 fixed, F5/F6 addressed, F4 noted

Status: **done** — both verification commands green at the final tree state
(2026-11-30 02:22, quoted below). No install, no adb. Provider behaviour,
`DocIds`, `rust/`, `rust-jni/` and writes are untouched.

Reviewed input: `.superpowers/sdd/documents-provider/task-2b-review.md`
(DO NOT ACCEPT on F1/F2/F3).

Project: `/home/comrade/builds/android/blazer-documentsui` (not a git repo; no
commits, nothing initialised).

## F1 — the private-app-path guard now covers every spelling (fixed)

**Cause, confirmed:** `PathRules.isPrivateAppPath` compared the picked path with
`ApplicationInfo.dataDir` (`/data/user/0/<pkg>`) only, while the pane's Apps row
browses `/data/data/<pkg>`. `resolveUri` therefore passed our own prefs to
`DocUri.documentIdFor`, which mapped them to `root:…`; `treeBlockedFor` had no
private check at all; and `computeInitialPath` used the same predicate, so an
`EXTRA_INITIAL_URI` could pre-position the picker there.

**Fix (one predicate, two call sites):**

- `logic/PathRules.kt` — `isPrivateAppPath` now asks `PathDanger.appDirs(appDataDir)`
  (the existing alias derivation: `/data/data/<pkg>`, `/data/user/<n>/<pkg>`,
  `/data/user_de/<n>/<pkg>`, plus the given `dataDir`) and matches the canonical
  path against each with a segment boundary. One place decides, so
  `resolveUri`, `treeBlockedFor` and `computeInitialPath` all get it.
- `picker/PickActivity.kt` `treeBlockedFor` — new private check (before the
  primary/non-primary split), so `OPEN_DOCUMENT_TREE` on our own data dir is
  refused as well as a document pick.

**Proof — the new host test** `PickerRulesTest.everySpellingOfTheAppDataDirIsRefused`
(10th test in that file): all three spellings and a child of each are refused for
both `com.android.documentsui` and `dev.blazer.files`; a sibling package
(`…documentsui2`, `dev.blazer.files` vs `com.android.documentsui`),
Termux home, `/data/local/tmp` and `/storage/emulated/0/DCIM` stay allowed. It
was written first and failed on the `/data/data` spelling
(`AssertionError at PickerRulesTest.kt:128`) before the predicate changed.

**Proof — the reviewer's own probe, re-run against the compiled classes**
(`build/intermediates/built_in_kotlinc/devDebug/...`, same method as the review):

```
system /data/data/com.android.documentsui/shared_prefs/com.android.documentsui_preferences.xml -> true
system /data/user/0/com.android.documentsui/shared_prefs/x.xml -> true
system /data/user_de/0/com.android.documentsui/shared_prefs/x.xml -> true
system /data/data/com.android.documentsui -> true
system /data/data/com.android.documentsui2/x -> false
system /data/data/dev.blazer.files/x -> false
system /data/data/com.termux/files/home/x -> false
system /data/local/tmp/x -> false
system /storage/emulated/0/DCIM/x -> false
dev /data/data/dev.blazer.files/x -> true
dev /data/user_de/0/dev.blazer.files/x -> true
```

`DocUri` is deliberately unchanged (the brief protects it, and the reviewer's
attack point list finds its mapping clean): the guard now refuses *before*
`resolveUri` reaches it. The accepted uid-0 `root` tree grant of plan risk 3 is
unchanged — this closes the cheaper, one-tap route, not the accepted one.

## F2 — a network place can neither appear nor produce a pick (fixed)

**Cause, confirmed:** `netRowsHidden` was applied in `onViewCreated` and
`hideNetRows` only; `reloadSources()` and `refresh()` assigned `localSources()`
directly, and the picker's overflow still offered "Add network place", so a
place could be added and a remote file picked — `resolveUri` then mapped the
remote path text to a local `root:` id (every remote path is under `/`).

**Fix, four layers:**

1. `PaneFragment.offered(list)` — the single filter
   (`if (netRowsHidden) without KIND_NET`), used by `onViewCreated`,
   `reloadSources()`, `refresh()`'s host-root rebuild and `hideNetRows()`. There
   is no longer a path that rebuilds `sources` without it.
2. `PaneActivity.onCreate` — `toolbar.menu.removeItem(R.id.menu_add_place)` when
   `isPicker()`, and `showAddPlaceDialog()` returns early for a picker, so there
   is no entry point left even if the menu is rebuilt.
3. `PickActivity.resolveUri(path, kind)` — the *row's* backend is now an
   argument and `kind == Core.KIND_NET` returns null before any path logic.
   Callers pass `pane.rowKind(row)` (new public accessor over
   `kindOfSelection`) for a tap and `item.kind` for a selection, so the decision
   can never be made from the path text alone.
4. `PickActivity.treeBlockedFor` — `activeFragment().currentKind() == KIND_NET`
   blocks every folder inside a place, not just its root (tree grants).

Also closed while in that block: a *restored* pane kind of `NET` is not restored
in a picker (`onViewCreated` coerces it to 0), because `netPlace != null` makes
`kindOf` answer NET for **every** path — which would have bypassed layer 1 for
listings.

Proof: no host test is possible (the filter and both guards are Android-side);
the menu/flag/resolve layers are each unconditional, and the device step below
is the demonstration.

## F3 — a deep start now scrolls to the target (fixed)

**Cause, confirmed:** the deferred start path listed the chain and the target but
called `ensureDir(currentDir, force = true)` without a `then`; `scrollToPath`
was reachable only from `goTo`'s ready branch.

A plain `then` would still have raced: the target's **row** needs its *parent's*
listing, which lands independently of the target's own. So the scroll is now a
state, not a callback:

- `PaneFragment.pendingScroll: PathBytes?`, set by `onViewCreated` (the deferred
  start) and by `goTo` (typed path / search hit, same latent race);
- `rebuildRows` performs it once the target's row is actually in `rows`, then
  clears it (also cleared when the target's own listing failed, so it cannot
  linger). `scrollToPath` has exactly that one caller now.

This covers the controller's `tmp:` case and a deep primary-volume start, and it
is deterministic instead of depending on fragment-view timing.

## F5 — priority of the two kind sources + `startAt`'s clear (addressed)

- The explicit start kind (`pendingStartKind`, from `EXTRA_INITIAL_URI`) is now
  applied **after** `pendingKindRestore`, with a comment saying it is newer and
  wins for the same key. A restore can no longer silently override the caller's
  folder kind.
- `startAt`'s ready branch no longer calls `openedRootKind.clear()`; it resets the
  tree (the subtree may be listed with the previous backend) and sets only the
  target key, so another root row's backend cannot be turned back into kind 0 as
  a side effect.

## F6 — a host-tree start path no longer lists local ancestors (addressed)

`listChainTo` returns immediately when `HostRegistry.treeOf(target.display) >= 0`:
a `/__host/<id>` path is not a local path, and at that moment the host root is
not yet in `sources`, so the chain used to fall back to `/` and list `/` and
`/__host` as this app's own UID. Host trees are navigated through `HostSource`
as before; a host initial URI names the tree root itself, which `ensureDir`
lists directly.

## F4 — noted, no action

The two out-of-brief edits (`provider/BlazerDocumentsProvider.kt` named
arguments; `DocumentRowValuesTest`'s dropped claim) are the 2a review findings
the controller asked for in the 2b dispatch. Behaviour-neutral, tests green —
recorded here for the ledger so the diff is not unexplained.

## Files changed this round

- `app/src/main/java/dev/blazer/files/logic/PathRules.kt` — alias-aware
  `isPrivateAppPath`.
- `app/src/main/java/dev/blazer/files/picker/PickActivity.kt` — private check in
  `treeBlockedFor`, NET refusal there and in `resolveUri(path, kind)`, kind
  passed at both result sites.
- `app/src/main/java/dev/blazer/files/ui/PaneFragment.kt` — `offered()` on every
  sources rebuild, `hideNetRows` uses it, restored NET kind coerced, `rowKind`,
  `pendingScroll`, NET-safe start-kind precedence, host guard in `listChainTo`,
  `startAt` no longer clears all kinds.
- `app/src/main/java/dev/blazer/files/ui/PaneActivity.kt` — "Add network place"
  removed for pickers and refused in the dialog method.
- `app/src/test/java/dev/blazer/files/PickerRulesTest.kt` — new
  `everySpellingOfTheAppDataDirIsRefused`.

## Verification (quoted, final tree state)

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew test --rerun-tasks
BUILD SUCCESSFUL in 20s
testDevDebugUnitTest tests=176 failures=0 errors=0 skipped=1
testSystemDebugUnitTest tests=176 failures=0 errors=0 skipped=1
TEST-dev.blazer.files.PickerRulesTest.xml    tests 10 failures 0
TEST-dev.blazer.files.DocUriTest.xml         tests 15 failures 0
TEST-dev.blazer.files.TreeBuilderTest.xml    tests 5  failures 0
```

(The one skip per flavor is the pre-existing opt-in live SFTP test.)

```
$ cd /home/comrade/builds/android/blazer-documentsui/android && nice -n 15 ./gradlew assembleSystem
BUILD SUCCESSFUL in 10s
94 actionable tasks: 12 executed, 82 up-to-date
```

## What the device should now refuse / allow

1. **F1 refuse** — with the picker pre-positioned at
   `…/document/root:<b64 of "data/data/com.android.documentsui/shared_prefs">`
   (`dev.blazer.files` in the dev build): the picker opens at the *default*
   folder instead (the initial-URI guard now matches), and tapping a file there
   in any other route gives "This file cannot be returned as a document".
   `OPEN_DOCUMENT_TREE` at `/data/data/com.android.documentsui` (or
   `/data/data/dev.blazer.files`, `/data/user/0/<pkg>`, `/data/user_de/0/<pkg>`)
   shows "This folder cannot be granted". Termux home and `/data/local/tmp`
   remain pickable and grantable.
2. **F2 refuse** — the picker's overflow has no "Add network place"; after
   adding a place in the normal Files app and coming back, no network row
   appears in the picker (also not after a refresh or a re-open). If a net row
   were ever reachable, a pick or a tree grant there refuses rather than
   returning a `root:` URI for a local path.
3. **F3 scroll** — `document/tmp:` opens with the **Target folder visible in the
   viewport** (Root (uid 0) → data → local → tmp chain, target scrolled to the
   top), as does a deep primary start such as
   `…/document/sd:Download/…`. The path bar and header are unchanged.
4. **Unchanged** — the `termux:` probe still reads 27 bytes; a primary-volume
   pick still returns `com.android.externalstorage.documents`.
