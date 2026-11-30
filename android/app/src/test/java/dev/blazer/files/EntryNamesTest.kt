package dev.blazer.files

import dev.blazer.files.logic.EntryNames
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class EntryNamesTest {
    @Test fun rejects_the_empty_and_dot_names() {
        assertFalse(EntryNames.isValid(""))
        assertFalse(EntryNames.isValid("   "))
        assertFalse(EntryNames.isValid("."))
        assertFalse(EntryNames.isValid(".."))
    }

    @Test fun rejects_separators_and_nul() {
        assertFalse(EntryNames.isValid("a/b"))
        assertFalse(EntryNames.isValid("/lead"))
        assertFalse(EntryNames.isValid("a\u0000b"))
    }

    @Test fun accepts_ordinary_and_non_ascii_names() {
        assertTrue(EntryNames.isValid("notes.txt"))
        assertTrue(EntryNames.isValid(" spaced "))
        assertTrue(EntryNames.isValid("Grüße 日誌"))
        assertTrue(EntryNames.isValid("a.b.c"))
    }
}
