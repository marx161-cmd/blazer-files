package dev.blazer.files

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.NetStates
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertTrue
import org.junit.Assume.assumeTrue
import org.junit.Test
import java.io.File

/**
 * Location tag 3 through the real JNI bridge.
 *
 * The default cases never touch the network beyond a loopback port that is
 * closed.  The live case (a local sshd) runs only with `BLAZER_NET_TESTS=1`,
 * the same gate fs-net's own live tests use, and skips itself when there is no
 * sshd on 127.0.0.1:22.
 */
class NetBridgeTest {

    private fun contextWithPlace(
        ctx: Long,
        id: Int = 7,
        spec: String = "sftp://test@127.0.0.1:1",
        secret: ByteArray? = null,
    ): Boolean {
        val rc = NativeBridge.nativeNetPlaceSet(
            ctx,
            id,
            spec.toByteArray(),
            "/nonexistent/id_ed25519".toByteArray(),
            "/nonexistent/known_hosts".toByteArray(),
            secret,
        )
        return rc == 0
    }

    @Test
    fun tagThreeIsSelfDescribing() {
        val loc = PathBytes.netLocationOf("sftp://comrade@h:22", PathBytes.of("/home/comrade"))
        assertEquals(3, loc[0].toInt())
        val len = (loc[1].toInt() and 0xFF) or ((loc[2].toInt() and 0xFF) shl 8)
        assertEquals("sftp://comrade@h:22".length, len)
        assertEquals(
            "sftp://comrade@h:22",
            String(loc, 3, len, Charsets.UTF_8),
        )
        assertTrue(loc.copyOfRange(3 + len, loc.size).contentEquals("/home/comrade".toByteArray()))
        // The three tags must never collide.
        assertNotEquals(loc[0], PathBytes.localLocationOf(PathBytes.of("/x"))[0])
        assertNotEquals(loc[0], PathBytes.rootLocationOf(PathBytes.of("/x"))[0])
    }

