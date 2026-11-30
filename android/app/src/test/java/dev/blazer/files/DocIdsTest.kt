package dev.blazer.files

import dev.blazer.files.provider.DocIds
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test

/**
 * The docId codec (plan 2026-11-29-documents-provider, phase 1).
 *
 * Pure Kotlin: no Robolectric, no Android APIs, so this runs on the host JVM.
 * The provider is the trust boundary for every path it hands out, so the
 * codec's job is to be byte-exact on the way in and to reject anything that
 * could address a different file than the one the caller asked for.
 */
class DocIdsTest {

    private fun bytes(s: String): ByteArray = s.toByteArray(Charsets.UTF_8)

    private fun b64(raw: ByteArray): String =
        java.util.Base64.getUrlEncoder().withoutPadding().encodeToString(raw)

    private fun decode(id: String): DocIds.Doc =
        DocIds.decode(id).getOrElse { throw AssertionError("decode('$id') failed: $it", it) }

    private fun failure(id: String): Throwable {
        val result = DocIds.decode(id)
        assertTrue("expected '$id' to be rejected", result.isFailure)
        return result.exceptionOrNull()!!
    }

    private fun pathDoc(rootId: String, rel: String): DocIds.Doc = decode(DocIds.encodePath(rootId, bytes(rel)))

    // ------------------------------------------------------------------ roots

    @Test
    fun rootsAreTheClosedSetInOrder() {
        assertEquals(
            listOf("sd", "dl", "termux", "apps", "root", "tmp", "comrade"),
            DocIds.roots().map { it.id },
        )
        assertEquals("Internal storage", DocIds.roots()[0].title)
        assertEquals("/storage/emulated/0", DocIds.roots()[0].path)
        assertEquals("Download", DocIds.roots()[1].title)
        assertEquals("/storage/emulated/0/Download", DocIds.roots()[1].path)
        assertEquals("Termux home", DocIds.roots()[2].title)
        assertEquals("/data/data/com.termux/files/home", DocIds.roots()[2].path)
        assertNull("apps has no path", DocIds.roots()[3].path)
        assertEquals("/", DocIds.roots()[4].path)
        assertEquals("/data/local/tmp", DocIds.roots()[5].path)
        assertNull("comrade is not a path", DocIds.roots()[6].path)
        assertNull(DocIds.root("nope"))
    }

    // -------------------------------------------------------------- round-trip

    @Test
    fun roundTripPerPathRoot() {
        val rels = listOf(
            "",
            "a",
            "a/b/c",
            "Download/x y.txt",
            "nested/🦅.txt",
        )
        for (rootId in listOf("sd", "dl", "termux", "root", "tmp")) {
            for (rel in rels) {
                val id = DocIds.encodePath(rootId, bytes(rel))
                val doc = decode(id)
                assertEquals("root of $id", rootId, doc.rootId)
                assertNull("path roots carry no package", doc.pkg)
                assertEquals("rel of $id", rel, String(doc.rel, Charsets.UTF_8))
                assertTrue(doc.rel.contentEquals(bytes(rel)))
            }
        }
    }

    @Test
    fun roundTripRootDocumentsHaveEmptyRel() {
        for (rootId in listOf("sd", "dl", "termux", "root", "tmp")) {
            val id = DocIds.encodePath(rootId, ByteArray(0))
            assertEquals("$rootId:", id)
            val doc = decode(id)
            assertEquals(rootId, doc.rootId)
            assertEquals(0, doc.rel.size)
        }
    }

    @Test
    fun roundTripRootNestedPath() {
        // `root` is where deep nesting is the normal case, not an edge case.
        val rel = "data/local/tmp/blazer/run-1.out"
        val doc = decode(DocIds.encodePath("root", bytes(rel)))
        assertEquals("root", doc.rootId)
        assertEquals(rel, String(doc.rel, Charsets.UTF_8))
    }

    @Test
    fun roundTripPreservesInvalidUtf8Bytes() {
        val raw = byteArrayOf('a'.code.toByte(), 0xFF.toByte(), 0xFE.toByte(), 'b'.code.toByte())
        val doc = decode(DocIds.encodePath("sd", raw))
        assertTrue("bytes survived the codec", doc.rel.contentEquals(raw))
        // ... and the codec does not silently re-encode them.
        assertEquals(DocIds.encodePath("sd", raw), DocIds.encodePath("sd", doc.rel))
    }

