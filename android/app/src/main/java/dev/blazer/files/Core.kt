package dev.blazer.files

import android.os.Handler
import android.os.Looper
import android.util.Log
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.wire.MimeTable
import java.util.concurrent.Executor
import java.util.concurrent.Executors

/**
 * The native context plus the threads every native call runs on.
 *
 * Four pools on purpose:
 * - [io] (2 threads): local listings and watch starts, the work a pane waits on;
 * - [rootIo] (1 thread): root-daemon requests.  A stuck su/FUSE request must
 *   never occupy a thread that serves local listings (review R5);
 * - [jobIo] (1 thread): job polling and the cheap control calls;
 * - [background] (1 thread): uncancellable walks such as a recursive
 *   Properties on `/`, and job-source preparation.
 */
object Core {

    private const val TAG = "blazer-core"

    private val io = Executors.newFixedThreadPool(2) { r ->
        Thread(r, "blazer-io").apply { isDaemon = true }
    }
    private val rootIo = Executors.newSingleThreadExecutor { r ->
        Thread(r, "blazer-root-io").apply { isDaemon = true }
    }
    /** Network places: 2 threads so one slow desktop cannot block the other. */
    private val netIo = Executors.newFixedThreadPool(2) { r ->
        Thread(r, "blazer-net-io").apply { isDaemon = true }
    }
    private val jobIo = Executors.newSingleThreadExecutor { r ->
        Thread(r, "blazer-jobs").apply { isDaemon = true }
    }
    private val background = Executors.newSingleThreadExecutor { r ->
        Thread(r, "blazer-bg").apply { isDaemon = true }
    }
    private val main = Handler(Looper.getMainLooper())

    @Volatile
    private var handle = 0L

    /** Set by the app before the first native call (Immich upload staging). */
    @Volatile
    var cacheDir: String? = null

    val ctx: Long
        get() {
            if (handle == 0L) {
                synchronized(this) {
                    if (handle == 0L) {
                        val h = NativeBridge.nativeContextNew(2)
                        if (h == 0L) error("native context could not be created")
                        cacheDir?.let { NativeBridge.nativeSetCacheDir(h, it.toByteArray(Charsets.UTF_8)) }
                        handle = h
                    }
                }
            }
            return handle
        }

    val abiVersion: Int by lazy { NativeBridge.nativeAbiVersion() }

    val mime: MimeTable by lazy { MimeTable.decode(NativeBridge.nativeMimeTable(ctx)) }

    fun io(task: () -> Unit) = submit(io, task)

    /** Root-daemon work: its own thread, so a stuck daemon cannot stall local IO. */
    fun rootIo(task: () -> Unit) = submit(rootIo, task)

    /** Runs `task` on the pool that matches the location kind. */
    fun at(kind: Int, task: () -> Unit) = when (kind) {
        KIND_ROOT -> rootIo(task)
        KIND_NET -> submit(netIo, task)
        else -> io(task)
    }

    /** Network work (probe, host-key decision): never on a local listing thread. */
    fun net(task: () -> Unit) = submit(netIo, task)

    /** A network place: tag 3, the SFTP spec, the path (see net.rs). */
    fun netLocation(spec: String, path: PathBytes): ByteArray = PathBytes.netLocationOf(spec, path)

    fun jobIo(task: () -> Unit) = submit(jobIo, task)

    fun background(task: () -> Unit) = submit(background, task)

    private fun submit(pool: Executor, task: () -> Unit) {
        pool.execute {
            try {
                task()
            } catch (t: Throwable) {
                Log.e(TAG, "background task failed", t)
            }
        }
    }

    fun main(task: () -> Unit) {
        if (Looper.myLooper() == Looper.getMainLooper()) task() else main.post(task)
    }

    fun lastError(): String = NativeBridge.nativeLastError().orEmpty().ifEmpty { "operation failed" }

    /** The typed code of the last native error (0 when the last call succeeded). */
    fun lastErrorCode(): Int = NativeBridge.nativeLastErrorCode()

    // -- location kinds ----------------------------------------------------

    const val KIND_LOCAL = 0
    const val KIND_HOST = 1
    const val KIND_ROOT = 2
    const val KIND_NET = 3
    /** Inside an archive opened as a folder (location tag 4); read-only. */
    const val KIND_ARCHIVE = 4

    /** Location for raw path bytes of one kind: tag then the bytes, untouched. */
    fun at(kind: Int, path: PathBytes): ByteArray = when (kind) {
        KIND_ROOT -> PathBytes.rootLocationOf(path)
        KIND_HOST -> error("a host location needs its tree id")
        KIND_NET -> error("a network location needs its place spec")
        else -> PathBytes.localLocationOf(path)
    }

    /** A network place: tag 3, the SFTP spec, the path (see net.rs). */
    fun net(spec: String, path: PathBytes): ByteArray = PathBytes.netLocationOf(spec, path)

    /** Local location for raw path bytes: tag 0 then the bytes, untouched. */
    fun local(path: PathBytes): ByteArray = PathBytes.localLocationOf(path)

    /** Local location from a string path (UI-only paths such as a typed path). */
    fun local(path: String): ByteArray = local(PathBytes.of(path))

    /** Host (SAF/content provider tree): tag 1, tree id, path. */
    fun host(tree: Int, path: ByteArray): ByteArray {
        val out = ByteArray(path.size + 5)
        out[0] = 1
        out[1] = (tree and 0xFF).toByte()
        out[2] = ((tree shr 8) and 0xFF).toByte()
        out[3] = ((tree shr 16) and 0xFF).toByte()
        out[4] = ((tree shr 24) and 0xFF).toByte()
        path.copyInto(out, 5)
        return out
    }

    fun host(tree: Int, path: String): ByteArray = host(tree, path.toByteArray(Charsets.UTF_8))

    // -- path helpers ------------------------------------------------------

    fun join(dir: String, name: String): String =
        if (dir.endsWith("/")) dir + name else "$dir/$name"

    fun parent(path: String): String? {
        val trimmed = path.trimEnd('/')
        if (trimmed.isEmpty()) return null
        val idx = trimmed.lastIndexOf('/')
        return when {
            idx < 0 -> null
            idx == 0 -> "/"
            else -> trimmed.substring(0, idx)
        }
    }

    fun name(path: String): String = path.trimEnd('/').substringAfterLast('/').ifEmpty { "/" }

    /** A readable label for the roots and the path bar. */
    fun displayPath(path: String): String = when (path) {
        "/storage/emulated/0" -> "/sdcard"
        else -> path
    }
}
