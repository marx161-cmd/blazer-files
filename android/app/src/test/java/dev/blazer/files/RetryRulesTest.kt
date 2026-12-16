package dev.blazer.files

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.PlannedSize
import dev.blazer.files.logic.RetryRules
import dev.blazer.files.logic.RetryRules.Item
import dev.blazer.files.logic.RetryRules.Outcome
import dev.blazer.files.logic.RetryRules.Report
import dev.blazer.files.wire.JobSnapshot
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayOutputStream
import java.nio.ByteBuffer
import java.nio.ByteOrder

/** "Retry these" from the core's per-item outcomes (round 4): exact, no name guessing. */
class RetryRulesTest {

    private fun loc(p: String) = PathBytes.localLocationOf(PathBytes.of(p))
    private fun b(p: String) = p.toByteArray()

    private fun spec(move: Boolean, vararg src: Pair<String, Boolean>, target: String = "/dst") = RetryRules.Spec(
        move,
        src.map { loc(it.first) },
        src.map { it.second },
        loc(target),
        PathBytes.of(target),
    )

    private fun item(
        top: Int,
        src: String,
        dst: String?,
        outcome: Int,
        dir: Boolean? = false,
        topLevel: Boolean = true,
        res: Int = RetryRules.RES_NEW,
        why: Int = 0,
        complete: Boolean = outcome == RetryRules.DONE,
        walked: Boolean = false,
        srcState: Int = 0,
        dstState: Int = 0,
        unfinished: Long = 0,
    ): Item {
        var bits = 0
        if (topLevel) bits = bits or RetryRules.ITEM_TOP_LEVEL
        if (dir != null) {
            bits = bits or RetryRules.ITEM_KIND_KNOWN
            if (dir) bits = bits or RetryRules.ITEM_IS_DIR
        }
        if (complete) bits = bits or RetryRules.ITEM_COMPLETE
        if (dst != null) bits = bits or RetryRules.ITEM_HAS_DST
        if (walked) bits = bits or RetryRules.ITEM_CHILDREN_WALKED
        return Item(top, outcome, why, res, bits, srcState, dstState, 0, unfinished, b(src), dst?.let { b(it) }, "")
    }

    private fun report(items: List<Item>, desc: List<Item> = emptyList(), policy: Int = 0, truncated: Boolean = false) =
        Report(
            RetryRules.REPORT_RECORDED or RetryRules.REPORT_FINISHED or (if (truncated) RetryRules.REPORT_TRUNCATED else 0),
            policy, items, desc,
        )

    private fun plan(s: RetryRules.Spec, r: Report?) = RetryRules.plan(s, r) as Outcome.Plan

    @Test fun offered_after_a_failure_or_skipped_errors_only() {
        assertTrue(RetryRules.worthOffering(JobSnapshot.STATE_FAILED, 0))
        assertTrue(RetryRules.worthOffering(JobSnapshot.STATE_DONE, 2))
        assertFalse(RetryRules.worthOffering(JobSnapshot.STATE_DONE, 0))
        assertFalse(RetryRules.worthOffering(JobSnapshot.STATE_CANCELLED, 3))
    }

    @Test fun a_failed_child_of_a_keep_both_folder_goes_into_that_folder() {
        val s = spec(false, "/src/dir" to true)
        val r = report(
            listOf(item(0, "/src/dir", "/dst/dir (1)", RetryRules.DONE, dir = true, res = RetryRules.RES_RENAMED, complete = false, walked = true, unfinished = 1)),
            listOf(item(0, "/src/dir/sub/b.txt", "/dst/dir (1)/sub/b.txt", RetryRules.FAILED, topLevel = false, srcState = 2, dstState = 1)),
            policy = 16,
        )
        val p = plan(s, r)
        assertEquals(1, p.retry.size)
        val it = p.retry[0]
        assertArrayEquals(loc("/src/dir/sub/b.txt"), it.source)
        assertArrayEquals(b("/dst/dir (1)/sub/b.txt"), it.target)
        assertFalse(it.replace)
        assertEquals("dir/sub/b.txt", it.label)
        assertEquals(16, p.policy)
        assertTrue(p.byHand.isEmpty())
    }

