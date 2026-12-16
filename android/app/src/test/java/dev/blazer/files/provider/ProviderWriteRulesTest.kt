package dev.blazer.files.provider

import dev.blazer.files.logic.Proto
import android.provider.DocumentsContract.Document
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The provider-side rules of a writable fd (task 3b), as plain Kotlin:
 *
 * - the six Android modes and their bridge codes (the Rust half is pinned by
 *   `android/rust-jni/tests/doc.rs`);
 * - `Document.FLAG_SUPPORTS_WRITE` only where a write can actually be served;
 * - the high-water size a proxy fd reports after a write.
 *
 * No Android object is created here: the `Document` constant and the mode
 * booleans are inlined values, so this runs as a host test.
 */
class ProviderWriteRulesTest {

    @Test
    fun theSixAndroidModesMapToTheBridgeCodes() {
        assertEquals(OpenMode.NATIVE_READ, OpenMode.parse("r")!!.native)
        assertEquals(OpenMode.NATIVE_WRITE, OpenMode.parse("w")!!.native)
        // "wt" is "w" with an explicit truncate; Android treats them the same.
        assertEquals(OpenMode.NATIVE_WRITE, OpenMode.parse("wt")!!.native)
        assertEquals(OpenMode.NATIVE_READ_WRITE, OpenMode.parse("rw")!!.native)
        assertEquals(OpenMode.NATIVE_APPEND, OpenMode.parse("wa")!!.native)
        // "rwt" truncates *and* reads; neither code 1 nor 2 can express that,
        // which is why this layer extends the bridge with one more code.
        assertEquals(OpenMode.NATIVE_READ_WRITE_TRUNCATE, OpenMode.parse("rwt")!!.native)
    }

    @Test
    fun eachModeKeepsItsDirectionAndTruncation() {
        val r = OpenMode.parse("r")!!
        assertTrue(r.read); assertFalse(r.write); assertFalse(r.truncate); assertFalse(r.append)

        for (text in listOf("w", "wt")) {
            val w = OpenMode.parse(text)!!
            assertFalse(text, w.read)
            assertTrue(text, w.write)
            assertTrue(text, w.truncate)
            assertFalse(text, w.append)
        }

        val rw = OpenMode.parse("rw")!!
        assertTrue(rw.read); assertTrue(rw.write); assertFalse(rw.truncate); assertFalse(rw.append)

        val wa = OpenMode.parse("wa")!!
        assertFalse(wa.read); assertTrue(wa.write); assertFalse(wa.truncate); assertTrue(wa.append)

        val rwt = OpenMode.parse("rwt")!!
        assertTrue(rwt.read); assertTrue(rwt.write); assertTrue(rwt.truncate); assertFalse(rwt.append)
    }

    @Test
    fun anythingElseIsRefusedRatherThanGuessed() {
        for (text in listOf("", "a", "R", "rwx", "w+t", "r+", "wt ")) {
            assertNull("mode '$text' must not parse", OpenMode.parse(text))
        }
    }

    @Test
    fun appendIsServedEverywhereButOnSmbAndImmichPlaces() {
        // Round 3 (2026-12-16): SFTP honours append (`SSH_FXF_APPEND` + cursor at
        // the end).  SMB is unproven and Immich has none, so they stay refused,
        // and so does a network document whose place is unknown.
        assertNull(DocumentOps.appendProblem(DocIds.Kind.NETWORK, Proto.SFTP))
        for (proto in listOf(Proto.SMB, Proto.IMMICH, null)) {
            assertEquals("$proto", true, DocumentOps.appendProblem(DocIds.Kind.NETWORK, proto)?.contains("append"))
        }
        for (kind in listOf(DocIds.Kind.LOCAL, DocIds.Kind.SYSTEM_ROOT, DocIds.Kind.SYNTHETIC)) {
            assertNull("$kind serves append", DocumentOps.appendProblem(kind))
        }
        // And the mode table itself still says which request is an append, so the
        // provider's guard can only ever fire for "wa".
        assertTrue(OpenMode.parse("wa")!!.append)
        for (text in listOf("r", "w", "wt", "rw", "rwt")) {
            assertFalse("'$text' is not an append", OpenMode.parse(text)!!.append)
        }
    }

