# Pane clipboard + New file — Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Copy/Cut in the pane, navigate anywhere, Paste into the current folder; and a New file action beside New folder.

**Architecture:** A process-wide `FileClipboard` (pure Kotlin, host-tested) stores the selection already resolved to job sources. Paste submits the existing copy/move job, so conflicts, pause, cancel and destructive-path grading stay in one place. New file reuses the folder dialog and the core's `create_new()` job.

**Tech Stack:** Kotlin/Views app (`android/`), JUnit4 host tests, the Rust core through the existing `Transfers` job engine.

**Spec:** `docs/superpowers/specs/2026-11-30-pane-clipboard-design.md`

## Global Constraints

- Android builds happen on comrade only, never on the Pixel.
- Never print or log signing credentials.
- No new Rust code; the job engine already has `JOB_CREATE_FILE` and `COPY`/`MOVE`.
- Names are bytes end to end: every path handed to a job is `PathBytes`/`ByteArray`, never a display string.
- The pane is the file manager; the picker hides Copy/Move/Rename/Delete and must hide Paste too.
- `FileClipboard` is process-wide, main-thread only; it is lost on process death (accepted).
- Host test package is `dev.blazer.files` (tests under `android/app/src/test/java/dev/blazer/files/`).

## Review Focus

These are the inputs most likely to bite, and each is pinned by a test in the task noted:

1. **Cut list survives a failed paste** — a move that fails must keep the clipboard for a retry (Task 1: `onJobFinished` on `STATE_FAILED`).
2. **A newer copy/cut is never cleared by an older cut's completion** — the generation check (Task 1).
3. **A folder pasted into itself** — refused before submit for both copy and move (Task 1: `wouldNestInto`).
4. **Cut into the folder the items already live in** — refused, no job (Task 1: `allLiveIn`; Task 3 uses it only for `move`).
5. **New file whose name already exists** — the core's `create_new()` fails the job; the existing file must be untouched (Task 4 device check).
6. **A new name that is empty, `.`, `..` or contains `/`** — refused before submit (Task 2: `EntryNames`).

---

### Task 1: `FileClipboard`

**Files:**
- Create: `android/app/src/main/java/dev/blazer/files/logic/FileClipboard.kt`
- Test: `android/app/src/test/java/dev/blazer/files/FileClipboardTest.kt`

**Interfaces:**
- Consumes: `dev.blazer.files.logic.SelectionEntry` (fields `parent: PathBytes`, `isDir: Boolean`, `pathBytes`), `dev.blazer.files.logic.PathBytes`, `dev.blazer.files.wire.JobSnapshot.STATE_DONE/STATE_FAILED/STATE_CANCELLED`.
- Produces (used by Task 3):
  ```kotlin
  object FileClipboard {
      class Snapshot(
          val entries: List<SelectionEntry>,
          val sources: List<ByteArray>,
          val move: Boolean,
          val generation: Long,
      )
      fun put(entries: List<SelectionEntry>, sources: List<ByteArray>, move: Boolean): Long
      fun snapshot(): Snapshot?
      fun isEmpty(): Boolean
      fun clear(): Long
      fun clearIf(generation: Long): Boolean
      fun markPasteSubmitted(jobId: Long, generation: Long)
      fun onJobFinished(jobId: Long, state: Int): Boolean
      fun wouldNestInto(folder: PathBytes): Boolean
      fun allLiveIn(folder: PathBytes): Boolean
  }
  ```
  `onJobFinished` returns true only when that call cleared the clipboard. `put`/`clear` bump `generation` (start at 0, first `put` → 1).

- [ ] **Step 1: Write the failing tests**

`FileClipboardTest.kt`, package `dev.blazer.files`:

