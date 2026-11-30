# 08 — Review of step 3: `android/` (JNI bridge + Kotlin app)

Review date: 2026-11-27. Reviewer: Claude. Scope: `android/rust-jni/` and `android/app/`.
The Rust core under `rust/` was not reviewed (another reviewer has it).
Nothing was installed on the phone and adb was not used. `android/` and `rust/` were not edited.
Proofs are new files under `study/08_review_proofs/`.

What I ran on comrade:
- `./gradlew :app:assembleDevDebug :app:testDevDebugUnitTest`: BUILD SUCCESSFUL, tests up to date and passing.
- `cargo test` in `android/rust-jni`: 1 + 7 tests pass. Side effect: this command rewrites the fixtures
  in `app/src/test/resources/fixtures/` (host_fixtures.rs:135), so their mtime is now 20:51.
- `study/08_review_proofs/run.sh`: four Java programs. They are compiled against the app's **own
  compiled Kotlin classes** (devDebug) and use the real JNI layer (host `.so`), so they test the
  shipped code, not a copy of it.
- On the packaged APKs: `llvm-readelf` (NDK 29), `zipalign -c -P 16`, `unzip -v`, `apksigner verify`.

## Verdict in one paragraph

**Neither flavor may go on the phone yet.** One line in `TreeModel.kt` makes every file row carry
its **parent folder's** path (D1). The effects:
- "Delete one file" deletes the whole folder (proved).
- Rename, move and copy also act on the parent folder.
- In the picker, the caller gets read+write+persistable access to the folder.
- The same bug makes the tree builder recurse into itself. That most likely kills the app with an
  out-of-memory error or an ANR as soon as internal storage is listed (C1, proved).

Behind D1 sit three more independent blockers:
- the job-snapshot decoder throws on the main thread once a few jobs have run (C2, proved);
- the foreground-service start most likely crashes for any fast job (C3, read against framework source);
- several question paths leave jobs parked forever (R1, proved).

The JNI bridge is in good shape: no use-after-free or double free, panics are caught, the exported
symbols match, and the `.so` is 16 KB aligned and stored uncompressed. The bugs are in the Kotlin layer.

## Counts

| Severity | Count | IDs |
|---|---|---|
| Data loss | 3 | D1, D2, D3 |
| Security | 5 | S1–S5 (all `system` flavor; `dev` exports only its launcher) |
| Crash | 6 | C1–C6 |
| Wrong result | 6 | W1–W6 |
| Robustness | 6 | R1–R6 |
| Performance | 4 | P1–P4 |
| Build/packaging | 3 | B1–B3 (B1 blocks `system`) |
| Nit | 6 | N1–N6 |

Proofs: P1 → D1 + C1. P2 → C2. P3 → R1. P4 → D2. Run `study/08_review_proofs/run.sh [workdir]`.
Each prints `RESULT: … CONFIRMED`.

---

## Data loss

### D1 — Every file row's `path` is its parent directory. Delete, rename, move and copy all hit the folder. **BLOCKER**
`app/src/main/java/dev/blazer/files/ui/TreeModel.kt:67-70`:

```kotlin
fun ofEntry(depth: Int, path: String, model: ListingModel, entry: Int): Row {
    val name = model.name(entry)
    return Row(depth, "$path\u0000$name", path, model, entry, null, null)   // path = node.path (the PARENT)
}
```

The caller is `PaneFragment.kt:294`: `Row.ofEntry(depth, node.path, model, entry)`. Every consumer of
`row.path` then works on the parent folder:
- **Selection** (`PaneFragment.kt:448-454`, `selectOnly` :493-497, `selectAllVisible` :678-684):
  `selected[row.path]`. Ticking `victim.txt` stores the folder. All siblings show as ticked
  (`TreeAdapter.kt:129`). Ticking a second file un-ticks it, because it is the same key.
- **Delete** (`PaneActivity.kt:277-303` → `Transfers.delete`): the confirm dialog says
  "Delete 1 item?" because `isDir` is the file's flag. The job then deletes the whole folder.
- **Rename** (`PaneActivity.kt:267`): renames the parent folder to the typed file name.
- **Copy/move** (`PaneActivity.kt:397`): the whole parent folder is copied or moved.
- **Folder tap** (`PaneFragment.kt:416-429`): sets `currentDir = parent` and collapses the parent,
  because it is in `expanded`. You cannot navigate into folders.