    @Test fun a_merged_folder_retries_only_its_failed_children_never_the_whole_folder() {
        val s = spec(false, "/src/dir" to true)
        val r = report(
            listOf(item(0, "/src/dir", "/dst/dir", RetryRules.DONE, dir = true, res = RetryRules.RES_EXISTING, complete = false, walked = true, unfinished = 2)),
            listOf(
                item(0, "/src/dir/a", "/dst/dir/a", RetryRules.FAILED, topLevel = false, res = RetryRules.RES_EXISTING, srcState = 2, dstState = 2),
                item(0, "/src/dir/b", "/dst/dir/b", RetryRules.SKIPPED, topLevel = false, why = RetryRules.WHY_CONFLICT, res = RetryRules.RES_PLANNED),
            ),
        )
        val p = plan(s, r)
        assertEquals(listOf("dir/a"), p.retry.map { it.label })
        assertTrue("the user answered Replace for a", p.retry[0].replace)
        assertEquals(1, p.yourSkips)
    }

    @Test fun same_name_sources_from_two_folders_are_each_exact() {
        val s = spec(false, "/A/x.jpg" to false, "/B/x.jpg" to false)
        val r = report(
            listOf(
                item(0, "/A/x.jpg", "/dst/x.jpg", RetryRules.DONE),
                item(1, "/B/x.jpg", "/dst/x (1).jpg", RetryRules.FAILED, res = RetryRules.RES_RENAMED, srcState = 2, dstState = 1),
            ),
        )
        val p = plan(s, r)
        assertEquals(1, p.retry.size)
        assertArrayEquals(loc("/B/x.jpg"), p.retry[0].source)
        assertArrayEquals(b("/dst/x (1).jpg"), p.retry[0].target)
        assertFalse(p.retry[0].replace)
    }

    @Test fun not_started_items_go_as_originally_asked() {
        val s = spec(true, "/s/a" to false, "/s/d" to true)
        val r = report(
            listOf(
                item(0, "/s/a", "/dst/a", RetryRules.CANCELLED, res = RetryRules.RES_PLANNED, srcState = 2, dstState = 1),
                item(1, "/s/d", "/dst/d", RetryRules.NOT_STARTED, dir = null, res = RetryRules.RES_PLANNED),
            ),
        )
        val p = plan(s, r)
        assertEquals(2, p.retry.size)
        assertEquals(0, p.retry[0].target.size)
        assertEquals(0, p.retry[1].target.size)
        assertTrue(p.retry[1].isDir)
        assertFalse(p.retry.any { it.replace })
    }

    @Test fun a_move_of_an_incomplete_folder_retries_only_its_unfinished_children_and_prunes() {
        val s = spec(true, "/s/dir" to true)
        val r = report(
            listOf(item(0, "/s/dir", "/dst/dir (1)", RetryRules.DONE, dir = true, res = RetryRules.RES_RENAMED, complete = false, walked = true, unfinished = 1)),
            listOf(item(0, "/s/dir/stuck", "/dst/dir (1)/stuck", RetryRules.FAILED, topLevel = false, srcState = 2, dstState = 1)),
            policy = 16,
        )
        val p = plan(s, r)
        assertEquals(1, p.retry.size)
        assertArrayEquals(loc("/s/dir/stuck"), p.retry[0].source)
        assertArrayEquals(b("/dst/dir (1)/stuck"), p.retry[0].target)
        assertFalse(p.retry[0].replace)
        assertEquals(16, p.policy)
        assertEquals(listOf("/s/dir"), p.prune.map { String(RetryRules.pathOf(it)!!.bytes) })
    }

