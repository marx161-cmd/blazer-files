package dev.blazer.files

import dev.blazer.files.logic.SortRuleSpec
import dev.blazer.files.logic.SortSchedule
import dev.blazer.files.logic.SortSchedule.Kind
import dev.blazer.files.ui.ScheduleClock
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.time.ZoneId
import java.time.ZonedDateTime

/**
 * The schedule tick (round 4 review: the tests the reviewer missed): the
 * last-run time, missed slots run once, an edit / save / import / turning on
 * never fires at once, the clock jumping backwards and forwards.
 */
class SorterScheduleTickTest {
    private val zone = ZoneId.of("Europe/Berlin")
    private fun at(d: Int, h: Int, mi: Int = 0) = ZonedDateTime.of(2026, 12, d, h, mi, 0, 0, zone).toInstant().toEpochMilli()

    private fun rule(id: Long, s: SortSchedule?, enabled: Boolean = true) = SortRuleSpec(
        id = id,
        name = "r$id",
        source = "/sd/in",
        recursive = false,
        action = SortRuleSpec.Act.MOVE,
        dest = "/sd/out",
        template = "",
        extensions = listOf("pdf"),
        kinds = emptyList(),
        conflict = SortRuleSpec.Conflict.SKIP,
        minAgeDays = null,
        enabled = enabled,
        schedule = s,
    )

    private val daily9 = SortSchedule(Kind.DAILY, minute = 9 * 60)
    private val every6 = SortSchedule(Kind.EVERY_HOURS, hours = 6)

    private fun tick(rules: List<SortRuleSpec>, slots: Map<Long, ScheduleClock.Slot>, now: Long, run: Boolean = true) =
        ScheduleClock.tick(rules, slots, now, run, zone)

    @Test
    fun aNewRuleNeverFiresAtOnceAndRunsAtItsSlot() {
        val r = listOf(rule(1, daily9))
        val first = tick(r, emptyMap(), at(16, 10))
        assertTrue(first.due.isEmpty())
        assertEquals(at(16, 10), first.slots[1]!!.base)
        assertEquals(at(17, 9), first.next)
        // 08:59 next day: not yet; 09:00: due, base = the run's time
        assertTrue(tick(r, first.slots, at(17, 8, 59)).due.isEmpty())
        val ran = tick(r, first.slots, at(17, 9, 1))
        assertEquals(listOf(1L), ran.due.map { it.id })
        assertEquals("the last-run time is the new base", at(17, 9, 1), ran.slots[1]!!.base)
        assertEquals(at(18, 9), ran.next)
        // ticking again right away (catch-up, a second alarm): nothing
        assertTrue(tick(r, ran.slots, at(17, 9, 2)).due.isEmpty())
    }

    @Test
    fun missedSlotsRunOnce() {
        val r = listOf(rule(1, every6))
        val base = mapOf(1L to ScheduleClock.Slot(every6.encode(), at(10, 0)))
        // phone off for 6 days: ~24 slots missed, ONE run
        val t = tick(r, base, at(16, 12))
        assertEquals(1, t.due.size)
        assertEquals(at(16, 18), t.next)
        assertTrue(tick(r, t.slots, at(16, 12, 30)).due.isEmpty())
    }

    @Test
    fun editSaveImportOrTurningOnNeverFiresAtOnce() {
        val old = mapOf(1L to ScheduleClock.Slot(daily9.encode(), at(10, 9)))
        // edited to another schedule long after its slot passed: starts afresh
        val edited = tick(listOf(rule(1, SortSchedule(Kind.DAILY, minute = 8 * 60))), old, at(16, 12))
        assertTrue(edited.due.isEmpty())
        assertEquals(at(16, 12), edited.slots[1]!!.base)
        // saved / imported with the same schedule but under a new id: afresh
        assertTrue(tick(listOf(rule(2, daily9)), old, at(16, 12)).due.isEmpty())
        // turned off: its slot is dropped ...
        val off = tick(listOf(rule(1, daily9, enabled = false)), old, at(16, 12))
        assertTrue(off.due.isEmpty() && off.slots.isEmpty() && off.next == null)
        // ... and turned on again days later: afresh, not at once
        val on = tick(listOf(rule(1, daily9)), off.slots, at(19, 12))
        assertTrue(on.due.isEmpty())
        assertEquals(at(20, 9), on.next)
    }

    @Test
    fun clockJumps() {
        val r = listOf(rule(1, daily9))
        val slots = mapOf(1L to ScheduleClock.Slot(daily9.encode(), at(16, 10)))
        // backwards past the base (clock set to an earlier day): afresh, no run, re-armed
        val back = tick(r, slots, at(14, 12))
        assertTrue(back.due.isEmpty())
        assertEquals(at(14, 12), back.slots[1]!!.base)
        assertEquals(at(15, 9), back.next)
        // forwards by a week: the missed slots run once
        val fwd = tick(r, slots, at(23, 12))
        assertEquals(1, fwd.due.size)
        assertEquals(at(24, 9), fwd.next)
        // a re-arm only (TIME_SET, boot): never runs, keeps the base, the
        // passed slot is armed (the alarm fires at once and runs it)
        val arm = tick(r, slots, at(23, 12), run = false)
        assertTrue(arm.due.isEmpty())
        assertEquals(at(16, 10), arm.slots[1]!!.base)
        assertEquals(at(17, 9), arm.next)
    }
}
