package dev.blazer.files

import dev.blazer.files.logic.PathDanger
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.PaneLocation
import dev.blazer.files.logic.PaneState
import dev.blazer.files.logic.StableIdMap
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Review 11: R3 (a location is one value with its kind), R6 (which paths need
 * the strong confirmation), R15 (the pane kind survives a recreate), F3, F5,
 * F13.
 */
class HostAndStateRulesTest {

    @Test
    fun providerNamesAreMadePathSafe() {
        assertEquals("a\u2215b.txt", dev.blazer.files.logic.HostNames.sanitiseOne("a/b.txt"))
        assertEquals("(unnamed)", dev.blazer.files.logic.HostNames.sanitiseOne(""))
        assertTrue(!dev.blazer.files.logic.HostNames.sanitiseOne("x/y").contains('/'))
    }

    @Test
    fun duplicateProviderNamesAreDisambiguated() {
        val names = dev.blazer.files.logic.HostNames.sanitise(
            listOf("Report.pdf", "Report.pdf", "a/b", "a/b", "other")
        )
        assertEquals(listOf("Report.pdf", "Report.pdf (2)", "a\u2215b", "a\u2215b (2)", "other"), names)
        assertEquals(names.size, names.toSet().size)
    }

    @Test
    fun paneFolderSurvivesAsBytes() {
        val raw = byteArrayOf('/'.code.toByte(), 'd'.code.toByte(), 0xFF.toByte())
        val path = PathBytes.of(raw)
        val saved = PaneState.saveCurrent(0, path)
        assertEquals(path, PaneState.restoreCurrent(saved)!!.second)
        assertTrue(PaneState.restoreCurrent(saved)!!.second.bytes.contentEquals(raw))
        // R15: the kind is part of the saved state too.
        val rootSaved = PaneState.saveCurrent(2, path)
        assertEquals(2, PaneState.restoreCurrent(rootSaved)!!.first)
        assertEquals(0, PaneState.restoreCurrent(saved)!!.first)
        // A network place's folder restores as a network folder (kind 3); the
        // pane re-derives which place owns it, so a restored pane in a place is
        // not silently read as a local path.
        val netSaved = PaneState.saveCurrent(3, path)
        assertEquals(3, PaneState.restoreCurrent(netSaved)!!.first)
        assertEquals(path, PaneState.restoreCurrent(netSaved)!!.second)
        assertNull(PaneState.restoreCurrent(null))
        assertNull(PaneState.restoreCurrent(ByteArray(0)))
        assertNull(PaneState.restoreCurrent(byteArrayOf(9, '/'.code.toByte())))
    }

    @Test
    fun aLocationCarriesItsOwnKind() {
        // R3: path + kind travel together; two kinds are not equal.
        val path = PathBytes.of("/data/adb")
        val local = PaneLocation.local(path)
        val root = PaneLocation.root(path)
        assertNotEquals(local, root)
        assertEquals("root:/data/adb", root.label())
        assertEquals("/data/adb", local.label())
        assertEquals(PaneLocation(2, PathBytes.of("/data/adb/modules")), root.child("modules".toByteArray()))
        assertTrue(root.isRoot)
        assertFalse(local.isRoot)
    }

    @Test
    fun userStorageNeedsNoExtraConfirmationAndSystemTreesDo() {
        // R6.
        assertFalse(PathDanger.outsideUserStorage("/storage/emulated/0/DCIM"))
        assertFalse(PathDanger.outsideUserStorage("/sdcard/Download"))
        assertFalse(PathDanger.outsideUserStorage("/data/data/com.termux/files/home/x"))
        assertTrue(PathDanger.outsideUserStorage("/"))
        assertTrue(PathDanger.outsideUserStorage("/data/local/tmp"))
        assertTrue(PathDanger.outsideUserStorage("/data/system"))

        val appDir = "/data/user/0/dev.blazer.files"
        for (p in listOf(
            "/data/system",
            "/data/system/users",
            "/data/misc/wifi",
            "/data/adb/modules",
            "/data/app/x",
            "/system/bin",
            "/vendor/lib64",
            "/product/etc",
            "/apex/com.android.x",
            "/dev/block",
            "/proc/1",
            "/sys/kernel",
            appDir,
            "$appDir/files",
        )) {
            assertTrue("$p must need the second confirmation", PathDanger.hardBlocked(p, appDir))
        }
        assertFalse(PathDanger.hardBlocked("/storage/emulated/0/DCIM", appDir))
        assertFalse(PathDanger.hardBlocked("/data/data/com.termux/files/home", appDir))
        assertFalse(PathDanger.hardBlocked("/data/media/0/DCIM", appDir))
    }

    @Test
    fun hostIdsSurviveARediscovery() {
        val ids = StableIdMap()
        val a = ids.idFor("tree:content://provider.a/tree/root")
        val b = ids.idFor("root:com.b/primary")
        assertEquals(a, ids.idFor("tree:content://provider.a/tree/root"))
        assertEquals(b, ids.idFor("root:com.b/primary"))
        assertNotEquals(a, b)
        assertEquals(2, ids.size())
    }
}
