package dev.blazer.files

import dev.blazer.files.logic.ThumbRules
import dev.blazer.files.provider.DocIds
import dev.blazer.files.provider.DocumentOps
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Step 5, thumbnails: which files get one, the cache key and the size cap. */
class ThumbRulesTest {

    @Test
    fun imagesVideosAudioAndPdfGetThumbnailsNothingElse() {
        assertEquals(ThumbRules.Type.IMAGE, ThumbRules.typeOf("image/jpeg"))
        assertEquals(ThumbRules.Type.IMAGE, ThumbRules.typeOf("IMAGE/HEIC"))
        assertEquals(ThumbRules.Type.VIDEO, ThumbRules.typeOf("video/mp4"))
        assertEquals(ThumbRules.Type.AUDIO, ThumbRules.typeOf("audio/flac"))
        assertEquals(ThumbRules.Type.PDF, ThumbRules.typeOf("application/pdf"))
        for (m in listOf(null, "", "image/svg+xml", "text/plain", "application/zip", "vnd.android.document/directory")) {
            assertNull(m, ThumbRules.typeOf(m))
        }
    }

    @Test
    fun requestsMapToTwoSharedBuckets() {
        assertEquals(ThumbRules.SMALL, ThumbRules.bucket(72))
        assertEquals(ThumbRules.SMALL, ThumbRules.bucket(192))
        assertEquals(ThumbRules.LARGE, ThumbRules.bucket(193))
        assertEquals(ThumbRules.LARGE, ThumbRules.bucket(4000))
    }

    @Test
    fun aChangedFileGetsANewKey() {
        val k = ThumbRules.key("/sd/a.jpg", 10, 1000, 192)
        assertEquals(40, k.length)
        assertEquals(k, ThumbRules.key("/sd/a.jpg", 10, 1000, 192))
        assertNotEquals(k, ThumbRules.key("/sd/a.jpg", 11, 1000, 192))
        assertNotEquals(k, ThumbRules.key("/sd/a.jpg", 10, 1001, 192))
        assertNotEquals(k, ThumbRules.key("/sd/a.jpg", 10, 1000, 512))
        assertNotEquals(k, ThumbRules.key("/sd/b.jpg", 10, 1000, 192))
    }

    @Test
    fun theTrimDropsTheLeastRecentlyUsedDownToThreeQuarters() {
        val e = (1..10).map { ThumbRules.Entry("t$it", 10, lastUsedMs = it.toLong()) }
        assertTrue(ThumbRules.toTrim(e, cap = 100).isEmpty())
        val drop = ThumbRules.toTrim(e, cap = 80)
        // 100 bytes, cap 80 -> down to 60: the four oldest go
        assertEquals(listOf("t1", "t2", "t3", "t4"), drop.map { it.name })
    }

    @Test
    fun onlyLocalMediaRowsAdvertiseAThumbnail() {
        assertEquals(DocumentOps.FLAG_SUPPORTS_THUMBNAIL, DocumentOps.thumbnailFlag(DocIds.Kind.LOCAL, "image/png"))
        assertEquals(1, DocumentOps.FLAG_SUPPORTS_THUMBNAIL)
        assertEquals(0, DocumentOps.thumbnailFlag(DocIds.Kind.LOCAL, "text/plain"))
        assertEquals(0, DocumentOps.thumbnailFlag(DocIds.Kind.NETWORK, "image/png"))
        assertEquals(0, DocumentOps.thumbnailFlag(DocIds.Kind.SYSTEM_ROOT, "image/png"))
    }
}
