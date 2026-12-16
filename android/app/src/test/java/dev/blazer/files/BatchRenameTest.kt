package dev.blazer.files

import dev.blazer.files.logic.BatchRename
import dev.blazer.files.logic.BatchRename.Item
import dev.blazer.files.logic.BatchRename.Problem
import dev.blazer.files.logic.BatchRename.Spec
import dev.blazer.files.logic.PaneLocation
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Batch / regex rename (round 4): the pure preview rule. */
class BatchRenameTest {

    private fun files(vararg n: String) = n.map { Item(it, false) }

    private fun preview(
        spec: Spec,
        items: List<Item>,
        existing: Collection<String> = items.map { it.name },
        ci: Boolean = false,
    ): BatchRename.Result.Preview {
        val r = BatchRename.preview(spec, items, existing, ci)
        assertTrue("expected a preview, got $r", r is BatchRename.Result.Preview)
        return r as BatchRename.Result.Preview
    }

    @Test fun placeholders_name_ext_and_padded_counter() {
        val p = preview(Spec("holiday_{n}{ext}", start = 7, pad = 3), files("IMG_1.JPG", "IMG_2.jpeg", "notes"))
        assertEquals(listOf("holiday_007.JPG", "holiday_008.jpeg", "holiday_009"), p.lines.map { it.new })
        assertFalse(p.blocked)
        assertEquals(3, p.changes.size)
        val q = preview(Spec("{name} - copy{ext}"), files("a.tar.gz"))
        assertEquals("a.tar - copy.gz", q.lines[0].new)
    }

    @Test fun ext_rules_for_folders_dot_files_and_trailing_dots() {
        assertEquals("photos.2024" to "", BatchRename.splitExt("photos.2024", isDir = true))
        assertEquals(".bashrc" to "", BatchRename.splitExt(".bashrc", isDir = false))
        assertEquals("x." to "", BatchRename.splitExt("x.", isDir = false))
        assertEquals("x" to ".txt", BatchRename.splitExt("x.txt", isDir = false))
        assertEquals("-3", BatchRename.counter(Spec(start = -3), 0))
        assertEquals("0010", BatchRename.counter(Spec(start = 1, pad = 4), 9))
    }

    @Test fun plain_find_replace_runs_on_the_whole_name_first() {
        val p = preview(Spec(find = "IMG_", replace = "trip-"), files("IMG_1.jpg", "DSC_2.jpg"))
        assertEquals("trip-1.jpg", p.lines[0].new)
        // Unchanged is shown, not sent, and does not block.
        assertEquals(Problem.UNCHANGED, p.lines[1].problem)
        assertFalse(p.blocked)
        assertEquals(1, p.changes.size)
        // Plain text is literal: regex characters mean themselves.
        val q = preview(Spec(find = "(1)", replace = ""), files("a (1).txt"))
        assertEquals("a .txt", q.lines[0].new)
    }

    @Test fun regex_with_groups_and_bad_input_messages() {
        val p = preview(Spec(find = "^(\\d{4})-(\\d\\d)", replace = "$2.$1", regex = true), files("2024-05 beach.jpg"))
        assertEquals("05.2024 beach.jpg", p.lines[0].new)
        assertTrue(BatchRename.preview(Spec(find = "(", regex = true), files("a"), listOf("a"), false) is BatchRename.Result.BadInput)
        assertTrue(BatchRename.preview(Spec(find = "a", replace = "$3", regex = true), files("a"), listOf("a"), false) is BatchRename.Result.BadInput)
        assertTrue(BatchRename.preview(Spec("{nam}{ext}"), files("a"), listOf("a"), false) is BatchRename.Result.BadInput)
        assertTrue(BatchRename.preview(Spec(""), files("a"), listOf("a"), false) is BatchRename.Result.BadInput)
    }

