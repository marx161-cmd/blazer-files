package dev.blazer.files

import dev.blazer.files.logic.OpenRules
import dev.blazer.files.logic.OpenRules.Tap
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Round 1: the browser's tap rule, the MIME rule and the grant rule of Open. */
class OpenRulesTest {

    private fun tap(
        dir: Boolean = false,
        container: Boolean = false,
        icon: Boolean = false,
        selection: Boolean = false,
        canOpen: Boolean = true,
    ) = OpenRules.tap(dir, container, icon, selection, canOpen)

    @Test
    fun kindsMatchCore() {
        assertEquals(Core.KIND_LOCAL, OpenRules.KIND_LOCAL)
        assertEquals(Core.KIND_HOST, OpenRules.KIND_HOST)
        assertEquals(Core.KIND_ROOT, OpenRules.KIND_ROOT)
        assertEquals(Core.KIND_NET, OpenRules.KIND_NET)
        assertEquals(Core.KIND_ARCHIVE, OpenRules.KIND_ARCHIVE)
    }

    @Test
    fun foldersAndArchivesKeepTheirTap() {
        assertEquals(Tap.FOLDER, tap(dir = true))
        assertEquals(Tap.FOLDER, tap(dir = true, icon = true, selection = true))
        assertEquals(Tap.ARCHIVE, tap(container = true))
        assertEquals(Tap.ARCHIVE, tap(container = true, icon = true, selection = true))
    }

    @Test
    fun fileRowOpensOnlyWithoutSelection() {
        assertEquals(Tap.OPEN, tap())
        assertEquals(Tap.TOGGLE, tap(selection = true))
    }

    @Test
    fun fileIconAlwaysTicks() {
        assertEquals(Tap.TOGGLE, tap(icon = true))
        assertEquals(Tap.TOGGLE, tap(icon = true, selection = true))
    }

    @Test
    fun fileThatCannotOpenIsTicked() {
        assertEquals(Tap.TOGGLE, tap(canOpen = false))
        assertFalse(OpenRules.canOpenKind(OpenRules.KIND_ARCHIVE))
        for (k in listOf(OpenRules.KIND_LOCAL, OpenRules.KIND_HOST, OpenRules.KIND_ROOT, OpenRules.KIND_NET)) {
            assertTrue(OpenRules.canOpenKind(k))
        }
    }

    @Test
    fun mimeFollowsTheProviderRule() {
        val table = mapOf("jpg" to "image/jpeg", "apk" to "application/vnd.android.package-archive")
        val lookup: (String) -> String? = { table[it] }
        assertEquals("image/jpeg", OpenRules.mimeOf("a.JPG", lookup))
        assertEquals("application/vnd.android.package-archive", OpenRules.mimeOf("x.apk", lookup))
        assertEquals(OpenRules.OCTET_STREAM, OpenRules.mimeOf("noext", lookup))
        assertEquals(OpenRules.OCTET_STREAM, OpenRules.mimeOf(".hidden", lookup))
        assertEquals(OpenRules.OCTET_STREAM, OpenRules.mimeOf("trailing.", lookup))
        assertEquals(OpenRules.OCTET_STREAM, OpenRules.mimeOf("a.unknown", lookup))
        // Only the last extension counts, lower-cased.
        var asked = ""
        OpenRules.mimeOf("archive.TAR.GZ") { asked = it; null }
        assertEquals("gz", asked)
    }

    @Test
    fun writeGrantOnlyWhereTheProviderWrites() {
        assertTrue(OpenRules.grantsWrite(OpenRules.KIND_LOCAL, netWrites = false, immich = false))
        assertTrue(OpenRules.grantsWrite(OpenRules.KIND_ROOT, netWrites = false, immich = false))
        assertTrue(OpenRules.grantsWrite(OpenRules.KIND_NET, netWrites = true, immich = false))
        assertFalse(OpenRules.grantsWrite(OpenRules.KIND_NET, netWrites = false, immich = false))
        assertFalse(OpenRules.grantsWrite(OpenRules.KIND_NET, netWrites = true, immich = true))
        assertFalse(OpenRules.grantsWrite(OpenRules.KIND_HOST, netWrites = true, immich = false))
        assertFalse(OpenRules.grantsWrite(OpenRules.KIND_ARCHIVE, netWrites = true, immich = false))
    }

    @Test
    fun shareFilesOnly() {
        val local = OpenRules.KIND_LOCAL
        assertEquals(null, OpenRules.shareProblem(listOf(false, false), listOf(local, OpenRules.KIND_NET)))
        assertEquals("Folders cannot be shared", OpenRules.shareProblem(listOf(false, true), listOf(local, local)))
        assertTrue(OpenRules.shareProblem(emptyList(), emptyList()) != null)
        assertTrue(OpenRules.shareProblem(listOf(false), listOf(OpenRules.KIND_ARCHIVE)) != null)
    }

    @Test
    fun shareTypeIsTheCommonOne() {
        assertEquals("image/jpeg", OpenRules.commonMime(listOf("image/jpeg", "IMAGE/JPEG")))
        assertEquals("image/*", OpenRules.commonMime(listOf("image/jpeg", "image/png")))
        assertEquals("*/*", OpenRules.commonMime(listOf("image/jpeg", "video/mp4")))
        assertEquals("*/*", OpenRules.commonMime(emptyList()))
    }
}
