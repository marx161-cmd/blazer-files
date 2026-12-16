package dev.blazer.files

import dev.blazer.files.logic.BackRules
import dev.blazer.files.logic.BackRules.Step
import org.junit.Assert.assertEquals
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
}