```kotlin
package dev.blazer.files

import dev.blazer.files.logic.FileClipboard
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.SelectionEntry
import dev.blazer.files.wire.JobSnapshot
import org.junit.Assert.*
import org.junit.Before
import org.junit.Test

class FileClipboardTest {

    private val folderA = PathBytes("/a".toByteArray())
    private val folderB = PathBytes("/b".toByteArray())
    private fun entry(parent: PathBytes, name: String, dir: Boolean = false) =
        SelectionEntry(parent, name.toByteArray(), dir)

    @Before fun reset() { FileClipboard.clear() }

    @Test fun put_replaces_and_bumps_generation() {
        val g1 = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), false)
        val g2 = FileClipboard.put(listOf(entry(folderB, "y")), listOf(byteArrayOf(2)), true)
        assertTrue(g2 > g1)
        val s = FileClipboard.snapshot()!!
        assertEquals(1, s.entries.size)
        assertEquals("y", s.entries[0].name)
        assertTrue(s.move)
        assertEquals(g2, s.generation)
    }

    @Test fun clear_empties_and_snapshot_is_null() {
        FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), false)
        FileClipboard.clear()
        assertTrue(FileClipboard.isEmpty())
        assertNull(FileClipboard.snapshot())
    }

    @Test fun clearIf_only_clears_the_generation_it_was_given() {
        val g1 = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
        FileClipboard.put(listOf(entry(folderB, "y")), listOf(byteArrayOf(2)), true)
        assertFalse(FileClipboard.clearIf(g1))
        assertEquals("y", FileClipboard.snapshot()!!.entries[0].name)
    }

    @Test fun done_job_clears_only_the_cut_it_came_from() {
        val g = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
        FileClipboard.markPasteSubmitted(7L, g)
        assertTrue(FileClipboard.onJobFinished(7L, JobSnapshot.STATE_DONE))
        assertTrue(FileClipboard.isEmpty())
    }

    @Test fun failed_or_cancelled_job_keeps_the_cut() {
        for (state in intArrayOf(JobSnapshot.STATE_FAILED, JobSnapshot.STATE_CANCELLED)) {
            FileClipboard.clear()
            val g = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
            FileClipboard.markPasteSubmitted(8L, g)
            assertFalse(FileClipboard.onJobFinished(8L, state))
            assertFalse(FileClipboard.isEmpty())
        }
    }

    @Test fun an_unrelated_job_never_touches_the_clipboard() {
        val g = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
        FileClipboard.markPasteSubmitted(9L, g)
        assertFalse(FileClipboard.onJobFinished(10L, JobSnapshot.STATE_DONE))
        assertFalse(FileClipboard.isEmpty())
    }

    @Test fun newer_clipboard_survives_an_older_cut_finishing() {
        val g1 = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
        FileClipboard.markPasteSubmitted(11L, g1)
        FileClipboard.put(listOf(entry(folderB, "y")), listOf(byteArrayOf(2)), false)
        assertFalse(FileClipboard.onJobFinished(11L, JobSnapshot.STATE_DONE))
        assertFalse(FileClipboard.isEmpty())
    }

    @Test fun allLiveIn_needs_every_entry_and_matches_bytes() {
        FileClipboard.put(
            listOf(entry(folderA, "x"), entry(folderA, "y")),
            listOf(byteArrayOf(1), byteArrayOf(2)), true,
        )
        assertTrue(FileClipboard.allLiveIn(folderA))
        assertFalse(FileClipboard.allLiveIn(folderB))
        assertFalse(FileClipboard.allLiveIn(PathBytes("/a/".toByteArray())))
    }

    @Test fun wouldNestInto_flags_a_folder_and_its_subfolders_only() {
        FileClipboard.put(
            listOf(entry(folderA, "d", dir = true)),
            listOf(byteArrayOf(1)), false,
        )
        assertTrue(FileClipboard.wouldNestInto(PathBytes("/a/d".toByteArray())))
        assertTrue(FileClipboard.wouldNestInto(PathBytes("/a/d/sub".toByteArray())))
        assertFalse(FileClipboard.wouldNestInto(folderA))
        assertFalse(FileClipboard.wouldNestInto(PathBytes("/ab".toByteArray())))
    }
}
```

- [ ] **Step 2: Run the tests to verify they fail**

Run: `cd ~/builds/android/blazer-documentsui/android && ./gradlew :app:testDevDebugUnitTest --tests dev.blazer.files.FileClipboardTest`
Expected: FAIL — unresolved reference `FileClipboard`.

- [ ] **Step 3: Implement `FileClipboard.kt`**