    @Test
    fun aForeignSchemeIsATypedErrorAndSmbIsAPlace() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        try {
            val rc = NativeBridge.nativeNetPlaceSet(
                ctx,
                9,
                "ftp://u@h".toByteArray(),
                ByteArray(0),
                ByteArray(0),
                null,
            )
            assertTrue("only sftp:// and smb:// are places", rc < 0)
            assertEquals(12, NativeBridge.nativeLastErrorCode()) // not-supported
            // Since the transports task an smb:// spec is a place, with its
            // password handed over separately (a literal fake here).
            assertEquals(
                "smb place: ${NativeBridge.nativeLastError()}",
                0,
                NativeBridge.nativeNetPlaceSet(
                    ctx,
                    10,
                    "smb://WORKGROUP\\alice@nas:445".toByteArray(),
                    null,
                    "/nonexistent/known_hosts".toByteArray(),
                    "test-secret".toByteArray(),
                ),
            )
            assertEquals(0, NativeBridge.nativeNetPlaceClear(ctx, 10))
        } finally {
            NativeBridge.nativeContextFree(ctx)
        }
    }

    @Test
    fun aClosedPortIsUnreachableAndFast() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        try {
            assertTrue(contextWithPlace(ctx, id = 7, spec = "sftp://test@127.0.0.1:1"))
            val t = System.currentTimeMillis()
            val probe = NativeBridge.nativeNetProbe(ctx, 7, 300)
            val elapsed = System.currentTimeMillis() - t
            assertEquals("nothing listens on port 1", 0, probe)
            assertTrue("probe blocked for ${elapsed}ms", elapsed < 2_000)
            // An unknown place id is a typed error, not a silent "unreachable".
            assertTrue(NativeBridge.nativeNetProbe(ctx, 4242, 100) < 0)
        } finally {
            NativeBridge.nativeContextFree(ctx)
        }
    }

    @Test
    fun noOfferBeforeAFailedHandshake() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        try {
            assertTrue(contextWithPlace(ctx))
            val bytes = NativeBridge.nativeNetHostKeyOffer(ctx, 7)
            assertNotNull(bytes)
            val offer = NetStates.Offer.decode(bytes)
            assertEquals(NetStates.Offer.NONE, offer)
            // Accepting without a pending key is refused (nothing is written).
            val rc = NativeBridge.nativeNetHostKeyAccept(ctx, 7, "SHA256:none".toByteArray())
            assertTrue("accept without an offer must fail", rc < 0)
        } finally {
            NativeBridge.nativeContextFree(ctx)
        }
    }

    @Test
    fun listingAnUnreachablePlaceFailsWithoutHangingTheCaller() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        try {
            assertTrue(contextWithPlace(ctx, id = 7, spec = "sftp://test@127.0.0.1:1"))
            val location = PathBytes.netLocationOf("sftp://test@127.0.0.1:1", PathBytes.of("/"))
            val t = System.currentTimeMillis()
            val id = NativeBridge.nativeList(ctx, location, 0, false, false)
            val elapsed = System.currentTimeMillis() - t
            assertTrue("an unreachable place must fail, got $id", id < 0)
            val code = NativeBridge.nativeLastErrorCode()
            // connection refused comes back as an I/O error or a dropped link.
            assertTrue("unexpected code $code", code in setOf(18, 19, 20, 14, 15, 16))
            // fs-net's connect timeout is 5 s; a refused loopback port is instant.
            assertTrue("listing took ${elapsed}ms", elapsed < 8_000)
            // The offer is either absent or a plain unknown-key record.
            val offer = NetStates.Offer.decode(NativeBridge.nativeNetHostKeyOffer(ctx, 7))
            assertTrue(offer.fingerprint.isEmpty() || offer.fingerprint.startsWith("SHA256:"))
        } finally {
            NativeBridge.nativeContextFree(ctx)
        }
    }

    @Test
    fun aPlaceCanBeForgotten() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        try {
            assertTrue(contextWithPlace(ctx, id = 8))
            assertEquals(0, NativeBridge.nativeNetPlaceClear(ctx, 8))
            assertTrue("a second clear is a typed error", NativeBridge.nativeNetPlaceClear(ctx, 8) < 0)
            assertTrue(NativeBridge.nativeNetDisconnect(ctx, 8) < 0)
        } finally {
            NativeBridge.nativeContextFree(ctx)
        }
    }

    /**
     * Live: a local sshd, if this machine has one and the owner opted in.
     * Uses the running user's own key for auth and a **temporary** known_hosts
     * (never the user's), so the unknown-key -> accept -> list path runs for
     * real without teaching the user's ssh anything.
     */
    @Test
    fun liveLocalSshdIfAvailable() {
        assumeTrue("set BLAZER_NET_TESTS=1 to run the live SFTP test", System.getenv("BLAZER_NET_TESTS") == "1")
        HostTestSupport.requireLibrary()
        val user = System.getProperty("user.name") ?: "comrade"
        val home = System.getProperty("user.home") ?: "/home/comrade"
        val key = File(home, ".ssh/id_ed25519")
        assumeTrue("no local sshd on 127.0.0.1:22", runCatching {
            java.net.Socket().use { s -> s.connect(java.net.InetSocketAddress("127.0.0.1", 22), 400) }
        }.isSuccess)
        assumeTrue("no local identity to test with", key.isFile)

        val known = File("build/tmp/host-tests/net-known_hosts")
        known.parentFile?.mkdirs()
        if (known.exists()) known.delete()
        known.createNewFile()

        val ctx = HostTestSupport.context()
        try {
            val rc = NativeBridge.nativeNetPlaceSet(
                ctx,
                21,
                "sftp://$user@127.0.0.1:22".toByteArray(),
                key.absolutePath.toByteArray(),
                known.absolutePath.toByteArray(),
                null,
            )
            assertEquals("place: ${NativeBridge.nativeLastError()}", 0, rc)
            val location = PathBytes.netLocationOf("sftp://$user@127.0.0.1:22", PathBytes.of(home))

            // First contact: the key is unknown, so the listing must fail with
            // a typed HostKeyUnknown and the offer must carry a fingerprint.
            val first = NativeBridge.nativeList(ctx, location, 0, false, false)
            assertTrue("the first listing must fail on an unknown key, got $first", first < 0)
            assertEquals(15, NativeBridge.nativeLastErrorCode())
            val offer = NetStates.Offer.decode(NativeBridge.nativeNetHostKeyOffer(ctx, 21))
            assertTrue("no fingerprint offered", offer.fingerprint.startsWith("SHA256:"))
            assertFalse("a fresh known_hosts cannot be a changed key", offer.changed)

            // Accept it (writes only the temporary known_hosts).
            val accepted = NativeBridge.nativeNetHostKeyAccept(ctx, 21, offer.fingerprint.toByteArray())
            assertEquals("accept: ${NativeBridge.nativeLastError()}", 0, accepted)

            // A changed key is never accepted as "new": the record now exists,
            // so accepting the same fingerprint again has no pending offer.
            assertTrue(
                "a second accept must fail",
                NativeBridge.nativeNetHostKeyAccept(ctx, 21, offer.fingerprint.toByteArray()) < 0,
            )

            val id = NativeBridge.nativeList(ctx, location, 0, false, false)
            assumeTrue(
                "local sshd refused the listing: ${NativeBridge.nativeLastError()} (skipped)",
                id > 0,
            )
            val bytes = NativeBridge.nativeListBytes(ctx, id)
            assertNotNull(bytes)
            assertTrue(bytes!!.isNotEmpty())
            NativeBridge.nativeListFree(ctx, id)
            assertEquals(0, NativeBridge.nativeNetDisconnect(ctx, 21))
        } finally {
            NativeBridge.nativeContextFree(ctx)
            known.delete()
        }
    }
}
