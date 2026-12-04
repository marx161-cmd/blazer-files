package dev.blazer.files

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.pdf.PdfRenderer
import android.media.ThumbnailUtils
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.os.ParcelFileDescriptor
import android.os.Process
import android.util.Log
import android.util.LruCache
import android.util.Size
import android.widget.ImageView
import dev.blazer.files.logic.ThumbRules
import java.io.File
import java.util.concurrent.Future
import java.util.concurrent.LinkedBlockingDeque
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicInteger

/**
 * Thumbnails of local images, videos, audio covers and PDF first pages.
 *
 * - **Disk cache** `cacheDir/thumbs/<sha1>.webp` (key = path, size, mtime and
 *   size bucket, see [ThumbRules]), capped at [ThumbRules.DISK_CAP_BYTES]: the
 *   least recently used entries go first.  A file that has no thumbnail leaves
 *   an empty marker so it is not decoded again (until it changes).
 * - **Memory cache** for decoded bitmaps (1/16 of the heap).
 * - **Two background threads, newest request first**, so the rows on screen
 *   load before rows that already scrolled away; a row's request is cancelled
 *   when the row is rebound or recycled (decoders get a [CancellationSignal]).
 *
 * Used by the pane rows and by the provider's `openDocumentThumbnail`, which
 * share the cache.
 */
object Thumbnails {

    private const val TAG = "blazer-thumbs"
    private val main = Handler(Looper.getMainLooper())

    private val mem = object : LruCache<String, Bitmap>(
        (Runtime.getRuntime().maxMemory() / 16).toInt().coerceAtLeast(4 * 1024 * 1024)
    ) {
        override fun sizeOf(key: String, value: Bitmap): Int = value.allocationByteCount
    }

    /** A deque used as a stack: `execute` puts new work in front. */
    private class LifoQueue : LinkedBlockingDeque<Runnable>() {
        override fun offer(e: Runnable): Boolean = offerFirst(e)
    }

    private val pool = ThreadPoolExecutor(2, 2, 30, TimeUnit.SECONDS, LifoQueue()) { r ->
        Thread({
            Process.setThreadPriority(Process.THREAD_PRIORITY_BACKGROUND)
            r.run()
        }, "blazer-thumbs").apply { isDaemon = true }
    }.apply { allowCoreThreadTimeOut(true) }

    private val writes = AtomicInteger()
    @Volatile private var dir: File? = null

    private fun dir(context: Context): File =
        dir ?: File(context.applicationContext.cacheDir, "thumbs").also {
            it.mkdirs()
            dir = it
        }

    /** One pending row request, kept in the icon's tag. */
    private class Request(val key: String, val signal: CancellationSignal) {
        @Volatile var future: Future<*>? = null
        fun cancel() {
            signal.cancel()
            future?.cancel(true)
        }
    }

    fun canThumb(mime: String?): Boolean = ThumbRules.typeOf(mime) != null

    /**
     * A bitmap already in memory, or null.  [size] and [mtimeMs] come from
     * the listing the row was bound from, so a bind does no file I/O.
     */
    fun cached(file: File, size: Long, mtimeMs: Long, px: Int): Bitmap? =
        mem.get(memKey(file, size, mtimeMs, ThumbRules.bucket(px)))

    private fun memKey(file: File, size: Long, mtimeMs: Long, bucket: Int) = "${file.path}|$size|$mtimeMs|$bucket"

    /** Cancels the icon's pending request (rebind, recycle). */
    fun cancel(view: ImageView) {
        (view.getTag(R.id.thumb_request) as? Request)?.cancel()
        view.setTag(R.id.thumb_request, null)
    }

