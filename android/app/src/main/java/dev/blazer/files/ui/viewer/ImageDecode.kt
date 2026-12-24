package dev.blazer.files.ui.viewer

/*
 * Adapted from twig (https://github.com/dev2ex/twig, GPL-3.0),
 * app/src/main/kotlin/com/twig/app/ui/ImageDecode.kt and AnimatedImage.kt.
 * Blazer changes 2026-12-24: decodes a local file path (the viewer copies a
 * picture from Termux / root / network places into its cache first), no SVG
 * (twig uses the AndroidSVG library; Blazer adds no dependency), no
 * auto-rotate-to-screen.  The decode-to-screen-size, the OOM step-down and the
 * hi-res region logic are twig's.  See NOTICE.
 */

import android.content.Context
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapRegionDecoder
import android.graphics.ImageDecoder
import android.graphics.Matrix
import android.graphics.Rect
import android.graphics.RectF
import android.graphics.drawable.AnimatedImageDrawable
import android.graphics.drawable.Drawable
import android.media.ExifInterface
import java.io.File
import kotlin.math.roundToInt
import kotlin.math.sqrt

/** Memory cap for hi-res chunks; see [decodeRegion]. */
private const val MAX_HIRES_SCREENS = 2
private const val MAX_HIRES_PX = 12_000_000L

/**
 * @param bmp     Downsampled bitmap with EXIF rotation applied.
 * @param actual  Bitmap → original image pixel ratio.
 * @param exifRot EXIF rotation angle already baked into [bmp].
 * @param path    Local file path, used when zooming in to re-decode a hi-res region.
 * @param origW/origH Original image dimensions in the file coordinate system (unrotated).
 */
class Decoded(
    val bmp: Bitmap,
    val actual: Float,
    val exifRot: Int,
    val path: String,
    val origW: Int,
    val origH: Int,
)

/** The screen-sized picture of [local], or null when the platform cannot decode it. */
internal fun decodeImage(ctx: Context, local: File): Decoded? {
    val path = local.absolutePath
    val opts = BitmapFactory.Options().apply { inJustDecodeBounds = true }
    BitmapFactory.decodeFile(path, opts)
    if (opts.outWidth <= 0 || opts.outHeight <= 0) return null
    val ow = opts.outWidth
    val oh = opts.outHeight
    val rot = exifDegrees(path)

    // Target size = what FIT on this screen needs, in either orientation (twig).
    val swapped = rot == 90 || rot == 270
    val dw = if (swapped) oh else ow
    val dh = if (swapped) ow else oh
    val dm = ctx.resources.displayMetrics
    val sw = dm.widthPixels.toFloat()
    val sh = dm.heightPixels.toFloat()
    val need = maxOf(
        minOf(sw / dw, sh / dh),
        minOf(sw / dh, sh / dw),
    ).coerceAtMost(1f)

    var sample = 1
    while (need * (sample * 2) <= 1f) sample *= 2
    val targetW = (ow * need).roundToInt().coerceAtLeast(1)

    var bmp: Bitmap? = null
    while (sample <= 64) {
        val s = sample
        val afterW = ow / s
        try {
            bmp = BitmapFactory.decodeFile(
                path,
                BitmapFactory.Options().apply {
                    inSampleSize = s
                    if (targetW < afterW) {
                        inScaled = true
                        inDensity = afterW
                        inTargetDensity = targetW
                    }
                },
            )
            break
        } catch (_: OutOfMemoryError) {
            sample *= 2
        }
    }
    if (bmp == null) return null
    // inTargetDensity was a pixel count: reset the density or the drawable shrinks it again (twig).
    bmp.density = dm.densityDpi
    val actual = ow.toFloat() / bmp.width
    if (rot != 0) bmp = rotate(bmp, rot)
    return Decoded(bmp, actual, rot, path, ow, oh)
}

/**
 * A hi-res piece of the visible area.  [rect] is in display-bitmap
 * coordinates (rotation [rot] and the downsample included); it is mapped back
 * to the file's coordinates for BitmapRegionDecoder and the piece rotated back.
 */
