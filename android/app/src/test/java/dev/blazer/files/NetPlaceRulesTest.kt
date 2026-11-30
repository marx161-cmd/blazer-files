package dev.blazer.files

import dev.blazer.files.logic.NetIdentity
import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.NetStates
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The pure parts of the network places: the roots-list state machine, the host
 * key record, the ssh identity resolution and the place text format.
 */
class NetPlaceRulesTest {

    @Test
    fun theRootsRowStateMachine() {
        val idle = NetStates.Status()
        assertEquals("not connected", idle.label())

        val connecting = NetStates.begin(idle)
        assertEquals(NetStates.State.CONNECTING, connecting.state)
        assertEquals("connecting…", connecting.label())

        val connected = NetStates.listed()
        assertEquals("connected", connected.label())
        assertEquals("connected (IP)", NetStates.listed(fallback = true).label())

        val off = NetStates.failed(NetStates.CODE_TIMEOUT, "SSH connect timed out", null)
        assertEquals(NetStates.State.UNREACHABLE, off.state)
        assertEquals("timed out", off.detail)
        assertTrue(off.label().startsWith("unreachable"))

        val refused = NetStates.failed(NetStates.CODE_AUTH_FAILED, "SSH authentication failed", null)
        assertEquals("key refused", refused.detail)

        // A reconnect starts from "connecting", not from the old reason.
        assertEquals(NetStates.State.CONNECTING, NetStates.begin(off).state)
        assertEquals("", NetStates.begin(off).detail)
    }

    @Test
    fun aNewKeyAsksAndAChangedKeyBlocks() {
        val unknown = NetStates.Offer("SHA256:new", "ssh-ed25519", changed = false, revoked = false)
        val ask = NetStates.failed(NetStates.CODE_HOST_KEY_UNKNOWN, "host-key-unknown", unknown)
        assertEquals(NetStates.State.HOST_KEY_UNKNOWN, ask.state)
        assertTrue(ask.needsDecision)
        assertFalse(ask.detail.contains("changed"))

        val changed = NetStates.Offer("SHA256:other", "ssh-ed25519", changed = true, revoked = false)
        val blocked = NetStates.failed(NetStates.CODE_HOST_KEY_CHANGED, "host-key-changed", changed)
        assertEquals(NetStates.State.HOST_KEY_CHANGED, blocked.state)
        assertEquals("HOST KEY CHANGED — blocked", blocked.label())

        val revoked = NetStates.Offer("SHA256:rev", "ssh-ed25519", changed = true, revoked = true)
        val dead = NetStates.failed(NetStates.CODE_HOST_KEY_CHANGED, "revoked", revoked)
        assertEquals("key marked revoked", dead.detail)

        // The offer wins over the error text: the row must never say "unreachable"
        // when the real reason is a key decision.
        val withOffer = NetStates.failed(NetStates.CODE_TIMEOUT, "timed out", unknown)
        assertEquals(NetStates.State.HOST_KEY_UNKNOWN, withOffer.state)

        assertEquals(NetStates.State.CONNECTING, NetStates.keyDecided(blocked).state)
    }

    @Test
    fun theHostKeyDialogTextSaysWhoAndWhat() {
        val unknown = NetStates.Offer("SHA256:abc", "ssh-ed25519", false, false)
        val first = NetStates.hostKeyText(unknown, "comrade", "comrade.taile6163a.ts.net")
        assertTrue(first.contains("SHA256:abc"))
        assertTrue(first.contains("ssh-ed25519"))
        assertTrue(first.contains("First connection"))
        assertFalse(first.contains("HAS CHANGED"))

        val changed = NetStates.Offer("SHA256:def", "ssh-ed25519", true, false)
        val warn = NetStates.hostKeyText(changed, "comrade", "100.108.8.60")
        assertTrue(warn.contains("HAS CHANGED"))
        assertTrue(warn.contains("SHA256:def"))
    }

    @Test
    fun theOfferRecordMatchesTheBridgeLayout() {
        val record = byteArrayOf(
            1, 1, 0,
            10, 0, 11, 0,
        ) + "SHA256:xyz".toByteArray() + "ssh-ed25519".toByteArray()
        val offer = NetStates.Offer.decode(record)
        assertEquals("SHA256:xyz", offer.fingerprint)
        assertEquals("ssh-ed25519", offer.algorithm)
        assertTrue(offer.changed)
        assertFalse(offer.revoked)

        assertNull(NetStates.Offer.decode(null).fingerprint.ifEmpty { null })
        assertEquals(NetStates.Offer.NONE, NetStates.Offer.decode(byteArrayOf(0, 0, 0, 0, 0)))
        // Truncated or present=0 is "no offer", never a guess.
        assertEquals(NetStates.Offer.NONE, NetStates.Offer.decode(byteArrayOf(1, 0, 0, 9, 0, 2, 0, 65)))
    }