- **Picker**: see S1. `selectable()` also checks the parent's name, so type filters such as
  `image/*` reject every file.

**Proof P1, part C:** in a folder `Documents/` holding `victim.txt`, `important.doc` and
`photos/holiday.jpg`, the program builds rows with the app's own `Row` class. It then submits the
delete exactly as `Transfers.delete` does. Output: `Documents/ still exists? false`, all three
items gone.
**Fix:** `Row(depth, key, Core.join(path, name), …)`. Also add a unit test on `Row.path`; there is
none for `ui/`.

### D2 — Non-UTF-8 names become U+FFFD. The operation can hit a different, real file.
The core works on byte paths. Kotlin turns names into `String` at `ListingModel.kt:81`
(`String(bytes, UTF_8)`), `Row.name()`, `Selected.name` and search hits (`PaneFragment.kt:751-756`).
It builds paths with `Core.join` and goes back to bytes in `Core.local` (`Core.kt:65-71`). Raw
`a\xff.txt` becomes `a�.txt` = bytes `61 EF BF BD …`.
- If that look-alike does not exist, every operation fails with NotFound.
- If it does exist, the operation hits **the other file**.

**Proof P4:** two files, `a\xff.txt` and a real `a\xef\xbf\xbd.txt` ("precious"). "Delete
a\xff.txt", built the way the UI builds it, deleted the precious file. `a\xff.txt` survived.
Likelihood is low on `/storage/emulated/0`, which goes through FUSE, and higher under `/`, Termux
homes or USB drives. `ENTRY_NAME_NOT_UTF8` is decoded (`ListingModel.kt:152`) but never used.
**Fix:** carry the raw name bytes (`nameBytes(entry)`) into `Selected` and the job sources, and
treat `String` as display-only.

### D3 — "Select all" selects the whole flattened tree, and the selection survives navigation. The delete dialog shows only a count.
- `selectAllVisible` (`PaneFragment.kt:678-684`) ticks every non-root row of **every** expanded
  source. That includes the top-level folders of internal storage, and anything expanded under
  `/` or Termux home.
- `selected` is never cleared on `goTo`, collapse or re-list, so items ticked in folder A are still
  included after moving on to folder B.
- `onDeleteRequested` (`PaneActivity.kt:283-287`) shows "Delete N items?" with no names and no
  location.

Once D1 is fixed this becomes the most likely way to delete far more than intended: one mis-tap on
Select-all, then Delete, then OK. **Fix:**
- scope select-all to `currentDir`'s children;
- clear or limit selection on navigation;
- list names (at least the first few, and the parent folders) in the confirm dialog.

## Security (`system` flavor unless noted)

### S1 — Picking a file returns the **folder's** URI with READ+WRITE+PERSISTABLE (via D1). **BLOCKER for system**
- Single pick: `PickActivity.kt:120-127` → `finishDocuments(listOf(row))` → `resolveUri(row.path)`
  (:236-245), which is the parent folder's `primary:` document URI.
- Multi pick: `selectedItems()`, the same thing.

For OPEN_DOCUMENT the grant includes WRITE and PERSISTABLE (:225-231). The caller can then
`DocumentsContract.deleteDocument` or `renameDocument` the whole folder, and keep that right across
reboots. Fixing D1 fixes this. After the fix, re-check that directories are never returned for
OPEN/GET (:209 skips `isDir` only on the multi path).

### S2 — OPEN_DOCUMENT_TREE blocked-folder bypass through `..` in EXTRA_INITIAL_URI
How it happens:
1. `computeInitialPath` (`PickActivity.kt:68-98`) takes the doc id from an untrusted
   `EXTRA_INITIAL_URI`.
2. `LocalDoc.pathFromDocumentId` (`LocalDoc.kt:41-46`) neither normalizes nor rejects `..`.
3. `goTo` sets `currentDir` **before** listing (`PaneFragment.kt:368-381`). The listing then fails,
   because the core rejects `..` (`fs-types/src/path.rs:33-45`), but `currentDir` keeps the raw path.
4. `isTreeBlocked` (`LocalDoc.kt:49-58`) checks only the **first** segment.