    /** The reviewer's data-loss case: Merge, Skip on a.txt, Replace all on b.txt, one child folder failed. */
    @Test fun a_move_retry_never_resends_the_folder_nor_what_the_user_skipped() {
        val s = spec(true, "/s/dir" to true)
        val r = report(
            listOf(item(0, "/s/dir", "/dst/dir", RetryRules.DONE, dir = true, res = RetryRules.RES_EXISTING, complete = false, walked = true, unfinished = 2)),
            listOf(
                item(0, "/s/dir/a.txt", "/dst/dir/a.txt", RetryRules.SKIPPED, topLevel = false, why = RetryRules.WHY_CONFLICT, res = RetryRules.RES_PLANNED),
                item(0, "/s/dir/locked", "/dst/dir/locked", RetryRules.FAILED, dir = true, topLevel = false, srcState = 2, dstState = 1),
            ),
            policy = RetryRules.POLICY_REPLACE_ALL,
        )
        val p = plan(s, r)
        assertEquals(listOf("dir/locked/"), p.retry.map { it.label })
        assertArrayEquals(loc("/s/dir/locked"), p.retry[0].source)
        assertArrayEquals(b("/dst/dir/locked"), p.retry[0].target)
        assertFalse(p.retry.any { RetryRules.pathOf(it.source)!!.display == "/s/dir" })
        assertEquals("a whole folder never carries Replace all", 0, p.policy and RetryRules.POLICY_REPLACE_ALL)
        assertEquals(1, p.yourSkips)
        assertEquals(listOf("/s/dir"), p.prune.map { RetryRules.pathOf(it)!!.display })
    }

    @Test fun a_move_whose_only_unfinished_items_are_skips_is_not_offered() {
        val s = spec(true, "/s/dir" to true)
        val r = report(
            listOf(item(0, "/s/dir", "/dst/dir", RetryRules.DONE, dir = true, res = RetryRules.RES_EXISTING, complete = false, walked = true, unfinished = 1)),
            listOf(item(0, "/s/dir/a.txt", "/dst/dir/a.txt", RetryRules.SKIPPED, topLevel = false, why = RetryRules.WHY_CONFLICT, res = RetryRules.RES_PLANNED)),
            policy = RetryRules.POLICY_REPLACE_ALL,
        )
        val p = plan(s, r)
        assertTrue(p.isEmpty)
        assertTrue(p.prune.isEmpty())
        assertEquals(1, p.yourSkips)
    }

    @Test fun a_move_with_a_cut_child_list_is_never_retried() {
        val s = spec(true, "/s/big" to true)
        val r = report(
            listOf(item(0, "/s/big", "/dst/big", RetryRules.DONE, dir = true, complete = false, walked = true, unfinished = 2)),
            listOf(
                item(0, "/s/big/a", "/dst/big/a", RetryRules.FAILED, topLevel = false, srcState = 2),
                item(0, "/s/big/b", "/dst/big/b", RetryRules.FAILED, topLevel = false, srcState = 2),
            ),
            truncated = true,
        )
        val p = plan(s, r)
        assertTrue(p.retry.isEmpty())
        assertTrue(p.prune.isEmpty())
        assertEquals(listOf("big/"), p.byHand)
    }

    @Test fun nested_children_prune_their_source_folders_deepest_first() {
        val s = spec(true, "/s/dir" to true)
        val r = report(
            listOf(item(0, "/s/dir", "/dst/dir", RetryRules.DONE, dir = true, complete = false, walked = true, unfinished = 2)),
            listOf(
                item(0, "/s/dir/x/y/f", "/dst/dir/x/y/f", RetryRules.FAILED, topLevel = false, srcState = 2),
                item(0, "/s/dir/z", "/dst/dir/z", RetryRules.NOT_STARTED, dir = null, topLevel = false, res = RetryRules.RES_PLANNED),
            ),
            policy = RetryRules.POLICY_REPLACE_ALL or 2,
        )
        val p = plan(s, r)
        assertEquals(2, p.retry.size)
        assertEquals(listOf("/s/dir/x/y", "/s/dir/x", "/s/dir"), p.prune.map { RetryRules.pathOf(it)!!.display })
        assertEquals("z may be a folder: Replace all dropped, Skip all kept", 2, p.policy)
    }

