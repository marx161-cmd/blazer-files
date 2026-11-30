package dev.blazer.files

import dev.blazer.files.logic.DeleteConfirm
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.PathDanger
import dev.blazer.files.logic.SelectionEntry
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.nio.file.Files
import java.nio.file.Path

/**
 * Review 14, M3: a Delete in ordinary user storage had no confirmation at all —
 * one tap on the Delete strip button removed the selection.  Every destructive
 * action now goes through [DeleteConfirm.plan], which always has at least the
 * ordinary dialog; a system-path grade adds its stronger dialogs on top.
 */
class DeleteConfirmTest {

    private val app = "/data/user/0/dev.blazer.files"
    private val delete = 1001
    private val system = 1002

    private fun entry(path: String, dir: Boolean = false, kind: Int = 0): SelectionEntry {
        val parent = PathBytes.of(path.substringBeforeLast('/').ifEmpty { "/" })
        return SelectionEntry(parent, path.substringAfterLast('/').toByteArray(), dir, kind = kind)
    }

    private fun plan(vararg paths: String, dir: Boolean = false, kind: Int = 0) =
        DeleteConfirm.plan(delete, system, paths.map { entry(it, dir, kind) }, app)

    // ------------------------------------------------------------------
    // The must-fix: no delete reaches the job engine without a dialog

    @Test
    fun everyDeleteInUserStorageAsks() {
        for (p in listOf(
            "/storage/emulated/0/DCIM/holiday.jpg",
            "/storage/emulated/0/DCIM",
            "/sdcard/Download/report.pdf",
            "/storage/emulated/0",
            "/storage",
            "/sdcard",
            "/mnt/user/0/emulated/0/Music",
            "/data/data/com.termux/files/home/notes.txt",
            "/data/data/com.termux/files/home/.ssh",
            "/data/data/com.termux/files/home",
        )) {
            val steps = plan(p)
            assertEquals("$p: user storage needs the plain dialog", 1, steps.size)
            assertEquals("$p", PathDanger.Grade.NONE, steps[0].grade)
            assertFalse("$p", steps[0].systemPath)
            assertTrue("$p must name the item", steps[0].message.contains(
                p.substringAfterLast('/').ifEmpty { p },
            ))
        }
    }

    /** The plan is never empty, and an empty selection cannot crash it. */
    @Test
    fun thePlanIsNeverEmpty() {
        assertEquals(1, plan("/storage/emulated/0/a.jpg").size)
        assertEquals(1, DeleteConfirm.plan(delete, system, emptyList(), app).size)
        assertEquals(2, plan("/data/local/tmp/x").size)
        assertEquals(3, plan("/data/system/packages.xml").size)
    }

    /** A folder delete says "and everything in it". */
    @Test
    fun aFolderDeleteSaysSo() {
        val steps = plan("/storage/emulated/0/DCIM/Camera", dir = true)
        assertEquals(1, steps.size)
        assertTrue(steps[0].message.contains("Camera"))
        assertTrue(steps[0].message, steps[0].message.contains("everything in it"))
    }

    /** A root target gets the strong dialog even inside user storage. */
    @Test
    fun aRootTargetInsideUserStorageIsStrong() {
        val steps = plan("/storage/emulated/0/Android/data/com.whatsapp", kind = 2)
        assertEquals(2, steps.size)
        assertEquals(PathDanger.Grade.STRONG, steps[1].grade)
        assertTrue(steps[1].message, steps[1].message.contains("root:/storage"))
    }

    /** Outside the user's storage: the plain dialog, then the strong one. */
    @Test
    fun aSystemPathAddsTheStrongDialogsOnTop() {
        val none = plan("/storage/emulated/0/a.jpg")
        val strong = plan("/data/local/tmp/x")
        val double = plan("/data/system/packages.xml")
        assertEquals(1, none.size)
        assertEquals(2, strong.size)
        assertEquals(3, double.size)
        // The first dialog is the ordinary one in every case.
        assertTrue(none[0].message.startsWith("1 item"))
        assertTrue(double[0].message.startsWith("1 item"))
        assertTrue(strong[1].message.contains("• x"))
        assertTrue(double[2].systemPath)
        assertTrue(double[2].message, double[2].message.contains("/data/system/packages.xml"))
        assertEquals(system, double[2].titleRes)
    }

