package dev.blazer.files

import dev.blazer.files.logic.GridRules
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.ThumbRules
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Round 5: the pane's grid view (columns, thumb bucket, label, mode key, ids). */
class GridRulesTest {

    @Test
    fun columnsFollowWidthAndTileSize() {
        // A 1280 px wide phone at 3.5 density, strip taken off: ~313 dp.
        val w = (313 * 3.5f).toInt()
        assertEquals(4, GridRules.spanCount(w, 3.5f, GridRules.SIZE_SMALL))
        assertEquals(3, GridRules.spanCount(w, 3.5f, GridRules.SIZE_MEDIUM))
        assertEquals(2, GridRules.spanCount(w, 3.5f, GridRules.SIZE_LARGE))
        // Larger tiles never mean more columns.
        for (size in 0..1) {
            assertTrue(GridRules.spanCount(w, 3.5f, size) >= GridRules.spanCount(w, 3.5f, size + 1))
        }
    }

    @Test
    fun columnsAreClampedAndSurviveBadInput() {
        assertEquals(GridRules.MIN_SPAN, GridRules.spanCount(100, 3.5f, GridRules.SIZE_LARGE))
        assertEquals(GridRules.MAX_SPAN, GridRules.spanCount(100_000, 1f, GridRules.SIZE_SMALL))
        assertEquals(3, GridRules.spanCount(0, 3.5f, 1))
        assertEquals(3, GridRules.spanCount(1000, 0f, 1))
        // An out-of-range size is clamped, not a crash.
        assertEquals(GridRules.spanCount(1000, 2f, 2), GridRules.spanCount(1000, 2f, 9))
        assertEquals(GridRules.spanCount(1000, 2f, 0), GridRules.spanCount(1000, 2f, -1))
    }

    @Test
    fun tilePxIsTheColumnWidth() {
        assertEquals(250, GridRules.tilePx(1000, 4))
        assertEquals(0, GridRules.tilePx(1000, 0))
    }

    @Test
    fun smallTilesUseTheSmallThumbnailBucket() {
        assertEquals(ThumbRules.SMALL, GridRules.thumbPx(150))
        assertEquals(ThumbRules.SMALL, GridRules.thumbPx(288))
        assertEquals(ThumbRules.LARGE, ThumbRules.bucket(GridRules.thumbPx(289)))
        assertEquals(ThumbRules.LARGE, ThumbRules.bucket(GridRules.thumbPx(520)))
    }

    @Test
    fun eachPaneAndThePickerHaveTheirOwnModeKey() {
        val keys = setOf(
            GridRules.modeKey(false, 0),
            GridRules.modeKey(false, 1),
            GridRules.modeKey(true, 0),
            GridRules.modeKey(true, 1),
        )
        assertEquals(4, keys.size)
        assertEquals(GridRules.modeKey(false, 1), GridRules.modeKey(false, 1))
    }

    @Test
    fun switchingStartsAtTheRootsOnlyWhenNoRootIsOpen() {
        assertTrue(GridRules.startsAtTop(0))
        assertFalse(GridRules.startsAtTop(1))
    }

    @Test
    fun backAtTheRootTilesLeavesAfterSearchAndTicks() {
        assertTrue(GridRules.backLeavesAtTop(atTop = true, searchOpen = false, hasSelection = false))
        assertFalse(GridRules.backLeavesAtTop(atTop = true, searchOpen = true, hasSelection = false))
        assertFalse(GridRules.backLeavesAtTop(atTop = true, searchOpen = false, hasSelection = true))
        assertFalse(GridRules.backLeavesAtTop(atTop = false, searchOpen = false, hasSelection = false))
    }

    @Test
    fun stableIdsDependOnParentAndName() {
        val a = GridRules.stableId("/a".toByteArray(), "b".toByteArray())
        assertEquals(a, GridRules.stableId("/a".toByteArray(), "b".toByteArray()))
        // The separator keeps "/a" + "bc" apart from "/ab" + "c".
        assertNotEquals(
            GridRules.stableId("/a".toByteArray(), "bc".toByteArray()),
            GridRules.stableId("/ab".toByteArray(), "c".toByteArray()),
        )
        assertNotEquals(a, GridRules.stableId("/a".toByteArray(), "c".toByteArray()))
        // Non-UTF-8 bytes are fine.
        val raw = byteArrayOf(0x64, 0xff.toByte())
        assertEquals(GridRules.stableId("/".toByteArray(), raw), GridRules.stableId("/".toByteArray(), raw.copyOf()))
    }

