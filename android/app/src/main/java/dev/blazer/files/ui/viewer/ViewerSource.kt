package dev.blazer.files.ui.viewer

import android.content.Context
import android.net.Uri
import dev.blazer.files.Core
import dev.blazer.files.NativeBridge
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.io.InputStream
import java.security.MessageDigest

/**
 * One file a built-in viewer shows, resolved by the pane when it was tapped.
 *
 * [kind] is the core's location kind of the file's folder.  [location] is the
 * bridge location the core reads it at (root daemon, network place, Immich,
 * local); [localPath] is set only for phone storage whose path bytes are
 * plain UTF-8, so the decoder reads the file itself; [hostUri] only for a SAF
 * host tree (another app's provider).  [openUri] / [mime] are what "Open
 * with…" hands to another app (our provider's document), null when that is
 * not possible.
 */
class ViewerItem(
    val name: String,
    val kind: Int,
    val location: ByteArray?,
    val localPath: String?,
    val hostUri: Uri?,
    val openUri: Uri?,
    val mime: String,
    val size: Long,
)

/**
 * How the viewers read a file: through the app's existing paths, always off
 * the main thread, on the pool of the file's kind (`Core.at`: root daemon
 * work on its own thread, network work on the network pool).
 *
 * Pictures that are not plain phone files are copied into
 * `cacheDir/viewer/` first (the decoder and the zoom's region decoder need a
 * seekable local file; a network read is then one stream, not hundreds of
 * small ranged reads), one picture at a time, only the ones the viewer asks
 * for (the current one and its neighbours).
 */
object ViewerSource {

    private const val CHUNK = 1 shl 20

    fun cacheDir(ctx: Context): File = File(ctx.cacheDir, "viewer").apply { mkdirs() }

    /** Removes every cached copy (a new viewer starts clean; the old one is gone). */
    fun clearCache(ctx: Context) {
        File(ctx.cacheDir, "viewer").listFiles()?.forEach { it.delete() }
    }

    /** Runs [task] on the pool that matches [item]'s kind. */
    fun run(item: ViewerItem, task: () -> Unit) {
        if (item.localPath != null || item.hostUri != null) Core.io(task) else Core.at(item.kind, task)
    }

    /** True when [file] is a copy in the viewer cache (it may be deleted), false for the user's own file. */
    fun isCacheCopy(ctx: Context, file: File): Boolean = file.parentFile == cacheDir(ctx)

    /**
     * A local file holding [item]'s bytes: its own path for phone storage, else
     * a cache copy (made now unless it exists).  [cancelled] is asked between
     * chunks; a cancelled copy is removed and throws.
     */
    fun materialize(ctx: Context, item: ViewerItem, cancelled: () -> Boolean): File {
        item.localPath?.let { return File(it) }
        if (item.size > dev.blazer.files.logic.ViewerRules.IMAGE_MAX_BYTES) {
            throw IOException("too large to view here")
        }
        val dest = File(cacheDir(ctx), cacheName(item))
        if (dest.isFile && dest.length() > 0) return dest
        val tmp = File(dest.parentFile, dest.name + ".part")
        try {
            FileOutputStream(tmp).use { out ->
                val host = item.hostUri
                if (host != null) {
                    (ctx.contentResolver.openInputStream(host) ?: throw IOException("no stream")).use { input ->
                        copy(input, out, cancelled)
                    }
                } else {
                    coreCopy(item, out, cancelled)
                }
            }
            if (!tmp.renameTo(dest)) throw IOException("cache rename failed")
            return dest
        } finally {
            tmp.delete()
        }
    }

    private fun copy(input: InputStream, out: FileOutputStream, cancelled: () -> Boolean) {
        val buf = ByteArray(CHUNK)
        var total = 0L
        while (true) {
            if (cancelled()) throw IOException("cancelled")
            val n = input.read(buf)
            if (n < 0) break
            out.write(buf, 0, n)
            total += n
            if (total > dev.blazer.files.logic.ViewerRules.IMAGE_MAX_BYTES) throw IOException("too large to view here")
        }
    }

    private fun coreCopy(item: ViewerItem, out: FileOutputStream, cancelled: () -> Boolean) {
        val location = item.location ?: throw IOException("no location")
        val handle = NativeBridge.nativeDocOpen(Core.ctx, location, 0)
        if (handle <= 0) throw IOException(Core.lastError())
        try {
            val buf = ByteArray(CHUNK)
            var offset = 0L
            while (true) {
                if (cancelled()) throw IOException("cancelled")
                val n = NativeBridge.nativeDocRead(handle, offset, buf)
                if (n < 0) throw IOException(Core.lastError())
                if (n == 0) break
                out.write(buf, 0, n)
                offset += n
                if (offset > dev.blazer.files.logic.ViewerRules.IMAGE_MAX_BYTES) throw IOException("too large to view here")
            }
        } finally {
            NativeBridge.nativeDocClose(handle)
        }
    }

    /** The head of a text file: at most [max] bytes, and whether more followed. */
    class Head(val bytes: ByteArray, val length: Int, val truncated: Boolean)

    /** Reads the first [max] bytes of [item] (one more, to know whether it was cut). */
    fun readHead(ctx: Context, item: ViewerItem, max: Int): Head {
        val buf = ByteArray(max + 1)
        var n = 0
        val local = item.localPath
        val host = item.hostUri
        if (local != null || host != null) {
            val input = if (local != null) File(local).inputStream() else ctx.contentResolver.openInputStream(host!!)
                ?: throw IOException("no stream")
            input.use {
                while (n < buf.size) {
                    val r = it.read(buf, n, buf.size - n)
                    if (r < 0) break
                    n += r
                }
            }
        } else {
            val location = item.location ?: throw IOException("no location")
            val handle = NativeBridge.nativeDocOpen(Core.ctx, location, 0)
            if (handle <= 0) throw IOException(Core.lastError())
            try {
                val chunk = ByteArray(CHUNK)
                while (n < buf.size) {
                    val r = NativeBridge.nativeDocRead(handle, n.toLong(), chunk)
                    if (r < 0) throw IOException(Core.lastError())
                    if (r == 0) break
                    val take = minOf(r, buf.size - n)
                    System.arraycopy(chunk, 0, buf, n, take)
                    n += take
                }
            } finally {
                NativeBridge.nativeDocClose(handle)
            }
        }
        val truncated = n > max
        return Head(buf, minOf(n, max), truncated)
    }

    private fun cacheName(item: ViewerItem): String {
        val md = MessageDigest.getInstance("SHA-1")
        item.location?.let { md.update(it) }
        item.hostUri?.let { md.update(it.toString().toByteArray()) }
        md.update(item.size.toString().toByteArray())
        val hex = md.digest().joinToString("") { "%02x".format(it) }
        val ext = item.name.substringAfterLast('.', "").lowercase().filter { it.isLetterOrDigit() }.take(8)
        return if (ext.isEmpty()) hex else "$hex.$ext"
    }
}
