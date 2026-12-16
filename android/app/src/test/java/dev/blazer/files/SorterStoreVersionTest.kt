package dev.blazer.files

import dev.blazer.files.logic.RuleStore
import dev.blazer.files.logic.SortRuleSpec
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * S5 (round 4 review): a store line of an unknown version or field count is
 * never loaded as a rule and is kept verbatim, so a newer app's rules survive
 * a downgrade.  Hand-written lines, as a newer app might leave them.
 */
class SorterStoreVersionTest {
    private fun rule(id: Long, name: String) = SortRuleSpec(
        id = id,
        name = name,
        source = "/sd/in",
        recursive = false,
        action = SortRuleSpec.Act.MOVE,
        dest = "/sd/out",
        template = "",
        extensions = listOf("pdf"),
        kinds = emptyList(),
        conflict = SortRuleSpec.Conflict.SKIP,
        minAgeDays = null,
    )

    /** A version-4 line of a newer app: the 26 known fields plus two more. */
    private val newer4 = rule(9, "newer").encode() + "\tonly-pdf-under-1MB\t1"
    /** A version-5 line (unknown version), id 12. */
    private val newer5 = listOf("5", "12", "v5 rule", "/sd/x").joinToString("\t")
    /** A version-4 line with a schedule kind this app does not know. */
    private val newerSchedule = rule(10, "monthly").encode().substringBeforeLast('\t') + "\tM1"

    @Test
    fun unknownLinesAreNotRulesAndSurviveEveryWrite() {
        assertNull(SortRuleSpec.decode(newer4))
        assertNull(SortRuleSpec.decode(newer5))
        assertNull(SortRuleSpec.decode(newerSchedule))
        var text = listOf(rule(1, "mine").encode(), newer4, newer5, newerSchedule).joinToString("\n")
        val store = RuleStore({ text }, { text = it })
        assertEquals(listOf("mine"), store.rules().map { it.name })
        assertEquals(3, store.unknownLines().size)
        // save, toggle, add and remove: the newer lines are kept as they were
        store.save(rule(1, "mine, edited"))
        store.setEnabled(1, false)
        val added = store.add(rule(0, "new"))
        assertTrue("never an id a newer line uses: ${added.id}", added.id > 12)
        store.remove(1)
        val lines = text.lines()
        assertTrue(lines.contains(newer4))
        assertTrue(lines.contains(newer5))
        assertTrue(lines.contains(newerSchedule))
        assertEquals(listOf("new"), store.rules().map { it.name })
        // keepId never takes an id a newer line holds
        assertEquals(13L + 1, store.add(rule(9, "restored"), keepId = true).id)
    }
}