    @Test
    fun rootTilesGetTheIdTheAdapterUses() {
        // GridAdapter.getItemId calls rootTileId (id, favourite, label).
        val internal = GridRules.rootTileId("0|-1|-1|/storage/emulated/0", null, "Internal storage")
        assertEquals(internal, GridRules.rootTileId("0|-1|-1|/storage/emulated/0", null, "Internal storage"))
        // Device root and Root (uid 0) share `/`, not their ids.
        assertNotEquals(
            GridRules.rootTileId("0|-1|-1|/", null, "Device root"),
            GridRules.rootTileId("2|-1|-1|/", null, "Root (uid 0)"),
        )
        // Favourite tiles share the Favourites root's id: the favourite tells them apart.
        assertNotEquals(
            GridRules.rootTileId("fav", "0|/storage/emulated/0/DCIM", "DCIM"),
            GridRules.rootTileId("fav", "0|/storage/emulated/0/Music", "DCIM"),
        )
        assertNotEquals(GridRules.rootTileId("fav", null, "Favourites"), GridRules.rootTileId("fav", "", "Favourites|"))
    }

    @Test
    fun listToGridKeepsOnlyTheTicksOfTheShownFolder() {
        val cur = p("/s/a")
        val open = setOf(p("/s"), p("/s/a"), p("/s/b"))
        // List: every open folder's ticks are on screen.
        assertTrue(GridRules.ticksShownIn(p("/s/b"), grid = false, current = cur, expanded = open))
        assertTrue(GridRules.ticksShownIn(cur, grid = false, current = cur, expanded = open))
        assertFalse(GridRules.ticksShownIn(p("/t"), grid = false, current = cur, expanded = open))
        // Grid: only the shown folder's; the others are dropped.
        assertTrue(GridRules.ticksShownIn(cur, grid = true, current = cur, expanded = open))
        assertFalse(GridRules.ticksShownIn(p("/s/b"), grid = true, current = cur, expanded = open))
        assertFalse(GridRules.ticksShownIn(p("/s"), grid = true, current = cur, expanded = open))
        // Root tiles: no current folder, no ticks anywhere.
        for (f in open) assertFalse(GridRules.ticksShownIn(f, grid = true, current = null, expanded = open))
    }

    @Test
    fun aRestoredPaneStaysOnTheRootTiles() {
        assertTrue(GridRules.topAfterEarlyStart(restored = true, restoredTop = true))
        assertFalse(GridRules.topAfterEarlyStart(restored = true, restoredTop = false))
        assertFalse(GridRules.topAfterEarlyStart(restored = false, restoredTop = true))
    }

    /** A measure that accepts at most [max] characters (code points). */
    private fun upTo(max: Int): (String) -> Boolean = { it.codePointCount(0, it.length) <= max }

    @Test
    fun aNameThatFitsIsUnchanged() {
        assertEquals("photo.jpg", GridRules.middleEllipsis("photo.jpg", upTo(20)))
        assertEquals("", GridRules.middleEllipsis("", upTo(0)))
    }

    @Test
    fun aLongNameKeepsItsStartAndExtension() {
        val name = "IMG_20261216_123456789_HDR_night_mode.jpg"
        val out = GridRules.middleEllipsis(name, upTo(20))
        assertEquals(20, out.length)
        assertTrue(out, out.endsWith(".jpg"))
        assertTrue(out, out.startsWith("IMG_2026"))
        assertTrue(out, out.contains(GridRules.ELLIPSIS))
        // Using the whole budget: one more character would not fit.
        assertFalse(upTo(19)(out))
    }

    @Test
    fun aLongExtensionIsNotForcedWhole() {
        val name = "archive-of-everything.thisisnotanextension"
        val out = GridRules.middleEllipsis(name, upTo(12))
        assertTrue(out.length <= 12)
        assertTrue(out.startsWith("arch"))
    }

    @Test
    fun surrogatePairsAreNeverSplit() {
        val name = "😀😀😀😀😀😀😀😀😀😀😀😀.png"
        val out = GridRules.middleEllipsis(name, upTo(10))
        assertTrue(out.endsWith(".png"))
        // Every code point is whole: no lone surrogate anywhere.
        var i = 0
        while (i < out.length) {
            val c = out[i]
            if (Character.isHighSurrogate(c)) {
                assertTrue(i + 1 < out.length && Character.isLowSurrogate(out[i + 1]))
                i += 2
            } else {
                assertFalse(Character.isLowSurrogate(c))
                i++
            }
        }
        assertTrue(out.contains("😀"))
    }

    @Test
    fun nothingFitsStillGivesAShortLabel() {
        val out = GridRules.middleEllipsis("abcdefgh.txt", upTo(0))
        assertTrue(out.contains(GridRules.ELLIPSIS))
        assertTrue(out.length <= 3)
    }

    private fun p(s: String) = PathBytes.of(s)

