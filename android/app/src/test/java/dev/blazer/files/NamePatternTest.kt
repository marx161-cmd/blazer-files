package dev.blazer.files

import dev.blazer.files.logic.NamePattern
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.RowSelection
import dev.blazer.files.logic.Selection
import dev.blazer.files.wire.BytesKey
import dev.blazer.files.wire.ListingModel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Round 1: select by pattern and invert selection. */
class NamePatternTest {

    @Test
    fun wildcardsMatchTheWholeNameInAnyCase() {
        assertTrue(NamePattern.matches("*.jpg", "a.JPG"))
        assertTrue(NamePattern.matches("*.JPG", "photo.jpg"))
        assertFalse(NamePattern.matches("*.jpg", "a.jpg.txt"))
        assertTrue(NamePattern.matches("IMG_202?_*", "img_2026_0001.heic"))
        assertFalse(NamePattern.matches("IMG_202?_*", "IMG_20261_x"))
        assertTrue(NamePattern.matches("?", "x"))
        assertFalse(NamePattern.matches("?", ""))
        assertFalse(NamePattern.matches("?", "xy"))
        assertTrue(NamePattern.matches("*", ""))
        assertTrue(NamePattern.matches("a*b*c", "aXXbYYc"))
        assertFalse(NamePattern.matches("a*b*c", "aXXbYY"))
        assertTrue(NamePattern.matches("**a**", "bab"))
    }

    @Test
    fun withoutWildcardsItIsASubstring() {
        assertTrue(NamePattern.matches("holiday", "Holiday 2026.mp4"))
        assertFalse(NamePattern.matches("holiday", "work.mp4"))
        // Blank never selects anything.
        assertFalse(NamePattern.matches("", "a"))
        assertFalse(NamePattern.matches("   ", "a"))
    }

    @Test
    fun questionMarkIsOneCodePoint() {
        // U+1F600 is two UTF-16 units but one character for the user.
        assertTrue(NamePattern.matches("?.png", "\uD83D\uDE00.png"))
        assertFalse(NamePattern.matches("??.png", "\uD83D\uDE00.png"))
        assertTrue(NamePattern.matches("a?b", "a\uD83D\uDE00b"))
        assertTrue(NamePattern.matches("*\uD83D\uDE00*", "x\uD83D\uDE00y"))
    }

    @Test
    fun spacesTypedInThePatternCount() {
        assertTrue(NamePattern.matches("a b", "xa by"))
        assertFalse(NamePattern.matches("a b", "ab"))
        // Leading / trailing spaces are part of the pattern, not trimmed away.
        assertFalse(NamePattern.matches(" 2", "2026.jpg"))
        assertTrue(NamePattern.matches(" 2", "IMG 2026.jpg"))
        assertFalse(NamePattern.matches("*.jpg ", "a.jpg"))
        assertTrue(NamePattern.matches("*.jpg ", "a.jpg "))
        // Only a whitespace-only pattern is empty.
        assertFalse(NamePattern.matches(" \t ", " \t "))
    }

    @Test
    fun manyStarsStayFast() {
        val name = "a".repeat(5000)
        val pattern = "*a".repeat(40) + "*b"
        val t0 = System.nanoTime()
        assertFalse(NamePattern.globMatches(pattern, name))
        assertTrue("took too long", System.nanoTime() - t0 < 2_000_000_000L)
    }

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
    private val other = PathBytes.of("/sdcard/Other")
    private val rows = listOf(
        FakeRow(here, "a.jpg"),
        FakeRow(here, "b.JPG"),
        FakeRow(here, "c.png"),
        FakeRow(here, "sub", dir = true),
        FakeRow(other, "d.jpg"),
    )

    @Test
    fun patternTicksOnlyVisibleRowsOfTheFolder() {
        val sel = Selection()
        val visible = setOf("a.jpg", "b.JPG", "c.png", "sub").map { BytesKey(it.toByteArray()) }.toSet()
        assertEquals(2, sel.selectMatchingIn(here, rows, visible, 0, NamePattern.matcher("*.jpg")))
        assertTrue(sel.contains(here, "a.jpg".toByteArray()))
        assertTrue(sel.contains(here, "b.JPG".toByteArray()))
        assertFalse(sel.contains(other, "d.jpg".toByteArray()))
        // A hidden (not visible) row is never ticked.
        val onlyA = setOf(BytesKey("a.jpg".toByteArray()))
        val sel2 = Selection()
        assertEquals(1, sel2.selectMatchingIn(here, rows, onlyA, 0, NamePattern.matcher("*")))
    }

    @Test
    fun invertFlipsOnlyTheCurrentFolder() {
        val sel = Selection()
        sel.selectMatchingIn(here, rows, null, 0, NamePattern.matcher("a.jpg"))
        sel.selectMatchingIn(other, rows, null, 0, NamePattern.matcher("*"))
        sel.invertIn(here, rows, null, 0)
        assertFalse(sel.contains(here, "a.jpg".toByteArray()))
        assertTrue(sel.contains(here, "b.JPG".toByteArray()))
        assertTrue(sel.contains(here, "c.png".toByteArray()))
        assertTrue(sel.contains(here, "sub".toByteArray()))
        assertTrue(sel.contains(other, "d.jpg".toByteArray()))
        assertEquals(4, sel.size)
    }

    @Test fun the_dialog_names_the_current_folder() {
        assertEquals("scripts", NamePattern.folderLabel(PathBytes.of("/storage/emulated/0/scripts")))
        assertEquals("0", NamePattern.folderLabel(PathBytes.of("/storage/emulated/0")))
        assertEquals("/", NamePattern.folderLabel(PathBytes.ROOT))
    }
}
