package dev.blazer.files

import dev.blazer.files.logic.NamePattern
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.PickSelectRules
import dev.blazer.files.logic.RowSelection
import dev.blazer.files.logic.Selection
import dev.blazer.files.wire.ListingModel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Fix round 1, finding 3: in the system picker, All / pattern / invert never
 * turn a one-file request into several files, nor tick a refused type.
 */
class PickSelectRulesTest {

    private class FakeRow(
        override val parentPath: PathBytes,
        name: String,
        private val dir: Boolean = false,
    ) : RowSelection {
        override val rawName: ByteArray = name.toByteArray()
        override fun isDir(): Boolean = dir
        override val listingModel: ListingModel? = null
        override val entryIndex: Int = -1
    }

    private val here = PathBytes.of("/sdcard/DCIM")
    private val rows = listOf(
        FakeRow(here, "a.jpg"),
        FakeRow(here, "b.pdf"),
        FakeRow(here, "c.apk"),
        FakeRow(here, "sub", dir = true),
    )

    /** The caller asked for images only. */
    private val imagesOnly: (RowSelection) -> Boolean = { r ->
        PickSelectRules.rowAllowed(r.isDir(), String(r.rawName).endsWith(".jpg"))
    }

    @Test
    fun bulkOnlyInTheBrowserOrAMultiSelectPicker() {
        assertTrue(PickSelectRules.bulkAllowed(picker = false, allowMultiple = false))
        assertTrue(PickSelectRules.bulkAllowed(picker = true, allowMultiple = true))
        assertFalse(PickSelectRules.bulkAllowed(picker = true, allowMultiple = false))
    }

    @Test
    fun allPatternAndInvertSkipRefusedTypes() {
        val all = Selection()
        all.selectAllIn(here, rows, null, 0, imagesOnly)
        assertEquals(2, all.size)
        assertTrue(all.contains(here, "a.jpg".toByteArray()))
        assertTrue(all.contains(here, "sub".toByteArray()))

        val pattern = Selection()
        assertEquals(2, pattern.selectMatchingIn(here, rows, null, 0, NamePattern.matcher("*"), imagesOnly))
        assertFalse(pattern.contains(here, "b.pdf".toByteArray()))

        val inv = Selection()
        inv.invertIn(here, rows, null, 0, imagesOnly)
        assertFalse(inv.contains(here, "b.pdf".toByteArray()))
        assertFalse(inv.contains(here, "c.apk".toByteArray()))
        assertEquals(2, inv.size)
    }

    @Test
    fun theBrowserStillTicksEverything() {
        val all = Selection()
        all.selectAllIn(here, rows, null, 0)
        assertEquals(4, all.size)
    }

    @Test
    fun confirmRefusesWhatTheCallerDidNotAskFor() {
        assertNull(PickSelectRules.resultProblem(false, listOf(true)))
        assertNull(PickSelectRules.resultProblem(true, listOf(true, true, true)))
        assertEquals("Pick one file", PickSelectRules.resultProblem(false, listOf(true, true)))
        assertTrue(PickSelectRules.resultProblem(true, listOf(true, false)) != null)
        assertTrue(PickSelectRules.resultProblem(false, listOf(false)) != null)
    }
}