    /**
     * Loads [file]'s thumbnail off the main thread and hands it to [onLoaded]
     * on the main thread — only if [view] still waits for this very request.
     */
    fun request(
        view: ImageView,
        file: File,
        size: Long,
        mtimeMs: Long,
        mime: String?,
        px: Int,
        onLoaded: (Bitmap) -> Unit,
    ) {
        cancel(view)
        val type = ThumbRules.typeOf(mime) ?: return
        val bucket = ThumbRules.bucket(px)
        val key = memKey(file, size, mtimeMs, bucket)
        mem.get(key)?.let { onLoaded(it); return }
        val req = Request(key, CancellationSignal())
        view.setTag(R.id.thumb_request, req)
        val context = view.context.applicationContext
        req.future = pool.submit {
            if (req.signal.isCanceled) return@submit
            val bmp = try {
                diskThumb(context, file, type, bucket, req.signal)?.let { BitmapFactory.decodeFile(it.path) }
            } catch (e: Exception) {
                null
            } ?: return@submit
            mem.put(key, bmp)
            main.post {
                if (view.getTag(R.id.thumb_request) === req && !req.signal.isCanceled) {
                    view.setTag(R.id.thumb_request, null)
                    onLoaded(bmp)
                }
            }
        }
    }

    /**
     * Blocking: the cache file holding [file]'s thumbnail at [px]'s bucket,
     * made now if needed; null when the file has none.  Off the main thread.
     */
    fun diskThumb(context: Context, file: File, mime: String?, px: Int, signal: CancellationSignal?): File? {
        val type = ThumbRules.typeOf(mime) ?: return null
        return diskThumb(context, file, type, ThumbRules.bucket(px), signal)
    }

    private fun diskThumb(
        context: Context,
        file: File,
        type: ThumbRules.Type,
        bucket: Int,
        signal: CancellationSignal?,
    ): File? {
        val length = file.length()
        if (!file.isFile || length <= 0 || length > ThumbRules.MAX_SOURCE_BYTES) return null
        val cacheDir = dir(context)
        val out = File(cacheDir, ThumbRules.key(file.path, length, file.lastModified(), bucket) + ".webp")
        if (out.exists()) {
            if (out.length() == 0L) return null // known: no thumbnail
            out.setLastModified(System.currentTimeMillis()) // LRU touch
            return out
        }
        signal?.throwIfCanceled()
        val bmp = try {
            make(file, type, bucket, signal)
        } catch (e: android.os.OperationCanceledException) {
            throw e
        } catch (e: Exception) {
            Log.d(TAG, "no thumbnail for ${file.name}: $e")
            null
        } catch (e: OutOfMemoryError) {
            null
        }
        signal?.throwIfCanceled()
        val tmp = File(cacheDir, out.name + ".tmp-" + Thread.currentThread().id)
        try {
            if (bmp == null) {
                tmp.writeBytes(ByteArray(0))
            } else {
                tmp.outputStream().use { bmp.compress(Bitmap.CompressFormat.WEBP_LOSSY, 80, it) }
                bmp.recycle()
            }
            if (!tmp.renameTo(out)) tmp.delete()
        } catch (e: Exception) {
            tmp.delete()
            return null
        }
        if (writes.incrementAndGet() % 25 == 0) trim(cacheDir)
        return if (out.length() > 0) out else null
    }

    private fun make(file: File, type: ThumbRules.Type, px: Int, signal: CancellationSignal?): Bitmap? {
        val size = Size(px, px)
        return when (type) {
            ThumbRules.Type.IMAGE -> ThumbnailUtils.createImageThumbnail(file, size, signal)
            ThumbRules.Type.VIDEO -> ThumbnailUtils.createVideoThumbnail(file, size, signal)
            ThumbRules.Type.AUDIO -> ThumbnailUtils.createAudioThumbnail(file, size, signal)
            ThumbRules.Type.PDF -> pdfFirstPage(file, px)
        }
    }

