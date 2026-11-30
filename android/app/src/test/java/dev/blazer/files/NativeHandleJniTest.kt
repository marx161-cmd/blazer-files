package dev.blazer.files

import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * Review F1/F2 at the bridge itself (proof P10): a repeated free and a poll
 * after free are typed errors, never a second free or a dereference of freed
 * memory.  On the previous build this aborts the JVM.
 */
class NativeHandleJniTest {

    @Test
    fun searchHandleFreeIsIdempotentAndStaleCallsAreTyped() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("f1_search")
        File(root, "needle.txt").writeText("x")

        repeat(25) { round ->
            val handle = NativeBridge.nativeSearchStart(
                ctx,
                HostTestSupport.loc(root.absolutePath),
                "needle".toByteArray(),
                10,
            )
            assertTrue("round $round: ${NativeBridge.nativeLastError()}", handle > 0)
            val start = System.currentTimeMillis()
            while (!NativeBridge.nativeSearchDone(handle) &&
                System.currentTimeMillis() - start < 10_000
            ) {
                NativeBridge.nativeSearchPoll(ctx, handle)
                Thread.sleep(1)
            }
            NativeBridge.nativeSearchPoll(ctx, handle)
            NativeBridge.nativeSearchFree(handle)
            // The stale poll callback frees the same handle a second time.
            NativeBridge.nativeSearchFree(handle)
            // Any later call on the closed handle is a typed error: the JNI
            // layer returns null, and the thread-local error is set.
            assertNull("poll after free must not return data", NativeBridge.nativeSearchPoll(ctx, handle))
            assertTrue("done after free reads as done", NativeBridge.nativeSearchDone(handle))
            NativeBridge.nativeSearchCancel(handle)
        }
    }

    @Test
    fun watchHandleFreeIsIdempotentAndStaleCallsAreTyped() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("f2_watch")
        repeat(10) {
            val handle = NativeBridge.nativeWatchStart(ctx, HostTestSupport.loc(root.absolutePath))
            assertTrue(handle > 0)
            File(root, "file-$it.txt").writeText("x")
            Thread.sleep(20)
            NativeBridge.nativeWatchPoll(handle)
            NativeBridge.nativeWatchStop(handle)
            NativeBridge.nativeWatchStop(handle)
            assertNull("poll after stop must not return data", NativeBridge.nativeWatchPoll(handle))
            assertTrue("ended after stop", NativeBridge.nativeWatchEnded(handle))
        }
    }

    @Test
    fun aClosedContextIsATypedError() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        NativeBridge.nativeContextFree(ctx)
        NativeBridge.nativeContextFree(ctx)
        // The JNI layer returns null/negative for every call, never a crash.
        assertNull(NativeBridge.nativeListBytes(ctx, 1))
        assertTrue(NativeBridge.nativeList(ctx, HostTestSupport.loc("/"), 0, false, false) < 0)
        assertNotNull(NativeBridge.nativeLastError())
    }
}