    /**
     * S6: another app's data folder under /data/data or /data/user/0 gets the
     * same two dialogs its device-encrypted twin under /data/user_de has.
     */
    @Test
    fun anAppDataFolderGetsTheSameDialogsAsItsEncryptedTwin() {
        val ce = plan("/data/data/com.android.providers.telephony/databases/mmssms.db")
        val ce2 = plan("/data/user/0/com.android.providers.contacts/databases/contacts2.db")
        val de = plan("/data/user_de/0/com.android.providers.telephony")
        assertEquals("CE /data/data", 3, ce.size)
        assertEquals("CE /data/user/0", 3, ce2.size)
        assertEquals("DE twin", 3, de.size)
        assertTrue(ce[2].systemPath)
        assertTrue(ce[2].message.contains("/data/data/com.android.providers.telephony"))
    }

    /**
     * S5: the grade is the stronger of "what the name points at" and "where the
     * name sits", because delete/rename/move act on the name.
     */
    @Test
    fun aNameIsAlsoGradedByWhereItSits() {
        val tmp = Files.createTempDirectory("confirm-site")
        try {
            val home = Files.createDirectories(tmp.resolve("home"))
            val toStorage = home.resolve("to-storage")
            try {
                Files.createSymbolicLink(toStorage, Path.of("/storage/emulated/0/x"))
            } catch (e: Exception) {
                return // no symlinks here
            }
            val display = toStorage.toString()
            // Its target is user storage (NONE), but the name sits outside the
            // user's storage: the stronger grade must win.
            assertEquals(PathDanger.Grade.NONE, PathDanger.grade("/storage/emulated/0/x", app))
            assertEquals(PathDanger.Grade.STRONG, PathDanger.grade(display, app))
            assertEquals(2, DeleteConfirm.plan(delete, system, listOf(entry(display)), app).size)

            // A folder link is still resolved for the path below it.
            val sys = home.resolve("sys")
            Files.createSymbolicLink(sys, Path.of("/dev"))
            assertEquals("/dev/null", PathDanger.canonical(sys.resolve("null").toString()))
            assertEquals(3, DeleteConfirm.plan(
                delete, system, listOf(entry(sys.resolve("null").toString())), app,
            ).size)
        } finally {
            File(tmp.toUri()).deleteRecursively()
        }
    }

    // ------------------------------------------------------------------
    // The ordinary dialog's text

    @Test
    fun thePlainMessageHasTheCountTheNamesAndTheTotal() {
        val text = DeleteConfirm.plainText(
            "3 items",
            listOf("a.jpg", "b.jpg"),
            1,
            "3 in /storage/emulated/0/DCIM",
            3L * 1024 * 1024,
        )
        assertTrue(text, text.contains("3 items"))
        assertTrue(text, text.contains("• a.jpg"))
        assertTrue(text, text.contains("… and 1 more"))
        assertTrue(text, text.contains("3 in /storage/emulated/0/DCIM"))
        assertTrue(text, text.contains("Total: 3.0 MB"))
    }

    @Test
    fun anUnknownTotalIsNotPrinted() {
        // A folder is not its own size: no total rather than a wrong one.
        val one = listOf(entry("/storage/emulated/0/DCIM", dir = true))
        assertNull(DeleteConfirm.totalBytes(one))
        val text = DeleteConfirm.plainMessage(one)
        assertFalse(text, text.contains("Total:"))
        // Nor is it known for an entry without a listing behind it.
        assertNull(DeleteConfirm.totalBytes(listOf(entry("/storage/emulated/0/a.jpg"))))
    }

    @Test
    fun bytesAreHumanReadable() {
        assertEquals("512 B", DeleteConfirm.humanBytes(512))
        assertEquals("1.0 KB", DeleteConfirm.humanBytes(1024))
        assertEquals("1.5 MB", DeleteConfirm.humanBytes(1536L * 1024))
    }
}
