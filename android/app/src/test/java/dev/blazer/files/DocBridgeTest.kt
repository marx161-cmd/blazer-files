package dev.blazer.files

import dev.blazer.files.provider.OpenMode
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.io.File

/**
 * The document-handle JNI surface, through [NativeBridge] rather than the C ABI.
 *
 * `android/rust-jni/tests/doc.rs` proves the Rust side; this proves the glue a
 * device would hit first: the Java/Kotlin declaration, the argument mapping and
 * the copy back into the caller's `ByteArray`.
 */
class DocBridgeTest {

    @Test
    fun readsPositionallyThroughTheJniGlue() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val dir = HostTestSupport.workDir("doc_bridge")
        val file = File(dir, "payload.bin")
        val content = ByteArray(64) { (it * 2).toByte() }
        file.writeBytes(content)

        val handle = NativeBridge.nativeDocOpen(
            ctx,
            HostTestSupport.loc(file.absolutePath),
            OpenMode.NATIVE_READ,
        )
        assertTrue("open: ${NativeBridge.nativeLastError()}", handle > 0)
        assertEquals(content.size.toLong(), NativeBridge.nativeDocSize(handle))

        val first = ByteArray(8)
        assertEquals(8, NativeBridge.nativeDocRead(handle, 0, first))
        assertArrayEquals(content.copyOfRange(0, 8), first)

        val mid = ByteArray(8)
        assertEquals(8, NativeBridge.nativeDocRead(handle, 20, mid))
        assertArrayEquals(content.copyOfRange(20, 28), mid)

        // Crossing EOF is short; at EOF is 0.
        val tail = ByteArray(8)
        assertEquals(4, NativeBridge.nativeDocRead(handle, 60, tail))
        assertEquals(0, NativeBridge.nativeDocRead(handle, 64, tail))
        assertEquals(0, NativeBridge.nativeLastErrorCode())

        assertEquals(0, NativeBridge.nativeDocClose(handle))
        assertTrue(NativeBridge.nativeDocClose(handle) < 0)
        assertEquals(1, NativeBridge.nativeLastErrorCode()) // NotFound

