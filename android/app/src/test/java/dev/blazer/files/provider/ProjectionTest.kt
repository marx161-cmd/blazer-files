package dev.blazer.files.provider

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Test

/**
 * Every provider query answers with the caller's projection (2026-12-24, Acode:
 * AndroidX `DocumentFile.canWrite()` asks for `{flags}` alone and reads column 0
 * as a long; with the fixed columns column 0 was the document id, so every
 * DocumentFile check of a granted tree failed).
 *
 * The names below stand in for the provider's columns; the helpers only match
 * names, so the real Android constants are not needed on the host.
 */
class ProjectionTest {

    private val defaults = arrayOf("document_id", "_display_name", "mime_type", "flags", "last_modified", "_size")
    private val values = listOf<Any?>("termux:c2hhZGVycw", "shaders", "vnd.android.document/directory", 0x3e, 1_700L, null)

    @Test
    fun noProjectionGivesTheDefaultColumns() {
        assertSame(defaults, projectedColumns(null, defaults))
        assertArrayEquals(values.toTypedArray(), projectRow(defaults, defaults, values))
    }

    @Test
    fun aSingleColumnProjectionPutsThatValueInColumnZero() {
        val flags = projectedColumns(arrayOf("flags"), defaults)
        assertArrayEquals(arrayOf("flags"), flags)
        assertArrayEquals(arrayOf<Any?>(0x3e), projectRow(flags, defaults, values))

        val mime = projectedColumns(arrayOf("mime_type"), defaults)
        assertArrayEquals(arrayOf<Any?>("vnd.android.document/directory"), projectRow(mime, defaults, values))
    }

    @Test
    fun theCallersOrderIsKept() {
        val columns = projectedColumns(arrayOf("_size", "document_id", "last_modified"), defaults)
        assertArrayEquals(arrayOf<Any?>(null, "termux:c2hhZGVycw", 1_700L), projectRow(columns, defaults, values))
    }

    @Test
    fun aColumnTheProviderDoesNotFillIsPresentAndNull() {
        val columns = projectedColumns(arrayOf("summary", "flags", "icon"), defaults)
        val row = projectRow(columns, defaults, values)
        assertEquals(3, row.size)
        assertNull(row[0])
        assertEquals(0x3e, row[1])
        assertNull(row[2])
    }

    @Test
    fun aRepeatedColumnIsFilledEachTime() {
        val columns = projectedColumns(arrayOf("flags", "flags"), defaults)
        assertArrayEquals(arrayOf<Any?>(0x3e, 0x3e), projectRow(columns, defaults, values))
    }

    @Test
    fun anEmptyProjectionGivesNoColumns() {
        val columns = projectedColumns(emptyArray(), defaults)
        assertEquals(0, columns.size)
        assertEquals(0, projectRow(columns, defaults, values).size)
    }

    @Test
    fun theProjectionArrayIsCopied() {
        val asked = arrayOf("flags")
        val columns = projectedColumns(asked, defaults)
        asked[0] = "mime_type"
        assertArrayEquals(arrayOf("flags"), columns)
    }

    @Test
    fun theRealRowBuilderFitsTheDefaults() {
        val row = documentRowValues("termux:", "Termux home", "vnd.android.document/directory", 5L, null, 8)
        assertArrayEquals(arrayOf<Any?>(8), projectRow(arrayOf("flags"), defaults, row))
    }
}
