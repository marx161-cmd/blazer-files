package dev.blazer.files

import dev.blazer.files.logic.PropertyFacts
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.nio.ByteBuffer
import java.nio.ByteOrder

/** Properties additions (round 3): checksum status records and EXIF basics. */
class PropertyFactsTest {

    private fun record(state: Int, code: Int, done: Long, total: Long, text: String): ByteArray {
        val t = text.toByteArray()
        val b = ByteBuffer.allocate(21 + t.size).order(ByteOrder.LITTLE_ENDIAN)
        b.put(state.toByte()).putInt(code).putLong(done).putLong(total).put(t)
        return b.array()
    }

    @Test fun a_running_record_gives_progress() {
        val s = PropertyFacts.decodeStatus(record(0, 0, 512, 2048, ""))!!
        assertFalse(s.finished)
        assertEquals(250, s.permille)
        assertEquals(emptyList<Pair<String, String>>(), s.results())
        assertEquals(-1, PropertyFacts.decodeStatus(record(0, 0, 0, 0, ""))!!.permille)
    }

    @Test fun a_done_record_lists_one_result_per_algorithm() {
        val s = PropertyFacts.decodeStatus(record(1, 0, 10, 10, "BLAKE3 abc123\nSHA-256 def456"))!!
        assertTrue(s.finished)
        assertEquals(listOf("BLAKE3" to "abc123", "SHA-256" to "def456"), s.results())
        assertEquals(1000, s.permille)
    }

    @Test fun a_failed_record_keeps_code_and_text() {
        val s = PropertyFacts.decodeStatus(record(2, 21, 0, 0, "is-a-directory"))!!
        assertEquals(PropertyFacts.STATE_FAILED, s.state)
        assertEquals(21, s.code)
        assertEquals("is-a-directory", s.text)
        assertEquals(emptyList<Pair<String, String>>(), s.results())
    }

    @Test fun broken_records_are_refused() {
        assertNull(PropertyFacts.decodeStatus(null))
        assertNull(PropertyFacts.decodeStatus(ByteArray(20)))
        assertNull(PropertyFacts.decodeStatus(record(9, 0, 0, 0, "")))
    }

    @Test fun camera_joins_make_and_model_once() {
        assertEquals("Google Pixel 10 Pro", PropertyFacts.camera("Google", "Pixel 10 Pro"))
        assertEquals("Canon EOS R6", PropertyFacts.camera("Canon", "Canon EOS R6"))
        assertEquals("X100V", PropertyFacts.camera(null, "X100V"))
        assertEquals("FUJIFILM", PropertyFacts.camera("FUJIFILM ", " "))
        assertNull(PropertyFacts.camera(null, ""))
    }

    @Test fun exif_dates_read_as_dates() {
        assertEquals("2026-12-16 18:05:00", PropertyFacts.exifDate("2026:12:16 18:05:00"))
        assertNull(PropertyFacts.exifDate("0000:00:00 00:00:00"))
        assertNull(PropertyFacts.exifDate("  "))
        assertEquals("yesterday", PropertyFacts.exifDate("yesterday"))
    }

    @Test fun gps_is_only_a_yes_until_tapped() {
        val facts = PropertyFacts.exifFacts("2026:01:02 03:04:05", "Google", "Pixel", 4000, 3000, doubleArrayOf(52.52, 13.405))
        assertEquals(listOf("Date taken", "Camera", "Dimensions", "GPS"), facts.map { it.label })
        val gps = facts.last()
        assertFalse("coordinates must not be in the shown value", gps.value.contains("52.5"))
        assertEquals("52.520000, 13.405000", gps.secret)
        assertEquals("4000 × 3000", facts[2].value)
    }

    @Test fun missing_exif_still_answers_the_gps_question() {
        val facts = PropertyFacts.exifFacts(null, null, null, 0, 0, null)
        assertEquals(1, facts.size)
        assertEquals("no", facts[0].value)
        assertNull(facts[0].secret)
        assertEquals("no", PropertyFacts.exifFacts(null, null, null, 0, 0, doubleArrayOf(Double.NaN, 1.0)).last().value)
    }

    @Test fun exif_images_by_extension() {
        assertTrue(PropertyFacts.isExifImage("IMG_1.JPG"))
        assertTrue(PropertyFacts.isExifImage("a.heic"))
        assertFalse(PropertyFacts.isExifImage("clip.mp4"))
        assertFalse(PropertyFacts.isExifImage("jpg"))
    }

    @Test fun only_a_regular_file_mode_is_read_for_exif() {
        assertTrue(PropertyFacts.isRegularFileMode(0x81A4)) // -rw-r--r--
        assertFalse(PropertyFacts.isRegularFileMode(0x11B6)) // FIFO
        assertFalse(PropertyFacts.isRegularFileMode(0x21B6)) // char device (/dev/zero)
        assertFalse(PropertyFacts.isRegularFileMode(0x61B0)) // block device
        assertFalse(PropertyFacts.isRegularFileMode(0xA1FF)) // symlink
        assertFalse(PropertyFacts.isRegularFileMode(0x41ED)) // folder
        assertFalse(PropertyFacts.isRegularFileMode(0xC1ED)) // socket
    }
}
