package dev.blazer.files

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.PathKey
import dev.blazer.files.logic.RangeSelect
import dev.blazer.files.logic.RowSelection
import dev.blazer.files.wire.ListingModel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test

/** Range ticking: same folder, visible rows only (round 3, MISSING §1). */
class RangeSelectTest {

    private class R(parent: String, name: String, val dir: Boolean = false, val root: Boolean = false) : RowSelection {
        override val parentPath: PathBytes = PathBytes.of(parent)
        override val rawName: ByteArray = if (root) ByteArray(0) else name.toByteArray()
        override fun isDir(): Boolean = dir
        override val listingModel: ListingModel? = null
        override val entryIndex: Int = -1
    }

    // A root row, folder /a with a, b, sub/ (expanded: x, y), c, d, then another root row.
    private val rows: List<R> = listOf(
        R("/", "", dir = true, root = true),
        R("/a", "a1"),
        R("/a", "a2"),
        R("/a", "sub", dir = true),
        R("/a/sub", "x"),
        R("/a/sub", "y"),
        R("/a", "a3"),
        R("/a", "a4"),
        R("/", "", dir = true, root = true),
    )
    private val isEntry: (Int) -> Boolean = { i -> !rows[i].let { it.rawName.isEmpty() } }
    private fun key(parent: String, name: String) = PathKey(PathBytes.of(parent), name.toByteArray())

    @Test fun ticks_the_same_folder_between_anchor_and_target_skipping_a_subfolder() {
        val r = RangeSelect.between(rows, key("/a", "a1"), 7, isEntry) as RangeSelect.Result.Tick
        assertEquals(listOf(1, 2, 3, 6, 7), r.indices)
    }

    @Test fun works_upwards_too() {
        val r = RangeSelect.between(rows, key("/a", "a4"), 2, isEntry) as RangeSelect.Result.Tick
        assertEquals(listOf(2, 3, 6, 7), r.indices)
    }

    @Test fun inside_the_subfolder_only_its_rows() {
        val r = RangeSelect.between(rows, key("/a/sub", "x"), 5, isEntry) as RangeSelect.Result.Tick
        assertEquals(listOf(4, 5), r.indices)
    }

    @Test fun an_anchor_in_another_folder_is_refused() {
        assertSame(RangeSelect.Result.OtherFolder, RangeSelect.between(rows, key("/a/sub", "x"), 7, isEntry))
    }

    @Test fun no_anchor_or_an_anchor_off_screen_is_refused() {
        assertSame(RangeSelect.Result.NoAnchor, RangeSelect.between(rows, null, 7, isEntry))
        assertSame(RangeSelect.Result.NoAnchor, RangeSelect.between(rows, key("/a", "gone"), 7, isEntry))
        assertSame(RangeSelect.Result.NoAnchor, RangeSelect.between(rows, key("/a", "a1"), 99, isEntry))
    }

    @Test fun a_filter_keeps_rows_a_picker_may_not_return_out() {
        // e.g. a picker for images: a3 is not one.
        val picker: (Int) -> Boolean = { i -> isEntry(i) && rows[i].rawName.decodeToString() != "a3" }
        val r = RangeSelect.between(rows, key("/a", "a1"), 7, picker) as RangeSelect.Result.Tick
        assertTrue(6 !in r.indices)
        assertEquals(listOf(1, 2, 3, 7), r.indices)
    }
}
