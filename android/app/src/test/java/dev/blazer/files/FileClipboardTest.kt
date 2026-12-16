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

    @Test fun onJobFinished_ignores_the_idle_sentinel() {
        val g = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
        FileClipboard.markPasteSubmitted(7L, g)
        // A failed paste keeps the cut but frees the pending slot (id back to 0).
        assertFalse(FileClipboard.onJobFinished(7L, JobSnapshot.STATE_FAILED))
        // Id 0 is "no paste pending", never a job to match.
        assertFalse(FileClipboard.onJobFinished(0L, JobSnapshot.STATE_DONE))
        assertFalse(FileClipboard.isEmpty())
    }

    @Test fun done_job_keeps_a_copy() {
        val g = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), false)
        FileClipboard.markPasteSubmitted(12L, g)
        assertFalse(FileClipboard.onJobFinished(12L, JobSnapshot.STATE_DONE))
        assertNotNull(FileClipboard.snapshot())
        assertFalse(FileClipboard.hasPendingPaste())
    }

    @Test fun releaseStalePaste_clears_a_finished_job() {
        val g = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
        FileClipboard.markPasteSubmitted(13L, g)
        assertTrue(FileClipboard.releaseStalePaste { false })
        assertFalse(FileClipboard.hasPendingPaste())
        // The cut itself is untouched: only the pending marker is dropped.
        assertNotNull(FileClipboard.snapshot())
    }

    @Test fun releaseStalePaste_keeps_a_live_job() {
        val g = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
        FileClipboard.markPasteSubmitted(13L, g)
        assertFalse(FileClipboard.releaseStalePaste { true })
        assertTrue(FileClipboard.hasPendingPaste())
    }

    @Test fun releaseStalePaste_ignores_an_idle_slot() {
        assertFalse(FileClipboard.releaseStalePaste { false })
        assertFalse(FileClipboard.hasPendingPaste())
    }

    @Test fun hasPendingPaste_tracks_a_submitted_paste() {
        assertFalse(FileClipboard.hasPendingPaste())
        val g = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
        FileClipboard.markPasteSubmitted(7L, g)
        assertTrue(FileClipboard.hasPendingPaste())
        assertTrue(FileClipboard.onJobFinished(7L, JobSnapshot.STATE_DONE))
        assertFalse(FileClipboard.hasPendingPaste())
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

    // -- MISSING §4: a cut pasted while the screen was stopped ---------------

    @Test fun releaseStalePaste_clears_a_cut_whose_evicted_paste_ended_done() {
        val g = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
        FileClipboard.markPasteSubmitted(21L, g)
        assertTrue(FileClipboard.releaseStalePaste({ false }) { id -> if (id == 21L) JobSnapshot.STATE_DONE else null })
        assertFalse(FileClipboard.hasPendingPaste())
        assertTrue("the moved sources are gone: the cut must go too", FileClipboard.isEmpty())
    }

    @Test fun releaseStalePaste_keeps_a_copy_after_a_done_paste() {
        val g = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), false)
        FileClipboard.markPasteSubmitted(22L, g)
        FileClipboard.releaseStalePaste({ false }) { JobSnapshot.STATE_DONE }
        assertFalse(FileClipboard.hasPendingPaste())
        assertNotNull(FileClipboard.snapshot())
    }

    @Test fun releaseStalePaste_keeps_a_cut_after_a_failed_or_unknown_paste() {
        var g = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
        FileClipboard.markPasteSubmitted(23L, g)
        assertTrue(FileClipboard.releaseStalePaste({ false }) { JobSnapshot.STATE_FAILED })
        assertNotNull(FileClipboard.snapshot())
        g = FileClipboard.snapshot()!!.generation
        FileClipboard.markPasteSubmitted(24L, g)
        assertTrue(FileClipboard.releaseStalePaste({ false }) { null })
        assertFalse(FileClipboard.hasPendingPaste())
        assertNotNull(FileClipboard.snapshot())
    }

    @Test fun releaseStalePaste_done_of_an_older_cut_keeps_the_newer_clipboard() {
        val old = FileClipboard.put(listOf(entry(folderA, "x")), listOf(byteArrayOf(1)), true)
        FileClipboard.markPasteSubmitted(25L, old)
        FileClipboard.put(listOf(entry(folderB, "y")), listOf(byteArrayOf(2)), true)
        FileClipboard.releaseStalePaste({ false }) { JobSnapshot.STATE_DONE }
        assertEquals("y", FileClipboard.snapshot()!!.entries[0].name)
    }

    @Test fun root_rows_at_one_path_have_their_own_identity() {
        val device = dev.blazer.files.ui.RootItem("Device root", "/")
        val root = dev.blazer.files.ui.RootItem("Root", "/", -1, null, 2)
        val immich = dev.blazer.files.ui.RootItem("Immich", "/", -1, null, 3, 101)
        val other = dev.blazer.files.ui.RootItem("Immich 2", "/", -1, null, 3, 102)
        assertEquals(4, setOf(device.id, root.id, immich.id, other.id).size)
        assertEquals(device.id, dev.blazer.files.ui.RootItem("again", "/").id)
    }
}