    @Test fun an_emptied_subfolder_whose_removal_was_cancelled_is_only_pruned() {
        val s = spec(true, "/s/dir" to true)
        val r = report(
            listOf(item(0, "/s/dir", "/dst/dir", RetryRules.CANCELLED, dir = true, complete = false, walked = true, unfinished = 2, dstState = 2)),
            listOf(
                item(0, "/s/dir/sub", "/dst/dir/sub", RetryRules.CANCELLED, dir = true, topLevel = false, walked = true, dstState = 2),
                item(0, "/s/dir/z", "/dst/dir/z", RetryRules.NOT_STARTED, dir = null, topLevel = false, res = RetryRules.RES_PLANNED),
            ),
        )
        val p = plan(s, r)
        assertEquals(listOf("dir/z"), p.retry.map { it.label })
        assertEquals(listOf("/s/dir/sub", "/s/dir"), p.prune.map { RetryRules.pathOf(it)!!.display })
    }

    @Test fun a_folder_loop_is_never_retried() {
        val loopItem = Item(
            0, RetryRules.FAILED, 0, RetryRules.RES_NEW,
            RetryRules.ITEM_KIND_KNOWN or RetryRules.ITEM_IS_DIR or RetryRules.ITEM_HAS_DST,
            2, 1, RetryRules.ERR_LOOP, 0, b("/s/top/mid/again"), b("/dst/top/mid/again"), "loop",
        )
        for (move in listOf(false, true)) {
            val s = spec(move, "/s/top" to true)
            val r = report(
                listOf(item(0, "/s/top", "/dst/top", RetryRules.DONE, dir = true, complete = false, walked = true, unfinished = 1)),
                listOf(loopItem),
            )
            val p = plan(s, r)
            assertTrue(p.retry.isEmpty())
            assertTrue(p.prune.isEmpty())
            assertEquals(listOf("top/mid/again/"), p.loops)
            assertFalse("the loop is listed", p.isEmpty)
        }
    }

    @Test fun a_move_copied_with_its_source_kept_is_never_retried_nor_overwritten() {
        // S1: the copy is complete (even one the user had said Replace for);
        // the source could not be checked.  No retry item, listed instead.
        val s = spec(true, "/s/big.iso" to false, "/s/dir" to true)
        val r = report(
            listOf(
                item(0, "/s/big.iso", "/dst/big.iso", RetryRules.COPIED_SOURCE_KEPT, res = RetryRules.RES_EXISTING, srcState = 2, dstState = 2),
                item(1, "/s/dir", "/dst/dir", RetryRules.DONE, dir = true, complete = false, walked = true, unfinished = 1, srcState = 2, dstState = 2),
            ),
            listOf(item(1, "/s/dir/a.mkv", "/dst/dir/a.mkv", RetryRules.COPIED_SOURCE_KEPT, topLevel = false, srcState = 2, dstState = 2)),
        )
        val p = plan(s, r)
        assertTrue(p.retry.isEmpty())
        assertTrue("a source folder still holding the kept source is never pruned", p.prune.isEmpty())
        assertEquals(listOf("big.iso", "dir/a.mkv"), p.copiedSourceKept)
        assertFalse(p.isEmpty)
    }