    /** What the pane does on a grid navigation: open the target's path, then prune. */
    private fun navigate(expanded: Set<PathBytes>, to: PathBytes): Set<PathBytes> {
        val open = LinkedHashSet(expanded)
        var q: PathBytes? = to
        while (q != null) {
            open.add(q)
            q = q.parent
        }
        return GridRules.expandedInGrid(open, to)
    }

    @Test
    fun gridKeepsOnlyTheShownFolderAndItsAncestorsOpen() {
        val open = setOf(p("/s"), p("/s/a"), p("/s/a/b"), p("/s/x"), p("/s/ab"), p("/t"))
        assertEquals(setOf(p("/s"), p("/s/a"), p("/s/a/b")), GridRules.expandedInGrid(open, p("/s/a/b")))
        // Segment-aware: `/s/ab` is not an ancestor of `/s/a/b`.
        assertFalse(p("/s/ab") in GridRules.expandedInGrid(open, p("/s/a/b")))
        // Up: the folder just left closes.
        assertEquals(setOf(p("/s"), p("/s/a")), GridRules.expandedInGrid(open, p("/s/a")))
        // The root tiles: nothing is open.
        assertTrue(GridRules.expandedInGrid(open, null).isEmpty())
    }

    @Test
    fun enteringAndLeavingFortyFoldersLeavesOnlyThePath() {
        var open: Set<PathBytes> = setOf(p("/home"))
        val base = p("/home/me")
        open = navigate(open, base)
        for (i in 0 until 40) {
            open = navigate(open, base.child("d$i".toByteArray()))
            open = navigate(open, base) // Up
        }
        assertEquals(setOf(p("/"), p("/home"), base), open)
        // A sibling replaces the folder it was entered from.
        open = navigate(open, base.child("a".toByteArray()))
        open = navigate(open, base.child("b".toByteArray()))
        assertFalse(base.child("a".toByteArray()) in open)
        assertTrue(base.child("b".toByteArray()) in open)
    }

    @Test
    fun refreshInTheGridListsOnlyTheShownFolder() {
        val open = listOf(p("/s"), p("/s/a"), p("/s/a/b"))
        assertEquals(listOf(p("/s/a/b")), GridRules.relistTargets(true, p("/s/a/b"), open))
        assertTrue(GridRules.relistTargets(true, null, open).isEmpty())
        // The list: the current folder and every open one, each once.
        assertEquals(listOf(p("/s/a/b"), p("/s"), p("/s/a")), GridRules.relistTargets(false, p("/s/a/b"), open))
    }

    @Test
    fun theRootTilesHaveNoCurrentFolder() {
        val last = p("/storage/emulated/0")
        assertNull(GridRules.currentFolder(gridMode = true, gridTop = true, dir = last))
        assertEquals(last, GridRules.currentFolder(gridMode = true, gridTop = false, dir = last))
        // The list always has one (a stale top flag does not count there).
        assertEquals(last, GridRules.currentFolder(gridMode = false, gridTop = true, dir = last))
        // So on the root tiles nothing is open or listed again.
        val none = GridRules.currentFolder(gridMode = true, gridTop = true, dir = last)
        assertTrue(GridRules.expandedInGrid(setOf(p("/storage"), last), none).isEmpty())
        assertTrue(GridRules.relistTargets(true, none, listOf(last)).isEmpty())
    }

    /**
     * A label [cols] characters wide that wraps at the last space that fits
     * (else mid-word), as the tile's simple line breaking does; true when the
     * text takes at most [lines] lines.
     */
    private fun wraps(cols: Int, lines: Int): (String) -> Boolean = { text ->
        var n = 0
        var rest = text
        while (rest.isNotEmpty()) {
            n++
            if (rest.length <= cols) break
            val space = rest.lastIndexOf(' ', cols)
            rest = rest.substring(if (space <= 0) cols else space + 1)
        }
        n <= lines
    }

    @Test
    fun aNameWithSpacesKeepsItsExtensionInTwoWrappedLines() {
        val fits = wraps(cols = 12, lines = 2)
        for (name in listOf(
            "Summer holiday in the mountains with friends.jpeg",
            "a b c d e f g h i j k l m n o p q r s t.pdf",
            "Scan 2026 12 16 contract signed final version.pdf",
        )) {
            val out = GridRules.middleEllipsis(name, fits)
            assertTrue(out, fits(out))
            assertTrue(out, out.contains(GridRules.ELLIPSIS))
            assertTrue(out, out.endsWith(name.substring(name.lastIndexOf('.'))))
            assertTrue(out, out.startsWith(name.substring(0, 1)))
        }
        // A short name with spaces is left alone.
        assertEquals("my photo.jpg", GridRules.middleEllipsis("my photo.jpg", fits))
    }
}
