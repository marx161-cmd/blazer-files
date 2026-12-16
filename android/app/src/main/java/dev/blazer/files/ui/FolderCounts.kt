package dev.blazer.files.ui

import android.os.Handler
import android.os.Looper
import dev.blazer.files.Core
import dev.blazer.files.NativeBridge
import dev.blazer.files.logic.CountLane
import dev.blazer.files.logic.FolderCountRules
import dev.blazer.files.logic.PathBytes
import java.util.concurrent.Executors

/**
 * "12 items" under a folder row (MISSING §1 row extras): counted lazily, off
 * the main thread, for the rows that are bound right now; a row that scrolls
 * away drops its queued count or stops its running one.
 *
 * A count is a count-only native call (rust-jni counts.rs): names only, no
 * listing built, stopped past [FolderCountRules.CAP] ("10,000+ items") or by
 * its cancel token.  Counts run one at a time per pane on a worker of their
 * own ([CountLane]), never on a listing thread; one that passes
 * [FolderCountRules.TIME_LIMIT_MS] (a hung FUSE folder) is abandoned and the
 * rest go on, and after [FolderCountRules.MAX_ABANDONED] abandoned counts in
 * this process counting switches off quietly until the app restarts.
 *
 * Main-thread object: every method is called on the main thread.
 */
class FolderCounts(private val onCounted: (PathBytes) -> Unit) {

    private class Ask(val location: ByteArray, val hidden: Boolean)

    private val cache = HashMap<PathBytes, Int>()
    private val asks = HashMap<PathBytes, Ask>()
    private val main = Handler(Looper.getMainLooper())

    private val lane = CountLane(
        gate = GATE,
        timeLimitMs = FolderCountRules.TIME_LIMIT_MS,
        newWorker = {
            Executors.newSingleThreadExecutor { r ->
                Thread(r, "blazer-counts").apply { isDaemon = true; priority = Thread.MIN_PRIORITY }
            }
        },
        toMain = { r -> main.post(r) },
        mainDelayed = { ms, r -> main.postDelayed(r, ms) },
        work = object : CountLane.Work<PathBytes> {
            override fun newToken(): Long = NativeBridge.nativeCountToken()
            override fun count(key: PathBytes, token: Long): Long {
                val ask = synchronized(asks) { asks[key] } ?: return -1
                return NativeBridge.nativeCountEntries(
                    Core.ctx, token, ask.location, ask.hidden, FolderCountRules.CAP.toLong(),
                )
            }
            override fun cancel(token: Long) = NativeBridge.nativeCountCancel(token)
            override fun free(token: Long) = NativeBridge.nativeCountFree(token)
        },
        onResult = { path, n -> counted(path, n) },
    )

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
     * [hidden]) unless it is cached or already asked for.
     */
    fun request(path: PathBytes, location: ByteArray, hidden: Boolean) {
        if (GATE.off || cache.containsKey(path)) return
        synchronized(asks) { asks[path] = Ask(location, hidden) }
        lane.request(path)
    }

    /** A row went off screen: its count is not needed (queued: dropped; running: stopped). */
    fun cancel(path: PathBytes) {
        lane.cancel(path)
        if (lane.current != path) synchronized(asks) { asks.remove(path) }
    }

    private fun counted(path: PathBytes, n: Long) {
        synchronized(asks) { asks.remove(path) }
        trim()
        cache[path] = if (n < 0) -1 else n.coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
        if (n >= 0) onCounted(path)
    }

    /** [dir]'s listing changed: the counts of its children are stale. */
    fun forgetChildrenOf(dir: PathBytes) {
        cache.keys.removeAll { it.parent == dir }
    }

    /** Forget [path]'s own count (its content changed). */
    fun forget(path: PathBytes) {
        cache.remove(path)
    }

    /** Everything is stale (hidden toggle, tree reset): the queue is purged. */
    fun clear() {
        lane.clear()
        synchronized(asks) { asks.clear() }
        cache.clear()
    }

    private fun trim() {
        if (cache.size >= MAX_CACHED) cache.clear()
    }

    companion object {
        private const val MAX_CACHED = 4000

        /** Shared by both panes: abandoned (stuck) counts of this process. */
        private val GATE = CountLane.Gate(FolderCountRules.MAX_ABANDONED)
    }
}
