package dev.blazer.files

import dev.blazer.files.logic.PathRules
import dev.blazer.files.logic.ProviderTrust
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Review S2/S3/W6: the pure picker rules.
 *
 * `EXTRA_INITIAL_URI` is untrusted.  The old code took `Music/..` from the
 * provider verbatim, stored it as the current folder, and the block check only
 * looked at the first segment, so "Use this folder" granted the volume root.
 */
class PickerRulesTest {

    @Test
    fun canonicalizeRejectsDotSegments() {
        assertEquals("/storage/emulated/0/Music", PathRules.canonicalize("/storage/emulated/0/Music/"))
        assertEquals("/", PathRules.canonicalize("/"))
        assertNull(".. must be rejected", PathRules.canonicalize("/storage/emulated/0/Music/.."))
        assertEquals("a dot segment is collapsed", "/storage/emulated/0/Music", PathRules.canonicalize("/storage/emulated/0/./Music"))
        assertNull("relative paths are rejected", PathRules.canonicalize("storage/emulated/0"))
        assertNull(PathRules.canonicalize("/storage/emulated/0/a\u0000b"))
    }

    @Test
    fun canonicalizeBytesRejectsDotSegments() {
        assertEquals("/a/b", String(PathRules.canonicalizeBytes("/a/b/".toByteArray())!!))
        assertNull(PathRules.canonicalizeBytes("/a/../b".toByteArray()))
        assertEquals("/a/b", String(PathRules.canonicalizeBytes("/a/./b".toByteArray())!!))
        assertNull(PathRules.canonicalizeBytes("a/b".toByteArray()))
        // A name that is not valid UTF-8 survives unchanged.
        val raw = byteArrayOf('/'.code.toByte(), 'a'.code.toByte(), 0xFF.toByte())
        assertTrue(PathRules.canonicalizeBytes(raw)!!.contentEquals(raw))
    }

    @Test
    fun blockedTreesMatchStock() {
        // Blocked: the volume root, Download itself, Android itself, and the
        // Android data/obb/sandbox trees.
        assertTrue(PathRules.blockedTreeRelative(""))
        assertTrue(PathRules.blockedTreeRelative("Download"))
        assertTrue(PathRules.blockedTreeRelative("download"))
        assertTrue(PathRules.blockedTreeRelative("Android"))
        assertTrue(PathRules.blockedTreeRelative("Android/data"))
        assertTrue(PathRules.blockedTreeRelative("Android/obb/com.x"))
        assertTrue(PathRules.blockedTreeRelative("Android/sandbox"))
        // Allowed: ordinary sub-folders, including under Download (W6).
        assertFalse(PathRules.blockedTreeRelative("Download/Telegram"))
        assertFalse(PathRules.blockedTreeRelative("DCIM"))
        assertFalse(PathRules.blockedTreeRelative("Android/media"))
        assertFalse(PathRules.blockedTreeRelative("Documents/Android"))
    }

    @Test
    fun restrictedInitialPathsCoverTheScopedStorageTrees() {
        assertTrue(PathRules.restrictedInitialRelative("Android/data/com.x/files"))
        assertTrue(PathRules.restrictedInitialRelative("Android/obb"))
        assertTrue(PathRules.restrictedInitialRelative("android/sandbox"))
        assertFalse(PathRules.restrictedInitialRelative("Android/media"))
        assertFalse(PathRules.restrictedInitialRelative("Download/Android/data"))
    }

    @Test
    fun emptySegmentsAreCollapsedLikeTheCore() {
        // Review F11 / proof P12: "//" must not smuggle a blocked folder past
        // the rules.
        assertEquals("/storage/emulated/0/Download", PathRules.canonicalize("/storage/emulated/0//Download"))
        assertEquals("/storage/emulated/0/Android/data", PathRules.canonicalize("/storage/emulated/0/Android//data"))
        assertEquals("/storage/emulated/0", PathRules.canonicalize("/storage/emulated/0//"))
        for (path in arrayOf(
            "/storage/emulated/0//Download",
            "/storage/emulated/0/Android//data",
            "/storage/emulated/0//Android/data/com.x",
        )) {
            val rel = PathRules.primaryRelative(path)
            assertTrue("$path must be blocked", rel == null || PathRules.blockedTreeRelative(rel))
        }
        assertEquals(
            "Android/data/com.x",
            PathRules.primaryRelative("/storage/emulated/0/Android//data/com.x"),
        )
        assertTrue(PathRules.restrictedInitialRelative(PathRules.primaryRelative("/storage/emulated/0/Android//data")!!))
        // Bytes: "/a//b/" collapses too, and a non-UTF-8 name survives.
        assertEquals("/a/b", String(PathRules.canonicalizeBytes("/a//b/".toByteArray())!!))
    }

