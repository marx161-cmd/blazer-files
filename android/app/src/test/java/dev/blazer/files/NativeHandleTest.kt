package dev.blazer.files

import dev.blazer.files.logic.NativeHandle
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

/**
 * Review F1/F2: one owner object per native handle.
 *
 * - release runs exactly once, even if close() is called twice;
 * - a use() after close() does nothing;
 * - a use() in flight finishes before close() releases (no poll/free race).
 */
class NativeHandleTest {

    private fun handle(id: Long, released: AtomicInteger): NativeHandle =
        NativeHandle(create = { id }, release = { released.incrementAndGet() })

    @Test
    fun releaseHappensExactlyOnce() {
        val released = AtomicInteger()
        val h = handle(7, released)
        assertTrue(h.isOpen)
        assertEquals(7L, h.use { it })
        h.close()
        h.close()
        h.close()
        assertEquals(1, released.get())
        assertFalse(h.isOpen)
        assertNull(h.use { it })
    }

    @Test
    fun aUseInFlightFinishesBeforeRelease() {
        val released = AtomicInteger()
        val h = handle(11, released)
        val inside = CountDownLatch(1)
        val mayFinish = CountDownLatch(1)
        val worker = Thread {
            h.use { id ->
                inside.countDown()
                mayFinish.await(5, TimeUnit.SECONDS)
                assertEquals(11L, id)
            }
        }
        worker.start()
        assertTrue(inside.await(5, TimeUnit.SECONDS))
        // close() must block until the use() returns; run it on another thread
        // so this test can observe the ordering.
        var closedAt = 0L
        val closer = Thread { h.close(); closedAt = System.nanoTime() }
        closer.start()
        Thread.sleep(50)
        assertEquals("close waits for the in-flight use", 0, released.get())
        mayFinish.countDown()
        closer.join(5000)
        worker.join(5000)
        assertEquals(1, released.get())
        assertTrue(closedAt > 0)
    }

    @Test
    fun aFailedCreateIsClosedWithoutRelease() {
        val released = AtomicInteger()
        val h = NativeHandle(create = { 0L }, release = { released.incrementAndGet() })
        assertFalse(h.isOpen)
        h.close()
        h.close()
        assertEquals("a handle that never opened must not release", 0, released.get())
    }

    @Test
    fun concurrentUseAndCloseNeverDoubleRelease() {
        val released = AtomicInteger()
        val h = handle(3, released)
        val failures = AtomicInteger()
        val threads = (0 until 8).map {
            Thread {
                repeat(500) {
                    if (h.use { true } == null) {
                        // closed: fine
                    }
                }
            }
        }
        threads.forEach { it.start() }
        Thread.sleep(5)
        h.close()
        threads.forEach { it.join(5000) }
        if (released.get() != 1) failures.incrementAndGet()
        assertEquals(0, failures.get())
        assertEquals(1, released.get())
    }
}