    @Test
    fun theSshIdentityComesFromTermuxsOwnConfig() {
        // Real shape of the phone's ~/.ssh/config: one GitHub block, no comrade
        // block, so the default identity is the Termux key.
        val config = """
            Host github.com
              IdentityFile ~/.ssh/github_key
        """.trimIndent()
        val resolved = NetIdentity.resolve("comrade.taile6163a.ts.net", config)
        assertEquals("/data/data/com.termux/files/home/.ssh/id_ed25519", resolved.identityFile)
        assertEquals(
            "/data/data/com.termux/files/home/.ssh/known_hosts",
            NetIdentity.knownHosts(),
        )
        assertNull(resolved.user)

        // No config at all is the same answer.
        assertEquals(
            NetIdentity.DEFAULT_KEY,
            NetIdentity.resolve("100.108.8.60", null).identityFile,
        )
    }

    @Test
    fun aComradeBlockWouldWin() {
        val config = """
            # the desktop
            Host comrade comrade.taile6163a.ts.net 100.108.8.60
              HostName comrade.taile6163a.ts.net
              User comrade
              Port 22
              IdentityFile ~/.ssh/id_ed25519_desktop
              IdentitiesOnly yes

            Host *
              ServerAliveInterval 20
        """.trimIndent()
        val resolved = NetIdentity.resolve("100.108.8.60", config)
        assertEquals("/data/data/com.termux/files/home/.ssh/id_ed25519_desktop", resolved.identityFile)
        assertEquals("comrade", resolved.user)
        assertEquals(22, resolved.port)
        assertEquals("comrade.taile6163a.ts.net", resolved.hostName)
        assertTrue(NetIdentity.matches("comrade*", "comrade.taile6163a.ts.net"))
        assertFalse(NetIdentity.matches("comrade*", "comintern"))
    }

    @Test
    fun comradeIsPreconfiguredTheWayTheBriefSays() {
        val comrade = NetPlaces.COMRADE
        assertEquals("comrade", comrade.user)
        assertEquals(22, comrade.port)
        assertEquals("/home/comrade", comrade.startPath)
        assertEquals(
            listOf("comrade.taile6163a.ts.net", "100.108.8.60"),
            comrade.hosts,
        )
        assertEquals("sftp://comrade@comrade.taile6163a.ts.net:22", comrade.spec(0))
        assertEquals("sftp://comrade@100.108.8.60:22", comrade.spec(1))
        assertEquals(listOf(comrade), NetPlaces.defaults())
    }

    @Test
    fun aPlaceAddedLaterRoundTripsThroughTheStore() {
        val parsed = NetPlaces.parseNewPlace("nas", "comrade@nas.local:2222", "/data", 100)
        val place = parsed.getOrNull()
        assertNotNull(place)
        assertEquals("nas", place!!.label)
        assertEquals("nas.local", place.hosts.first())
        assertEquals(2222, place.port)
        assertEquals(100, place.id)

        val line = NetPlaces.encode(place)
        assertEquals("nas|comrade@nas.local:2222|/data", line)
        val back = NetPlaces.decode(line, 100)
        assertEquals(place, back)

        // Bad input keeps the dialog open with a reason, never a half place.
        assertTrue(NetPlaces.parseNewPlace("x", "no-at-sign", "/", 101).isFailure)
        assertTrue(NetPlaces.parseNewPlace("x", "@host", "/", 101).isFailure)
        assertTrue(NetPlaces.parseNewPlace("x", "u@h:notaport", "/", 101).isFailure)
        assertTrue(NetPlaces.parseNewPlace("x", "u@h:22", "relative", 101).isFailure)
        assertNull(NetPlaces.decode("garbage", 100))

        assertEquals(100, NetPlaces.nextId(listOf(NetPlaces.COMRADE)))
        assertEquals(101, NetPlaces.nextId(listOf(NetPlaces.COMRADE, place)))
    }
}
