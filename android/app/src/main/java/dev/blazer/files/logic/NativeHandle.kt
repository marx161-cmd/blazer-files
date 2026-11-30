package dev.blazer.files.logic

import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

/**
 * The single owner of one native handle.
 *
 * Every native call that uses the handle goes through [use], which holds the
 * lock for the whole call; [close] takes the same lock before releasing, so a
 * poll in flight always finishes first and a handle is never released twice
 * (review F1/F2).  `close()` is idempotent: the second call is a no-op.
 *
 * The Rust side is defensive as well (a handle table, ids never reused), so a
 * stale id that somehow escapes is a typed error there too.
 */
class NativeHandle(create: () -> Long, private val release: (Long) -> Unit) {

    private val lock = ReentrantLock()
    private var id: Long = create()

    val isOpen: Boolean get() = lock.withLock { id != 0L }

    /** Runs `block` with the live id, or returns null when closed. */
    fun <T> use(block: (Long) -> T): T? = lock.withLock {
        val current = id
        if (current == 0L) null else block(current)
    }

    fun close() {
        lock.withLock {
            val current = id
            id = 0L
            if (current != 0L) {
                try {
                    release(current)
                } catch (_: Throwable) {
                    // A release failure must never propagate out of a close.
                }
            }
        }
    }

    /** Test seam: closes without the release callback (asserts one owner). */
    internal fun closeWithoutRelease(): Long? = lock.withLock {
        val current = id
        id = 0L
        current
    }
}
