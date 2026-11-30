# 09 — Second review of step 3 (`android/`) after the fix round

Review date: 2026-11-27, evening. Reviewer: Claude. Scope: `android/rust-jni/` and `android/app/`.
`rust/` was not reviewed (another reviewer has it); I read only the parts the bridge exposes.
Nothing was installed on the phone, adb was not used, and `android/` and `rust/` were not edited.
Proofs are new files under `study/09_review_proofs/`.

What I ran on comrade:
- `./gradlew :app:assembleDevDebug :app:testDevDebugUnitTest :app:testSystemDebugUnitTest --rerun-tasks`:
  BUILD SUCCESSFUL. **42 tests per flavor, 0 failures**, the same 7 classes in both flavors.
- `cargo test` for `rust-jni`: run in a **mirror copy** under my scratch dir. The test
  `host_fixtures.rs:133-141` still writes into `android/app/src/test/resources/fixtures/`, and the rules
  say not to touch `android/`. Result: 1 + 7 pass, **1 fails**: `list_and_decode_like_kotlin`
  (`host_fixtures.rs:189`), because an empty folder on tmpfs has size 40 (see F19). That is an
  assumption in the test, not a product bug.
- The old proofs `study/08_review_proofs/run.sh`, re-run against the current classes: P1 and P2 are
  no longer reproduced. P3 and P4 still print CONFIRMED (see the P3/P4 section below).
