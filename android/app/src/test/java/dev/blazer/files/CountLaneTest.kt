package dev.blazer.files

import dev.blazer.files.logic.CountLane
import dev.blazer.files.logic.FolderCountRules
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

/** Folder row counts (round 4 fix): the lane that runs them with a time limit. */
class CountLaneTest {

    /** A test "main thread": posted runnables wait here; timeouts fire on demand. */
    private class Harness(gate: CountLane.Gate, hangOn: Set<String> = emptySet()) {
        val posted = LinkedBlockingQueue<Runnable>()
        val timeouts = ArrayList<Runnable>()
        val results = ArrayList<Pair<String, Long>>()
        val cancelled = ConcurrentHashMap.newKeySet<Long>()
        val freed = ConcurrentHashMap.newKeySet<Long>()
        val started = LinkedBlockingQueue<String>()
        val workers = ArrayList<ExecutorService>()
        val release = CountDownLatch(1)
        private val nextToken = AtomicInteger(0)

        val lane = CountLane(
            gate = gate,
            timeLimitMs = 1_000,
            newWorker = { Executors.newSingleThreadExecutor().also { workers.add(it) } },
            toMain = { posted.add(it) },
            mainDelayed = { _, r -> timeouts.add(r) },
            work = object : CountLane.Work<String> {
                override fun newToken(): Long = nextToken.incrementAndGet().toLong()
                override fun count(key: String, token: Long): Long {
                    started.add(key)
                    // A hung syscall: ignores its token until released.
                    if (key in hangOn) release.await(10, TimeUnit.SECONDS)
                    return if (token in cancelled) -17 else key.length.toLong()
                }
                override fun cancel(token: Long) { cancelled.add(token) }
                override fun free(token: Long) { freed.add(token) }
            },
            onResult = { k, n -> results.add(k to n) },
        )

        /** Runs the next posted main-thread task (waits for the worker). */
        fun step() {
            val r = posted.poll(5, TimeUnit.SECONDS) ?: error("nothing posted")
            r.run()
        }

        /** Fires the newest pending timeout. */
        fun timeout() = timeouts.removeAt(timeouts.size - 1).run()
    }

    @Test fun counts_run_one_at_a_time_in_order_and_duplicates_are_ignored() {
        val h = Harness(CountLane.Gate(2))
        h.lane.request("aa")
        h.lane.request("bbb")
        h.lane.request("bbb")
        h.lane.request("aa")
        assertEquals("aa", h.lane.current)
        assertEquals(1, h.lane.queued)
        h.step()
        h.step()
        assertEquals(listOf("aa" to 2L, "bbb" to 3L), h.results)
        assertNull(h.lane.current)
        assertEquals(setOf(1L, 2L), h.freed)
    }

    @Test fun cancel_drops_a_queued_count_and_stops_a_running_one_and_clear_purges() {
        val h = Harness(CountLane.Gate(2), hangOn = setOf("run"))
        h.lane.request("run")
        h.lane.request("q1")
        h.lane.request("q2")
        assertEquals("run", h.started.poll(5, TimeUnit.SECONDS))
        h.lane.cancel("q1")
        assertEquals(1, h.lane.queued)
        h.lane.cancel("run")
        assertTrue(1L in h.cancelled)
        h.release.countDown()
        h.step()
        // The stopped count reports nothing; the next one ran.
        h.step()
        assertEquals(listOf("q2" to 2L), h.results)
        // clear(): queue purged, nothing more runs.
        h.lane.request("x")
        h.lane.request("y")
        h.lane.clear()
        assertEquals(0, h.lane.queued)
        h.step()
        assertTrue(h.results.none { it.first == "x" || it.first == "y" })
        assertTrue(h.posted.isEmpty())
    }

    @Test fun a_hung_count_is_abandoned_the_rest_go_on_then_counting_switches_off() {
        val gate = CountLane.Gate(2)
        val h = Harness(gate, hangOn = setOf("hung1", "hung2"))
        h.lane.request("hung1")
        h.lane.request("ok")
        h.lane.request("hung2")
        h.lane.request("never")
        assertEquals("hung1", h.started.poll(5, TimeUnit.SECONDS))
        // Past the time limit: abandoned on its own (still stuck) thread.
        h.timeout()
        assertEquals(1, gate.abandoned)
        assertFalse(gate.off)
        assertEquals("ok", h.started.poll(5, TimeUnit.SECONDS))
        h.step()
        assertEquals(listOf("ok" to 2L), h.results)
        assertEquals("hung2", h.started.poll(5, TimeUnit.SECONDS))
        h.timeout()
        // Two stuck threads: counting is off, the queue is dropped, nothing new starts.
        assertTrue(gate.off)
        assertEquals(0, h.lane.queued)
        assertNull(h.lane.current)
        h.lane.request("later")
        assertNull(h.lane.current)
        assertEquals(2, h.workers.size)
        assertTrue(h.workers[0].isShutdown && h.workers[1].isShutdown)
        // A second lane sharing the gate starts nothing either.
        val other = Harness(gate)
        other.lane.request("z")
        assertNull(other.lane.current)
        // The stuck threads come back later: their answers are dropped, tokens freed.
        h.release.countDown()
        h.step()
        h.step()
        assertEquals(listOf("ok" to 2L), h.results)
        assertTrue(h.freed.containsAll(listOf(1L, 3L)))
    }

    @Test fun items_text_caps_at_ten_thousand() {
        assertEquals("1 item", FolderCountRules.itemsText(1))
        assertEquals("0 items", FolderCountRules.itemsText(0))
        assertEquals("10000 items", FolderCountRules.itemsText(FolderCountRules.CAP))
        assertEquals("10,000+ items", FolderCountRules.itemsText(FolderCountRules.CAP + 1))
    }
}
