package dev.blazer.files.logic

import java.security.MessageDigest

/**
 * The pure half of thumbnails (unit-tested): which files get one, the pixel
 * bucket a request maps to, the disk-cache key, and which cache files a trim
 * removes.
 */
object ThumbRules {

    /** Two sizes only, so the pane and the provider share cache entries. */
    const val SMALL = 192
    const val LARGE = 512

    /** The disk cache's size cap; a trim goes down to [TRIM_TO] of it. */
    const val DISK_CAP_BYTES = 64L * 1024 * 1024
    const val TRIM_TO = 0.75

    /** Larger files are not opened for a thumbnail (a 4 GB video, a huge TIFF). */
    const val MAX_SOURCE_BYTES = 2L * 1024 * 1024 * 1024

    enum class Type { IMAGE, VIDEO, AUDIO, PDF }

    fun typeOf(mime: String?): Type? {
        val m = mime?.lowercase() ?: return null
        return when {
            // Vector and raw-ish formats ImageDecoder cannot decode are left out.
            m == "image/svg+xml" -> null
            m.startsWith("image/") -> Type.IMAGE
            m.startsWith("video/") -> Type.VIDEO
            m.startsWith("audio/") -> Type.AUDIO
            m == "application/pdf" -> Type.PDF
            else -> null
        }
    }

    /** The bucket for a requested edge length in pixels. */
    fun bucket(px: Int): Int = if (px <= SMALL) SMALL else LARGE

    /**
     * The cache key: path, size and mtime (a changed file gets a new key, an
     * old entry ages out by the trim) and the bucket.
     */
    fun key(path: String, size: Long, mtimeMs: Long, bucket: Int): String {
        val md = MessageDigest.getInstance("SHA-1")
        md.update(path.toByteArray(Charsets.UTF_8))
        md.update("|$size|$mtimeMs|$bucket".toByteArray(Charsets.UTF_8))
        return md.digest().joinToString("") { "%02x".format(it) }
    }

    /** One cache file as the trim sees it. */
    data class Entry(val name: String, val bytes: Long, val lastUsedMs: Long)

    /**
     * The entries to delete so the cache fits: nothing while the total is at
     * most [cap]; otherwise the least recently used until the total is at most
     * `cap * TRIM_TO`.
     */
    fun toTrim(entries: List<Entry>, cap: Long = DISK_CAP_BYTES): List<Entry> {
        var total = entries.sumOf { it.bytes }
        if (total <= cap) return emptyList()
        val goal = (cap * TRIM_TO).toLong()
        val out = ArrayList<Entry>()
        for (e in entries.sortedBy { it.lastUsedMs }) {
            if (total <= goal) break
            out.add(e)
            total -= e.bytes
        }
        return out
    }
}
