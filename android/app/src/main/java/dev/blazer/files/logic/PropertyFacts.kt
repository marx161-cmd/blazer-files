package dev.blazer.files.logic

import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.Locale

/**
 * Pure rules of the Properties dialog's additions (round 3): the checksum
 * session's status record, and the EXIF basics of an image.
 */
object PropertyFacts {

    // -- checksums (rust-jni/src/hashing.rs) ---------------------------------

    /** Request bits: the algorithms fs-query's checksum.rs offers. */
    const val ALGO_BLAKE3 = 1
    const val ALGO_SHA256 = 2

    const val STATE_RUNNING = 0
    const val STATE_DONE = 1
    const val STATE_FAILED = 2
    const val STATE_CANCELLED = 3

    /** One decoded status record: `state u8 | code i32 | done u64 | total u64 | text`. */
    class ChecksumStatus(val state: Int, val code: Int, val done: Long, val total: Long, val text: String) {
        val finished: Boolean get() = state != STATE_RUNNING

        /** 0..1000 for a progress bar; -1 while the size is unknown. */
        val permille: Int get() = if (total <= 0) -1 else ((done.coerceAtMost(total) * 1000) / total).toInt()

        /** `algorithm -> hex` of a finished run (one line per algorithm). */
        fun results(): List<Pair<String, String>> {
            if (state != STATE_DONE) return emptyList()
            return text.lines().mapNotNull { line ->
                val at = line.lastIndexOf(' ')
                if (at <= 0) null else line.substring(0, at) to line.substring(at + 1)
            }
        }
    }

    fun decodeStatus(bytes: ByteArray?): ChecksumStatus? {
        if (bytes == null || bytes.size < 21) return null
        val b = ByteBuffer.wrap(bytes).order(ByteOrder.LITTLE_ENDIAN)
        val state = bytes[0].toInt() and 0xFF
        if (state > STATE_CANCELLED) return null
        return ChecksumStatus(
            state,
            b.getInt(1),
            b.getLong(5),
            b.getLong(13),
            String(bytes, 21, bytes.size - 21, Charsets.UTF_8),
        )
    }

    // -- EXIF ------------------------------------------------------------------

    /**
     * One line of the EXIF part.  [secret] is a value that is not shown until
     * the owner taps the line (GPS coordinates): [value] says only whether
     * there is one.
     */
    class Fact(val label: String, val value: String, val secret: String? = null)

    private val IMAGE_EXTENSIONS = setOf("jpg", "jpeg", "png", "webp", "heic", "heif", "dng", "avif")

    /**
     * True when an `st_mode` names a regular file (`S_ISREG`): the EXIF read
     * refuses everything else (FIFO, device, socket, folder, symlink).
     */
    fun isRegularFileMode(mode: Int): Boolean = (mode and 0xF000) == 0x8000

    /** True for a file name ExifInterface can read the basics of. */
    fun isExifImage(name: String): Boolean =
        name.substringAfterLast('.', "").lowercase(Locale.ROOT) in IMAGE_EXTENSIONS

    /** "Canon Canon EOS R6" -> "Canon EOS R6"; either part alone when the other is missing. */
    fun camera(make: String?, model: String?): String? {
        val mk = make?.trim().orEmpty()
        val md = model?.trim().orEmpty()
        return when {
            mk.isEmpty() && md.isEmpty() -> null
            mk.isEmpty() -> md
            md.isEmpty() -> mk
            md.startsWith(mk, ignoreCase = true) -> md
            else -> "$mk $md"
        }
    }

    /** `2026:12:16 18:05:00` (EXIF) -> `2026-12-16 18:05:00`. */
    fun exifDate(raw: String?): String? {
        val t = raw?.trim()?.takeIf { it.isNotEmpty() && !it.startsWith("0000") } ?: return null
        val m = Regex("""^(\d{4}):(\d{2}):(\d{2})(.*)$""").find(t) ?: return t
        val (y, mo, d, rest) = m.destructured
        return "$y-$mo-$d$rest"
    }

    fun coordinates(lat: Double, lon: Double): String =
        String.format(Locale.ROOT, "%.6f, %.6f", lat, lon)

    /**
     * The EXIF basics in display order: date taken, camera, dimensions, and
     * GPS as "yes" (coordinates as the [Fact.secret]) or "no".
     */
    fun exifFacts(
        dateTaken: String?,
        make: String?,
        model: String?,
        width: Int,
        height: Int,
        latLong: DoubleArray?,
        labels: Labels = Labels(),
    ): List<Fact> {
        val out = ArrayList<Fact>(4)
        exifDate(dateTaken)?.let { out.add(Fact(labels.date, it)) }
        camera(make, model)?.let { out.add(Fact(labels.camera, it)) }
        if (width > 0 && height > 0) out.add(Fact(labels.dimensions, "$width × $height"))
        val gps = latLong?.takeIf { it.size >= 2 && !it[0].isNaN() && !it[1].isNaN() }
        out.add(
            if (gps != null) Fact(labels.gps, labels.gpsHidden, coordinates(gps[0], gps[1]))
            else Fact(labels.gps, labels.gpsNone)
        )
        return out
    }

    class Labels(
        val date: String = "Date taken",
        val camera: String = "Camera",
        val dimensions: String = "Dimensions",
        val gps: String = "GPS",
        val gpsHidden: String = "yes (tap to show)",
        val gpsNone: String = "no",
    )
}
