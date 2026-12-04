package dev.blazer.files

import dev.blazer.files.logic.ImmichRules
import dev.blazer.files.logic.PhotoPickRules
import dev.blazer.files.logic.PhotoPickRules.ACTION_GET_CONTENT
import dev.blazer.files.logic.PhotoPickRules.ACTION_OPEN_DOCUMENT
import dev.blazer.files.logic.PhotoPickRules.ACTION_PICK
import dev.blazer.files.logic.PhotoPickRules.ACTION_PICK_IMAGES
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Owner decision 2026-12-04: image/video picks go to the photo grid. */
class PhotoPickRulesTest {

    @Test
    fun mediaOnlyPicksGoToTheGrid() {
        assertTrue(PhotoPickRules.wantsGrid(ACTION_GET_CONTENT, "image/*", null, false))
        assertTrue(PhotoPickRules.wantsGrid(ACTION_GET_CONTENT, "video/mp4", null, false))
        assertTrue(PhotoPickRules.wantsGrid(ACTION_OPEN_DOCUMENT, "image/jpeg", null, false))
        // */* with only media types in EXTRA_MIME_TYPES (what stock sends to the photo picker too).
        assertTrue(PhotoPickRules.wantsGrid(ACTION_GET_CONTENT, "*/*", arrayOf("image/*", "video/*"), false))
        assertTrue(PhotoPickRules.wantsGrid(ACTION_PICK_IMAGES, null, null, false))
        assertTrue(PhotoPickRules.wantsGrid(ACTION_PICK, "vnd.android.cursor.dir/image", null, false))
    }

    @Test
    fun everythingElseKeepsTheFilePicker() {
        assertFalse(PhotoPickRules.wantsGrid(ACTION_GET_CONTENT, "*/*", null, false))
        assertFalse(PhotoPickRules.wantsGrid(ACTION_GET_CONTENT, "*/*", arrayOf("image/*", "application/pdf"), false))
        assertFalse(PhotoPickRules.wantsGrid(ACTION_GET_CONTENT, "application/pdf", null, false))
        assertFalse(PhotoPickRules.wantsGrid(ACTION_GET_CONTENT, null, null, false))
        assertFalse(PhotoPickRules.wantsGrid("android.intent.action.CREATE_DOCUMENT", "image/png", null, false))
        assertFalse(PhotoPickRules.wantsGrid("android.intent.action.OPEN_DOCUMENT_TREE", null, null, false))
        // The grid's own "Files…" comes back marked.
        assertFalse(PhotoPickRules.wantsGrid(ACTION_GET_CONTENT, "image/*", null, true))
    }

    @Test
    fun requestedTypes() {
        assertEquals(listOf("image/*", "video/*"), PhotoPickRules.requestedTypes(ACTION_PICK_IMAGES, null, null))
        assertEquals(listOf("video/*"), PhotoPickRules.requestedTypes(ACTION_PICK, "vnd.android.cursor.dir/video", null))
        assertEquals(listOf("image/png"), PhotoPickRules.requestedTypes(ACTION_GET_CONTENT, "*/*", arrayOf("image/png", " ")))
        assertEquals(emptyList<String>(), PhotoPickRules.requestedTypes(ACTION_GET_CONTENT, null, arrayOf()))
    }

    @Test
    fun selectionLimits() {
        assertEquals(1, PhotoPickRules.maxSelection(ACTION_GET_CONTENT, false, null))
        assertEquals(PhotoPickRules.MAX_SELECTION, PhotoPickRules.maxSelection(ACTION_GET_CONTENT, true, null))
        assertEquals(PhotoPickRules.MAX_SELECTION, PhotoPickRules.maxSelection(ACTION_OPEN_DOCUMENT, true, null))
        assertEquals(1, PhotoPickRules.maxSelection(ACTION_PICK, true, null))
        assertEquals(1, PhotoPickRules.maxSelection(ACTION_PICK_IMAGES, false, null))
        assertEquals(5, PhotoPickRules.maxSelection(ACTION_PICK_IMAGES, false, 5))
        assertEquals(PhotoPickRules.MAX_SELECTION, PhotoPickRules.maxSelection(ACTION_PICK_IMAGES, false, 10_000))
    }

    @Test
    fun acceptsOnlyAskedMedia() {
        val images = listOf("image/*")
        assertTrue(PhotoPickRules.accepts(images, "image/jpeg"))
        assertFalse(PhotoPickRules.accepts(images, "video/mp4"))
        assertFalse(PhotoPickRules.accepts(listOf("*/*"), "application/pdf"))
        assertTrue(PhotoPickRules.accepts(listOf("image/png"), "IMAGE/PNG"))
        assertFalse(PhotoPickRules.accepts(listOf("image/png"), "image/jpeg"))
        assertFalse(PhotoPickRules.accepts(images, null))
        assertTrue(PhotoPickRules.wantsImages(images))
        assertFalse(PhotoPickRules.wantsVideos(images))
    }

    @Test
    fun timelineOrderAndLabels() {
        assertEquals(listOf("2026", "2025", "2019"), PhotoPickRules.newestFirst(listOf("2019", "2026", "2025")))
        assertEquals(listOf("12", "04", "01"), PhotoPickRules.newestFirst(listOf("04", "01", "12")))
        assertEquals("December 2026", PhotoPickRules.monthLabel(2026, 12))
        assertNull(PhotoPickRules.monthLabel(2026, 13))
    }

    @Test
    fun theArchiveIsReadOnly() {
        assertFalse(ImmichRules.acceptsPaste("${ImmichRules.ARCHIVE}/2025/01"))
        assertFalse(ImmichRules.acceptsPaste(ImmichRules.ARCHIVE))
        assertEquals(0, ImmichRules.documentFlags(isDirectory = true, path = "${ImmichRules.ARCHIVE}/2025", netWrites = true))
    }
}