    @Test fun a_file_at_the_destination_is_never_replaced_silently_just_because_it_is_there() {
        // The move copied, then could not delete the source: a NEW copy sits at
        // the destination.  The retry asks about it (no pre-answered Replace).
        val s = spec(true, "/s/m.txt" to false)
        val there = plan(s, report(listOf(item(0, "/s/m.txt", "/dst/m.txt", RetryRules.FAILED, res = RetryRules.RES_NEW, srcState = 2, dstState = 2))))
        assertFalse(there.retry.single().replace)
        // A renamed one (`m (1).txt`) likewise.
        val renamed = plan(s, report(listOf(item(0, "/s/m.txt", "/dst/m (1).txt", RetryRules.FAILED, res = RetryRules.RES_RENAMED, srcState = 2, dstState = 2))))
        assertFalse(renamed.retry.single().replace)
        // Unknown presence (after a cancel): retried, never "gone", nothing pre-answered.
        val unknown = plan(s, report(listOf(item(0, "/s/m.txt", "/dst/m.txt", RetryRules.CANCELLED, res = RetryRules.RES_NEW))))
        assertEquals(listOf("m.txt"), unknown.retry.map { it.label })
        assertFalse(unknown.retry.single().replace)
        assertTrue(unknown.gone.isEmpty())
        // A folder the first run created and saw: merged into; unseen: asked.
        val d = spec(false, "/s/top" to true)
        fun dirPlan(dstState: Int) = plan(
            d,
            report(
                listOf(item(0, "/s/top", "/dst/top", RetryRules.DONE, dir = true, complete = false, walked = true, unfinished = 1)),
                listOf(item(0, "/s/top/shut", "/dst/top/shut", RetryRules.FAILED, dir = true, topLevel = false, srcState = 2, dstState = dstState)),
            ),
        ).retry.single().replace
        assertTrue(dirPlan(2))
        assertFalse(dirPlan(0))
    }

    @Test fun a_retry_passes_the_same_gate_as_a_first_submit() {
        val root = RetryRules.Spec(
            true, listOf(PathBytes.rootLocationOf(PathBytes.of("/system/app/x"))), listOf(false),
            PathBytes.rootLocationOf(PathBytes.of("/system/priv-app")), PathBytes.of("/system/priv-app"),
        )
        val r = report(listOf(item(0, "/system/app/x", "/system/priv-app/x", RetryRules.FAILED, srcState = 2, dstState = 1)))
        val p = plan(root, r)
        val sources = RetryRules.gateSources(p)
        assertEquals(1, sources.size)
        assertEquals("a root source stays root", 2, sources[0].kind)
        assertEquals("/system/app/x", sources[0].displayPath)
        // The move's sources get the strong dialogs a first move gets.
        val steps = dev.blazer.files.logic.DeleteConfirm.plan(1, 2, sources, "/data/data/dev.blazer.files")
        assertTrue(steps.size >= 2)
        val dest = RetryRules.gateDestination(root)
        assertTrue(dest.isRoot)
        assertEquals("/system/priv-app", dest.path.display)
        assertTrue(dev.blazer.files.logic.PathDanger.hardBlocked(dest.path.display, "/data/data/dev.blazer.files"))
    }

    @Test fun a_copy_never_prunes() {
        val s = spec(false, "/s/dir" to true)
        val r = report(
            listOf(item(0, "/s/dir", "/dst/dir", RetryRules.DONE, dir = true, complete = false, walked = true, unfinished = 1)),
            listOf(item(0, "/s/dir/x/f", "/dst/dir/x/f", RetryRules.FAILED, topLevel = false, srcState = 2)),
        )
        assertTrue(plan(s, r).prune.isEmpty())
    }

    @Test fun a_move_that_failed_between_copy_and_delete_replaces_its_own_copy() {
        val s = spec(true, "/s/m.txt" to false)
        val r = report(listOf(item(0, "/s/m.txt", "/dst/m.txt", RetryRules.FAILED, res = RetryRules.RES_EXISTING, srcState = 2, dstState = 2)))
        val p = plan(s, r)
        assertTrue(p.retry.single().replace)
        // Source gone: nothing to move, listed, not retried.
        val gone = plan(s, report(listOf(item(0, "/s/m.txt", "/dst/m.txt", RetryRules.FAILED, srcState = 1, dstState = 1))))
        assertTrue(gone.retry.isEmpty())
        assertEquals(listOf("m.txt"), gone.gone)
    }