internal fun decodeRegion(d: Decoded, rot: Int, rect: RectF, scale: Float, vw: Int, vh: Int): Bitmap? {
    val s = d.actual
    val l = (rect.left * s).toInt(); val t = (rect.top * s).toInt()
    val r = (rect.right * s).toInt(); val bo = (rect.bottom * s).toInt()
    val ow = d.origW; val oh = d.origH
    val src = when (rot) {
        90 -> Rect(t, oh - r, bo, oh - l)
        180 -> Rect(ow - r, oh - bo, ow - l, oh - t)
        270 -> Rect(ow - bo, l, ow - t, r)
        else -> Rect(l, t, r, bo)
    }
    if (!src.intersect(0, 0, ow, oh) || src.width() < 1 || src.height() < 1) return null
    var rs = 1
    while (rs * 2 <= s / scale) rs *= 2
    val maxPx = minOf(vw.toLong() * vh * MAX_HIRES_SCREENS, MAX_HIRES_PX)
    while ((src.width().toLong() / rs) * (src.height() / rs) > maxPx) rs *= 2
    if (rs >= s) return null

    val dec = runCatching { BitmapRegionDecoder.newInstance(d.path) }.getOrNull() ?: return null
    val piece = try {
        var out: Bitmap? = null
        while (rs <= 64) {
            val cur = rs
            try {
                out = dec.decodeRegion(src, BitmapFactory.Options().apply { inSampleSize = cur })
                break
            } catch (_: OutOfMemoryError) {
                rs *= 2
            } catch (_: Throwable) {
                break
            }
        }
        out
    } finally {
        runCatching { dec.recycle() }
    } ?: return null
    if (rot == 0) return piece
    return try { rotate(piece, rot) } catch (_: OutOfMemoryError) { null }
}

internal fun exifDegrees(path: String): Int = runCatching {
    when (ExifInterface(path).getAttributeInt(ExifInterface.TAG_ORIENTATION, ExifInterface.ORIENTATION_NORMAL)) {
        ExifInterface.ORIENTATION_ROTATE_90 -> 90
        ExifInterface.ORIENTATION_ROTATE_180 -> 180
        ExifInterface.ORIENTATION_ROTATE_270 -> 270
        else -> 0
    }
}.getOrDefault(0)

internal fun rotate(bmp: Bitmap, deg: Int): Bitmap {
    val mtx = Matrix().apply { postRotate(deg.toFloat()) }
    return Bitmap.createBitmap(bmp, 0, 0, bmp.width, bmp.height, mtx, true)
}

internal class AnimatedImage(val drawable: Drawable, val actual: Float)

private class StaticImage : RuntimeException()

/**
 * An animated GIF / WebP as a live drawable sized for the screen, or null
 * when the file holds a single frame (then the static path shows it).  Only
 * the picture on screen owns a decoder (twig).
 */
internal fun decodeAnimation(context: Context, local: File): AnimatedImage? {
    var actual = 1f
    val drawable = try {
        ImageDecoder.decodeDrawable(ImageDecoder.createSource(local)) { decoder, info, _ ->
            if (!info.isAnimated) throw StaticImage()
            val w = info.size.width
            val h = info.size.height
            val dm = context.resources.displayMetrics
            val sw = dm.widthPixels.toFloat()
            val sh = dm.heightPixels.toFloat()
            val factor = minOf(
                1f,
                maxOf(minOf(sw / w, sh / h), minOf(sw / h, sh / w)),
                sqrt(12_000_000.0 / (w.toDouble() * h)).toFloat(),
            )
            val targetW = (w * factor).roundToInt().coerceAtLeast(1)
            decoder.setTargetSize(targetW, (h * factor).roundToInt().coerceAtLeast(1))
            actual = w.toFloat() / targetW
        }
    } catch (_: StaticImage) {
        return null
    }
    return if (drawable is AnimatedImageDrawable) AnimatedImage(drawable, actual) else null
}
