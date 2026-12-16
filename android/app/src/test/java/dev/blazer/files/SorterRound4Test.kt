package dev.blazer.files

import dev.blazer.files.logic.MiniJson
import dev.blazer.files.logic.SortRuleSpec
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.net.URLDecoder
import java.net.URLEncoder

/**
 * Round 4 of the sorter: the main-button setting and the store line version 4
 * (older lines still read; a newer app's extra fields are ignored).
 */
class SorterRound4Test {
    private fun rule(primary: Boolean = false, act: SortRuleSpec.Act = SortRuleSpec.Act.MOVE) = SortRuleSpec(
        id = 7,
        name = "Photos",
        source = "/sd/in",
        recursive = false,
        action = act,
        dest = if (act == SortRuleSpec.Act.DELETE) "" else "/sd/out",
        template = "",
        extensions = listOf("jpg"),
        kinds = emptyList(),
        conflict = SortRuleSpec.Conflict.KEEP_BOTH,
        minAgeDays = null,
        primaryRun = primary,
    )

    private fun fields(line: String) = line.split('\t').map { URLDecoder.decode(it, "UTF-8") }
    private fun enc(f: List<String>) = f.joinToString("\t") { URLEncoder.encode(it, "UTF-8") }

    @Test
    fun mainButtonSettingRoundTripsThroughStoreAndJson() {
        val r = rule(primary = true)
        assertTrue(r.encode().startsWith("4\t"))
        assertEquals(r, SortRuleSpec.decode(r.encode()))
        assertTrue(r.usesAdvanced)
        assertTrue(r.mainRuns)
        val json = r.toJson()
        assertTrue(json, json.contains("\"primary_run\":true"))
        val (back, why) = SortRuleSpec.fromCore(MiniJson.obj(MiniJson.parse(json)))
        assertNull(why)
        assertTrue(back!!.primaryRun)
        // off: not written at all (older apps read the JSON unchanged)
        assertFalse(rule().toJson().contains("primary_run"))
        assertFalse(rule().mainRuns)
        // a Delete rule always previews first
        assertFalse(rule(primary = true, act = SortRuleSpec.Act.DELETE).mainRuns)
    }

    @Test
    fun olderAndNewerStoreLinesRead() {
        val r = rule(primary = true)
        val f = fields(r.encode())
        // the same rule as a version-3 line (24 fields): no main-button setting
        val v3 = enc(listOf("3") + f.subList(1, 24))
        assertEquals(r.copy(primaryRun = false), SortRuleSpec.decode(v3))
        // a newer app's version-4 line with more fields: the known ones read
        assertEquals(r, SortRuleSpec.decode(r.encode() + "\tfuture\tmore"))
        // a short version-4 line or an unknown version: unreadable
        assertNull(SortRuleSpec.decode(enc(listOf("4") + f.subList(1, 20))))
        assertNull(SortRuleSpec.decode(enc(listOf("9") + f.drop(1))))
    }
}