    @Test
    fun onlyKindThatCanServeAWriteAdvertisesTheFlag() {
        // Anchored on the framework constant (a `static final int` is inlined at
        // compile time, so this reads the SDK's own value), not on a restated
        // number — the old 512 here was `FLAG_VIRTUAL_DOCUMENT`, and it hid the
        // fact that write/rename were swapped in `DocumentOps`.
        assertEquals(Document.FLAG_SUPPORTS_WRITE, DocumentOps.FLAG_SUPPORTS_WRITE)
        assertEquals(2, Document.FLAG_SUPPORTS_WRITE)

        for (kind in listOf(
            DocIds.Kind.LOCAL,
            DocIds.Kind.SYSTEM_ROOT,
            DocIds.Kind.SYNTHETIC,
        )) {
            val file = DocumentOps.documentFlags(
                kind = kind,
                isDirectory = false,
                isRoot = false,
                canCreate = false,
            )
            assertTrue("$kind file", file and DocumentOps.FLAG_SUPPORTS_WRITE != 0)
            // A directory takes children only where create is implemented; the
            // full flag word (including delete/rename/move) is pinned in
            // DocumentOpsTest.
            val dir = DocumentOps.documentFlags(
                kind = kind,
                isDirectory = true,
                isRoot = false,
                canCreate = false,
            )
            assertEquals("$kind dir", 0, dir and DocumentOps.FLAG_DIR_SUPPORTS_CREATE)
            assertEquals("$kind dir", 0, dir and DocumentOps.FLAG_SUPPORTS_WRITE)
        }

        // An unverified transport writes nowhere, so it promises nothing; a
        // place whose round-trip passed serves every operation, and the gate is
        // what decides (task 6).  Driven by the `netWrites` answer, not by which
        // protocols happen to be verified today.
        assertEquals(
            0,
            DocumentOps.documentFlags(
                kind = DocIds.Kind.NETWORK,
                isDirectory = false,
                isRoot = false,
                canCreate = false,
                netWrites = false,
            ),
        )
        assertEquals(
            0,
            DocumentOps.documentFlags(
                kind = DocIds.Kind.NETWORK,
                isDirectory = true,
                isRoot = false,
                canCreate = true,
                netWrites = false,
            ),
        )
        val verified = DocumentOps.documentFlags(
            kind = DocIds.Kind.NETWORK,
            isDirectory = false,
            isRoot = false,
            canCreate = false,
            netWrites = true,
        )
        assertTrue("a verified place's file is writable", verified and DocumentOps.FLAG_SUPPORTS_WRITE != 0)
        assertTrue("and deletable", verified and DocumentOps.FLAG_SUPPORTS_DELETE != 0)
        assertTrue("and renamable", verified and DocumentOps.FLAG_SUPPORTS_RENAME != 0)
    }

    @Test
    fun aWriteRaisesTheReportedSizeOnlyWhenItReachesPastIt() {
        // Open size 10.  An interior overwrite is not visible through onGetSize.
        assertEquals(10, grownSize(size = 10, offset = 2, written = 2, append = false))
        // A write ending exactly at the old size changes nothing either.
        assertEquals(10, grownSize(size = 10, offset = 8, written = 2, append = false))
        // Past it: the high-water mark is the end of the write.
        assertEquals(20, grownSize(size = 10, offset = 18, written = 2, append = false))
        // A zero-length write cannot grow anything.
        assertEquals(10, grownSize(size = 10, offset = 100, written = 0, append = false))
    }

    @Test
    fun appendGrowsTheReportedSizeByWhatWasWrittenWhateverTheOffset() {
        // An append fd ignores the offset: every byte lands at the end.
        assertEquals(13, grownSize(size = 10, offset = 0, written = 3, append = true))
        assertEquals(15, grownSize(size = 13, offset = 0, written = 2, append = true))
        assertEquals(13, grownSize(size = 13, offset = 0, written = 0, append = true))
    }

    @Test
    fun anOffsetNearTheLongMaximumDoesNotWrapTheSize() {
        assertEquals(
            Long.MAX_VALUE,
            grownSize(size = 1, offset = Long.MAX_VALUE - 1, written = 4, append = false),
        )
        assertEquals(
            Long.MAX_VALUE,
            grownSize(size = Long.MAX_VALUE - 1, offset = 0, written = 4, append = true),
        )
    }

    @Test
    fun coreErrorCodesMapToTheErrnosAFuseCallerSees() {
        // The numbers are the positive FsErrorKind codes; the native call
        // returns them negated (see rust-jni/src/abi.rs).
        assertEquals(2, errnoForCoreCode(1)) // NotFound -> ENOENT
        assertEquals(13, errnoForCoreCode(6)) // AccessDenied -> EACCES
        assertEquals(30, errnoForCoreCode(7)) // ReadOnly -> EROFS
        assertEquals(28, errnoForCoreCode(11)) // NoSpace -> ENOSPC
        assertEquals(110, errnoForCoreCode(16)) // Timeout -> ETIMEDOUT
        assertEquals(4, errnoForCoreCode(17)) // Interrupted -> EINTR
        assertEquals(5, errnoForCoreCode(18)) // Disconnected -> EIO
        assertEquals(16, errnoForCoreCode(23)) // Busy -> EBUSY
        assertEquals(5, errnoForCoreCode(12)) // NotSupported -> EIO
        assertEquals(5, errnoForCoreCode(22)) // Internal -> EIO
    }
}