        NativeBridge.nativeContextFree(ctx)
    }

    @Test
    fun writesPositionallyThroughTheJniGlue() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val dir = HostTestSupport.workDir("doc_bridge_write")
        val file = File(dir, "w.txt")
        file.writeText("0123456789")

        // "w" opens *without* truncating: truncation is a separate step the
        // provider runs after the proxy fd exists (fix round 1 of 3c).  Until
        // that step the size is still the old one and the bytes are intact.
        val handle = NativeBridge.nativeDocOpen(
            ctx,
            HostTestSupport.loc(file.absolutePath),
            OpenMode.NATIVE_WRITE,
        )
        assertTrue("open: ${NativeBridge.nativeLastError()}", handle > 0)
        assertEquals(10L, NativeBridge.nativeDocSize(handle))
        assertEquals("an open must not truncate", "0123456789", file.readText())

        // The truncating step: size 0 from here, and the file really is empty.
        assertEquals(0, NativeBridge.nativeDocTruncate(handle))
        assertEquals(0L, NativeBridge.nativeDocSize(handle))
        assertEquals("the truncation emptied the file", "", file.readText())

        assertEquals(3, NativeBridge.nativeDocWrite(handle, 0, "abc".toByteArray()))
        // Interior overwrite: the tail must survive (it would not if the JNI
        // glue or the C ABI truncated at the end of the write).
        assertEquals(2, NativeBridge.nativeDocWrite(handle, 6, "LL".toByteArray()))
        assertEquals(0, NativeBridge.nativeDocFsync(handle))
        assertEquals(0, NativeBridge.nativeDocClose(handle))

        // The truncated open started from an empty file: "abc" at 0, then "LL"
        // at 6 with a zero-filled gap, so the file is 8 bytes.
        assertEquals("abc\u0000\u0000\u0000LL", String(file.readBytes(), Charsets.ISO_8859_1))

        // "rw" keeps the content.
        val rwFile = File(dir, "rw.txt")
        rwFile.writeText("0123456789")
        val rw = NativeBridge.nativeDocOpen(
            ctx,
            HostTestSupport.loc(rwFile.absolutePath),
            OpenMode.NATIVE_READ_WRITE,
        )
        assertTrue("rw open: ${NativeBridge.nativeLastError()}", rw > 0)
        assertEquals(10L, NativeBridge.nativeDocSize(rw))
        assertEquals(2, NativeBridge.nativeDocWrite(rw, 6, "LL".toByteArray()))
        val back = ByteArray(4)
        assertEquals(4, NativeBridge.nativeDocRead(rw, 6, back))
        assertArrayEquals("LL89".toByteArray(), back)
        assertEquals(0, NativeBridge.nativeDocClose(rw))
        assertEquals("012345LL89", rwFile.readText())

        NativeBridge.nativeContextFree(ctx)
    }

    @Test
    fun aReadOnlyHandleRefusesWrites() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val dir = HostTestSupport.workDir("doc_bridge_ro")
        val file = File(dir, "ro.txt")
        file.writeText("x")

        val handle = NativeBridge.nativeDocOpen(
            ctx,
            HostTestSupport.loc(file.absolutePath),
            OpenMode.NATIVE_READ,
        )
        assertTrue("open: ${NativeBridge.nativeLastError()}", handle > 0)
        assertTrue(NativeBridge.nativeDocWrite(handle, 0, byteArrayOf(1)) < 0)
        assertEquals(12, NativeBridge.nativeLastErrorCode()) // NotSupported
        assertTrue(NativeBridge.nativeDocFsync(handle) < 0)
        // A read-only handle has no truncation either.
        assertTrue(NativeBridge.nativeDocTruncate(handle) < 0)
        assertEquals(12, NativeBridge.nativeLastErrorCode()) // NotSupported
        assertEquals("a refused write changed nothing", "x", file.readText())
        assertEquals(0, NativeBridge.nativeDocClose(handle))

        NativeBridge.nativeContextFree(ctx)
    }

    @Test
    fun missingDocumentIsAFileNotFoundCode() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val dir = HostTestSupport.workDir("doc_bridge_missing")

        val handle = NativeBridge.nativeDocOpen(
            ctx,
            HostTestSupport.loc(File(dir, "absent.txt").absolutePath),
            OpenMode.NATIVE_READ,
        )
        assertEquals(-1L, handle) // -NotFound
        assertEquals(1, NativeBridge.nativeLastErrorCode())

        // A handle that never existed reads as a typed error, never a crash.
        val scratch = ByteArray(4)
        assertTrue(NativeBridge.nativeDocRead(9_000_000, 0, scratch) < 0)
        assertEquals(1, NativeBridge.nativeLastErrorCode())

        NativeBridge.nativeContextFree(ctx)
    }

    @Test
    fun rootKindHandlesGoThroughTheDaemon() {
        HostTestSupport.requireLibrary()
        val daemon = File(System.getProperty("user.dir") ?: ".")
            .resolve("../rust-jni/target/debug/blazer-rootd")
        assumeTrue("host daemon not built", daemon.exists())

        val ctx = HostTestSupport.context()
        val rc = NativeBridge.nativeSetRootdPath(ctx, daemon.absolutePath.toByteArray())
        assertEquals("set rootd path: ${NativeBridge.nativeLastError()}", 0, rc)

        val dir = HostTestSupport.workDir("doc_bridge_root")
        val file = File(dir, "daemon.txt")
        file.writeText("0123456789")

        val handle = NativeBridge.nativeDocOpen(
            ctx,
            dev.blazer.files.logic.PathBytes.rootLocationOf(
                dev.blazer.files.logic.PathBytes.of(file.absolutePath),
            ),
            OpenMode.NATIVE_READ,
        )
        assertTrue("root open: ${NativeBridge.nativeLastError()}", handle > 0)
        assertEquals(10L, NativeBridge.nativeDocSize(handle))
        val buf = ByteArray(4)
        assertEquals(4, NativeBridge.nativeDocRead(handle, 6, buf))
        assertArrayEquals("6789".toByteArray(), buf)
        assertEquals(0, NativeBridge.nativeDocClose(handle))

        NativeBridge.nativeContextFree(ctx)
    }
}