    @Test fun a_folder_whose_children_were_never_read_is_copied_again_into_its_own_destination() {
        val s = spec(false, "/s/top" to true)
        val r = report(
            listOf(item(0, "/s/top", "/dst/top", RetryRules.DONE, dir = true, complete = false, walked = true, unfinished = 1)),
            listOf(item(0, "/s/top/shut", "/dst/top/shut", RetryRules.FAILED, dir = true, topLevel = false, srcState = 2, dstState = 2)),
        )
        val p = plan(s, r)
        assertEquals("top/shut/", p.retry.single().label)
        assertTrue("merge into the folder the first run created", p.retry.single().replace)
        assertTrue(p.retry.single().isDir)
    }

    @Test fun a_child_list_cut_at_the_cap_lists_that_folder_by_hand_only() {
        val s = spec(false, "/s/big" to true, "/s/f" to false)
        val r = report(
            listOf(
                item(0, "/s/big", "/dst/big", RetryRules.DONE, dir = true, complete = false, walked = true, unfinished = 12_000),
                item(1, "/s/f", "/dst/f", RetryRules.FAILED, srcState = 2, dstState = 1),
            ),
            List(3) { item(0, "/s/big/c$it", "/dst/big/c$it", RetryRules.FAILED, topLevel = false) },
            truncated = true,
        )
        val p = plan(s, r)
        assertEquals(listOf("big/"), p.byHand)
        assertEquals(listOf("f"), p.retry.map { it.label })
    }

    @Test fun skips_and_items_already_there_are_not_retried() {
        val s = spec(false, "/s/a" to false, "/s/b" to false, "/s/c" to true)
        val r = report(
            listOf(
                item(0, "/s/a", "/dst/a", RetryRules.SKIPPED, why = RetryRules.WHY_CONFLICT, res = RetryRules.RES_PLANNED),
                item(1, "/s/b", "/dst/b", RetryRules.SKIPPED, why = RetryRules.WHY_ALREADY_THERE, complete = true),
                item(2, "/s/c", "/dst/c", RetryRules.SKIPPED, dir = true, why = RetryRules.WHY_USER, res = RetryRules.RES_PLANNED),
            ),
        )
        val p = plan(s, r)
        assertTrue(p.isEmpty)
        assertEquals(2, p.yourSkips)
    }

    @Test fun a_forgotten_job_or_a_mismatched_report_cannot_tell() {
        val s = spec(false, "/s/a" to false)
        assertEquals(Outcome.CannotTell(RetryRules.LIST_UNKNOWN), RetryRules.plan(s, null))
        assertEquals(Outcome.CannotTell(RetryRules.LIST_UNKNOWN), RetryRules.plan(s, report(emptyList())))
        assertEquals(Outcome.CannotTell(RetryRules.LIST_UNKNOWN), RetryRules.plan(s, Report(0, 0, emptyList(), emptyList())))
    }