    @Test
    fun roundTripPreservesNonAsciiNames() {
        for (rel in listOf("naïve.txt", "🦅", "🦅/🦅.png", "two  spaces", "-_")) {
            val doc = decode(DocIds.encodePath("sd", bytes(rel)))
            assertEquals(rel, String(doc.rel, Charsets.UTF_8))
        }
    }

    @Test
    fun encodedIdsUseBase64UrlAlphabetOnly() {
        // 0xFB and 0xFF produce '+' and '/' in standard base64; the codec must
        // not emit either, nor padding.
        val raw = byteArrayOf(0xFB.toByte(), 0xFF.toByte(), 0xBF.toByte(), 0xF0.toByte())
        val id = DocIds.encodePath("sd", raw)
        val encoded = id.substringAfter(':')
        assertFalse("no '+' in $id", encoded.contains('+'))
        assertFalse("no '/' in $id", encoded.contains('/'))
        assertFalse("no padding in $id", encoded.contains('='))
        assertTrue("bytes survived", decode(id).rel.contentEquals(raw))

        for (rel in listOf("a/b", "a/b c", "🦅/x", "..." )) {
            val encodedPart = DocIds.encodePath("sd", bytes(rel)).substringAfter(':')
            assertFalse(encodedPart.contains('+'))
            assertFalse(encodedPart.contains('/'))
            assertFalse(encodedPart.contains('='))
        }
    }

    // -------------------------------------------------------------- rejections

    @Test
    fun unknownRootIsAFailure() {
        val e = failure("zz:")
        assertTrue("got $e", e is DocIds.UnknownRoot)
        val e2 = failure("SD:")
        assertTrue("root ids are case sensitive, got $e2", e2 is DocIds.UnknownRoot)
        val e3 = failure("")
        assertTrue("got $e3", e3 is DocIds.UnknownRoot)
    }

    @Test
    fun comradeIsKnownButNotAPathRoot() {
        val e = failure("comrade:")
        assertTrue("got $e", e is DocIds.NotAPathRoot)
        val e2 = failure("comrade:${b64(bytes("/home/comrade"))}")
        assertTrue("got $e2", e2 is DocIds.NotAPathRoot)
        try {
            DocIds.encodePath("comrade", bytes("x"))
            fail("encodePath must refuse a network root")
        } catch (expected: IllegalArgumentException) {
        }
    }

    @Test
    fun malformedBase64IsAFailure() {
        for (id in listOf("sd:!!!!", "sd:a", "sd:abcde", "sd:ab=c", "sd:a b", "sd:+/8")) {
            val e = failure(id)
            assertTrue("'$id' should be malformed, got $e", e is DocIds.Malformed)
        }
        // Wrong number of fields on a path root.
        for (id in listOf("sd", "sd::", "sd:${b64(bytes("a"))}:${b64(bytes("b"))}")) {
            val e = failure(id)
            assertTrue("'$id' should be malformed, got $e", e is DocIds.Malformed)
        }
    }

    @Test
    fun absoluteRelativePathIsRejected() {
        for (rel in listOf("/etc/passwd", "/")) {
            val e = failure("sd:" + b64(bytes(rel)))
            assertTrue("'$rel' should be rejected, got $e", e is DocIds.Malformed)
            try {
                DocIds.encodePath("sd", bytes(rel))
                fail("encodePath must reject '$rel'")
            } catch (expected: IllegalArgumentException) {
            }
        }
    }

    @Test
    fun dotAndDotDotSegmentsAreRejected() {
        for (rel in listOf(".", "..", "a/./b", "a/../b", "../a", "a/..", "a/.")) {
            val e = failure("sd:" + b64(bytes(rel)))
            assertTrue("'$rel' should be rejected, got $e", e is DocIds.Malformed)
            try {
                DocIds.encodePath("sd", bytes(rel))
                fail("encodePath must reject '$rel'")
            } catch (expected: IllegalArgumentException) {
            }
        }
        // A name that merely contains dots is a real file, not traversal.
        val ok = pathDoc("sd", "a/.../b.txt")
        assertEquals("a/.../b.txt", String(ok.rel, Charsets.UTF_8))
    }

    @Test
    fun nulByteIsRejected() {
        val rel = "a\u0000b"
        val e = failure("sd:" + b64(bytes(rel)))
        assertTrue("NUL should be rejected, got $e", e is DocIds.Malformed)
        try {
            DocIds.encodePath("sd", bytes(rel))
            fail("encodePath must reject a NUL byte")
        } catch (expected: IllegalArgumentException) {
        }
    }

