package dev.blazer.files

import dev.blazer.files.logic.PathDanger
import dev.blazer.files.logic.PathDanger.Grade
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.io.File
import java.nio.file.Files
import java.nio.file.Path

/**
 * Review 12, N4/N5/N6: ONE decision function for destructive confirmations,
 * on the canonical path, covering the ancestor gaps, the `_ce`/`_de`/vendor
 * trees, the app-dir aliases and symlinked folders.
 */
class PathDangerGradeTest {

    private val app = "/data/user/0/dev.blazer.files"

    @Test
    fun userStorageNeedsNothing() {
        for (p in listOf(
            "/storage/emulated/0/DCIM",
            "/sdcard/Download",
            "/data/data/com.termux/files/home/x",
            "/mnt/user/0/emulated/0/Music",
        )) {
            assertEquals("$p", Grade.NONE, PathDanger.grade(p, app))
        }
    }

    @Test
    fun everythingOutsideUserStorageIsStrong() {
        for (p in listOf("/data/local/tmp", "/data/media/0/DCIM", "/data/anr", "/cache")) {
            assertEquals("$p", Grade.STRONG, PathDanger.grade(p, app))
        }
    }

    /** N5: the ancestors of a system tree ARE the system tree for a delete. */
    @Test
    fun ancestorsOfSystemTreesNeedTheSecondDialog() {
        for (p in listOf(
            "/",
            "/data",
            "/data/user",
            "/data/data",
            "/data/user_de",
            "/data/user_de/0",
            "/mnt",
            "/mnt/vendor",
        )) {
            assertEquals("$p", Grade.DOUBLE, PathDanger.grade(p, app))
            assertTrue("$p hardBlocked", PathDanger.hardBlocked(p, app))
        }
    }

    /** N5: the trees the first list missed. */
    @Test
    fun theMissingSystemTreesAreCovered() {
        for (p in listOf(
            "/data/system_ce/0/accounts_ce.db",
            "/data/system_de/0",
            "/data/misc_ce/0",
            "/data/misc_de/0",
            "/data/vendor/tombstones",
            "/data/property/persist.sys.timezone",
            "/mnt/vendor/persist/sensors",
            "/metadata/0",
            "/system_ext/etc",
            "/odm/etc",
            "/vendor_dlkm/lib/modules",
            "/linkerconfig/ld.config.txt",
        )) {
            assertEquals("$p", Grade.DOUBLE, PathDanger.grade(p, app))
        }
    }

    /** N5: the app's own dir under every spelling Android uses. */
    @Test
    fun appDirAliasesAreAllHard() {
        for (p in listOf(
            "/data/user/0/dev.blazer.files",
            "/data/user/0/dev.blazer.files/files/native",
            "/data/data/dev.blazer.files",
            "/data/data/dev.blazer.files/files/native",
            "/data/user_de/0/dev.blazer.files",
        )) {
            assertEquals("$p", Grade.DOUBLE, PathDanger.grade(p, app))
        }
        // …and another app's data folder is as dangerous as its DE twin
        // (review 14, S6: the credential-encrypted copy was only STRONG).
        assertEquals(Grade.DOUBLE, PathDanger.grade("/data/data/com.example.other/files", app))
        assertEquals(Grade.DOUBLE, PathDanger.grade("/data/user/0/com.example.other", app))
        assertEquals(
            PathDanger.grade("/data/user_de/0/com.example.other", app),
            PathDanger.grade("/data/user/0/com.example.other", app),
        )
    }

    /** S6: the rule names app data folders, not every `/data` path. */
    @Test
    fun onlyAppDataFoldersArePromoted() {
        assertTrue(PathDanger.isAppDataDir("/data/data/com.example.other/files"))
        assertTrue(PathDanger.isAppDataDir("/data/user/0/com.example.other"))
        assertTrue(PathDanger.isAppDataDir("/data/user_de/0/com.example.other/x"))
        assertFalse(PathDanger.isAppDataDir("/data/data"))
        assertFalse(PathDanger.isAppDataDir("/data/user/0"))
        assertFalse(PathDanger.isAppDataDir("/data/media/0/DCIM"))
        assertFalse(PathDanger.isAppDataDir("/data/local/tmp"))
        // `/data/media/0` is still user storage, not an app folder.
        assertEquals(Grade.NONE, PathDanger.grade("/storage/emulated/0/DCIM", app))
    }

    /** N4: one call decides for a whole selection (delete AND move sources). */
    @Test
    fun aSelectionTakesTheStrongestGrade() {
        val none = listOf("/storage/emulated/0/a.jpg", "/sdcard/b.jpg")
        assertEquals(Grade.NONE, PathDanger.gradeOf(none, app))
        assertEquals(Grade.STRONG, PathDanger.gradeOf(none + "/data/local/tmp/x", app))
        assertEquals(Grade.DOUBLE, PathDanger.gradeOf(none + "/data/system/packages.xml", app))
        assertEquals(Grade.NONE, PathDanger.gradeOf(emptyList(), app))
    }

    /**
     * N6: a symlink in a user-storage folder is resolved before the decision,
     * so `~/sys/packages.xml` (`sys -> /data/system`) is a system path.
     */
    @Test
    fun aSymlinkedFolderIsResolvedBeforeTheDecision() {
        val tmp = Files.createTempDirectory("pathdanger")
        try {
            val home = tmp.resolve("home")
            Files.createDirectories(home)
            val link = home.resolve("sys")
            try {
                Files.createSymbolicLink(link, Path.of("/data"))
            } catch (e: Exception) {
                assumeTrue("cannot create symlinks here: $e", false)
            }
            val viaLink = link.resolve("system/packages.xml").toString()
            val real = "/data/system/packages.xml"
            // Without resolution the path looks like plain user storage.
            assertEquals(real, PathDanger.canonical(viaLink))
            assertEquals(PathDanger.grade(real, app), PathDanger.grade(viaLink, app))
            assertEquals(Grade.DOUBLE, PathDanger.grade(viaLink, app))
            // The directory itself is a system path…
            assertEquals(Grade.DOUBLE, PathDanger.grade(link.resolve("system").toString(), app))
            // …while an ordinary file in the same folder is not: the difference
            // is the resolved symlink, not the folder.
            assertEquals(Grade.STRONG, PathDanger.grade(home.resolve("holiday.jpg").toString(), app))
        } finally {
            File(tmp.toUri()).deleteRecursively()
        }
    }

    @Test
    fun canonicalKeepsTheRootAndCollapsesDots() {        assertEquals("/", PathDanger.canonical("/"))
        assertEquals("/data/system", PathDanger.canonical("/data/./system/"))
        assertEquals("/data/system", PathDanger.canonical("//data//system"))
        // `..` is not invented into anything else.
        assertEquals("/data/system", PathDanger.canonical("/sdcard/../data/system"))
    }

    @Test
    fun theOldHelpersAreTheSameDecision() {
        assertFalse(PathDanger.outsideUserStorage("/storage/emulated/0/DCIM"))
        assertTrue(PathDanger.outsideUserStorage("/"))
        assertTrue(PathDanger.hardBlocked("/data/system", app))
        assertFalse(PathDanger.hardBlocked("/storage/emulated/0/DCIM", app))
        assertFalse(PathDanger.hardBlocked("/data/data/com.termux/files/home", app))
        assertFalse(PathDanger.hardBlocked("/data/media/0/DCIM", app))
    }
}
