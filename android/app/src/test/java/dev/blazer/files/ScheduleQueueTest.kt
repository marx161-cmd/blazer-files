package dev.blazer.files

import dev.blazer.files.ui.ScheduleQueue
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Review 5 item 3: the scheduled rules wait in a persisted queue; an alarm
 * while the schedule job runs never re-schedules the job (that would stop
 * it), and a job the system stops keeps its unfinished rules for the
 * reschedule.
 */
class ScheduleQueueTest {

    private var stored: Set<Long> = emptySet()
    private fun queue() = ScheduleQueue({ stored }, { stored = it })

    @Test
    fun anAlarmWhileTheJobRunsQueuesInsteadOfReschedulingIt() {
        val q = queue()
        assertTrue("no job runs: schedule it", q.offer(listOf(1L)))
        q.start()
        assertFalse("the job runs: never schedule its id again", q.offer(listOf(2L)))
        assertEquals(setOf(1L, 2L), q.next())
        q.done(listOf(1L, 2L))
        assertNull("nothing left: the job ends", q.next())
        assertFalse(q.active)
        assertTrue("idle again: the next alarm schedules", q.offer(listOf(3L)))
    }

    @Test
    fun aStoppedJobKeepsItsUnfinishedRulesForTheReschedule() {
        val q = queue()
        q.offer(listOf(5L, 6L))
        q.start()
        assertEquals(setOf(5L, 6L), q.next())
        q.done(listOf(5L)) // rule 5's run finished, rule 6 was cancelled by onStopJob
        q.stopped()
        assertEquals(setOf(6L), stored)
        // a fresh process / the rescheduled job reads the same store
        val again = queue()
        again.start()
        assertEquals(setOf(6L), again.next())
    }
}
