package dev.blazer.files

import dev.blazer.files.logic.BackRules
import dev.blazer.files.logic.BackRules.Step
import dev.blazer.files.logic.PathBytes
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Test

/** Round 1: the order of the system Back in the browser. */
class BackRulesTest {

    private fun next(
        dest: Boolean = false,
        search: Boolean = false,
        sel: Boolean = false,
        atRoot: Boolean = false,
        rootOpen: Boolean = false,
        parent: Boolean = true,
    ) = BackRules.next(dest, search, sel, atRoot, rootOpen, parent)

    @Test
    fun orderIsDestinationSearchSelectionTree() {
        assertEquals(Step.CANCEL_DESTINATION, next(dest = true, search = true, sel = true))
        assertEquals(Step.CLOSE_SEARCH, next(search = true, sel = true))
        assertEquals(Step.CLEAR_SELECTION, next(sel = true, atRoot = true, rootOpen = true))
        assertEquals(Step.UP, next())
    }

    @Test
    fun rootRowCollapsesThenLeaves() {
        assertEquals(Step.COLLAPSE_ROOT, next(atRoot = true, rootOpen = true))
        assertEquals(Step.LEAVE, next(atRoot = true, rootOpen = false))
        assertEquals(Step.LEAVE, next(parent = false))
    }

    private fun p(s: String) = PathBytes.of(s)

    /**
     * Fix round 1, finding 5: a root row closed by a tap while the current
     * folder is deep inside it.  The current folder becomes the root, so the
     * next Back leaves instead of walking up (and re-opening) the closed tree.
     */
    @Test
    fun collapsingARootMovesTheCurrentFolderToIt() {
        val root = p("/storage/emulated/0")
        val deep = p("/storage/emulated/0/DCIM/Camera")
        val now = BackRules.currentAfterRootCollapse(deep, root, root)
        assertEquals(root, now)
        // Back at a closed root row: leave, never UP into the hidden tree.
        val atRoot = now == root
        assertEquals(Step.LEAVE, next(atRoot = atRoot, rootOpen = false, parent = now.parent != null))
        // At the root itself it stays.
        assertEquals(root, BackRules.currentAfterRootCollapse(root, root, root))
        // The device root `/` contains every path.
        assertEquals(p("/"), BackRules.currentAfterRootCollapse(p("/data/local"), p("/"), p("/")))
    }

    @Test
    fun collapsingAnotherRootLeavesTheCurrentFolder() {
        val current = p("/data/data/com.termux/files/home/x")
        val termux = p("/data/data/com.termux/files/home")
        // The current folder is under Termux home: closing `/` does not move it.
        assertEquals(current, BackRules.currentAfterRootCollapse(current, p("/"), termux))
        // Nor does closing an unrelated root.
        assertEquals(current, BackRules.currentAfterRootCollapse(current, p("/storage/emulated/0"), termux))
    }

    @Test
    fun upClosesTheFolderLeftAndOpensNothing() {
        val open = setOf(p("/r"), p("/r/a"), p("/r/a/b"), p("/r/a/b/c"), p("/r/ab"), p("/s"))
        val after = BackRules.expandedAfterUp(open, p("/r/a/b"))
        assertEquals(setOf(p("/r"), p("/r/a"), p("/r/ab"), p("/s")), after)
        // A parent that was not open stays closed.
        val hidden = BackRules.expandedAfterUp(setOf(p("/r/a/b")), p("/r/a/b"))
        assertFalse(hidden.contains(p("/r/a")))
        assertEquals(emptySet<PathBytes>(), hidden)
    }
}