- The new proofs `study/09_review_proofs/run.sh` (P5–P12). They are compiled against the app's **own
  compiled classes** (devDebug) and use the real JNI layer (host `.so`). `Core`, `Transfers`,
  `PaneFragment` and `PaneActivity` cannot load on a plain JVM (they need Android's `Handler`/`Context`).
  Where a proof needs one of their lines, that line is copied verbatim and its file:line is cited.

## Verdict in one paragraph

**The fix round is real.** D1 is fixed and proved: file rows carry parent + name, and delete, move
and rename act on exactly the ticked rows, including rows from expanded sub-folders (P5). The tree
builder cannot recurse into itself (C1). The snapshot format `BLJ2` decodes correctly (C2). The
foreground service starts before it can stop (C3). Every answer the dialog can send is accepted, so
no job parks (R1, P7).

What is left is smaller, but not nothing:
- **two native memory-safety bugs the rewrite introduced**: a search-handle double free (F1, proved:
  the process aborts with heap corruption) and a watch-handle use-after-free (F2, by reading). Both
  come from moving `*_free` calls onto the 2-thread IO pool while a poll of the same handle can be
  running on the other thread;
- **ticked items that are no longer shown stay ticked and get deleted** (F4, proved);
- **search shows nothing below the top level** (F7, proved);
- **select-all in a large folder blocks the main thread** for seconds on every refresh (F12, measured).

The `dev` flavor can be tried on the phone with the precautions listed in the verdicts. `system`
still has blockers.

## Counts

Old findings (39): **31 verified fixed, 7 partly fixed, 0 not fixed, 1 not checkable here** (N4, a
device check).

New findings (23):

| Severity | Count | IDs |
|---|---|---|
| Crash / memory safety | 3 | F1, F2, F3 (F3 `system` only) |
| Acts on something not on screen | 3 | F4, F5, F6 |
| Wrong result | 3 | F7, F8, F9 (F9 `system` only) |
| Security (`system`) | 2 | F10, F11 |
| Performance | 1 | F12 |
| Robustness | 4 | F13–F16 |
| Design | 1 | F17 |
| Nit | 6 | F18–F23 |

---

## 1. Per-finding status (code, not test names)

| ID | Status | Where / evidence |
|---|---|---|
| D1 | **verified** | `ui/TreeModel.kt:56-62` path = parent + name; `:122-125`; built only by `logic/TreeBuilder.kt:40-62`. Proof P5: delete of a top-level file plus a file in an expanded sub-folder removes exactly those two; move and rename of one file leave the folder alone. |
| D2 | **partly** | Delete, move and rename sources are raw bytes end to end (`Selection.kt:13-35`, `JobSources.kt:20-36`). P8-A: `a\xff.txt` is deleted and the look-alike survives. Still lossy: the saved pane folder (`PaneFragment.kt:246` → `:140`, F5, P8-C); the Rename pre-fill (`PaneActivity.kt:324`, F20); picker URIs built from `display` (`PickActivity.kt:251-257`). |
| D3 | **partly** | Select-all takes only `currentDir`'s children (`Selection.kt:78-83`, `PaneFragment.kt:728-737`). The selection is cleared on `goTo` and on folder taps (`:375`, `:424`). The dialog names up to 5 items (`PaneActivity.kt:377-379`). But hidden-off, collapsing a root, `up()` at a root and starting a search all hide ticked rows **without unticking them**, and Delete then acts on them (F4, P9). The dialog shows only the first item's folder (F23). |
| S1 | **verified** | Single pick uses the row's own path (`PickActivity.kt:127-128`, `:213-214`). Directories are skipped on both paths (`:213`, `:218`). |
| S2 | **verified** | `LocalDoc.pathFromDocumentId` rejects `.`/`..` (`LocalDoc.kt:53-60`). `treeBlocked` also asks the provider for `FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE` and fails closed (`:66-94`). The confirm re-checks the listing error (`PickActivity.kt:188-193`, `:263-269`). Hardening gap: `//` (F11). |
| S3 | **verified** | `ProviderTrust.trusted` requires read **and** write = `MANAGE_DOCUMENTS` (`PathRules.kt:103-116`), used at `HostRegistry.kt:104-111`. |
| S4 | **verified** | `res/xml/file_paths.xml` is `external-path` only. Nothing in `app/src` calls `FileProvider.getUriForFile`. The provider is not exported. |
| S5 | **partly** | The strip's Copy/Move/Rename/Delete are hidden in the picker (`PaneActivity.kt:112-121`). The **long-press row menu still offers Rename/Copy/Move/Delete** (F10). |
| C1 | **verified** | `TreeBuilder` only descends into `row.pathBytes` (parent + name), with a 50k row cap (`TreeBuilder.kt:40-62`). P5 builds 5 rows for 5 entries. Old P1-B now gives 5 rows, not 3,000,000. |
| C2 | **verified** | `BLJ2` header with an explicit count (`abi.rs:638-663`). The decoder reads `count` records and bounds-checks names with longs (`Records.kt:96-122`). The poll is wrapped in `runCatching` (`Transfers.kt:270`). Old P2 is no longer reproduced. Header race: F18 (benign). |
| C3 | **verified** | `startForeground` is the first thing in `onCreate` (`TransferService.kt:30-36`), and stops use `stopSelfResult(startId)` (`:42`, `:61`, `:69`). The early `stopSelfResult(0)` from `addListener` in `onCreate` cannot stop it, because AMS's last start id is already 1. |
| C4 | **verified** | The re-sort is applied only while `node.listingId == id` (`PaneFragment.kt:679`), and every `ListingModel` accessor is bounds-checked (`ListingModel.kt:82-151`). |
| C5 | **verified** | `rows.getOrNull(bindingAdapterPosition)` in all three listeners (`TreeAdapter.kt:210-219`). |
| C6 | **verified** | `getStringSafe` (`PaneFragment.kt:362`); `toast` guarded (`:925-928`); callbacks check `destroyed`/`isAdded`. |
| W1 | **verified** | The old id is captured before the assignment (`PaneFragment.kt:343-349`). |
| W2 | **verified** | `searchRoot` is captured at start (`:789`) and used by poll (`:819`, `:832`). `goTo` cancels the search (`:374`). (Search is broken in another way: F7.) |
| W3 | **verified** | Single-pane Copy/Move always goes through the destination bar (`PaneActivity.kt:282-285`). Dual-pane is still immediate (F6). |
| W4 | **verified** | Partial is shown in the path bar and the root row (`PaneFragment.kt:285`, `:508`, `TreeAdapter.kt:145-148`), and select-all is refused (`:729-732`). |
| W5 | **partly** | Size and mtime are now written (`HostSource.kt:165-166`); `ext_off` counts bytes (`:213-217`); there is a cache invalidation (`:47-50`, via Refresh). New problems: a name with `/` or an empty name crashes (F3); provider **files** never resolve to a URI (F9); duplicate display names resolve to the first match only (documented at `:21-22`). |
| W6 | **verified** | Stock's rule (root, `Download`, `Android`, Android/data\|obb\|sandbox) plus the provider flag (`PathRules.kt:75-89`, `LocalDoc.kt:89-94`). Non-primary volumes are still never grantable, by design. |
| R1 | **verified** | Buttons come from `Answers.offered` (`Answers.kt:62-98`); dismiss sends `dismissBit` (`:108-117`); there is a cancel listener (`PaneActivity.kt:824-827`); a pending question is state that is re-shown on resume (`Transfers.kt:350-367`, `PaneActivity.kt:138-142`); the notification has Cancel (`TransferService.kt:134-145`). P7: all 21 offered/dismiss answers over 5 question shapes were accepted, and none parked. Residual: F8. |
| R2 | **partly** | The leaks are fixed: `watchStarting` flag and late-start free (`PaneFragment.kt:571-591`, `:636-638`), and the search generation (`:791`, `:801-803`). But stop/free now runs on the same 2-thread pool as poll: **F1** (double free, proved) and **F2** (use-after-free). |
| R3 | **verified** | Finished jobs are forgotten in the engine after 2.5 s (`Transfers.kt:375-387`). Small leftover: polling stops when nothing is active, so the last batch stays in the engine until the next job starts (bounded). |
| R4 | **verified** | Three pools: `io` (2 threads), `jobIo` (1, control and poll), `background` (1, Properties) (`Core.kt:24-32`, `Transfers.kt:183-196`, `PaneFragment.kt:890`). |
| R5 | **verified** | All-files dialog and POST_NOTIFICATIONS request (`PaneActivity.kt:200-226`). |
| R6 | **verified** | `extra`/sources are read before submit (`jni_bridge.rs:458-470`); local refs deleted (`:85`); `glue_error` sets the thread-local error (`:110-113`); `nativeListFree` returns `Int`; `nativeCaps` returns `Long`. Nit: a failed `target` read (`:458-460`) still returns -22 without a message. |
| P1 | **partly** | Row paths are lazy (`TreeModel.kt:56`), but `setChecked` builds every row's path on each tick (`TreeAdapter.kt:63-64`), and `rebuildRows` still rebuilds everything plus `notifyDataSetChanged`. New: F12 (`revalidate` is O(selected × entries) on main). |
| P2 | **verified** | One re-list per burst, 250 ms debounce (`PaneFragment.kt:123-128`, `:626-628`). |
| P3 | **verified** | The cache keeps only the listing and its order, not the bytes (`ctx.rs:24-31`); bytes are re-encoded on request. |
| P4 | **verified** | Job polls run on `jobIo` (`Transfers.kt:266-277`); one `DateFormat` per thread (`Format.kt:28-37`); watch stops are off main (but see F2). |
| B1 | **verified** | `system` `versionCode = 3600` (`app/build.gradle.kts:132`). |
| B2 | **verified** | jniLibs go to `build/rustJniLibs` (`:19`, `:176`); dependency dylibs are dropped (`:65-70`). Both APKs contain only `lib/arm64-v8a/libblazer_fs_core.so`. |
| B3 | **verified** | `ndk.dir` comes from `local.properties`, with a numeric-order fallback (`:22-43`). |
| N1 | **verified** | Title by question kind (`Answers.kt:120-127`); sizes shown (`PaneActivity.kt:839-846`, no dates); no default button. |
| N2 | **verified (changed)** | Termux home is always listed and shows its listing error (`PaneFragment.kt:256-259`). |
| N3 | **verified** | `parseIntentOnce`; `cachedRoots()` only (`PickActivity.kt:48-50`, `:96`). |
| N4 | **not checked** | Trampoline unchanged; it needs the device check (checklist item 9). |
| N5 | **partly** | Non-matching files are dimmed (`TreeAdapter.kt:143-144`), not filtered out as stock does. |
| N6 | **verified** | The stale comment is gone. |

### DeepSeek's P3/P4 argument, checked

DeepSeek says P3 and P4 still print CONFIRMED only because those programs simulate the old UI code.
**That is correct.**
- Old P3 hard-codes `A_RETRY` (`08_review_proofs/src/P3_StuckQuestion.java:42`). The current dialog
  never sends Retry for these questions.
- Old P4 builds the delete path as `dir + "/" + m.name(e)` (`P4_NonUtf8WrongFile.java:42`). That is the
  old `Core.join` on a String; the current code no longer does this.

The replacements drive the current classes:
- **P7** (questions): for 5 question shapes (into itself, file onto folder, folder onto file, file
  onto file, folder onto folder), every button `Answers.offered` produces and the dismiss bit were sent
  through `nativeJobAnswer`, each with a fresh job. 21 of 21 were accepted and no job stayed on its
  question.
  - Rename pre-filled with the conflicting name re-asks the question; that is not stuck (F21).
  - Copying a file into its own folder asks nothing: the core silently makes `same (1).txt`.
- **P8** (non-UTF-8): the delete through `Row` → `SelectionEntry` → `JobSources` → `nativeJobSubmit`
  deletes `a\xff.txt` and keeps the look-alike.
  - An un-edited Rename to the lossy name is refused by the core with "exists", so nothing is lost.
  - Saving and restoring a pane inside `d\xff` lands it in `d\xEF\xBF\xBD` (F5).

---

## 2. New findings, ranked

### F1 — Search handle double free (and use-after-free) → heap corruption, process abort. **Fix before relying on search**
`PaneFragment.kt`. The sequence when a search finishes and the user cancels, navigates, starts
another search or leaves within the same poll round:
1. The poll IO task sees `nativeSearchDone(handle) == true` (`:844`).
2. Main: `cancelSearch()` (called by `goTo` `:374`, the root-row tap `:401-402`, `startSearch` `:785`,
   `onDestroyView` `:232`) frees `searchHandle`, which is still that same handle
   (`:869-876` → `Core.io { nativeSearchFree(handle) }`).
3. Main: the poll callback sees `generation != searchGeneration` together with `done`, and frees it
   **again** (`:850-851`).

`blazer_search_free` is `Arc::from_raw` + drop (`abi.rs:521-528`), so the second free drops freed
memory.

The same handle can also be used after free: `cancelSearch`'s free runs on one `blazer-io` thread
while `pollSearch`'s task is inside `nativeSearchPoll`/`Done`/`Error(handle)` on the other
(`:820-848`).

**Proof P10** makes exactly the two `nativeSearchFree` calls and then starts a few more searches. The
JVM dies with `tcache_thread_shutdown(): unaligned tcache chunk detected`, exit 134 (SIGABRT). On the
phone this is a native crash; in a worse case the memory corruption hits something else first.

**Fix:**
- free only in one place: `cancelSearch` zeroes `searchHandle` and frees, and the callback never frees
  a handle that is not still `searchHandle`;
- run all search calls for one handle on one serial executor, or keep a Kotlin-side "freed" flag
  checked under a lock;
- defensively, make the C ABI `*_free` idempotent (a registry of live handles instead of raw `Arc`
  pointers).

### F2 — Watch handle use-after-free between poll and stop. Read, not run.
- `pollWatches` reads `node.watch` and calls `nativeWatchPoll(handle)` / `nativeWatchEnded(handle)` on
  a `blazer-io` thread (`PaneFragment.kt:610-621`).
- `stopWatch` (`:593-597`; collapse, `up()` at a root), the ended path (`:630-632`) and
  `onDestroyView` (`:233-236`) zero the field on main and post `nativeWatchStop(handle)` to the same
  2-thread pool, so it can run **concurrently** on the other thread.
- `nativeWatchStop` is `blazer_watch_free` (`jni_bridge.rs:358`), which drops the session's only
  `Arc` (`abi.rs:427-434`). The sink closure holds only `diffs`/`ended`, not the session
  (`watch.rs:47-64`).

So a poll in flight while the user collapses a folder or leaves the screen dereferences freed memory.
The window is the length of one poll call (microseconds) every 500 ms, so it is rare per action, and
it happens in ordinary use. The first review found no use-after-free because stop then ran on main;
**this was introduced by moving it to the pool.** Fix as F1: poll and free on one serial executor per
pane, or a live-handle registry in Rust.

### F3 — `system`: a provider name containing `/`, or an empty name, crashes the pane. Repeats every time that folder is shown.
- `HostSource.list` copies `COLUMN_DISPLAY_NAME` as is (`HostSource.kt:82`, `:132-178`), and empty
  names are accepted.
- `Row.pathBytes` → `PathBytes.child(name)` `require`s no `/` and not empty (`PathBytes.kt:44-45`).
- `TreeAdapter.bindCheck` (`:152`) and `setChecked` (`:64`) evaluate `pathBytes` for every row on the
  main thread, so this is an `IllegalArgumentException` in bind.

Google Drive allows `/` in file names. Same mechanism as P6. In `dev` there are no host roots, so it is
not reachable there. **Fix:** escape or replace `/` for provider names, and key host rows by document
id.

### F4 — Ticked items that are no longer shown stay ticked, and Delete/Move act on them. **Fix before daily use**
`JobSources.revalidate` keeps an entry if its name exists **anywhere** in the parent listing
(`JobSources.kt:47-65`, `:55-56`), not if it is visible. These paths hide rows without unticking them:
- **show-hidden off**: `restartSort` → `reOrder` only (`PaneFragment.kt:662-690`);
- **collapsing a root row** (`:405-411`) and **`up()` at a root** (`:746-752`): no `selection.clear()`;
- **starting a search** (`:784-790`): the list shows only hits, but the old selection stays.

**Proof P9:** with hidden shown, the user ticks `.secret` and `a.txt`, then turns hidden off. The
visible rows are `a.txt b.txt` and the selection is still 2. Delete removes `.secret`.

The confirm dialog shows up to five names, so a careful user can see it. But the folder line shows
only the first item's parent (`PaneActivity.kt:379`), and the count badge does not say what is
hidden. **Fix:** prune the selection to visible rows in `rebuildRows`, and clear it on root collapse,
`up()` and `startSearch`. Alternatively, mark hidden selected items in the dialog.

### F5 — The pane folder is saved as a lossy String. After a recreate, copy, move and new folder go to the look-alike folder.
`onSaveInstanceState` stores `currentDir.display` (`PaneFragment.kt:246`), and `onCreate` restores it
with `PathBytes.of(String)` (`:140`). After a process death, `recreate()` (theme, pane mode, row size)
or a uiMode change, a pane inside `d\xff` comes back at `d\xEF\xBF\xBD`.

- If that folder does not exist, the pane shows an error.
- If it exists, dual-pane Copy/Move (`PaneActivity.kt:286-287`) and New folder put data **in the other
  folder**.

**Proof P8-C:** the copy landed in the look-alike. Likelihood is low on `/sdcard`. **Fix:** save the
bytes with `putByteArray`.

### F6 — Dual-pane: the action pane is the last-touched pane, and Copy/Move start with no confirmation.
- `activePane` follows the last touch (`PaneActivity.kt:255-260`, from `onInterceptTouchEvent`).
- Strip actions use `activeFragment()`'s selection (`:236-241`). Selections persist per pane (F4).

So: tick items in A, scroll B, tap Move. That moves **B's** older selection (if any) into **A**, at
once (`:286-287`). Each pane shows its own count, so this is "visible but easy to miss". **Fix:** in
dual mode, confirm the source, destination and count, or clear a pane's selection when the other pane
becomes active.

### F7 — Search: every hit below the top level throws, and the whole batch is dropped.
- The bridge sends hit names **relative to the root**, for example `sub/report.txt`
  (`wireext.rs:209-217`).
- `pollSearch` builds `SearchHitRow(relativeNameBytes, root)` (`PaneFragment.kt:829-838`), and
  `SearchHitRow.pathBytes = root.child(name)` (`TreeModel.kt:31`) throws on `/`.
- `drain()` dies on the IO thread (logged by `Core.submit`), so even top-level hits in the same batch
  never appear.

**Proof P6:** 3 hits (1 top-level, 2 nested); the drain throws after 1 and nothing is shown.

It fails safe, because nested hits never become selectable. But watch the fix: if `SearchHitRow`
starts splitting the relative path while `Row.ofHit` keeps `rawName = hit.nameBytes`, then
`SelectionEntry(parent = hit.parent, name = "sub/report.txt")` would point at `root/sub/sub/report.txt`.
**Fix:** split the relative path once into (parent, last segment) and use those for both the row and
the selection. Also add a unit test with a nested hit.

### F8 — Any Activity destroy answers an open question with Cancel and cancels the job.
- `onDestroy` dismisses `questionDialog` (`PaneActivity.kt:168`). Its dismiss listener sends
  `dismissBit` (Cancel first) when nothing was answered (`:829-831`).
- That happens on `recreate()` (theme, pane mode, row size, text size; `:552`, `:571`, `:586`) and on
  any configuration change not in `configChanges`: uiMode (auto dark mode), locale, font scale,
  density, multi-window resize.
- When finishing (Back out of the app), all pending questions are answered Cancel on purpose
  (`:157-166`).

A copy or move then stops part-way; nothing is lost. **Fix:** on a non-finishing destroy, do not
answer; the question is state and will be re-shown. On finishing, consider leaving it for the
notification.

### F9 — `system`: picking a **file** from a provider root never returns anything.
`PickActivity.resolveUri` → `HostSource.uriFor(tree, path)` (`PickActivity.kt:254-256`,
`HostSource.kt:52`). But `pathCache` is filled only for the **directories** walked by `resolve`
(`:118`, `:126`), never for listed children. Every provider file pick therefore ends in the toast "Only
files on the shared volume…", and Drive/Photos/other providers are unusable in the picker. **Fix:**
cache the child documents (by doc id) when listing.

### F10 — `system` (rest of S5): the long-press menu offers Delete, Move and Rename inside the picker.
`onLongClick` → `showRowMenu` (`PaneFragment.kt:449-493`) → `host.onDeleteRequested` /
`onCopyRequested` / `onRenameRequested`. `PaneActivity` (`:275-400`) has no `isPicker()` check, and
`PickActivity` does not override them. Any app can open the picker at a folder of its choosing, and the
user can delete from there. **Fix:** return early in those three handlers when `isPicker()`, and do
not show the menu in picker mode.

### F11 — `system`: `//` spellings pass the Kotlin tree and initial-URI rules.
- `PathRules.canonicalize` rejects `.`/`..` but keeps empty segments (`PathRules.kt:16-25`).
- `.../0//Download` gives rel `/Download`, and `Android//data` stays `Android//data`. Neither is
  blocked (`:75-89`) or restricted (`isRestrictedInitialPath`).
- The core collapses `//` (`fs-types/src/path.rs:36-43`), so the pane really lists `Download` or
  `Android/data`.

What still blocks the tree grant is only `providerBlocksTree` (provider flag, fail-closed,
`LocalDoc.kt:66-81`), which the provider computes on the canonical file. The initial-URI restriction
for Android/data (`PickActivity.kt:90`) **is** bypassed by `primary:Android//data`.

**Proof P12** (pure `PathRules`): the `//` variants come back `treeBlockedByRules=false`.
**Fix:** collapse empty segments in `canonicalize` and `canonicalizeBytes`, as the core does.

### F12 — Main thread: `revalidate` is O(selected × entries), and it runs on every rebuild.
`rebuildRows` calls `JobSources.revalidate` whenever anything is selected (`PaneFragment.kt:284`).
For each selected item it scans every entry and **copies** each name (`JobSources.kt:55-56`,
`ListingModel.nameBytes` → `copyOfRange`). `rebuildRows` runs on each listing, each debounced watch
batch, each sort and each search poll.

**Proof P11** (19,000 files, desktop JVM, Ryzen 8600G):

| Operation | Time |
|---|---|
| select-all, then `revalidate` | **2,298 ms per rebuild** |
| 1,000 selected, then `revalidate` | 21 ms |
| one tick → `setChecked` builds 19,000 paths | 18 ms |
| `TreeBuilder.build` | 13 ms |

A phone is several times slower, so select-all in a large camera folder followed by any file change
there is an ANR. **Fix:** index the listing by name once (a `HashMap<PathBytes, Int>` per model), and
only revalidate parents whose model changed.

### F13 — `system`: every finished job renumbers the provider tree ids.
`onAllDone` → `paneX.refresh()` → `HostRegistry.invalidate()`, which clears `refs`, and rediscovery
numbers from 1 again (`PaneActivity.kt:745-746`, `PaneFragment.kt:759-772`, `HostRegistry.kt:52-58`,
`:79`). A `/__host/N/...` path held by a pane, a selection or the picker can now name **another
provider**. **Fix:** stable ids keyed by (authority, root id or tree URI).

### F14 — Native listing-cache eviction makes sort and show-hidden silently skip folders.
The cache holds 128 listings (`ctx.rs:20`, `:61-72`) shared by both panes; collapsed folders keep
their ids. `restartSort` skips a node whose `nativeResort` returns null (`PaneFragment.kt:669-675`), so
after enough browsing, hidden-off leaves hidden files showing in older folders. **Fix:** fall back to
`ensureDir(force = true)` when the resort returns null.

### F15 — `dirs` is never pruned.
Every visited folder keeps its `ListingModel` byte array (about 100 B per entry) until the view is
destroyed (`PaneFragment.kt:95`, `:304`). Browsing many large folders with `largeHeap=false` grows
toward OOM. **Fix:** drop the models of collapsed, non-current folders (an LRU).

### F16 — No `onTimeout` for the dataSync foreground service.
Android 15+ limits `dataSync` to about 6 h per 24 h and calls `Service.onTimeout`. Without a
`stopSelf` there the app is crashed. `TransferService` does not override it. It matters only for very
long transfers.

### F17 — Design: the `JobSources` "hard guard" cannot catch the bug class it was written for.
- `SelectionEntry.pathBytes` **is** `parent.child(nameBytes)` (`Selection.kt:20`), so
  `expected != e.pathBytes` (`JobSources.kt:26-29`) can never be true.
- `stillValid()` compares the entry with the very `ListingModel` object it was ticked from
  (`Selection.kt:30-34`), so it is always true for UI-made entries (P9's hidden entry passed).
- The checks that do something are "not empty" and "no `/`".
- A wrong `parentPath` (the D1 class) would pass.
- Host rows (`/__host/N/...`) are wrapped as **local** locations (`JobSources.kt:33`). Today they only
  fail with NotFound, because `/__host` does not exist.

Nothing bypasses it: every delete, rename, copy and move goes through `PaneFragment.jobSources`
(`PaneActivity.kt:338`, `:392`, `:490`), and mkdir does not need it. But do not count it as
protection. The real protection is `Row` construction plus `TreeBuilderTest` /
`SelectionAndDeleteTest`. **Fix:** check against the *current* `dirs[parent].model` by name and kind,
and reject `HostRegistry.PREFIX` paths.

### Nits
- **F18** `blazer_job_snapshots` takes `count` from `job_ids()` and then the records under a second
  lock (`abi.rs:652-656`). A submit in between (main thread vs `jobIo`) gives records > count, which is
  harmless (the newest job is missed for one poll). The reverse cannot happen, because forget runs on
  the same `jobIo` thread. Move the count into `snapshot_all`.
- **F19** `host_fixtures.rs:189` assumes an empty folder has size ≤ a 1-byte file, but on tmpfs it is
  40. Also, `cargo test` still writes into `app/src/test/resources/fixtures` (`:133-141`).
- **F20** The Rename pre-fill is the lossy name (`PaneActivity.kt:324`). For a non-UTF-8 file, OK
  without editing renames it to the U+FFFD spelling, or fails with "exists" (P8-B).
- **F21** Rename in the conflict dialog is pre-filled with `suggestedName`, else `srcName`
  (`PaneActivity.kt:801`). When the core gives no suggestion, this re-asks (P7: "next question").
- **F22** `ensureDir` drops a forced re-list while one is loading (`PaneFragment.kt:305`), so a watch
  change during a listing can be lost until the next event. Its `then` (`scrollToPath`) is dropped too.
- **F23** Delete dialog: one folder shows only its name, with no location (`PaneActivity.kt:364-366`);
  several items from different folders show only the first one's folder (`:379`).

---

## 3. Delete and move chain, traced (what reaches `nativeJobSubmit`)

```
tap / check / long-press
  TreeAdapter VH listener: rows.getOrNull(bindingAdapterPosition)      TreeAdapter.kt:210-219
  PaneFragment.onClick/onCheck/showRowMenu -> toggleSelection/selectOnly  PaneFragment.kt:400-501
     SelectionEntry(row.parentPath, row.rawName, row.isDir(), row.model, row.entryIndex)
        parentPath = the dir TreeBuilder listed (TreeBuilder.kt:52), rawName = model.nameBytes(entry)
  strip/menu -> PaneActivity.onDeleteRequested / onCopyRequested / onRenameRequested
     confirm dialog (names <= 5, first parent)                           PaneActivity.kt:358-389
  startDelete / startTransfer -> PaneFragment.jobSources -> JobSources.build
     bytes = 0x00 + parent bytes + '/' + raw name bytes                  JobSources.kt:20-36
  Transfers.delete(sources, ...) -> nativeJobSubmit(DELETE, sources[0], sources, null)   Transfers.kt:129-162
  Transfers.copy(sources, Core.local(dest), ...) -> nativeJobSubmit(COPY|MOVE, dest, sources, null)
     dest = dual: otherFragment().currentPath() (no confirm, F6); single: destination bar  PaneActivity.kt:282-287, :461-472
```

| Row kind | What reaches the job | Status |
|---|---|---|
| Top-level and expanded sub-folder rows | exact bytes | **correct** (P5) |
| Rows after resort | correct (identity is bytes, not index) | correct |
| Rows after hidden-off / root collapse / search start | the item is still acted on although hidden | **F4** |
| Rows after watch refresh | the re-list replaces models; the selection is revalidated by name (a vanished file is dropped) | correct |
| Rows after navigation (`goTo`, folder tap) | the selection is cleared | correct |
| Search hits | top level: correct; nested: never shown | **F7** |
| Provider/host rows | local-tag `/__host/...` → NotFound | **F17**, harmless today |
| Root rows | not selectable (`onCheck`/`onLongClick` return early) | correct |
| Copy/move destination | single pane: confirmed; dual pane: immediate to the other pane's `currentDir` | **F6** |
| Restored pane folder | non-UTF-8 folder → look-alike | **F5** |

The UI cannot act on a row other than the one shown at that position:
- `notifyDataSetChanged` invalidates every ViewHolder, so a tap between a refresh and the next layout
  gets `NO_POSITION` and is ignored;
- `setChecked` uses item payloads only.

## 4. Lifecycle and threading

- **Polling:** the pane poller runs on main (500 ms) and posts its IO work to `io`. The Transfers
  ticker runs on main (300 ms), polls on `jobIo` with `pollInFlight` single-flight, and applies on main.
  Both are fine apart from F1/F2.
- **Handles:**
  - listing ids are safe (id → `Mutex` map, `ctx.rs:61-84`);
  - search and watch handles are raw `Arc` pointers freed from a pool thread → **F1, F2**;
  - the job engine and its ids are safe.
- **Generation counters:** `searchGeneration` correctly drops stale start results (`:801-803`) and
  stale hits, but its `done` branch frees a handle `cancelSearch` already freed (F1). Watches use
  flags (`watchStarting`) instead; that is correct for the duplicate-start and late-start cases.
- **TransferService:** start/stop ordering is correct (C3). `ensureRunning` is called on every submit
  from the foreground UI. The notification Cancel works without the app. Missing `onTimeout` (F16).
- **Rotation:** `orientation|screenSize|screenLayout|keyboardHidden` are handled in place
  (`onConfigurationChanged` → `setDual`), so there is no recreate and dialogs survive. Other
  configuration changes and the app's own `recreate()` calls lose the open question as Cancel (F8),
  the selection, and non-UTF-8 folders (F5).

## 5. Picker (`system`)

- **Grants:**
  - OPEN gets READ|WRITE|PERSISTABLE; GET gets READ (stock behaviour, study 04 §2.5);
  - TREE gets READ|WRITE|PERSISTABLE|PREFIX on `primary:` ids only;
  - CREATE goes through `DocumentsContract.createDocument` on the ExternalStorageProvider (correct);
  - folders are never returned for OPEN/GET (S1).
- **Canonicalisation:** `..` and `.` are rejected everywhere; `//` is not (F11).
- **Blocked trees:** stock rule plus provider flag, fail-closed. The confirm re-checks at tap time. The
  button state is not refreshed when a listing error arrives later (`updateSummary` runs only on
  folder/selection change), but `pickTree` re-checks, so that is only cosmetic.
- **Provider trust gate:** matches stock (S3). Still open: provider file picks return nothing (F9);
  names with `/` crash (F3); tree ids are renumbered (F13); the destructive long-press menu (F10).

---

## 6. First-install checklist (`dev` flavor, phone)

Before installing, preferably fix F1, F2 and F4 (small changes). If installing before that, follow
the precautions in the verdict.

1. Make a throwaway tree: `/sdcard/blazer-test/` with nested folders, a 2 GB file, a hidden file, a
   25k-file folder from `seq`, and a 5k-file folder. Keep Termux open for `ls -la` checks.
2. Install `dev`. Launch it without all-files access: you should see the dialog and an error text, no
   crash. Grant access in Settings and relaunch. The root should list in under 1 s. Run
   `logcat -s blazer-core blazer-transfers AndroidRuntime DEBUG`.
3. Tap folders: each should expand in place, and the path bar should follow. Tick one file: only that
   row should be ticked.
4. Delete one file in a folder with siblings: only it should go (check with `ls`). Rename a file. Move
   a file from an **expanded sub-folder** to the other pane: in single pane, through the destination
   bar.
5. New folder (a fast job): watch for "did not then call startForeground". Run 10 copies in a row,
   then stay idle for 1 minute. The notification should go away and there should be no crash.
6. Questions:
   - move a folder into its own sub-folder (Skip/Cancel only, the job ends);
   - copy a file onto a same-name folder;
   - file-onto-file conflict, all buttons;
   - put the app in the background while a question is open, answer from the notification (Cancel),
     then return.
7. F4 check: with show-hidden on, tick a hidden file and a visible one, turn hidden off, press Delete.
   The dialog should list the hidden file; press **Cancel**. Do the same after collapsing the
   internal-storage root.
8. Large folders:
   - in the 25k folder: smooth scrolling; sort and show-hidden apply; "partial" shows; select-all is
     refused;
   - in the 5k folder, select-all and then `touch` a file there from Termux: measure the freeze (F12);
   - run `touch` in a loop: the UI should stay responsive.
9. Search (only after F1 is fixed): search the test tree. Expect only top-level hits until F7 is fixed.
   Cancel the search while it finishes, a few times. Watch for `SIGABRT`/`tcache` in logcat.
10. Collapse and expand folders quickly, and back out of the app repeatedly while watching, to probe F2
    (tombstones in `logcat -b crash`).
11. `system` only, after its blockers: study 04's `am start` matrix; `EXTRA_INITIAL_URI` with
    `Music%2F..`, `Android%2F%2Fdata` and `%2FDownload` should all be refused; probe-app grant flags
    per action; photo picker "Browse" round trip; a Drive file whose name contains `/`.

## 7. Verdicts

**(a) Install `dev` on the phone now, to try it out: yes, with these precautions.**
D1 and the earlier blockers C1, C2, C3 and R1 are fixed and proved, and nothing found in this round
deletes or moves something other than what the user ticked. The exception is F4, where the ticked
item is hidden, but its name is in the dialog.
- **Do not use Search** until F1 is fixed. It is the trigger for a native double free that aborts the
  process (proved), and it is also mostly empty (F7).
- **Read the names in every Delete dialog.** Before deleting, clear the selection (Select-all toggles
  it) after toggling hidden, collapsing a root or searching (F4).
- **No select-all in big folders** (thousands of files) while something writes there (F12, ANR).
- **In dual-pane mode,** tick and act in the same pane without touching the other one in between
  (F6).
- **Try it on `/sdcard/blazer-test/` first**, and stay out of `/`, Termux home and USB drives with
  odd names (F5).
- F2 can crash the app at random, rarely; a crash during a move leaves it part-done, not lost. This is
  not a reason to stay off the phone for a trial, but **F1, F2, F4 and F12 should be fixed before it
  becomes the daily file manager.**

**(b) What still blocks `system`:**
- everything in (a): F1, F2, F4, F12;
- **F3** (provider names with `/` crash the pane; Drive allows them);
- **F9** (provider files cannot be picked at all);
- **F10** (destructive long-press menu inside the picker);
- **F11** (`//` hardening; the initial-URI restriction is bypassable today);
- **F13** (provider tree ids renumbered after every job);
- **F8** (recreate cancels the job);
- from the first review, still open by design or needing the device:
  - HostSource has no copy to or from providers;
  - non-primary volumes are never grantable as trees (W6);
  - N5 filtering;
  - `com.android.documentsui` must actually hold MANAGE_EXTERNAL_STORAGE in the ROM;
  - the role and priority resolution, photo-picker round trip and the CTS-like probes of study 04
    (N4).

B1 (versionCode 3600) is fixed; release signing was not re-checked.

## Not checked

- `rust/` (by instruction). I relied on its rename refusing an existing target, which P8-B observed
  ("exists"), and on its `//` collapsing, which I read in `fs-types/src/path.rs`.
- Anything on a device:
  - the arm64 `.so` loading;
  - FUSE behaviour, including whether non-UTF-8 names can exist on `/sdcard` at all;
  - the FGS timing;
  - ExternalStorageProvider's flag for `//` ids;
  - real providers (Drive) for F3, F9 and F13;
  - F2, which is reasoned from code, not reproduced (it needs ASan or a device stress run);
  - F8 and F6, which are UI flows read from code.
- Layout, accessibility, lint, the `systemRelease` APK signature, and the R8 configuration (minify is
  still off).
- `PaneLayout` gesture details, Properties output, `ScopedAccessActivity`, and `TrampolineActivity`
  behaviour (unchanged).

## Proof index (`study/09_review_proofs/run.sh [workdir]`)

| Proof | Shows | Result on comrade |
|---|---|---|
| P5_DeleteMoveChain | D1/C1 via TreeBuilder + Selection + JobSources, incl. sub-folder rows; move; rename | FIXED |
| P6_SearchHits | F7: nested hit throws in pollSearch's drain loop | CONFIRMED |
| P7_QuestionsCurrent | R1 / replaces old P3: every offered and dismiss answer, 5 shapes, 21 answers | FIXED |
| P8_NonUtf8Current | D2 / replaces old P4: A delete fixed; B rename refused by core; C F5 | A FIXED, B safe, C CONFIRMED |
| P9_InvisibleSelection | F4: hidden-off keeps `.secret` ticked; Delete removes it | CONFIRMED |
| P10_SearchDoubleFree | F1: the exact double-free call sequence | process abort, exit 134 (CONFIRMED) |
| P11_RevalidateCost | F12 timings (19k files) | 2.3 s per rebuild at select-all |
| P12_PathRulesEmptySegments | F11: `//` passes PathRules | CONFIRMED |

Fixtures live only in the work dir (default `mktemp -d`). P10 is run last, in its own JVM, with core
dumps off (`ulimit -c 0`); the shell still printed "core dumped", so systemd-coredump may have kept a
record of it.