So `tree/primary:Music%2F..` gives `currentDir=/storage/emulated/0/Music/..`. The check sees
first=`Music` and does not block. "Use this folder" is enabled, and `pickTree` (:250-272) grants
`primary:Music/..` with READ+WRITE+PERSISTABLE+PREFIX.

ExternalStorageProvider canonicalizes doc ids (`buildFile` →
`getCanonicalFile()`, crDroid `frameworks/base/packages/ExternalStorageProvider/.../ExternalStorageProvider.java:565-580`;
`getPathFromDocId` :527-545). The grant therefore resolves to the **storage root**, or to
`Download` with `Music/../Download`. Its own `shouldBlockDirectoryFromTree` is only a flag that the
picker is supposed to obey, and this picker never reads it. Android/data and obb stay hidden by the
provider's `shouldHideDocument` (:312-323).

It needs one user tap, on a screen that shows the odd path and an error text. Not run on a device.
**Fix:**
- canonicalize or reject `..` and `.` in `pathFromDocumentId`;
- block the confirm button while the current listing has an error;
- ask the provider for `FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE`, as stock does (study 04 §0.3b).

### S3 — Host-provider trust gate is weaker than stock
`HostRegistry.kt:83-88` accepts any exported provider with `grantUriPermissions` whose
`readPermission` is **null** or held. Stock trusts a provider only if both read and write are
guarded by `MANAGE_DOCUMENTS` (study 04 §0.3a).

Any installed app can therefore put a root into the `system` picker with any label, for example
"Internal storage". When the user picks from it, the picker re-grants that app's URIs to the
caller. **Fix:** require `readPermission == writePermission == MANAGE_DOCUMENTS`.

### S4 — FileProvider `root-path "/"` (`res/xml/file_paths.xml`) plus persistable RW grants
Any non-primary path the user picks, including the app's own `/data/user/0/<pkg>/…` reached through
"edit path", is handed out as a FileProvider URI with WRITE+PERSISTABLE (`PickActivity.kt:241-244`,
:373-379). It is user-driven, but the scope is "whatever the app can read". **Fix:** restrict the
paths, refuse the app's own data dir, and drop PERSISTABLE for FileProvider URIs.

### S5 — The picker carries the full destructive strip
`PickActivity` extends `PaneActivity`, so Delete, Move and Rename are available inside a picker
that any app can open at a folder of its choosing. Stock offers none of this in pick mode.
**Fix:** hide the strip actions when `isPicker()`.

Dev-flavor surface, checked and fine:
- only `PaneActivity` is exported (launcher, reads no extras);
- the FileProvider is not exported and nothing in `dev` grants from it;
- the picker and Files activities are not declared in the dev manifest.

## Crash

### C1 — `appendNode` recurses into the same node, so the row count explodes (via D1). Out-of-memory or ANR on first listing. **BLOCKER**
`PaneFragment.kt:292-298`: for a directory entry, `row.path` is the node's own path. That path is
in `expanded` (it is shown), so `dirs[row.path]` is the same node, and recursion continues to
`MAX_DEPTH` 32. With *k* sub-folders that is about k^32 rows, built on the main thread inside
`rebuildRows`.

**Proof P1, part B:** the app's own `Row`/`ListingModel` classes, with `appendNode` copied line for
line, produce over 3,000,000 rows for one folder with 3 sub-folders and 2 files (stopped at the
cap). The root of internal storage has about 15–25 folders, so the app dies as soon as the first
listing arrives, which happens once all-files access is granted.

### C2 — `JobSnapshot.decodeAllWithNames` treats the name area as records and overflows an int. Main-thread exception. **BLOCKER**
`snapshot_all` writes N×128-byte records **followed by the name bytes** (`fs-jobs/src/engine.rs:137-157`).
`Records.kt:74-88` (and `decodeAll` :91-99) compute `count = bytes.size / 128`. So every 128 name
bytes become a bogus record. On that record `start + len` overflows (:82). The bounds check passes
and `String(bytes, start, len)` throws `StringIndexOutOfBoundsException`.

