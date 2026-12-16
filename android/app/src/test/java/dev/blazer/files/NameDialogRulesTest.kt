package dev.blazer.files

import dev.blazer.files.logic.NameDialogRules
import dev.blazer.files.logic.NameDialogRules.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Round 1: name dialogs stay open on "exists" / "invalid". */
class NameDialogRulesTest {

    @Test
    fun waitsThenClosesOnlyOnSuccess() {
        assertEquals(After.WAIT, NameDialogRules.after(false, false, false, 0))
        assertEquals(After.CLOSE, NameDialogRules.after(true, false, false, 0))
        assertEquals(After.CLOSE, NameDialogRules.after(true, false, true, 0))
        assertEquals(After.EXISTS, NameDialogRules.after(true, true, false, NameDialogRules.ERR_EXISTS))
        assertEquals(After.INVALID, NameDialogRules.after(true, true, false, NameDialogRules.ERR_INVALID_NAME))
        assertEquals(After.FAILED, NameDialogRules.after(true, true, false, 6))
    }

    @Test
    fun anEvictedJobIsNeverASuccessThatWasNotSeen() {
        // No kept outcome: the dialog stays, saying the result is unknown.
        assertEquals(After.UNKNOWN, NameDialogRules.afterEvicted(false, false, false, 0))
        // A kept outcome answers exactly like a live finished job.
        assertEquals(After.CLOSE, NameDialogRules.afterEvicted(true, false, false, 0))
        assertEquals(After.CLOSE, NameDialogRules.afterEvicted(true, false, true, 0))
        assertEquals(After.EXISTS, NameDialogRules.afterEvicted(true, true, false, NameDialogRules.ERR_EXISTS))
        assertEquals(
            After.INVALID,
            NameDialogRules.afterEvicted(true, true, false, NameDialogRules.ERR_INVALID_NAME),
        )
        assertEquals(After.FAILED, NameDialogRules.afterEvicted(true, true, false, 6))
    }

    @Test
    fun codesMatchTheCore() {
        // fs-types FsErrorKind::code: Exists = 2, InvalidName = 9.
        assertEquals(2, NameDialogRules.ERR_EXISTS)
        assertEquals(9, NameDialogRules.ERR_INVALID_NAME)
    }

    @Test
    fun takenIgnoresTheOwnName() {
        val names = setOf("a.txt", "B")
        val existing: (ByteArray) -> Boolean = { String(it) in names }
        assertTrue(NameDialogRules.taken("a.txt".toByteArray(), existing))
        assertFalse(NameDialogRules.taken("c".toByteArray(), existing))
        assertFalse(NameDialogRules.taken("B".toByteArray(), existing, self = "B".toByteArray()))
        assertTrue(NameDialogRules.taken("B".toByteArray(), existing, self = "x".toByteArray()))
        // Exact bytes: a case-only rename is not "taken" here (the core decides).
        assertFalse(NameDialogRules.taken("b".toByteArray(), existing, self = "B".toByteArray()))
    }
}
