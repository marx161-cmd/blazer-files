package dev.blazer.files

import dev.blazer.files.logic.NameDialogRules
import dev.blazer.files.logic.NameDialogRules.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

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

    /**
     * The two codes as the core defines them, read from fs-types' own
     * `FsErrorKind::code` (user.dir is android/app under Gradle).
     */
    @Test
    fun codesMatchTheCore() {
        val src = File("../../rust/crates/fs-types/src/error.rs")
        assertTrue("missing ${src.absolutePath}", src.isFile)
        val text = src.readText()
        fun code(kind: String): Int {
            val m = Regex("""FsErrorKind::$kind\s*=>\s*(\d+)\s*,""").find(text)
            assertNotNull("FsErrorKind::$kind => <code> not found in error.rs", m)
            return m!!.groupValues[1].toInt()
        }
        assertEquals(code("Exists"), NameDialogRules.ERR_EXISTS)
        assertEquals(code("InvalidName"), NameDialogRules.ERR_INVALID_NAME)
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
