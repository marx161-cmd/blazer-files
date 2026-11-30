package dev.blazer.files

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.ListingModel
import dev.blazer.files.wire.PropertiesRecord
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.io.File

/**
 * The root backend through the real JNI bridge: tag-2 locations are served by
 * `blazer-rootd` over the pipe protocol.
 *
 * On the host the daemon runs as the test user (Gradle sets
 * `BLAZER_ROOTD_NO_SU=1`); on the phone the same client starts it with
 * `su -c`.
 */
class RootBridgeTest {

    private fun daemon(): File =
        File(System.getProperty("user.dir")).resolve("../rust-jni/target/debug/blazer-rootd")

    private fun configure(ctx: Long): Boolean {
        val d = daemon()
        if (!d.exists()) return false
        val rc = NativeBridge.nativeSetRootdPath(ctx, d.absolutePath.toByteArray())
        assertEquals("set rootd path: ${NativeBridge.nativeLastError()}", 0, rc)
        return true
    }

    private fun rootLoc(path: File): ByteArray =
        PathBytes.rootLocationOf(PathBytes.of(path.absolutePath))

    private fun localLoc(path: File): ByteArray =
        PathBytes.localLocationOf(PathBytes.of(path.absolutePath))

    private fun waitDone(ctx: Long, job: Long): JobSnapshot =
        HostTestSupport.waitFinished(ctx, job)

    @Test
    fun tagTwoUsesTheDaemon() {
        HostTestSupport.requireLibrary()
        assumeTrue("host daemon not built", daemon().exists())
        val ctx = HostTestSupport.context()
        assertTrue(configure(ctx))
        val dir = HostTestSupport.workDir("root_list")
        File(dir, "one.txt").writeText("one")
        File(dir, "sub").mkdirs()

        val id = NativeBridge.nativeList(ctx, rootLoc(dir), 0, false, false)
        assertTrue("root list: ${NativeBridge.nativeLastError()}", id > 0)
        val model = ListingModel(NativeBridge.nativeListBytes(ctx, id)!!)
        val names = (0 until model.positions).map { model.name(model.entryIndexAt(it)) }
        assertEquals(listOf("sub", "one.txt"), names)

        // Properties through the daemon.
        val props = NativeBridge.nativeProperties(ctx, rootLoc(File(dir, "one.txt")), false)
        val record = PropertiesRecord.decode(props!!)
        assertEquals("one.txt", record!!.name)
        assertEquals(3L, record.entry.size)
    }

    @Test
    fun copyBetweenLocalAndRootBothWays() {
        HostTestSupport.requireLibrary()
        assumeTrue("host daemon not built", daemon().exists())
        val ctx = HostTestSupport.context()
        assertTrue(configure(ctx))
        val localSrc = HostTestSupport.workDir("root_copy_src")
        val rootDst = HostTestSupport.workDir("root_copy_dst")
        File(localSrc, "up.txt").writeText("to root")
        File(rootDst, "down.txt").writeText("to local")

        // local -> root
        val toRoot = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_COPY,
            rootLoc(rootDst),
            arrayOf(localLoc(File(localSrc, "up.txt"))),
            null,
        )
        assertEquals(JobSnapshot.STATE_DONE, waitDone(ctx, toRoot).state)
        assertEquals("to root", File(rootDst, "up.txt").readText())

        // root -> local
        val localDst = HostTestSupport.workDir("root_copy_back")
        val toLocal = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_COPY,
            localLoc(localDst),
            arrayOf(rootLoc(File(rootDst, "down.txt"))),
            null,
        )
        assertEquals(JobSnapshot.STATE_DONE, waitDone(ctx, toLocal).state)
        assertEquals("to local", File(localDst, "down.txt").readText())

        // delete through the root backend
        val del = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_DELETE,
            rootLoc(File(rootDst, "up.txt")),
            arrayOf(rootLoc(File(rootDst, "up.txt"))),
            null,
        )
        assertEquals(JobSnapshot.STATE_DONE, waitDone(ctx, del).state)
        assertTrue(!File(rootDst, "up.txt").exists())
    }

    @Test
    fun aRefusedDaemonIsATypedError() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        // A path that does not exist: the client reports it, the listing fails
        // with a message the UI shows instead of crashing.
        val rc = NativeBridge.nativeSetRootdPath(ctx, "/nonexistent/blazer-rootd".toByteArray())
        assertEquals(0, rc)
        val missing = HostTestSupport.workDir("root_missing")
        val id = NativeBridge.nativeList(ctx, rootLoc(missing), 0, false, false)
        assertTrue("must fail, got $id", id < 0)
        val message = NativeBridge.nativeLastError().orEmpty()
        assertTrue("message mentions the daemon: $message", message.contains("root daemon") || message.contains("binary"))
    }

    @Test
    fun locationTagsAreDistinct() {
        val path = PathBytes.of("/data")
        assertEquals(0, PathBytes.localLocationOf(path)[0].toInt())
        assertEquals(2, PathBytes.rootLocationOf(path)[0].toInt())
        assertTrue(PathBytes.rootLocationOf(path).copyOfRange(1, 6).contentEquals(path.bytes))
    }
}
