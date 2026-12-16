package dev.blazer.files

import dev.blazer.files.logic.MiniJson
import dev.blazer.files.logic.SortRuleSpec
import dev.blazer.files.logic.SortSchedule
import dev.blazer.files.logic.SortSchedule.Kind
import dev.blazer.files.ui.SorterStore
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.net.URLDecoder
import java.net.URLEncoder
import java.time.ZoneId
import java.time.ZonedDateTime

/**
 * Round 4 of the sorter: the main-button setting, schedules, the store line
 * version 4 (older lines still read; a newer app's lines are kept, never read)
 * and imports that refuse what this app does not know.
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
        // S5: a newer app's version-4 line with more fields is NOT a rule
        // (the extra fields might narrow it; read without them it is broader)
        assertNull(SortRuleSpec.decode(r.encode() + "\tfuture\tmore"))
        // the first round-4 lines had 25 fields (no schedule): they read
        assertEquals(r, SortRuleSpec.decode(enc(f.subList(0, 25))))
        // a short version-4 line or an unknown version: unreadable
        assertNull(SortRuleSpec.decode(enc(listOf("4") + f.subList(1, 20))))
        assertNull(SortRuleSpec.decode(enc(listOf("9") + f.drop(1))))
    }

    private val berlin = ZoneId.of("Europe/Berlin")
    private fun at(y: Int, mo: Int, d: Int, h: Int, mi: Int) = ZonedDateTime.of(y, mo, d, h, mi, 0, 0, berlin).toInstant().toEpochMilli()

    @Test
    fun nextSlots() {
        // every 6 h: from the last run
        assertEquals(at(2026, 12, 16, 16, 0), SortSchedule(Kind.EVERY_HOURS, hours = 6).nextAfter(at(2026, 12, 16, 10, 0), berlin))
        val daily = SortSchedule(Kind.DAILY, minute = 9 * 60)
        assertEquals(at(2026, 12, 16, 9, 0), daily.nextAfter(at(2026, 12, 16, 8, 59), berlin))
        // exactly at the slot: the next one (a run at 09:00 does not repeat at 09:00)
        assertEquals(at(2026, 12, 17, 9, 0), daily.nextAfter(at(2026, 12, 16, 9, 0), berlin))
        // weekly Mon + Fri 21:30; 2026-12-16 is a Wednesday
        val weekly = SortSchedule(Kind.WEEKLY, minute = 21 * 60 + 30, days = listOf(1, 5))
        assertEquals(at(2026, 12, 18, 21, 30), weekly.nextAfter(at(2026, 12, 16, 22, 0), berlin))
        assertEquals(at(2026, 12, 21, 21, 30), weekly.nextAfter(at(2026, 12, 18, 21, 30), berlin))
        // only Wednesday, asked Wednesday after the slot: next week
        val wed = SortSchedule(Kind.WEEKLY, minute = 60, days = listOf(3))
        assertEquals(at(2026, 12, 23, 1, 0), wed.nextAfter(at(2026, 12, 16, 2, 0), berlin))
        // DST: 02:30 does not exist on 2027-03-28 in Berlin; the slot moves to 03:30
        val gap = SortSchedule(Kind.DAILY, minute = 150)
        assertEquals(at(2027, 3, 28, 3, 30), gap.nextAfter(at(2027, 3, 28, 0, 0), berlin))
        // missed slots: a phone off for 3 days runs once (the next slot after the base has passed)
        val base = at(2026, 12, 13, 9, 0)
        val now = at(2026, 12, 16, 12, 0)
        assertTrue(now >= daily.nextAfter(base, berlin))
        assertEquals(at(2026, 12, 17, 9, 0), daily.nextAfter(now, berlin))
    }

    @Test
    fun schedulesTravelThroughStoreJsonAndImport() {
        for (s in listOf(
            SortSchedule(Kind.EVERY_HOURS, hours = 6),
            SortSchedule(Kind.DAILY, minute = 540),
            SortSchedule(Kind.WEEKLY, minute = 1290, days = listOf(1, 3, 5)),
        )) {
            val r = rule().copy(schedule = s)
            assertEquals(r, SortRuleSpec.decode(r.encode()))
            val json = r.toJson()
            assertTrue(json, json.contains("\"schedule\":" + s.toJson()))
            val (back, why) = SortRuleSpec.fromCore(MiniJson.obj(MiniJson.parse(json)))
            assertNull(why)
            assertEquals(s, back!!.schedule)
            assertTrue(r.byItself)
        }
        assertFalse(rule().toJson().contains("schedule"))
        // unreadable or invalid store fields: no schedule (the rule still reads)
        for (bad in listOf("H0", "H999", "D1440", "W60:", "W60:8", "X1", "Hx")) assertNull(bad, SortSchedule.decode(bad))
        assertEquals(540, SortSchedule.parseClock("9:00"))
        assertNull(SortSchedule.parseClock("24:00"))
        assertNull(SortSchedule.parseClock("9.00"))
    }

    @Test
    fun importRefusesWhatThisAppDoesNotKnow() {
        val ok = rule().copy(schedule = SortSchedule(Kind.DAILY, minute = 60)).toJson()
        fun refusal(json: String) = SortRuleSpec.fromCore(MiniJson.obj(MiniJson.parse(json))).second
        assertNull(refusal(ok))
        // an unknown key anywhere: refused by name, never dropped
        val cases = listOf(
            "\"triggers\":{" to "\"triggers\":{\"on_battery\":true,",
            "\"matcher\":{" to "\"matcher\":{\"color\":1,",
            "{\"id\"" to "{\"groups\":[1],\"id\"",
            "\"root\":" to "\"rename\":true,\"root\":",
            "\"schema_version\":1" to "\"schema_version\":2",
            "{\"Daily\":{\"minute\":60}}" to "{\"Monthly\":{\"day\":1}}",
            "{\"Daily\":{\"minute\":60}}" to "{\"Daily\":{\"minute\":60,\"jitter\":5}}",
        )
        for ((from, to) in cases) {
            assertTrue(from, ok.contains(from))
            val why = refusal(ok.replace(from, to))
            assertTrue(to, why != null)
        }
        assertTrue(refusal(ok.replace("\"triggers\":{", "\"triggers\":{\"on_battery\":true,"))!!.contains("on_battery"))
    }

    @Test
    fun exportVersionFollowsWhatTheRulesUse() {
        val plain = SorterStore.exportText(listOf(rule()), "2026-12-16")
        assertTrue(plain, plain.contains("\"version\":1,"))
        val sched = SorterStore.exportText(listOf(rule(), rule(primary = true)), "2026-12-16")
        assertTrue(sched, sched.contains("\"version\":2,"))
        val (back, refused) = SorterStore.parseExport(sched)!!
        assertEquals(2, back.size)
        assertTrue(refused.isEmpty())
        // a newer app's file: nothing imported, and it says why
        val (none, why) = SorterStore.parseExport("{\"format\":\"blazer-sorter-rules\",\"version\":3,\"rules\":[" + rule().toJson() + "]}")!!
        assertTrue(none.isEmpty())
        assertTrue(why.single(), why.single().contains("newer"))
    }
}
