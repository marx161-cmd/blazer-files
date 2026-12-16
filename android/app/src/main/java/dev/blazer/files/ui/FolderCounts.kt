package dev.blazer.files.ui

import dev.blazer.files.Core
import dev.blazer.files.NativeBridge
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.wire.ListingModel
import java.util.concurrent.Future
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit

/**
 * "12 items" under a folder row (MISSING §1 row extras): counted lazily, off
 * the main thread, for the rows that are bound right now; a row that scrolls
 * away cancels its count before it runs.  One worker per pane, so counting
 * never competes with the pane's own listings for their threads.
 *
 * Main-thread object: every method is called on the main thread; the worker
 * only does the native listing and posts the number back.
 */
class FolderCounts(private val onCounted: (PathBytes) -> Unit) {

    private val cache = HashMap<PathBytes, Int>()
    private val pending = HashMap<PathBytes, Future<*>>()
    private var generation = 0

    private val worker = ThreadPoolExecutor(
        1, 1, 30L, TimeUnit.SECONDS, LinkedBlockingQueue(),
    ) { r -> Thread(r, "blazer-counts").apply { isDaemon = true; priority = Thread.MIN_PRIORITY } }.apply {
        allowCoreThreadTimeOut(true)
    }

    /** The cached count of [path], or null (not counted yet, or not countable: -1). */
    fun get(path: PathBytes): Int? = cache[path]?.takeIf { it >= 0 }

    fun known(path: PathBytes): Boolean = cache.containsKey(path)

    /** Puts a count that is already known (the folder's own listing is loaded). */
    fun put(path: PathBytes, count: Int) {
        trim()
        cache[path] = count
    }

    /**
     * Counts [path] (read through [location], hidden entries only when
     * [hidden]) unless it is cached or already queued.
     */
    fun request(path: PathBytes, location: ByteArray, hidden: Boolean) {
        if (cache.containsKey(path) || pending.containsKey(path)) return
        val gen = generation
        pending[path] = worker.submit {
            // Idle threads time out (allowCoreThreadTimeOut): nothing to shut down.
            val count = countOf(location, hidden)
            Core.main {
                if (gen != generation) return@main
                pending.remove(path)
                trim()
                cache[path] = count
                if (count >= 0) onCounted(path)
            }
        }
    }

    /** A row went off screen: its count is not needed (a running one finishes). */
    fun cancel(path: PathBytes) {
        pending.remove(path)?.cancel(false)
    }

    /** [dir]'s listing changed: the counts of its children are stale. */
    fun forgetChildrenOf(dir: PathBytes) {
        cache.keys.removeAll { it.parent == dir }
    }

    /** Forget [path]'s own count (its content changed). */
    fun forget(path: PathBytes) {
        cache.remove(path)
    }

    /** Everything is stale (hidden toggle, tree reset). */
    fun clear() {
        generation++
        for (f in pending.values) f.cancel(false)
        pending.clear()
        cache.clear()
    }

    private fun trim() {
        if (cache.size >= MAX_CACHED) cache.clear()
    }

    private fun countOf(location: ByteArray, hidden: Boolean): Int {
        val id = NativeBridge.nativeList(Core.ctx, location, 0, false, hidden)
        if (id <= 0) return -1
        return try {
            val bytes = NativeBridge.nativeListBytes(Core.ctx, id) ?: return -1
            runCatching { ListingModel(bytes).positions }.getOrDefault(-1)
        } finally {
            NativeBridge.nativeListFree(Core.ctx, id)
        }
    }

    companion object {
        private const val MAX_CACHED = 4000
    }
}