As declared above: an `object` with `@Synchronized` members, one `private var current: Snapshot?`, `private var generation: Long`, `private var pendingJobId: Long = 0`, `private var pendingGeneration: Long = 0`.
- `put` copies both lists (`entries.toList()`, `sources.toList()`), bumps generation, stores, returns it.
- `snapshot()` returns the stored one (null after `clear`).
- `clear()` bumps generation, nulls the store, returns the new generation.
- `clearIf(g)` calls `clear()` only when `current?.generation == g`.
- `markPasteSubmitted` stores the pair.
- `onJobFinished(id, state)`: ignore unless `id == pendingJobId` and state is terminal. On `STATE_DONE` → `clearIf(pendingGeneration)` and always drop `pendingJobId`; on FAILED/CANCELLED → drop `pendingJobId`, keep the clipboard. Return whether it cleared.
- `allLiveIn(folder)` → `entries.isNotEmpty() && entries.all { it.parent == folder }`.
- `wouldNestInto(folder)` → `entries.any { it.isDir && folder.startsWith(it.pathBytes) }`.

- [ ] **Step 4: Run the tests to verify they pass**

Run: `cd ~/builds/android/blazer-documentsui/android && ./gradlew :app:testDevDebugUnitTest --tests dev.blazer.files.FileClipboardTest`
Expected: PASS (9 tests).

- [ ] **Step 5: Commit**

```bash
git add android/app/src/main/java/dev/blazer/files/logic/FileClipboard.kt \
        android/app/src/test/java/dev/blazer/files/FileClipboardTest.kt
git commit -m "feat: pane clipboard store with cut generation tracking"
```

The controller writes the ledger row after review; do not create or edit `.superpowers/sdd/pane-clipboard/progress.md`.

---

### Task 2: New file menu + shared name validation

**Files:**
- Create: `android/app/src/main/java/dev/blazer/files/logic/EntryNames.kt`
- Test: `android/app/src/test/java/dev/blazer/files/EntryNamesTest.kt`
- Modify: `android/app/src/main/java/dev/blazer/files/ui/PaneActivity.kt` (`onNewFolderRequested`, around line 338)

**Interfaces:**
- Consumes: `Transfers.mkdir(context, path, pathText)`, `Transfers.createFile(context, path, pathText)`, `refuseIfHardBlocked(paths) { }`.
- Produces: `object EntryNames { fun isValid(typed: String): Boolean }` — true when a trimmed new name may be submitted (not empty, not `.`/`..`, no `/`, no NUL).

- [ ] **Step 1: Write the failing test**

`EntryNamesTest.kt`, package `dev.blazer.files`:

```kotlin
package dev.blazer.files

import dev.blazer.files.logic.EntryNames
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class EntryNamesTest {
    @Test fun rejects_the_empty_and_dot_names() {
        assertFalse(EntryNames.isValid(""))
        assertFalse(EntryNames.isValid("   "))
        assertFalse(EntryNames.isValid("."))
        assertFalse(EntryNames.isValid(".."))
    }

    @Test fun rejects_separators_and_nul() {
        assertFalse(EntryNames.isValid("a/b"))
        assertFalse(EntryNames.isValid("/lead"))
        assertFalse(EntryNames.isValid("a\u0000b"))
    }

    @Test fun accepts_ordinary_and_non_ascii_names() {
        assertTrue(EntryNames.isValid("notes.txt"))
        assertTrue(EntryNames.isValid(" spaced "))
        assertTrue(EntryNames.isValid("Grüße 日誌"))
        assertTrue(EntryNames.isValid("a.b.c"))
    }
}
```

- [ ] **Step 2: Run it to verify it fails**

Run: `cd ~/builds/android/blazer-documentsui/android && ./gradlew :app:testDevDebugUnitTest --tests dev.blazer.files.EntryNamesTest`
Expected: FAIL — unresolved reference `EntryNames`.

- [ ] **Step 3: Implement `EntryNames` and wire the menu**

`EntryNames.isValid(typed)` trims the input and returns false for empty, `.`, `..`, a `/`, or a NUL; true otherwise.