    @Test fun the_wire_record_decodes_and_garbage_does_not() {
        val out = ByteArrayOutputStream()
        fun u32(v: Int) = out.write(ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN).putInt(v).array())
        fun u64(v: Long) = out.write(ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN).putLong(v).array())
        fun blob(x: ByteArray) { u32(x.size); out.write(x) }
        u32(RetryRules.MAGIC)
        out.write(RetryRules.REPORT_RECORDED or RetryRules.REPORT_FINISHED)
        u32(5)
        u32(1)
        u32(1)
        // top
        u32(0); out.write(byteArrayOf(0, 0, 3, (RetryRules.ITEM_TOP_LEVEL or RetryRules.ITEM_KIND_KNOWN or RetryRules.ITEM_IS_DIR or RetryRules.ITEM_HAS_DST or RetryRules.ITEM_CHILDREN_WALKED).toByte(), 0, 0))
        u32(0); u64(1); blob(b("/s/d")); blob(b("/t/d (1)")); blob(ByteArray(0))
        // child
        u32(0); out.write(byteArrayOf(1, 0, 1, (RetryRules.ITEM_HAS_DST).toByte(), 2, 1))
        u32(13); u64(0); blob(b("/s/d/x")); blob(b("/t/d (1)/x")); blob(b("denied"))
        val bytes = out.toByteArray()
        val r = RetryRules.decode(bytes)!!
        assertTrue(r.recorded && r.finished && !r.truncated)
        assertEquals(5, r.policy)
        assertEquals(1, r.items.size)
        assertEquals(true, r.items[0].isDir)
        assertTrue(r.items[0].childrenWalked)
        assertEquals(1L, r.items[0].unfinished)
        assertEquals("/t/d (1)", String(r.items[0].dst!!))
        val c = r.descendants.single()
        assertNull(c.isDir)
        assertEquals(RetryRules.FAILED, c.outcome)
        assertEquals(13, c.errorCode)
        assertEquals("denied", c.message)
        assertEquals(2, c.srcState)
        assertNull(RetryRules.decode(bytes.copyOf(bytes.size - 1)))
        assertNull(RetryRules.decode(bytes + byteArrayOf(0)))
        assertNull(RetryRules.decode(null))
        assertNull(RetryRules.decode(byteArrayOf(1, 2, 3, 4, 5)))
    }

    @Test fun with_path_keeps_the_place_and_refuses_what_it_cannot_address() {
        assertArrayEquals(loc("/a/b"), RetryRules.withPath(loc("/x"), b("/a/b")))
        val net = PathBytes.netLocationOf("sftp://u@h:22", PathBytes.of("/home/x"))
        assertArrayEquals(PathBytes.netLocationOf("sftp://u@h:22", PathBytes.of("/home/y/z")), RetryRules.withPath(net, b("/home/y/z")))
        val arc = PathBytes.archiveLocationOf(loc("/a.zip"), PathBytes.of("/in"))
        assertArrayEquals(PathBytes.archiveLocationOf(loc("/a.zip"), PathBytes.of("/in/q")), RetryRules.withPath(arc, b("/in/q")))
        assertNull(RetryRules.withPath(byteArrayOf(9, 1), b("/a")))
        assertNull(RetryRules.withPath(loc("/x"), b("rel")))
    }

    @Test fun same_backend_and_path_of() {
        val a = PathBytes.netLocationOf("sftp://u@h:22", PathBytes.of("/a"))
        val c = PathBytes.netLocationOf("sftp://u@other:22", PathBytes.of("/a"))
        assertTrue(RetryRules.sameBackend(a, PathBytes.netLocationOf("sftp://u@h:22", PathBytes.of("/b"))))
        assertFalse(RetryRules.sameBackend(a, c))
        assertFalse(RetryRules.sameBackend(loc("/a"), PathBytes.rootLocationOf(PathBytes.of("/a"))))
        assertEquals("/a/b", RetryRules.pathOf(loc("/a/b"))!!.display)
        assertEquals("/home/x", RetryRules.pathOf(PathBytes.netLocationOf("sftp://u@h:22", PathBytes.of("/home/x")))!!.display)
        assertNull(RetryRules.pathOf(ByteArray(0)))
        assertNull(RetryRules.pathOf(byteArrayOf(3, 9)))
    }

    @Test fun a_spec_needs_one_isdir_per_source() {
        assertTrue(runCatching { RetryRules.Spec(false, listOf(loc("/a")), emptyList(), loc("/d"), PathBytes.of("/d")) }.isFailure)
    }

    @Test fun planned_size_record_decodes() {
        val buf = ByteBuffer.allocate(PlannedSize.RECORD_LEN).order(ByteOrder.LITTLE_ENDIAN)
        buf.put(PlannedSize.DONE.toByte()).put(1).putLong(12).putLong(3).putLong(5_000_000_000L).putLong(2)
        val p = PlannedSize.decode(buf.array())!!
        assertFalse(p.running)
        assertTrue(p.complete)
        assertEquals(12L, p.files)
        assertEquals(3L, p.dirs)
        assertEquals(5_000_000_000L, p.bytes)
        assertEquals(2L, p.unreadable)
        assertNull(PlannedSize.decode(ByteArray(10)))
        assertNull(PlannedSize.decode(null))
    }
}
