package dev.blazer.files

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.RetryRules
import dev.blazer.files.logic.RetryRules.Outcome
import dev.blazer.files.wire.ChangedPaths
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.PathChange
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** "Retry these": what a retry redoes exactly, from a copy/move's changed paths (round 3 + fix round). */
class RetryRulesTest {

    private fun loc(p: String) = PathBytes.localLocationOf(PathBytes.of(p))
    private fun created(p: String) = PathChange(ChangedPaths.CREATED, p, null)
    private fun removed(p: String) = PathChange(ChangedPaths.REMOVED, p, null)

    /** A source: path, isDir, and whether the destination held its name before the run. */
    private data class Src(val path: String, val dir: Boolean = false, val held: Boolean = false, val location: ByteArray? = null)

    private fun spec(move: Boolean, vararg src: Src, target: String = "/dst") = RetryRules.Spec(
        move,
        src.map { it.location ?: loc(it.path) },
        src.map { it.dir },
        loc(target),
        PathBytes.of(target),
        null,
        src.map { it.held },
    )

    private fun plan(s: RetryRules.Spec, changes: List<PathChange>, finished: Boolean, errors: Long) =
        RetryRules.plan(s, changes, RetryRules.LIST_COMPLETE, finished, errors) as Outcome.Plan

    @Test fun offered_after_a_failure_or_skipped_errors_only() {
        assertTrue(RetryRules.worthOffering(JobSnapshot.STATE_FAILED, 0))
        assertTrue(RetryRules.worthOffering(JobSnapshot.STATE_DONE, 2))
        assertFalse(RetryRules.worthOffering(JobSnapshot.STATE_DONE, 0))
        assertFalse(RetryRules.worthOffering(JobSnapshot.STATE_CANCELLED, 3))
    }

    // ---- files --------------------------------------------------------------

    @Test fun move_files_are_exact_by_the_removed_sources() {
        val s = spec(true, Src("/src/a.txt"), Src("/src/c.txt"))
        val p = plan(s, listOf(removed("/src/a.txt"), created("/dst/a.txt")), false, 1)
        assertEquals(listOf(1), p.retry)
        assertEquals(emptyList<Int>(), p.byHand)
    }

    @Test fun move_files_of_the_same_name_from_two_folders_stay_exact() {
        // Removed records carry the full source path: no name ambiguity in a move.
        val s = spec(true, Src("/A/IMG_1.jpg"), Src("/B/IMG_1.jpg"))
        val p = plan(s, listOf(removed("/B/IMG_1.jpg"), created("/dst/IMG_1.jpg")), true, 1)
        assertEquals(listOf(0), p.retry)
    }

    @Test fun move_onto_its_own_folder_is_never_unfinished() {
        val s = spec(true, Src("/dst/a.txt"))
        assertTrue(plan(s, emptyList(), true, 0).isEmpty)
    }

    @Test fun a_root_move_to_the_device_at_the_same_path_is_not_a_no_op() {
        // Root (uid 0) /dst/a.txt -> device /dst: a different backend, same path.
        val s = spec(true, Src("/dst/a.txt", location = PathBytes.rootLocationOf(PathBytes.of("/dst/a.txt"))))
        assertEquals(listOf(0), plan(s, emptyList(), false, 1).retry)
        // A network place with another spec at the same path: also different.
        val net = spec(true, Src("/dst/a.txt", location = PathBytes.netLocationOf("sftp://u@h:22", PathBytes.of("/dst/a.txt"))))
        assertEquals(listOf(0), plan(net, emptyList(), false, 1).retry)
    }

    @Test fun same_backend_compares_tag_and_place() {
        val a = PathBytes.netLocationOf("sftp://u@h:22", PathBytes.of("/x"))
        val b = PathBytes.netLocationOf("sftp://u@h:22", PathBytes.of("/y"))
        val c = PathBytes.netLocationOf("sftp://u@other:22", PathBytes.of("/x"))
        assertTrue(RetryRules.sameBackend(a, b))
        assertFalse(RetryRules.sameBackend(a, c))
        assertTrue(RetryRules.sameBackend(loc("/a"), loc("/b")))
        assertFalse(RetryRules.sameBackend(loc("/a"), PathBytes.rootLocationOf(PathBytes.of("/a"))))
        assertFalse(RetryRules.sameBackend(ByteArray(0), loc("/a")))
    }

    @Test fun copy_files_match_by_name_and_keep_both_names() {
        val s = spec(false, Src("/src/a.txt"), Src("/src/b.jpg"), Src("/src/c"), Src("/src/d.txt"))
        val p = plan(s, listOf(created("/dst/a.txt"), created("/dst/b (1).jpg"), created("/dst/c (12)")), true, 1)
        assertEquals(listOf(3), p.retry)
        assertEquals(emptyList<Int>(), p.byHand)
    }