In `PaneActivity`:
- `onNewFolderRequested(source)`: if `isPicker()`, keep today's behaviour (`pickerAllowsNewFolder()` gate → prompt for a folder). Otherwise show an `AlertDialog` titled `R.string.action_new` with two items (`action_new_folder`, `action_new_file`) and call `promptNewEntry(source, directory = which == 0)`.
- Extract the existing dialog into `private fun promptNewEntry(source: PaneFragment, directory: Boolean)`: title and hint are `action_new_folder`/`action_new_file`; on positive, trim, `EntryNames.isValid` → error or continue; `val path = location.child(name.toByteArray(Charsets.UTF_8))`; `refuseIfHardBlocked(listOf(path))`; inside, `Transfers.mkdir(this, path.toBridge(), path.path)` or `Transfers.createFile(this, path.toBridge(), path.path)` — the bridge target is the **new entry**, never `location.toBridge()` (that would target the parent folder); same `showProgress()` / `Core.lastError()` handling as today; `dialog.dismiss()`.

- [ ] **Step 4: Run the tests and build**

Run: `cd ~/builds/android/blazer-documentsui/android && ./gradlew :app:testDevDebugUnitTest :app:assembleSystemRelease`
Expected: `EntryNamesTest` PASS, `BUILD SUCCESSFUL`.

- [ ] **Step 5: Commit**

Append the task row to `.superpowers/sdd/pane-clipboard/progress.md` after the review; the controller owns that file. Then:

```bash
git add android/app/src/main/java/dev/blazer/files/logic/EntryNames.kt \
        android/app/src/test/java/dev/blazer/files/EntryNamesTest.kt \
        android/app/src/main/java/dev/blazer/files/ui/PaneActivity.kt
git commit -m "feat: New file action in the pane"
```

---

### Task 3: Copy / Cut / Paste wiring

**Files:**
- Modify: `android/app/src/main/res/layout/action_strip.xml` (insert after the `strip_move` block, line 53)
- Modify: `android/app/src/main/res/values/strings.xml` (after `action_move`, line 31)
- Modify: `android/app/src/main/java/dev/blazer/files/logic/FileClipboard.kt` (pending-slot hardening from the Task 1 review)
- Modify: `android/app/src/test/java/dev/blazer/files/FileClipboardTest.kt`
- Modify: `android/app/src/main/java/dev/blazer/files/ui/PaneActivity.kt` (`wireStrip` ~276, `onCreate` picker-hide list ~132, `onCopyRequested` ~320, `enterDestination` ~519, `confirmTransfer` ~560, `onJobsChanged` ~1070, `onAllDone` ~1075)

**Interfaces:**
- Consumes: `FileClipboard` (Task 1), `EntryNames`/strings (Task 2), `PaneFragment.jobSourcesAsync(entries) { sources }`, `PaneFragment.currentLocation(): PaneLocation`, `PaneLocation.toBridge()`, `Transfers.copy(context, sources, target, targetPath, move)`.
- Produces: nothing later tasks call.

- [ ] **Step 1: Add the strip item and the strings**

Strings, after `action_move`: `action_paste` = `Paste`, `clipboard_already_here` = `Already in this folder`, `clipboard_nested` = `A folder cannot be pasted inside itself`, `clipboard_paste_busy` = `A paste is still running`, and two plurals: `clipboard_copied` (`one` = `%1$d item copied`, `other` = `%1$d items copied`) and `clipboard_cut` (`one` = `%1$d item cut`, `other` = `%1$d items cut`).

In `action_strip.xml`, after `strip_move`:

```xml
<LinearLayout android:id="@+id/strip_paste" style="@style/StripItem" android:visibility="gone">
    <ImageView style="@style/StripIcon" android:src="@drawable/ic_daemon_paste" />
    <TextView style="@style/StripLabel" android:text="@string/action_paste" />
</LinearLayout>
```

- [ ] **Step 2: Copy/Cut now fill the clipboard**

Replace the body of `onCopyRequested(source, move)` (keep the picker guard and the empty-selection toast):

```kotlin
source.jobSourcesAsync(targets) { sources ->
    if (sources == null) return@jobSourcesAsync
    FileClipboard.put(targets, sources, move)
    val count = if (move) R.plurals.clipboard_cut else R.plurals.clipboard_copied
    toast(resources.getQuantityString(count, targets.size, targets.size))
    source.clearSelection()
    updatePasteVisibility()
}
```

`enterDestination` (the long-press path) stays exactly as it is.

- [ ] **Step 3: Harden the pending slot (Task 1 review minors)**

