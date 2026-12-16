package dev.blazer.files.logic

import java.util.concurrent.ExecutorService

/**
 * The rules for "12 items" under a folder row (round 4 fix of ui/FolderCounts).
 */
object FolderCountRules {
    /** A count stops past this many entries; the row then says "10,000+ items". */
    const val CAP = 10_000

    /** One count may take this long before it is abandoned. */
    const val TIME_LIMIT_MS = 4_000L

    /**
     * Abandoned counts per app process before counting switches off for the
     * rest of it.  An abandoned count is a thread stuck in a syscall that
     * cannot be interrupted (a hung FUSE folder), so this bounds those
     * threads.
     */
    const val MAX_ABANDONED = 2

    fun itemsText(n: Int): String = when {
        n > CAP -> "10,000+ items"
        n == 1 -> "1 item"
        else -> "$n items"
    }
}

/**
 * Runs counts one at a time on a worker, each with a time limit.
 *
 * Main-thread object: every method, and the [toMain] / [mainDelayed]
 * callbacks, run on one thread (the main thread in the app, the test thread
 * in tests).  The queue lives here, not in the executor, so a cancelled or
 * cleared request is simply gone (nothing stale stays queued).
 *
 * A count that passes [timeLimitMs] is abandoned: its token is cancelled
 * (it stops at the next entry if it is not stuck), its worker is shut down
 * (the thread ends whenever its syscall returns) and a fresh worker takes the
 * rest.  Every abandonment is counted in the shared [Gate]; once it is
 * [Gate.off], no lane starts another count — no error, the rows just show no
 * count — so at most [Gate.maxAbandoned] stuck threads can ever exist, plus
 * the one running count per lane.
 */
class CountLane<K : Any>(
    private val gate: Gate,
    private val timeLimitMs: Long,
    private val newWorker: () -> ExecutorService,
    private val toMain: (Runnable) -> Unit,
    private val mainDelayed: (Long, Runnable) -> Unit,
    private val work: Work<K>,
    private val onResult: (K, Long) -> Unit,
) {
    /** The native side: tokens and the count itself (a blocking call). */
    interface Work<K> {
        fun newToken(): Long
        /** Runs on the worker: the count, or a negative code. */
        fun count(key: K, token: Long): Long
        fun cancel(token: Long)
        fun free(token: Long)
    }

    /** Shared by every lane of the process. */
    class Gate(val maxAbandoned: Int) {
        var abandoned = 0
            internal set
        val off: Boolean get() = abandoned >= maxAbandoned
    }

    private class Running<K>(val key: K, val token: Long) {
        var cancelled = false
        var abandoned = false
    }

    private val queue = LinkedHashSet<K>()
    private var running: Running<K>? = null
    private var worker: ExecutorService? = null
    private var closed = false

    /** Queued (not yet running) requests. */
    val queued: Int get() = queue.size

    /** The key being counted now, if any. */
    val current: K? get() = running?.key

    fun request(key: K) {
        if (closed || gate.off) return
        if (running?.let { it.key == key && !it.cancelled } == true || key in queue) return
        queue.add(key)
        pump()
    }

    /** Not needed any more: dropped from the queue, or a running count is stopped. */
    fun cancel(key: K) {
        if (queue.remove(key)) return
        running?.takeIf { it.key == key }?.let { stop(it) }
    }

    /** Everything is stale: the queue is emptied and a running count stopped. */
    fun clear() {
        queue.clear()
        running?.let { stop(it) }
    }

    /** The owner is gone: nothing runs any more. */
    fun close() {
        closed = true
        clear()
        worker?.shutdown()
        worker = null
    }

    private fun stop(r: Running<K>) {
        if (r.cancelled) return
        r.cancelled = true
        work.cancel(r.token)
    }

    private fun pump() {
        if (closed || running != null) return
        if (gate.off) {
            queue.clear()
            return
        }
        val it = queue.iterator()
        if (!it.hasNext()) return
        val key = it.next()
        it.remove()
        val token = work.newToken()
        if (token <= 0) {
            queue.clear()
            return
        }
        val r = Running(key, token)
        running = r
        val w = worker ?: newWorker().also { worker = it }
        w.execute {
            val n = try {
                work.count(key, token)
            } catch (t: Throwable) {
                -1L
            }
            toMain(Runnable { finished(r, n) })
        }
        mainDelayed(timeLimitMs, Runnable { timedOut(r) })
    }

    private fun finished(r: Running<K>, n: Long) {
        work.free(r.token)
        // An abandoned count's lane has moved on; its late answer is dropped.
        if (r.abandoned || running !== r) return
        running = null
        if (!r.cancelled && !closed) onResult(r.key, n)
        pump()
    }

    private fun timedOut(r: Running<K>) {
        if (running !== r) return
        r.abandoned = true
        work.cancel(r.token)
        worker?.shutdown()
        worker = null
        running = null
        gate.abandoned++
        pump()
    }
}
