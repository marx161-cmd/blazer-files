package dev.blazer.files

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.RetryRules
import dev.blazer.files.wire.ChangedPaths
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.PathChange
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** "Retry these": the unfinished items of a copy/move from its changed paths (round 3). */
class RetryRulesTest {

    private fun loc(p: String) = PathBytes.localLocationOf(PathBytes.of(p))
    private fun created(p: String) = PathChange(ChangedPaths.CREATED, p, null)
    private fun removed(p: String) = PathChange(ChangedPaths.REMOVED, p, null)

    private fun spec(move: Boolean, vararg src: Pair<String, Boolean>, gen: Long? = null) = RetryRules.Spec(
        move,
        src.map { loc(it.first) },
        src.map { it.second },
        loc("/dst"),
        PathBytes.of("/dst"),
        gen,
    )

    @Test fun offered_after_a_failure_or_skipped_errors_only() {
        assertTrue(RetryRules.worthOffering(JobSnapshot.STATE_FAILED, 0))
        assertTrue(RetryRules.worthOffering(JobSnapshot.STATE_DONE, 2))
        assertFalse(RetryRules.worthOffering(JobSnapshot.STATE_DONE, 0))
        assertFalse(RetryRules.worthOffering(JobSnapshot.STATE_CANCELLED, 3))
    }

    @Test fun move_is_exact_by_the_removed_sources() {
        val s = spec(true, "/src/a.txt" to false, "/src/dir" to true, "/src/c.txt" to false)
        val changes = listOf(
            removed("/src/a.txt"), created("/dst/a.txt"),
            // dir: children moved, the folder itself not removed (one child failed)
            removed("/src/dir/x"), created("/dst/dir/x"),
        )
        assertEquals(listOf(1, 2), RetryRules.unfinished(s, changes, false, false, 1))
    }

    @Test fun move_onto_its_own_folder_is_never_unfinished() {
        val s = spec(true, "/dst/a.txt" to false)
        assertEquals(emptyList<Int>(), RetryRules.unfinished(s, emptyList(), false, true, 0))
    }

    @Test fun copy_files_match_by_name_and_keep_both_names() {
        val s = spec(false, "/src/a.txt" to false, "/src/b.jpg" to false, "/src/c" to false, "/src/d.txt" to false)
        val changes = listOf(created("/dst/a.txt"), created("/dst/b (1).jpg"), created("/dst/c (12)"))
        assertEquals(listOf(3), RetryRules.unfinished(s, changes, false, true, 1))
    }

    @Test fun copy_records_elsewhere_do_not_count() {
        val s = spec(false, "/src/a.txt" to false)
        assertEquals(listOf(0), RetryRules.unfinished(s, listOf(created("/dst/sub/a.txt"), created("/other/a.txt")), false, true, 1))
    }

    @Test fun copy_folders_are_proven_only_by_a_clean_complete_run() {
        val s = spec(false, "/src/dir" to true, "/src/f.txt" to false)
        val changes = listOf(created("/dst/dir"), created("/dst/dir/x"))
        // errors happened somewhere: the folder cannot be shown complete
        assertEquals(listOf(0, 1), RetryRules.unfinished(s, changes, false, true, 1))
        // a failed run: same
        assertEquals(listOf(0, 1), RetryRules.unfinished(s, changes, false, false, 0))
        // a clean run proves it (only f.txt is missing)
        assertEquals(listOf(1), RetryRules.unfinished(s, changes, false, true, 0))
    }

    @Test fun a_truncated_change_list_cannot_tell() {
        assertNull(RetryRules.unfinished(spec(true, "/src/a" to false), emptyList(), true, false, 1))
    }

    @Test fun keep_both_names_follow_the_core_format() {
        assertTrue(RetryRules.keptBothName("photo.jpg", "photo (1).jpg"))
        assertTrue(RetryRules.keptBothName("dir", "dir (3)"))
        assertTrue(RetryRules.keptBothName(".bashrc", ".bashrc (1)"))
        assertFalse(RetryRules.keptBothName("photo.jpg", "photo.jpg"))
        assertFalse(RetryRules.keptBothName("photo.jpg", "photograph.jpg"))
        assertFalse(RetryRules.keptBothName("photo.jpg", "photo (1).png"))
    }

    @Test fun paths_of_every_location_tag() {
        assertEquals("/a/b", RetryRules.pathOf(loc("/a/b"))!!.display)
        assertEquals("/r", RetryRules.pathOf(PathBytes.rootLocationOf(PathBytes.of("/r")))!!.display)
        assertEquals("/home/x", RetryRules.pathOf(PathBytes.netLocationOf("sftp://u@h:22", PathBytes.of("/home/x")))!!.display)
        assertEquals("/in/z", RetryRules.pathOf(PathBytes.archiveLocationOf(loc("/a.zip"), PathBytes.of("/in/z")))!!.display)
        assertNull(RetryRules.pathOf(ByteArray(0)))
        assertNull(RetryRules.pathOf(byteArrayOf(3, 9)))
        assertNull(RetryRules.pathOf(byteArrayOf(9, '/'.code.toByte())))
    }

    @Test fun a_spec_needs_one_isdir_per_source() {
        val r = runCatching { RetryRules.Spec(false, listOf(loc("/a")), emptyList(), loc("/d"), PathBytes.of("/d")) }
        assertTrue(r.isFailure)
    }
}