    /** The first page of a PDF on white, its longer edge [px] pixels. */
    private fun pdfFirstPage(file: File, px: Int): Bitmap? {
        ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY).use { fd ->
            PdfRenderer(fd).use { renderer ->
                if (renderer.pageCount < 1) return null
                renderer.openPage(0).use { page ->
                    val scale = px.toFloat() / maxOf(page.width, page.height).coerceAtLeast(1)
                    val w = (page.width * scale).toInt().coerceAtLeast(1)
                    val h = (page.height * scale).toInt().coerceAtLeast(1)
                    val bmp = Bitmap.createBitmap(w, h, Bitmap.Config.ARGB_8888)
                    bmp.eraseColor(Color.WHITE)
                    page.render(bmp, null, null, PdfRenderer.Page.RENDER_MODE_FOR_DISPLAY)
                    return bmp
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // server thumbnails (Immich): fetched bytes, cached as they come

    /** A bitmap of a server thumbnail already in memory, or null. */
    fun cachedRemote(key: String, size: Long, mtimeMs: Long, px: Int): Bitmap? =
        mem.get(remoteMemKey(key, size, mtimeMs, ThumbRules.bucket(px)))

    private fun remoteMemKey(key: String, size: Long, mtimeMs: Long, bucket: Int) = "remote|$key|$size|$mtimeMs|$bucket"

    /**
     * Like [request], for a file whose thumbnail a server makes: [fetch] gets
     * the image bytes (`large` for the big bucket) on a thumbnail thread.
     */
    fun requestRemote(
        view: ImageView,
        key: String,
        size: Long,
        mtimeMs: Long,
        px: Int,
        fetch: (large: Boolean) -> ByteArray?,
        onLoaded: (Bitmap) -> Unit,
    ) {
        cancel(view)
        val bucket = ThumbRules.bucket(px)
        val mkey = remoteMemKey(key, size, mtimeMs, bucket)
        mem.get(mkey)?.let { onLoaded(it); return }
        val req = Request(mkey, CancellationSignal())
        view.setTag(R.id.thumb_request, req)
        val context = view.context.applicationContext
        req.future = pool.submit {
            if (req.signal.isCanceled) return@submit
            val bmp = try {
                remoteDisk(context, key, size, mtimeMs, bucket, req.signal, fetch)?.let { decodeScaled(it, bucket) }
            } catch (e: Exception) {
                null
            } ?: return@submit
            mem.put(mkey, bmp)
            main.post {
                if (view.getTag(R.id.thumb_request) === req && !req.signal.isCanceled) {
                    view.setTag(R.id.thumb_request, null)
                    onLoaded(bmp)
                }
            }
        }
    }

    /** Decode a cached server image, subsampled down to about [px]. */
    private fun decodeScaled(file: File, px: Int): Bitmap? {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, bounds)
        var sample = 1
        while (maxOf(bounds.outWidth, bounds.outHeight) / (sample * 2) >= px) sample *= 2
        return BitmapFactory.decodeFile(file.path, BitmapFactory.Options().apply { inSampleSize = sample })
    }

    /**
     * Blocking: the cache file holding a server thumbnail for [key] (a place
     * spec plus path) at [px]'s bucket, fetched now if needed; null when the
     * server has none.  A failed fetch (server away) is not remembered, so
     * the next look tries again.
     */
    fun remoteDisk(
        context: Context,
        key: String,
        size: Long,
        mtimeMs: Long,
        px: Int,
        signal: CancellationSignal?,
        fetch: (large: Boolean) -> ByteArray?,
    ): File? {
        val bucket = ThumbRules.bucket(px)
        val cacheDir = dir(context)
        val out = File(cacheDir, ThumbRules.key("remote:$key", size, mtimeMs, bucket) + ".img")
        if (out.exists() && out.length() > 0) {
            out.setLastModified(System.currentTimeMillis())
            return out
        }
        signal?.throwIfCanceled()
        val bytes = fetch(bucket > ThumbRules.SMALL) ?: return null
        signal?.throwIfCanceled()
        val tmp = File(cacheDir, out.name + ".tmp-" + Thread.currentThread().id)
        try {
            tmp.writeBytes(bytes)
            if (!tmp.renameTo(out)) tmp.delete()
        } catch (e: Exception) {
            tmp.delete()
            return null
        }
        if (writes.incrementAndGet() % 25 == 0) trim(cacheDir)
        return out.takeIf { it.length() > 0 }
    }

    /** Keeps the disk cache under its cap (least recently used first). */
    private fun trim(cacheDir: File) {
        val files = cacheDir.listFiles().orEmpty()
        val entries = files.map { ThumbRules.Entry(it.name, it.length(), it.lastModified()) }
        val drop = ThumbRules.toTrim(entries).map { it.name }.toHashSet()
        for (f in files) if (f.name in drop) f.delete()
    }

    /** Trim once when the app starts (a background thread). */
    fun trimSoon(context: Context) {
        val d = dir(context)
        pool.execute { trim(d) }
    }
}