Add three tests to `FileClipboardTest.kt`:
- `onJobFinished_ignores_the_idle_sentinel`: put a cut, `markPasteSubmitted(7, g)`, `onJobFinished(7, STATE_FAILED)` (which resets the pending id to 0), then `onJobFinished(0, STATE_DONE)` must return false and the clipboard must still hold the cut.
- `hasPendingPaste_tracks_a_submitted_paste`: false before, true after `markPasteSubmitted(7, g)`, false after `onJobFinished(7, STATE_DONE)`.
- `done_job_keeps_a_copy`: `put(..., move = false)`, `markPasteSubmitted(12, g)`, `onJobFinished(12, STATE_DONE)` returns false, `snapshot()` is still present, `hasPendingPaste()` is false.

Run them and see them fail (no `hasPendingPaste`; the sentinel case clears; the DONE copy clears). Then in `FileClipboard`:
- `onJobFinished`: change the first guard to `if (pendingJobId == 0L || jobId != pendingJobId) return false`.
- On `DONE`, clear only when the live snapshot still has that generation **and** its `move` is true; a completed copy's paste leaves the clipboard in place.
- add `@Synchronized fun hasPendingPaste(): Boolean = pendingJobId != 0L`.
- add `@Synchronized fun releaseStalePaste(isLive: (Long) -> Boolean): Boolean`: false for an idle slot or a live job, else zero `pendingJobId`/`pendingGeneration` and return true. Call it from `PaneActivity.onStart()` **after** `Transfers.addListener(this)` and before `updatePasteVisibility()` as `FileClipboard.releaseStalePaste { Transfers.find(it)?.isActive == true }`, so a job that finished and was evicted while the pane was stopped cannot wedge Paste. Tests: `releaseStalePaste_clears_a_finished_job`, `releaseStalePaste_keeps_a_live_job`, `releaseStalePaste_ignores_an_idle_slot`.

- [ ] **Step 4: Paste**

Add `private fun updatePasteVisibility()` → `findViewById<View>(R.id.strip_paste).visibility = if (!isPicker() && !FileClipboard.isEmpty()) View.VISIBLE else View.GONE`.

Wire in `wireStrip`: `strip_paste` click → `onPasteRequested(actingFragment())`; call `updatePasteVisibility()` at the end of `wireStrip` and from `onStart`.

Add:

```kotlin
private fun onPasteRequested(dest: PaneFragment) {
    if (isPicker()) return
    if (FileClipboard.hasPendingPaste()) {
        toast(getString(R.string.clipboard_paste_busy)); return
    }
    val snap = FileClipboard.snapshot()
    if (snap == null) {
        updatePasteVisibility(); return
    }
    val place = dest.currentLocation()
    if (snap.move && FileClipboard.allLiveIn(place.path)) {
        toast(getString(R.string.clipboard_already_here)); return
    }
    if (FileClipboard.wouldNestInto(place.path)) {
        toast(getString(R.string.clipboard_nested)); return
    }
    val go: () -> Unit = {
        val submit: () -> Unit = {
            val job = Transfers.copy(this, snap.sources, place.toBridge(), place.path, snap.move)
            if (job <= 0) {
                toast(Core.lastError())
            } else {
                FileClipboard.markPasteSubmitted(job, snap.generation)
                updatePasteVisibility()
                showProgress()
            }
        }
        if (hardBlocked(place.path.display)) {
            refuseIfHardBlocked(listOf(place)) { submit() }
        } else {
            submit()
        }
    }
    val verb = if (snap.move) R.string.action_move else R.string.action_copy
    AlertDialog.Builder(this)
        .setTitle(verb)
        .setMessage(transferMessage(snap.entries, place))
        .setPositiveButton(verb) { _, _ ->
            if (snap.move) confirmDestructive(R.string.action_move, snap.entries, R.string.action_move) { go() } else go()
        }
        .setNegativeButton(R.string.action_cancel, null)
        .show()
}
```

Extract `private fun transferMessage(targets: List<SelectionEntry>, dest: PaneLocation): String` from `confirmTransfer`'s `buildString` block (same strings, same `root:` prefix rule) and call it from both places — wording must stay identical for the existing copy path.

- [ ] **Step 5: Clear a finished cut, hide Paste from the picker**

In `onJobsChanged()`, before `updateProgress()`:

```kotlin
for (job in Transfers.allJobs()) {
    if (job.state == JobSnapshot.STATE_DONE ||
        job.state == JobSnapshot.STATE_FAILED ||
        job.state == JobSnapshot.STATE_CANCELLED
    ) {
        if (FileClipboard.onJobFinished(job.id, job.state)) updatePasteVisibility()
    }
}
```

Add `R.id.strip_paste` to the picker `intArrayOf(...)` visibility loop in `onCreate`.

- [ ] **Step 6: Build and run the whole host suite**

Run: `cd ~/builds/android/blazer-documentsui/android && ./gradlew :app:testDevDebugUnitTest :app:testSystemDebugUnitTest :app:assembleSystemRelease`
Expected: `BUILD SUCCESSFUL`, 0 test failures in both flavors. Counts: 207/flavor before this plan, 216 after Task 1, 219 after Task 2, 225 after this task.

- [ ] **Step 7: Commit**

Append the task row with the APK size and md5 (`md5sum app/build/outputs/apk/system/release/app-system-release.apk`); the controller owns the ledger. Then:

```bash
git add android/app/src/main/res/layout/action_strip.xml \
        android/app/src/main/res/values/strings.xml \
        android/app/src/main/java/dev/blazer/files/logic/FileClipboard.kt \
        android/app/src/test/java/dev/blazer/files/FileClipboardTest.kt \
        android/app/src/main/java/dev/blazer/files/ui/PaneActivity.kt
git commit -m "feat: copy/cut/paste in the pane"
```

---

### Task 4: Full suites + device verification

**Files:** none changed; commands only.

**Interfaces:**
- Consumes: the APK from Task 3.

- [ ] **Step 1: Run every suite**

```
cd ~/builds/android/blazer-documentsui/rust && cargo test --workspace
cd ../android && ./gradlew :app:testDevDebugUnitTest :app:testSystemDebugUnitTest :app:assembleSystemRelease
cd ../rust-jni && cargo test
```
Expected: rust workspace all pass (was 365), rust-jni all pass (was 50), gradle 0 failures in both flavors.

- [ ] **Step 2: Install on the phone**

```
blazer-sysapp-update install com.android.documentsui \
  ~/builds/android/blazer-documentsui/android/app/build/outputs/apk/system/release/app-system-release.apk
```
Expected: install succeeds; `adb -s 100.69.13.12:5555 shell dumpsys package com.android.documentsui | grep lastUpdateTime` shows today's time, and the APK md5 matches.

- [ ] **Step 3: New file**

In `sd:`, navigate to `/sdcard/blazer-test` and use New → New file → name `newfile.txt`; then `adb shell ls -l /sdcard/blazer-test/newfile.txt` (0 bytes). New → New folder → `newdir`, same check. Repeat New file with the **same** name: the job must fail visibly and `newfile.txt` must still be 0 bytes (not truncated).
In `Termux home`, New → New file → `plan-probe.txt`; verify with `ssh system@100.69.13.12 -p 8022 'ls -l "$HOME/plan-probe.txt"'`. Remove both test entries with Delete afterwards.

- [ ] **Step 4: Copy, cut, paste across roots**

Single pane, from `sd:` to `Termux home`:
1. Select `newfile.txt` → Copy → toast "1 items copied" → navigate to Termux home → Paste → confirm → file appears; source still there.
2. Copy a different file, then rotate the phone; Paste must still be visible (the clipboard is process-wide).
3. Select a file → Move → navigate to Termux home → Paste → after "Finished" the source is gone and the copy is present.
4. Select a file whose folder is the current one → Move → navigate away and back → Paste → refused with "Already in this folder", no job.
5. Paste a folder into itself (`Termux home` → select a subfolder → Copy → enter that subfolder → Paste) → refused with the nested message.

Take a screenshot of the strip with Paste visible and of one refusal toast.

- [ ] **Step 5: Report and commit**

Write `.superpowers/sdd/pane-clipboard/task-4-report.md` with each command and its output, the screenshots' paths, and anything that did not behave as specified. Update `STATE.md` (new timestamp, the pane gap closed) and `docs-consolidated/80-pixel-apps.md` (the "No Paste and no New-file button" limit is no longer true), then:

```bash
git add STATE.md .superpowers/sdd/pane-clipboard/task-4-report.md
git commit -m "docs: record pane clipboard device verification"
```

The ledger row is the controller's.