The caller is `Transfers.pollOnce()` on the main `Handler`, with no try/catch
(`Transfers.kt:194-219`), so the process crashes. **Proof P2:** three ordinary copies of files with
about 67-byte names make the decoder throw. The phantom record seen by `decodeAll` has a garbage
id and state=48, so it counts as "active" forever. Its trigger is R3: finished jobs are never
forgotten in the engine, so the name area only grows.

**Fix:**
- take the record count from a header, or from `min(start of names)`;
- check `start`/`len` with longs;
- never trust decoded ids;
- wrap `pollOnce` in try/catch.

### C3 — `TransferService` can `stopSelf()` before `startForeground()`. Likely crash for fast jobs.
The race, step by step:
1. `Transfers.submit` puts the job in the map, calls `startForegroundService`, then posts
   `pollTask` (`Transfers.kt:130-140`).
2. The poll runs on the main looper **before** the service's create message, because it was posted
   first.
3. A mkdir, rename, create-file or small copy is already DONE at that poll.
4. `TransferService.onCreate` → `addListener` → `onJobsChanged()` sees no active jobs and calls
   `stopSelf()` (`TransferService.kt:22-35`, :42-50) before `onStartCommand` has called
   `startForeground`.
5. AMS then posts `SERVICE_FOREGROUND_CRASH_MSG` ("Context.startForegroundService() did not then
   call Service.startForeground()").

AMS source: crDroid `ActiveServices.java:6590-6616`, reached through `stopServiceTokenLocked`
(:1830-1875), which does a full stop for `startId < 0`. The same can happen when a second job is
submitted while the service is stopping. This was read, not run, and it is timing-dependent; it is
the first thing to watch on the device.
**Fix:** call `startForeground` in `onCreate`. Never `stopSelf` before it. Use `stopSelf(startId)`.

### C4 — A stale re-sort order is applied to a newer listing
`restartSort` (`PaneFragment.kt:630-654`) re-sorts listing X on the IO pool, then
`node.model?.reOrder(order)` on main. Meanwhile a watch or resume re-list may have replaced
`node.model` with listing Y. Indices from X then index Y. If X had more entries, the next
`rebuildRows`/bind reads past the end of the buffer (`ListingModel.offset`, no bounds check) and
crashes. **Fix:** apply the order only if `node.listingId` still equals the id that was re-sorted.

### C5 — `rows[adapterPosition]` in click and long-click listeners
`TreeAdapter.kt:185-186` uses `rows[adapterPosition]`. After `notifyDataSetChanged`, which runs on
every refresh (every 500 ms while watching), `adapterPosition` is `NO_POSITION` until the next
layout. A tap in that window throws `IndexOutOfBounds`. The check listener uses `getOrNull`; these
two do not.

### C6 — `getString`/`requireContext` inside `Core.main` callbacks after the fragment is detached
`PaneFragment.kt:325` (host listing failure), :350, :772 (`toast`). `Core.main` runnables are not
guarded, so a late callback after back-navigation throws `IllegalStateException` on main. It is
rare, and possible with slow providers.

## Wrong result

### W1 — Re-listing frees the **new** listing id, so sort and hidden-toggle silently do nothing
`PaneFragment.kt:343-346`:

```kotlin
if (node.listingId > 0 && node.listingId != id) {
    Core.io { NativeBridge.nativeListFree(Core.ctx, node.listingId) }   // reads the field LATER
}
node.listingId = id
```

The lambda reads `node.listingId` when it runs on the IO thread, after the next line has stored the
new id. So it frees the new listing and leaks the old one. After any re-list, and `onResume` always
re-lists the current folder (:202-209), `nativeResort` returns `null` ("listing expired") and
`restartSort` skips that node (:643). Sort-key and show-hidden changes then appear to do nothing.
**Fix:** `val old = node.listingId; Core.io { nativeListFree(ctx, old) }`.

### W2 — Search-hit paths use the current folder at poll time, not the search root
`pollSearch` builds `Core.join(currentDir, rel)` (`PaneFragment.kt:756`). Tapping a folder hit calls
`goTo` without cancelling the search, and the list stays in search mode because `searchRows` is not
cleared. Every later hit gets the **new** `currentDir` as its prefix. Selecting such a hit and
deleting it targets a wrong path: usually NotFound, possibly another real file.
**Fix:** store the search root in the session and cancel the search on `goTo`.

### W3 — Copy/Move in single-pane mode goes to the invisible pane, with no confirmation
`onCopyRequested` (`PaneActivity.kt:210-218`) uses `otherFragment().currentPath()`. In portrait
single-pane, the default layout, that pane is hidden and usually still at `/storage/emulated/0`. A
tap on Move immediately moves the selection there. **Fix:** in single-pane mode, always go through
the destination bar (`enterDestination`).

### W4 — Folders over 20,000 entries are truncated silently
`MAX_LIST_ENTRIES = 20_000` (`rust-jni/src/ctx.rs:24`, `listing.rs:31-39`) sets
`LIST_FLAG_PARTIAL`, which the UI never reads. In a 50k folder the user sees 20k, and Select-all
plus Move acts on 20k. **Fix:** show "partial (20,000 of ?)" and refuse select-all on partial
listings.

### W5 — HostSource (SAF trees) differs from the Rust BLS1 encoder and shows stale data
`host/HostSource.kt`:
- Size and mtime are always `0` / `NONE`. The cursor columns are queried (:50-57) but never
  written (:136-139).
- `ext_off` is counted in UTF-16 chars (:184-187), while Rust counts **bytes**. Non-ASCII names get
  wrong extensions and icons.
- `out[name] = Doc` collapses duplicate display names (:69). Display names containing `/` break
  the name walk in `resolve` (:88).
- `childCache` is never invalidated (:26, :42), so Refresh never refreshes a provider folder.
- `HostRegistry` discovers once per process (:36).

The header and record offsets themselves match `fs-types/src/wire.rs` (checked field by field).

### W6 — Tree-block rules differ from stock
`LocalDoc.isTreeBlocked` blocks **every** sub-folder of `Download` and `Android`, and every
dot-folder (:53-56). Stock blocks only the root, `Download` itself, `Android` itself, and
Android/data|obb|sandbox, and it reads the provider flag. So `Download/Telegram` cannot be granted
as a tree, which stock allows. Non-primary volumes are always blocked.

## Robustness

### R1 — Questions can park a job forever. Two parked jobs stall all file operations. **BLOCKER**
Three independent paths:
1. **Wrong answer bit.** Every non-conflict question goes to `showErrorQuestion`, whose positive
   button answers `A_RETRY` (`PaneActivity.kt:700-722`). The core allows Retry for neither
   "into itself" (`SKIP|CANCEL`, `fs-jobs/src/engine.rs:404-405`) nor "file vs folder"
   (`SKIP|RENAME|CANCEL`, :1937). The answer is rejected with `rc=-19`, and the rejection is only
   logged (`Transfers.kt:172`). The question is already in `answered` (:162), so it is never asked
   again. **Proof P3:** both cases end in state 3 (AWAITING_ANSWER) 1.5 s after the UI's answer.
   **Fix:** build the buttons from `q.allowedAnswers`, and on rejection remove the key from
   `answered`.
2. **Dismissed error dialog.** The error dialog has no `setOnCancelListener`. Back or a tap outside
   leaves `questionDialog != null` forever (`showNextQuestion` :655 returns early). Every later
   question of every job is suppressed.
3. **Question raised while the Activity is stopped.** `PaneActivity` removes its listener in
   `onStop` (:124-127). A question raised then reaches only `TransferService`, which ignores it, but
   it is still marked answered (`Transfers.kt:255-261`). It is never re-delivered, and the
   notification has no action to answer or cancel. `recreate()` (theme, pane mode, row size) and
   `onDestroy` also drop `questionQueue` and the dialog without answering.

`Ctx` has 2 workers (`Core.kt:33`), so two parked jobs block every later copy, delete, mkdir and
rename until the process dies. **Fix:**
- make "pending question" state, not an event: re-fetch `nativeJobQuestion` whenever an Activity
  becomes resumed and `hasQuestion` is set;
- add Cancel/Answer actions to the notification.

### R2 — Watch and search handles leak (no use-after-free found)
- `syncWatch` (`PaneFragment.kt:569-577`) checks `node.watch != 0` and then starts asynchronously.
  Two calls before the first callback (onViewCreated, root tap, `expandPath`) start two watches,
  and one handle is lost.
- A start that completes after `stopWatch`, after `onDestroyView` (node no longer in `dirs`), or
  after an ended-restart on a collapsed node (:608-611) is never freed.
- Two quick `startSearch` calls lose the first handle (:725-741).

Each leaked watch keeps an inotify instance and a thread forever. On Android the per-user inotify
instance limit is low, so "live refresh stops working" is the likely symptom.

I checked handle lifetimes on both sides:
- Kotlin always zeroes the field before freeing.
- The Rust free functions take the `Arc`, and the inotify/search threads hold their own `Arc`s.
- `Ctx` is never freed.

So there is no use-after-free or double free in the current call graph. The C ABI itself has no
guard against a double `_free`.

### R3 — Finished jobs are never forgotten in the engine
`nativeJobForget` is reachable only through `Transfers.dismissFinished`, which nothing calls. The
linger cleanup (`Transfers.kt:202-205`) drops only the Kotlin map entry. As a result:
- engine memory and the snapshot name area grow without limit (this is the trigger for C2);
- every later poll re-adds all old jobs to the map, as QUEUED and then DONE, which re-fires
  "finished" logic, `nativeJobError` and `nativeJobResults`.

### R4 — The 2-thread IO pool is shared by everything, including uncancellable work
These all queue on the same two threads (`Core.kt:20`):
- listings and watch starts (each start does a full baseline listing, `fs-local/src/watcher.rs:57`);
- recursive Properties;
- **job cancel and answers** (`Transfers.kt:146-175`).

Properties defaults to the current folder (`actionTargets`). On `/` it runs `dir_size` over `/proc`
and `/sys` with a `CancelToken` that is never cancelled (`rust-jni/src/props.rs:25-27`). Two slow
tasks (a big Properties run, or a FUSE listing that hangs) delay Cancel and conflict answers
indefinitely. **Fix:** give control calls (cancel, answer, pause) their own thread or call them
inline (they are cheap), and make Properties cancellable.

### R5 — Runtime permissions are never requested
- No `ACTION_MANAGE_APP_ALL_FILES_ACCESS_PERMISSION` flow, and no `isExternalStorageManager()`
  check. Without the grant the user only sees an error text.
- `POST_NOTIFICATIONS` is never requested, so on Android 16 the transfer notification is invisible.

### R6 — JNI glue details (small)
- `nativeJobSubmit` (`jni_bridge.rs:446`): if reading `extra` fails, a Java exception is pending,
  but the job is **still submitted**, with an empty `extra`. Kotlin then throws on main.
- Local references from `get_object_array_element` are not deleted in the loop (:75-82). That is
  fine on ART ≥ 8 (growable table) and only worth a `delete_local_ref` for hygiene.
- `jguard`'s `-22`/null paths do not set the thread-local error, so `Core.lastError()` can show a
  stale message.
- `nativeListFree` returns `jint`, but Kotlin declares `Unit`. That is harmless on arm64.
- `nativeCaps` returns caps as `i32`, so a caps bit 31 would read as an error.

The thread-local last error is read on the same thread as the failing call everywhere (IO tasks,
and submit/lastError both on main), so the pool design is fine as written. No Rust code ever calls
back into the JVM, so no thread attach is needed.

## Performance (50k-file folder)

- **P1 — Main-thread rebuild of everything.** `rebuildRows` (`PaneFragment.kt:251-287`) allocates
  a `Row` and **decodes every name** (`Row.ofEntry` builds a key string) for every expanded listing.
  It then calls `notifyDataSetChanged`. This happens on every listing completion, every watch batch,
  every sort, and every 500 ms search poll. Selection taps call `notifyDataSetChanged` too
  (:458-465). With 20k rows that is tens of milliseconds to seconds of main-thread work per refresh.
- **P2 — Every watch batch causes a full forced re-list** (:600-604). The core watcher already
  re-lists on each event burst (`watcher.rs`), so one file growing in a 50k folder means 2 full
  listings (with `stat` on each entry) every ~500 ms, plus P1.
- **P3 — The listing buffer is copied 4 times and the cache is large.** The copies are: cache clone
  (`listing.rs:53-56`), `list_bytes` clone (`abi.rs:249`), `to_vec` (`jni_bridge.rs:45`), and the
  Java array. The cache keeps up to 128 listings, each with both `DirListing` and bytes
  (`ctx.rs:20`). W1 makes Kotlin leak ids into it.
- **P4 — Main-thread JNI and allocation in hot paths.**
  - Main-thread JNI: Transfers polls on main every 300 ms (cheap, but with error/result fetches),
    and `onDestroyView` joins each inotify thread on main (≤ 50 ms each).
  - Per-bind allocation: `Format.date` builds a `DateFormat` per row bind, and the name is decoded
    twice per bind.

## Build / packaging

- **B1 — `versionCode = 1`** (`app/build.gradle.kts:80`). The `system` flavor must be ≥ 36 to install
  over the ROM copy (FORK_SCOPE §A, "versionCode must be ≥ 36"). **Blocks `system`.**
- **B2 — A stray `.so` is packaged, and build output lands in the source tree.**
  - `lib/arm64-v8a/libsevenz_rust-560e0a4dc0c0a8ed.so` (300 KB) ships in both APKs. Nothing
    loads it (`libblazer_fs_core.so` NEEDs only libdl/libm/libc). It comes from `cargo ndk -o`
    copying every dylib in the target dir.
  - `cargoNdkArm64` writes a 25 MB unstripped `.so` into `src/main/jniLibs` (source tree). Use
    `build/` instead.
- **B3 — NDK chosen by lexicographic directory name** (`build.gradle.kts:21`). It works today
  (29.0.14206865); use the version from `local.properties` or `android.ndkVersion` instead.

Verified OK:
- **ELF:** `libblazer_fs_core.so` LOAD alignment `0x4000` (16 KB) in both libs. NEEDED is only
  `libdl.so`, `libm.so` and `libc.so`.
- **Stored uncompressed:** dex and `lib/*.so` are Stored in both APKs, and `zipalign -c -P 16`
  passes.
- **JNI symbols:** 33/33 exported `Java_dev_blazer_files_NativeBridge_*` symbols match the 33
  Kotlin `external fun`s.
- **ABI and SDK:** arm64-v8a only; minSdk 33 = `--platform 33`; targetSdk 36 (edge-to-edge handled).
- **System release signing:** signer SHA-256 `ce89479e…b124`, the platform key (FORK_SCOPE).
- **R8:** minify is off in both build types, so there is no R8 risk today. Add
  `-keep class dev.blazer.files.NativeBridge { native <methods>; }` before turning it on.
- **Secrets:** none in the repo. Dev uses the standard debug keystore passwords. Release values
  come from `~/.gradle/gradle.properties`, which I did not read.
- **Foreground service:** `FOREGROUND_SERVICE` and `FOREGROUND_SERVICE_DATA_SYNC` are declared, and
  the service type is `dataSync`.

The arm64 `.so` was **not** loaded anywhere (no device, no emulator). The checks above are static.

## Wire decoders vs Rust encoders (priority 2)

Checked offset by offset against `fs-types/src/wire.rs`, `fs-query/src/listing.rs`, `wireext.rs`,
`fs-jobs/handle.rs:553-570` and `mime.rs:170-178`. These match (offsets, little-endian byte order,
the `-1` / `Long.MIN_VALUE` "none" values, and the u32 question id round-trip through `jint`):
- listing header and 96-byte entry;
- snapshot fields;
- question header (204 bytes) and blob order;
- BLP1 (160 bytes + name blob);
- BLD1 (108-byte record + name + link);
- changed-paths batch;
- MIME table.

The exceptions:
- the snapshot record count (C2);
- the Kotlin BLS1 encoder's `ext_off` and missing fields (W5);
- no Kotlin decoder bounds-checks anything. That is acceptable for buffers coming from Rust, but
  it is what turns C4 into a crash.

## Nits

- **N1** The conflict dialog title is always "Copy", even for moves (`PaneActivity.kt:672`). It
  shows no sizes or dates, and Replace is the positive (default) button.
- **N2** `PaneFragment.localSources`: Termux home is never readable by these UIDs (Termux runs as
  UID 1000), so that row never appears.
- **N3** `PickActivity.initialPath()` runs `parseIntent` three times. `HostRegistry.roots()` can run
  provider queries on the main thread there (:93).
- **N4** `TrampolineActivity` is a faithful lift of stock. `*/*` vs `image/*` routing is as stock:
  `image/*` GET_CONTENT reaches the Trampoline, which forwards it to the photo picker. That holds
  only if the photo picker resolves, which needs checking on the device (checklist item 8).
- **N5** In the picker, OPEN_DOCUMENT shows every file and refuses non-matching ones with a toast.
  Stock filters the listing.
- **N6** `Transfers.currentName` comment is stale: the name *is* in the snapshot.

---

## First-install checklist (after D1, C1, C2, C3 and R1 are fixed)

Do this on a throwaway folder first (`/sdcard/blazer-test/` with nested folders, a 2 GB file, and
a 25k-file folder from `seq`).

1. Launch without all-files access. You should get an error text, no crash. Grant access, then
   relaunch. The root should list in under 1 s, with no ANR. Run
   `logcat -s blazer-core blazer-transfers AndroidRuntime`.
2. Tap a folder: it should open its children, **not** collapse the parent. Tick one file: only that
   row should be ticked.
3. Delete one file in a folder with siblings: only that file should go. Rename a file. Move a file
   into the other pane's folder. Check each result in a second app such as Termux `ls`.
4. Create a folder (fast job). Watch for "did not then call startForeground" (C3).
5. Run more than 5 copies in a row, then leave the app idle for a minute. There should be no crash,
   no stuck notification, and the notification should disappear.
6. Move a folder into its own sub-folder, and copy a file onto a folder with the same name. The
   dialog should offer Skip/Cancel only, and the job should end. Repeat with the app in the
   background when the question arrives, then return to it.
7. In the 25k folder: scrolling should be smooth, a sort change should apply, show-hidden should
   toggle, and a "partial" warning should appear. With `touch` running in a loop in Termux, the UI
   should stay responsive.
8. Only for `system`, and only after S1–S3 and B1:
   - run study 04's `am start` matrix (GET_CONTENT `image/*` → photo picker; `*/*` → our picker;
     OPEN_TREE on root/Download should be refused);
   - try `EXTRA_INITIAL_URI` with `Music%2F..` and confirm it is refused;
   - check the grant flags per action with a probe app;
   - check the photo picker's "Browse" returns to our PickActivity.