    @Test
    fun documentIdRelativeRejectsDotSegments() {
        assertTrue(PathRules.docIdRelativeOk(""))
        assertTrue(PathRules.docIdRelativeOk("Music/Album"))
        assertFalse("Music/..", PathRules.docIdRelativeOk("Music/.."))
        assertFalse("Music/../Download", PathRules.docIdRelativeOk("Music/../Download"))
        assertFalse("./Music", PathRules.docIdRelativeOk("./Music"))
        assertFalse(PathRules.docIdRelativeOk("a\u0000b"))
    }

    @Test
    fun primaryRelativeOnlyInsideTheSharedVolume() {
        assertEquals("", PathRules.primaryRelative("/storage/emulated/0"))
        assertEquals("DCIM/Camera", PathRules.primaryRelative("/storage/emulated/0/DCIM/Camera"))
        assertNull(PathRules.primaryRelative("/"))
        assertNull(PathRules.primaryRelative("/data/data/com.termux/files/home"))
        assertNull(PathRules.primaryRelative("/storage/emulated/0/../0/DCIM"))
    }

    @Test
    fun theAppDataDirIsNeverASource() {
        val data = "/data/user/0/com.android.documentsui"
        assertTrue(PathRules.isPrivateAppPath("/data/user/0/com.android.documentsui/x", data))
        assertTrue(PathRules.isPrivateAppPath("/data/user/0/com.android.documentsui", data))
        assertFalse(PathRules.isPrivateAppPath("/data/user/0/com.android.documentsui2/x", data))
        assertFalse(PathRules.isPrivateAppPath("/storage/emulated/0/DCIM", data))
    }

    /**
     * Review F1: `ApplicationInfo.dataDir` is `/data/user/0/<pkg>`, but the
     * pane's Apps row browses `/data/data/<pkg>` and the device-encrypted twin
     * is `/data/user_de/0/<pkg>`.  A guard that matched one spelling let the
     * picker hand out its own prefs (and the extracted root daemon) through
     * another — proven by the reviewer running the compiled classes:
     * `isPrivateAppPath("/data/data/com.android.documentsui/shared_prefs/x.xml",
     * "/data/user/0/com.android.documentsui")` was false, and `DocUri` then
     * mapped the path to a `root:` id.
     */
    @Test
    fun everySpellingOfTheAppDataDirIsRefused() {
        val data = "/data/user/0/com.android.documentsui"
        for (spelling in listOf(
            "/data/data/com.android.documentsui",
            "/data/user/0/com.android.documentsui",
            "/data/user_de/0/com.android.documentsui",
        )) {
            assertTrue(spelling, PathRules.isPrivateAppPath(spelling, data))
            assertTrue(
                "$spelling/shared_prefs/x.xml",
                PathRules.isPrivateAppPath("$spelling/shared_prefs/x.xml", data),
            )
        }
        // A different package is not ours, under any spelling.
        assertFalse(PathRules.isPrivateAppPath("/data/data/com.android.documentsui2/x", data))
        assertFalse(PathRules.isPrivateAppPath("/data/data/dev.blazer.files/x", data))
        assertFalse(PathRules.isPrivateAppPath("/data/user/0/dev.blazer.files/x", data))
        assertFalse(PathRules.isPrivateAppPath("/data/data/com.termux/files/home/x", data))
        assertFalse(PathRules.isPrivateAppPath("/data/local/tmp/x", data))
        // The dev flavor's own dir is guarded the same way.
        val dev = "/data/user/0/dev.blazer.files"
        assertTrue(PathRules.isPrivateAppPath("/data/data/dev.blazer.files/x", dev))
        assertTrue(PathRules.isPrivateAppPath("/data/user_de/0/dev.blazer.files/x", dev))
        assertFalse(PathRules.isPrivateAppPath("/data/data/dev.blazer.files2/x", dev))
        assertFalse(PathRules.isPrivateAppPath("/data/data/com.android.documentsui/x", dev))
    }

    @Test
    fun providerTrustGateRequiresManageDocumentsOnReadAndWrite() {
        val md = ProviderTrust.MANAGE_DOCUMENTS
        assertTrue(ProviderTrust.trusted(true, true, md, md))
        assertFalse("exported", ProviderTrust.trusted(false, true, md, md))
        assertFalse("grantUriPermissions", ProviderTrust.trusted(true, false, md, md))
        assertFalse("null read permission", ProviderTrust.trusted(true, true, null, null))
        assertFalse("a custom permission", ProviderTrust.trusted(true, true, "com.x.PERM", "com.x.PERM"))
        assertFalse("read only", ProviderTrust.trusted(true, true, md, null))
        assertFalse("write only", ProviderTrust.trusted(true, true, null, md))
    }
}