    @Test fun copy_records_elsewhere_do_not_count() {
        val s = spec(false, Src("/src/a.txt"))
        val p = plan(s, listOf(created("/dst/sub/a.txt"), created("/other/a.txt"), created("/dstx/a.txt")), true, 1)
        assertEquals(listOf(0), p.retry)
    }

    @Test fun copy_into_the_root_folder_matches_its_direct_children() {
        val s = spec(false, Src("/src/a.txt"), Src("/src/b.txt"), target = "/")
        val p = plan(s, listOf(created("/a.txt"), created("/sub/b.txt")), true, 1)
        assertEquals(listOf(1), p.retry)
    }

    @Test fun copies_of_the_same_name_from_two_folders_cannot_tell() {
        // Search hits A/IMG_1.jpg and B/IMG_1.jpg -> D; A fails, B arrives:
        // the one record cannot be pinned on either, so neither is retried.
        val s = spec(false, Src("/A/IMG_1.jpg"), Src("/B/IMG_1.jpg"), Src("/C/other.jpg"))
        val p = plan(s, listOf(created("/dst/IMG_1.jpg")), true, 1)
        assertEquals(listOf(2), p.retry)
        assertEquals(listOf(0, 1), p.byHand)
    }

    @Test fun a_name_and_its_keep_both_form_cannot_tell() {
        // `a (1).jpg` could be the second source or a Keep-both copy of the first.
        val s = spec(false, Src("/x/a.jpg"), Src("/y/a (1).jpg"))
        val p = plan(s, listOf(created("/dst/a (1).jpg")), true, 1)
        assertEquals(emptyList<Int>(), p.retry)
        assertEquals(listOf(0, 1), p.byHand)
    }

    @Test fun confusable_groups() {
        val c = RetryRules.confusableSources(listOf("a.jpg", "a (1).jpg", "a (2).jpg", "b.jpg", "c (1).jpg", "c (2).jpg", null))
        assertEquals(listOf(true, true, true, false, false, false, false), c.toList())
        assertEquals(listOf(true, true), RetryRules.confusableSources(listOf("dir", "dir")).toList())
    }

    // ---- folders ------------------------------------------------------------

    @Test fun reviewers_scenario_a_keep_both_folder_is_not_retried() {
        // dst already held `dir`; the run copied into `dir (1)` and one child failed.
        // Re-submitting `dir` would ask DirOntoDir against the user's own `dir`.
        val s = spec(false, Src("/src/dir", dir = true, held = true), Src("/src/f.txt"))
        val p = plan(s, listOf(created("/dst/dir (1)"), created("/dst/dir (1)/x")), true, 1)
        assertEquals(listOf(1), p.retry)
        assertEquals(listOf(0), p.byHand)
    }

    @Test fun a_keep_both_folder_is_not_retried_even_if_the_probe_said_new() {
        val s = spec(false, Src("/src/dir", dir = true, held = false))
        val p = plan(s, listOf(created("/dst/dir (1)")), false, 0)
        assertEquals(listOf(0), p.byHand)
    }

    @Test fun a_folder_merged_into_a_preexisting_one_is_not_retried() {
        // Same name, but the destination held it before: Merge / Replace answer.
        val s = spec(false, Src("/src/dir", dir = true, held = true))
        val p = plan(s, listOf(created("/dst/dir"), created("/dst/dir/a")), true, 1)
        assertEquals(emptyList<Int>(), p.retry)
        assertEquals(listOf(0), p.byHand)
        // ... nor when it did not arrive at all (a skipped DirOntoDir).
        assertEquals(listOf(0), plan(s, emptyList(), true, 1).byHand)
    }

    @Test fun a_new_folder_is_retried_into_the_folder_the_run_created() {
        val s = spec(false, Src("/src/dir", dir = true, held = false))
        // Arrived under its own name, a child failed: the retry merges into it.
        assertEquals(listOf(0), plan(s, listOf(created("/dst/dir"), created("/dst/dir/x")), true, 1).retry)
        // A failed run before the folder was made: the retry creates it.
        assertEquals(listOf(0), plan(s, emptyList(), false, 0).retry)
    }

    @Test fun copy_folders_are_proven_only_by_a_clean_complete_run() {
        val s = spec(false, Src("/src/dir", dir = true), Src("/src/f.txt"))
        val changes = listOf(created("/dst/dir"), created("/dst/dir/x"))
        // a clean run proves it, whatever the probe said (only f.txt is missing)
        val p = plan(s, changes, true, 0)
        assertEquals(listOf(1), p.retry)
        assertEquals(emptyList<Int>(), p.byHand)
    }