## Verdicts

**(a) Is `dev` safe to install now, with all-files access, just to try it?** **No.**
- Blocking: **D1** (one-file delete, rename or move acts on the whole folder; proved). **C1** (the
  same bug most likely crashes the app at first listing; don't count on that as protection).
- Also blocking even for a trial: **C2** (crash after a few jobs), **C3** (likely crash on
  mkdir/rename), **R1** (jobs park forever and stall the 2 workers).
- Strongly recommended before real use: **D3** (select-all scope and hidden selection), **W1**,
  **W2**, **W3**.
- D2 is low-likelihood on `/sdcard`, but fix it before browsing `/` or USB drives.

**(b) What blocks `system` from replacing DocumentsUI?** Everything in (a), plus:
- **S1** (the picker hands out folder write access; fixed by D1, then re-verify);
- **S2** (tree-block bypass);
- **S3** (provider trust gate);
- **B1** (versionCode ≥ 36);
- **W6** / obeying `FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE`;
- **S5** (no destructive actions in pick mode);
- S4 hardening;
- `com.android.documentsui` must actually receive MANAGE_EXTERNAL_STORAGE (appop default in the
  ROM). The core reads the filesystem directly, and without it the picker cannot list shared
  storage;
- the device-side checks in study 04 (role and priority resolution, the photo-picker round trip,
  CTS-like probes P1–P21);
- HostSource needs copy to and from providers, and real size/mtime, before it can stand in for
  stock provider browsing (stock users rely on Drive and other providers).

## Not checked

- The Rust core (`rust/`), by instruction. I read only the encoders and the answer rules it exposes.
- Anything on a device: the arm64 load, real FUSE behaviour, SELinux, inotify limits, the FGS timing
  in C3, the ExternalStorageProvider grant acceptance in S2, and HostSource against real providers.
- Layout and resources, accessibility, lint output (DeepSeek reports 0 errors), and the
  `systemRelease` unit tests (only `devDebug` was run).
- Behaviour after D1 is fixed. Some findings (D3, W2, W3, the picker flows) are rated on the code
  path, and need a second look once navigation actually works.