    @Test
    fun nonCanonicalBase64AliasesAreRejected() {
        // getUrlDecoder() ignores the unused low bits of the last character, so
        // without a canonicality check each document would have several ids.
        for (id in listOf(
            "sd:aa",               // canonical spelling of these bytes: sd:aQ
            "sd:aWl",              // canonical: sd:aWk
            "apps:Y29tLnRlcm11eB", // canonical: apps:Y29tLnRlcm11eA
        )) {
            val e = failure(id)
            assertTrue("'$id' should be non-canonical, got $e", e is DocIds.Malformed)
        }
        // The canonical spellings of the same documents still decode.
        assertTrue(decode("sd:aQ").rel.contentEquals(byteArrayOf(0x69)))
        assertTrue(decode("sd:aWk").rel.contentEquals(byteArrayOf(0x69, 0x69)))
        assertEquals("com.termux", decode("apps:Y29tLnRlcm11eA").pkg)
    }

    @Test
    fun emptyRelIsRejectedWhereAPathIsRequired() {
        // The apps three-field form always carries a real relative path.
        val pkg = b64(bytes("com.termux"))
        val e = failure("apps:$pkg:")
        assertTrue("'apps:<pkg>:' should be rejected, got $e", e is DocIds.Malformed)
        // And an empty package field has no meaning in either form.
        for (id in listOf("apps::", "apps::${b64(bytes("x"))}")) {
            val e2 = failure(id)
            assertTrue("'$id' should be rejected, got $e2", e2 is DocIds.Malformed)
        }
        // The two-field form is the package root, not an empty path.
        val root = decode("apps:$pkg")
        assertEquals("com.termux", root.pkg)
        assertEquals(0, root.rel.size)
    }

    @Test
    fun encodePathRejectsUnknownRoot() {
        try {
            DocIds.encodePath("zz", bytes("a"))
            fail("encodePath must reject an unknown root")
        } catch (expected: IllegalArgumentException) {
        }
    }

    @Test
    fun encodeHandlesEveryDocForm() {
        // Re-encoding a decoded document must give its canonical id back, for
        // every form — including the apps root, which encodePath refuses.
        val pathId = DocIds.encodePath("sd", bytes("a/b.txt"))
        assertEquals(pathId, DocIds.encode(decode(pathId)))

        assertEquals("sd:", DocIds.encode(decode("sd:")))

        // The apps root is (rootId="apps", rel empty, pkg null): the form the
        // provider used to route through encodePath by mistake.
        assertEquals("apps:", DocIds.encode(decode("apps:")))

        val pkgId = DocIds.encodeApps("com.termux", null)
        assertEquals(pkgId, DocIds.encode(decode(pkgId)))

        val relId = DocIds.encodeApps("com.termux", bytes("files/home"))
        assertEquals(relId, DocIds.encode(decode(relId)))

        // And the apps root re-encodes without throwing, which is the whole
        // point: it is what a listing of `apps:` publishes.
        val appsRoot = decode("apps:")
        assertNull(appsRoot.pkg)
        assertEquals(0, appsRoot.rel.size)
    }

    // ------------------------------------------------------------------ isChild

    @Test
    fun isChildIsSegmentAware() {
        val x = pathDoc("sd", "x")
        val xy = pathDoc("sd", "xy")
        val xSlash = pathDoc("sd", "x/y")
        val xSibling = pathDoc("sd", "x/z")
        assertFalse("x is not a child of xy", DocIds.isChild(xy, x))
        assertFalse("xy is not a child of x", DocIds.isChild(x, xy))
        assertTrue(DocIds.isChild(x, xSlash))
        assertTrue(DocIds.isChild(x, pathDoc("sd", "x/y/z")))
        assertFalse("siblings", DocIds.isChild(xSlash, xSibling))
        assertFalse("a document is not its own child", DocIds.isChild(x, x))

        // Same rule at a different root: tmp vs tmpfoo.
        val tmp = pathDoc("root", "tmp")
        assertFalse(DocIds.isChild(tmp, pathDoc("root", "tmpfoo")))
        assertFalse(DocIds.isChild(pathDoc("root", "tmpfoo"), tmp))
        assertTrue(DocIds.isChild(tmp, pathDoc("root", "tmp/a")))
    }

    @Test
    fun isChildRejectsCrossRootAndRootBoundary() {
        val sdRoot = pathDoc("sd", "")
        assertTrue(DocIds.isChild(sdRoot, pathDoc("sd", "a")))
        assertFalse("different roots", DocIds.isChild(sdRoot, pathDoc("dl", "a")))
        assertFalse("root of another root", DocIds.isChild(sdRoot, pathDoc("dl", "")))
        assertFalse("empty is not a child", DocIds.isChild(sdRoot, sdRoot))
    }

