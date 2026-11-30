package dev.blazer.files.provider

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

/**
 * The positional contract of one document row (review F1).
 *
 * `MatrixCursor` rows are positional — `RowBuilder.add` appends to the next
 * slot — so a value that is skipped shifts every later column.  The provider
 * used to add `COLUMN_LAST_MODIFIED` only when the mtime was known and then add
 * `COLUMN_SIZE` unconditionally, which put the size in the date column and left
 * the size reading 0 for every entry without an mtime.
 *
 * The row builder is pure Kotlin ([documentRowValues]), so the layout is pinned
 * here by slot.  The column names are Android constants used only by the
 * provider (`DOCUMENT_COLUMNS`), and this test deliberately does not restate
 * them: a hard-coded copy of the names would look like a check of the provider's
 * order while asserting nothing about it.  The slot meanings are documented at
 * [documentRowValues] itself.
 */
class DocumentRowValuesTest {

    @Test
    fun everyRowHasOneValuePerColumnInOrder() {
        val slotCount = 6 // DOCUMENT_COLUMNS: id, name, mime, flags, mtime, size
        val values = documentRowValues(
            documentId = "termux:",
            displayName = "Termux home",
            mime = "vnd.android.document/directory",
            mtimeMs = 1_700_000_000_000,
            size = null,
            flags = 0,
        )
        assertEquals(
            "one value per column, never a skipped slot",
            slotCount,
            values.size,
        )
        assertEquals("termux:", values[0])
        assertEquals("Termux home", values[1])
        assertEquals("vnd.android.document/directory", values[2])
        assertEquals("a read-only row has no flags", 0, values[3])
        assertEquals(1_700_000_000_000L, values[4])
        assertNull("a directory has no size", values[5])
    }

    @Test
    fun anUnknownMtimeKeepsItsSlotAndTheSizeStaysInItsOwn() {
        // This is the exact shape that used to break: a file with a size and no
        // mtime (the core writes NONE_I64 for an entry whose time it does not
        // know).  The size must land in COLUMN_SIZE, not in the date column.
        val values = documentRowValues(
            documentId = "root:ZGF0YQ",
            displayName = "data.bin",
            mime = "application/octet-stream",
            mtimeMs = null,
            size = 4096,
            flags = 0,
        )
        assertEquals(6, values.size)
        assertNull("unknown mtime is a null date, not a shifted value", values[4])
        assertEquals("the size keeps its own slot", 4096L, values[5])
    }

    @Test
    fun aRowWithNeitherTimeNorSizeStillHasSixSlots() {
        val values = documentRowValues("apps:", "Apps", "vnd.android.document/directory", null, null, 0)
        assertEquals(6, values.size)
        assertNull(values[4])
        assertNull(values[5])
    }

    @Test
    fun aWriteCapabilityLandsInTheFlagsSlot() {
        // The flag is part of the row, not a second place the provider could
        // forget: the framework reads COLUMN_FLAGS and nothing else.
        val values = documentRowValues(
            documentId = "termux:ZmlsZS50eHQ",
            displayName = "file.txt",
            mime = "text/plain",
            mtimeMs = null,
            size = 10,
            flags = DocumentOps.FLAG_SUPPORTS_WRITE,
        )
        assertEquals(DocumentOps.FLAG_SUPPORTS_WRITE, values[3])
        assertEquals("the size is still in its own slot", 10L, values[5])
        assertEquals("the mtime slot is still null", null, values[4])
    }
}