    @Test fun a_regex_past_its_budget_is_stopped_by_the_watchdog() {
        // A long name, so the match reads past the watchdog's check interval.
        val evil = "a".repeat(3000) + "!"
        // A fake clock that is past the 1 s budget from the second reading
        // on: the watchdog must end the match (deterministic, no real hang).
        var calls = 0
        val clock = { if (calls++ == 0) 0L else 10_000L }
        val r = BatchRename.preview(Spec(find = "a", replace = "x", regex = true), files(evil), listOf(evil), false, clock)
        assertTrue(r is BatchRename.Result.BadInput)
        // A recursion-heavy pattern on a long name ends as a message, never a crash.
        calls = 0
        val deep = BatchRename.preview(Spec(find = "(a|aa)+$", replace = "x", regex = true), files(evil), listOf(evil), false, clock)
        assertTrue(deep is BatchRename.Result.BadInput)
        // A real catastrophic pattern with the real clock ends within the budget.
        val t0 = System.currentTimeMillis()
        val shortEvil = "a".repeat(30) + "!"
        val real = BatchRename.preview(Spec(find = "(a|aa)+$", replace = "x", regex = true), files(shortEvil), listOf(shortEvil), false)
        assertTrue(System.currentTimeMillis() - t0 < 5_000)
        assertTrue(real is BatchRename.Result.BadInput || real is BatchRename.Result.Preview)
        // An ordinary pattern under the same fake clock is not stopped (short reads).
        calls = 0
        assertTrue(BatchRename.preview(Spec(find = "a", replace = "b", regex = true), files("a.txt"), listOf("a.txt"), false, clock) is BatchRename.Result.Preview)
    }

    @Test fun collisions_in_the_batch_and_with_the_folder_block_ok() {
        // Two items get the same name.
        val p = preview(Spec("same{ext}"), files("a.jpg", "b.jpg", "c.png"))
        assertEquals(Problem.DUPLICATE_IN_BATCH, p.lines[0].problem)
        assertEquals(Problem.DUPLICATE_IN_BATCH, p.lines[1].problem)
        assertNull(p.lines[2].problem)
        assertTrue(p.blocked)
        // An existing entry outside the batch.
        val q = preview(Spec("{name}_x{ext}"), files("a.jpg", "b.jpg"), listOf("a.jpg", "b.jpg", "a_x.jpg"))
        assertEquals(Problem.EXISTS, q.lines[0].problem)
        assertNull(q.lines[1].problem)
        // Another batch item's OLD name is still taken (renames run in order).
        val r = preview(Spec(find = "1", replace = "2"), files("f1.txt", "f2.txt"))
        assertEquals(Problem.EXISTS, r.lines[0].problem)
        // Invalid results block.
        val s = preview(Spec("{name}/x"), files("a"))
        assertEquals(Problem.INVALID, s.lines[0].problem)
        val t = preview(Spec(" {name}"), files("a"))
        assertEquals(Problem.INVALID, t.lines[0].problem)
    }

    @Test fun case_insensitive_on_phone_storage_but_own_case_change_allowed() {
        // On /sdcard "A.JPG" and "a.jpg" are one name.
        val p = preview(Spec(find = "b", replace = "A"), files("b.jpg"), listOf("b.jpg", "a.JPG"), ci = true)
        assertEquals(Problem.EXISTS, p.lines[0].problem)
        val q = preview(Spec(find = "b", replace = "A"), files("b.jpg"), listOf("b.jpg", "a.JPG"), ci = false)
        assertNull(q.lines[0].problem)
        // Case change of the item itself is a real rename, not a collision.
        val r = preview(Spec(find = "JPG", replace = "jpg"), files("x.JPG"), listOf("x.JPG"), ci = true)
        assertNull(r.lines[0].problem)
        assertEquals("x.jpg", r.lines[0].new)
        // Two items folding to one name collide in the batch.
        val s = preview(Spec("Pic{ext}"), files("a.jpg", "b.JPG"), ci = true)
        assertTrue(s.lines.all { it.problem == Problem.DUPLICATE_IN_BATCH })
        // Which folders count as case-insensitive.
        assertTrue(BatchRename.caseInsensitiveFolder(PaneLocation.KIND_LOCAL, "/storage/emulated/0/DCIM"))
        assertTrue(BatchRename.caseInsensitiveFolder(PaneLocation.KIND_LOCAL, "/sdcard"))
        assertTrue(BatchRename.caseInsensitiveFolder(PaneLocation.KIND_ROOT, "/data/media/0/x"))
        assertFalse(BatchRename.caseInsensitiveFolder(PaneLocation.KIND_ROOT, "/data/local/tmp"))
        assertFalse(BatchRename.caseInsensitiveFolder(PaneLocation.KIND_NET, "/storage/x"))
    }
}