    @Test
    fun isChildOfAppsRootIsAPackage() {
        val appsRoot = decode("apps:")
        val pkg = decode(DocIds.encodeApps("com.termux", null))
        val inside = decode(DocIds.encodeApps("com.termux", bytes("files")))
        val otherPkg = decode(DocIds.encodeApps("com.android.shell", null))
        assertTrue(DocIds.isChild(appsRoot, pkg))
        assertTrue(DocIds.isChild(appsRoot, inside))
        assertTrue(DocIds.isChild(pkg, inside))
        assertFalse("different packages", DocIds.isChild(otherPkg, inside))
        assertFalse(DocIds.isChild(pkg, otherPkg))
        assertFalse(DocIds.isChild(appsRoot, appsRoot))
    }

    // -------------------------------------------------------------------- apps

    @Test
    fun appsThreeFormsDecodeCorrectly() {
        val root = decode("apps:")
        assertEquals("apps", root.rootId)
        assertNull(root.pkg)
        assertEquals(0, root.rel.size)

        val pkgId = DocIds.encodeApps("com.termux", null)
        val pkgDoc = decode(pkgId)
        assertEquals("com.termux", pkgDoc.pkg)
        assertEquals(0, pkgDoc.rel.size)

        val relId = DocIds.encodeApps("com.termux", bytes("files/home"))
        val relDoc = decode(relId)
        assertEquals("com.termux", relDoc.pkg)
        assertEquals("files/home", String(relDoc.rel, Charsets.UTF_8))

        // Colon in a package name cannot break the field split: it is base64,
        // so the two-field form still has exactly one separator.
        val colonPkg = DocIds.encodeApps("weird:pkg", null)
        assertEquals(1, colonPkg.count { it == ':' })
        assertEquals("weird:pkg", decode(colonPkg).pkg)
    }

    @Test
    fun appsRelCannotEscapeThePackage() {
        val pkg = b64(bytes("com.termux"))
        for (rel in listOf("../../etc/passwd", "/data", "a/../../b", ".", "..")) {
            val e = failure("apps:$pkg:${b64(bytes(rel))}")
            assertTrue("'$rel' should be rejected, got $e", e is DocIds.Malformed)
        }
        try {
            DocIds.encodeApps("com.termux", bytes("../../etc"))
            fail("encodeApps must reject an escaping rel")
        } catch (expected: IllegalArgumentException) {
        }
        // A package name that would itself climb a directory is not a name.
        for (bad in listOf("", ".", "..", "a/b")) {
            try {
                DocIds.encodeApps(bad, null)
                fail("encodeApps must reject package '$bad'")
            } catch (expected: IllegalArgumentException) {
            }
        }
    }

    @Test
    fun appsPackageBytesMustBeUtf8() {
        val badPkg = b64(byteArrayOf(0xFF.toByte()))
        val e = failure("apps:$badPkg")
        assertTrue("got $e", e is DocIds.Malformed)
    }

    // ------------------------------------------------------------- displayName

    @Test
    fun displayNameOfRootDocumentsUsesTheTitle() {
        for (rootId in listOf("sd", "dl", "termux", "root", "tmp")) {
            val expected = DocIds.roots().first { it.id == rootId }.title
            assertEquals(expected, DocIds.displayName(pathDoc(rootId, "")))
        }
        assertEquals("Apps", DocIds.displayName(decode("apps:")))
    }

    @Test
    fun displayNameOfNestedFileIsTheLastSegment() {
        assertEquals("c.txt", DocIds.displayName(pathDoc("sd", "a/b/c.txt")))
        assertEquals("🦅.txt", DocIds.displayName(pathDoc("sd", "nested/🦅.txt")))
        assertEquals("naïve.txt", DocIds.displayName(pathDoc("sd", "Download/naïve.txt")))
        assertEquals("com.termux", DocIds.displayName(decode(DocIds.encodeApps("com.termux", null))))
        assertEquals("home", DocIds.displayName(decode(DocIds.encodeApps("com.termux", bytes("files/home")))))
    }

    @Test
    fun displayNameReplacesInvalidUtf8() {
        val raw = byteArrayOf('a'.code.toByte(), 0xFF.toByte(), 'b'.code.toByte())
        assertEquals("a\uFFFDb", DocIds.displayName(decode(DocIds.encodePath("sd", raw))))
        // The replacement is display-only: the stored bytes stay untouched.
        assertTrue(decode(DocIds.encodePath("sd", raw)).rel.contentEquals(raw))
    }
}