    @Test fun move_folders_follow_the_same_rules() {
        val s = spec(
            true,
            Src("/src/done", dir = true),
            Src("/src/new", dir = true, held = false),
            Src("/src/held", dir = true, held = true),
            Src("/src/renamed", dir = true, held = false),
        )
        val changes = listOf(
            removed("/src/done"), created("/dst/done"),
            created("/dst/new"), removed("/src/new/x"),
            created("/dst/held"),
            created("/dst/renamed (1)"),
        )
        val p = plan(s, changes, false, 1)
        assertEquals(listOf(1), p.retry)
        assertEquals(listOf(2, 3), p.byHand)
    }

    @Test fun same_named_folders_cannot_tell() {
        val s = spec(false, Src("/A/dir", dir = true), Src("/B/dir", dir = true))
        val p = plan(s, listOf(created("/dst/dir")), false, 1)
        assertEquals(listOf(0, 1), p.byHand)
    }

    @Test fun an_unprobed_spec_never_retries_a_folder() {
        // Default preexisting = all true ("not known").
        val s = RetryRules.Spec(false, listOf(loc("/src/dir")), listOf(true), loc("/dst"), PathBytes.of("/dst"))
        assertEquals(listOf(0), plan(s, emptyList(), false, 0).byHand)
    }

    // ---- the list itself ----------------------------------------------------

    @Test fun a_truncated_or_unknown_change_list_cannot_tell() {
        val s = spec(true, Src("/src/a"))
        assertEquals(Outcome.CannotTell(RetryRules.LIST_TRUNCATED), RetryRules.plan(s, emptyList(), RetryRules.LIST_TRUNCATED, false, 1))
        assertEquals(Outcome.CannotTell(RetryRules.LIST_UNKNOWN), RetryRules.plan(s, emptyList(), RetryRules.LIST_UNKNOWN, false, 1))
        assertEquals(Outcome.CannotTell(RetryRules.LIST_UNKNOWN), RetryRules.plan(s, emptyList(), -7, false, 1))
    }

    @Test fun ten_thousand_changes_are_linear() {
        val n = 10_000
        val s = spec(false, *Array(n) { Src("/src/f$it.txt") })
        val changes = (0 until n step 2).map { created("/dst/f$it.txt") } + (0 until n).map { created("/dst/sub/f$it") }
        plan(s, changes, true, 1) // warm-up
        val t0 = System.nanoTime()
        val p = plan(s, changes, true, 1)
        val ms = (System.nanoTime() - t0) / 1_000_000
        assertEquals(n / 2, p.retry.size)
        assertTrue("took $ms ms", ms < 200)
    }

    // ---- names and locations ------------------------------------------------

    @Test fun keep_both_names_follow_the_core_format() {
        assertTrue(RetryRules.keptBothName("photo.jpg", "photo (1).jpg"))
        assertTrue(RetryRules.keptBothName("dir", "dir (3)"))
        assertTrue(RetryRules.keptBothName(".bashrc", ".bashrc (1)"))
        assertFalse(RetryRules.keptBothName("photo.jpg", "photo.jpg"))
        assertFalse(RetryRules.keptBothName("photo.jpg", "photograph.jpg"))
        assertFalse(RetryRules.keptBothName("photo.jpg", "photo (1).png"))
    }

    @Test fun keep_both_base_inverts_the_name() {
        assertEquals("photo.jpg", RetryRules.keptBothBase("photo (1).jpg"))
        assertEquals("dir", RetryRules.keptBothBase("dir (12)"))
        assertEquals(".bashrc", RetryRules.keptBothBase(".bashrc (1)"))
        assertEquals("a.b.c", RetryRules.keptBothBase("a.b (2).c"))
        assertNull(RetryRules.keptBothBase("photo.jpg"))
        assertNull(RetryRules.keptBothBase("photo (x).jpg"))
        assertNull(RetryRules.keptBothBase(" (1)"))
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

    @Test fun a_spec_needs_one_isdir_and_one_preexisting_per_source() {
        assertTrue(runCatching { RetryRules.Spec(false, listOf(loc("/a")), emptyList(), loc("/d"), PathBytes.of("/d")) }.isFailure)
        assertTrue(
            runCatching {
                RetryRules.Spec(false, listOf(loc("/a")), listOf(false), loc("/d"), PathBytes.of("/d"), null, emptyList())
            }.isFailure,
        )
    }
}
