package dev.blazer.files

import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.PlaceStore
import dev.blazer.files.logic.Proto
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The place model of the SFTP/SMB ports: the store line (protocol, authority,
 * relative path), the migration of the old three-field lines, the spec a
 * transport receives and the path its provider root starts at.
 *
 * Nothing here touches Android: [Place] and the codec are values, and the
 * secret is deliberately not part of either (see [PlaceStore.secretKey]).
 */
class NetPlacesTest {

    private fun sftp(id: Int = 100) = Place(
        id = id,
        label = "nas",
        proto = Proto.SFTP,
        user = "comrade",
        hosts = listOf("nas.local"),
        port = 2222,
        domain = null,
        relativePath = "/data",
        subtitle = "SFTP",
    )

    private fun smb(id: Int = 101) = Place(
        id = id,
        label = "archive",
        proto = Proto.SMB,
        user = "alice",
        hosts = listOf("comrade.taile6163a.ts.net"),
        port = 445,
        domain = "WORKGROUP",
        relativePath = "DDRXT4/media",
        subtitle = "SMB",
    )

    @Test
    fun aPlaceRoundTripsThroughItsStoreLine() {
        val sftpLine = NetPlaces.encode(sftp())
        assertEquals("sftp|nas|comrade@nas.local:2222|/data", sftpLine)
        assertEquals(sftp(), NetPlaces.decode(sftpLine, 100))

        val smbLine = NetPlaces.encode(smb())
        assertEquals("smb|archive|WORKGROUP\\alice@comrade.taile6163a.ts.net:445|DDRXT4/media", smbLine)
        assertEquals(smb(), NetPlaces.decode(smbLine, 101))

        // The id is the place's position in the store, not part of the line.
        assertEquals(9, NetPlaces.decode(sftpLine, 9)!!.id)
    }

    @Test
    fun theStoreLineHasFourFieldsAndNoRoomForASecret() {
        val line = NetPlaces.encode(smb())
        assertEquals(4, line.split('|').size)
        assertFalse(line.contains("password", ignoreCase = true))
        assertFalse(line.contains("secret", ignoreCase = true))
        assertFalse(line.contains("passphrase", ignoreCase = true))
        // The authority is the whole identity: [domain\]user@host:port.
        assertEquals(
            "WORKGROUP\\alice@comrade.taile6163a.ts.net:445",
            line.split('|')[2],
        )
        // A secret is keyed by the place id and by nothing else.
        assertEquals("place_101", PlaceStore.secretKey(101))
        assertFalse(PlaceStore.secretKey(101).contains("secret", ignoreCase = true))
    }

    @Test
    fun anOldThreeFieldLineBecomesAnSftpPlace() {
        val place = NetPlaces.decode("nas|comrade@nas.local:2222|/data", 100)
        assertNotNull(place)
        assertEquals(Proto.SFTP, place!!.proto)
        assertEquals(100, place.id)
        assertEquals("nas", place.label)
        assertEquals("comrade", place.user)
        assertEquals(listOf("nas.local"), place.hosts)
        assertEquals(2222, place.port)
        assertNull(place.domain)
        assertEquals("/data", place.relativePath)
        assertEquals("SFTP", place.subtitle)
        assertEquals("sftp://comrade@nas.local:2222", place.spec())

        // The old dialog stripped a scheme; a stored line keeps the same shape.
        val scheme = NetPlaces.decode("nas|sftp://comrade@nas.local:2222|/data", 100)!!
        assertEquals(place, scheme)

        // A line without a port keeps the SFTP default.
        val noPort = NetPlaces.decode("desk|comrade@desk.example|/home/comrade", 101)!!
        assertEquals(22, noPort.port)
        assertEquals("/home/comrade", noPort.relativePath)
    }

    @Test
    fun theProviderRootIsTheServerForSftpAndTheShareForSmb() {
        assertEquals("/", sftp().providerRootPath())
        assertEquals("/", NetPlaces.COMRADE.providerRootPath())
        assertEquals("/DDRXT4", smb().providerRootPath())
        // The share may be written with or without the leading slash.
        assertEquals("/DDRXT4", smb().copy(relativePath = "/DDRXT4").providerRootPath())
        assertEquals("/DDRXT4", smb().copy(relativePath = "/DDRXT4/media").providerRootPath())
        assertEquals("/media", smb().copy(relativePath = "media").providerRootPath())
        assertEquals("/", smb().copy(relativePath = "").providerRootPath())
    }

    @Test
    fun theSpecNamesTheProtocolTheDomainAndThePort() {
        assertEquals("sftp://comrade@nas.local:2222", sftp().spec())
        assertEquals("sftp://comrade@comrade.taile6163a.ts.net:22", NetPlaces.COMRADE.spec())
        assertEquals("sftp://comrade@100.108.8.60:22", NetPlaces.COMRADE.spec(1))
        // SMB carries the Windows domain in front of the user, as a backslash.
        assertEquals("smb://WORKGROUP\\alice@comrade.taile6163a.ts.net:445", smb().spec())
        assertEquals("smb://alice@nas:445", smb().copy(domain = null, hosts = listOf("nas")).spec())
        assertEquals("smb://alice@nas:445", smb().copy(domain = "  ", hosts = listOf("nas")).spec())
    }

    @Test
    fun decodeRejectsABadProtocolAPortOrAnAuthority() {
        assertNull(NetPlaces.decode("ftp|nas|comrade@nas:21|/", 100))
        assertNull(NetPlaces.decode("sftp|nas|comrade@nas.local:0|/", 100))
        assertNull(NetPlaces.decode("sftp|nas|comrade@nas.local:70000|/", 100))
        assertNull(NetPlaces.decode("sftp|nas|no-at-sign|/", 100))
        assertNull(NetPlaces.decode("sftp|nas|@nas.local:22|/", 100))
        assertNull(NetPlaces.decode("sftp|nas|comrade@:22|/", 100))
        assertNull(NetPlaces.decode("sftp|nas|comrade@comrade.nas,,100.108.8.60:22|/", 100))
        assertNull(NetPlaces.decode("sftp|nas|comrade@nas.local:22|relative", 100))
        // An SMB place names a share; without one there is no root to open.
        assertNull(NetPlaces.decode("smb|nas|alice@nas:445|", 101))
        assertNull(NetPlaces.decode("garbage", 100))
        assertNull(NetPlaces.decode("a|b|c|d|e", 100))
        assertNull(NetPlaces.decode("", 100))
    }

    @Test
    fun comradeStaysTheSftpDesktopOnTheTailscaleName() {
        val comrade = NetPlaces.COMRADE
        assertEquals(1, comrade.id)
        assertEquals(Proto.SFTP, comrade.proto)
        assertEquals("comrade", comrade.label)
        assertEquals("comrade", comrade.user)
        assertEquals(
            listOf("comrade.taile6163a.ts.net", "100.108.8.60"),
            comrade.hosts,
        )
        assertEquals(22, comrade.port)
        assertNull(comrade.domain)
        assertEquals("/home/comrade", comrade.relativePath)
        assertEquals(listOf(comrade), NetPlaces.defaults())
    }

    @Test
    fun theAddDialogStillCollectsAnSftpPlace() {
        val place = NetPlaces.parseNewPlace("nas", "comrade@nas.local:2222", "/data", 100).getOrThrow()
        assertEquals(Proto.SFTP, place.proto)
        assertEquals("comrade", place.user)
        assertEquals(listOf("nas.local"), place.hosts)
        assertEquals(2222, place.port)
        assertEquals("/data", place.relativePath)
        assertEquals("SFTP", place.subtitle)

        // The label defaults to the host, and a bare host gets the SFTP port.
        val bare = NetPlaces.parseNewPlace("", "comrade@nas.local", "/", 101).getOrThrow()
        assertEquals("nas.local", bare.label)
        assertEquals(22, bare.port)

        // Bad input keeps the dialog open with a reason, never a half place.
        assertTrue(NetPlaces.parseNewPlace("x", "no-at-sign", "/", 101).isFailure)
        assertTrue(NetPlaces.parseNewPlace("x", "@host", "/", 101).isFailure)
        assertTrue(NetPlaces.parseNewPlace("x", "u@h:notaport", "/", 101).isFailure)
        assertTrue(NetPlaces.parseNewPlace("x", "u@h:22", "relative", 101).isFailure)
        // A store line is pipe-separated; a separator in a field would lose the place.
        assertTrue(NetPlaces.parseNewPlace("a|b", "u@h:22", "/", 101).isFailure)
        assertTrue(NetPlaces.parseNewPlace("x", "u@h:22", "/a|b", 101).isFailure)
        // A comma separates the host list, so a single host may not contain one.
        assertTrue(NetPlaces.parseNewPlace("x", "u@h1,h2:22", "/", 101).isFailure)
    }

    @Test
    fun storedLinesDecodeInOrderUnderStableIds() {
        val places = NetPlaces.decodeAll(
            listOf(NetPlaces.encode(sftp(id = 0)), NetPlaces.encode(smb(id = 0))),
        )
        assertEquals(listOf(100, 101), places.map { it.id })
        assertEquals(listOf(Proto.SFTP, Proto.SMB), places.map { it.proto })

        // An unreadable line is skipped, and the ids stay the positions of the
        // places that remain (a later save rewrites the whole store).
        val kept = NetPlaces.decodeAll(listOf("garbage", NetPlaces.encode(sftp(id = 0))))
        assertEquals(100, kept.single().id)

        assertTrue(NetPlaces.decodeAll(emptyList()).isEmpty())
        assertEquals(100, NetPlaces.nextId(listOf(NetPlaces.COMRADE)))
        assertEquals(101, NetPlaces.nextId(listOf(NetPlaces.COMRADE, kept.single())))
    }

    @Test
    fun theHostListKeepsItsOrderAndItsFallback() {
        val two = NetPlaces.COMRADE.copy(label = "desk")
        val line = NetPlaces.encode(two)
        assertEquals(
            "sftp|desk|comrade@comrade.taile6163a.ts.net,100.108.8.60:22|/home/comrade",
            line,
        )
        val back = NetPlaces.decode(line, 100)
        assertNotNull(back)
        // The order is the try order: the Tailscale name first, the address second.
        assertEquals(listOf("comrade.taile6163a.ts.net", "100.108.8.60"), back!!.hosts)
        assertEquals("comrade.taile6163a.ts.net", back.host(0))
        assertEquals("100.108.8.60", back.host(1))
        assertEquals("sftp://comrade@comrade.taile6163a.ts.net:22", back.spec())
        assertEquals("sftp://comrade@100.108.8.60:22", back.spec(1))
        // Past the end is the primary host again, never nothing.
        assertEquals("comrade.taile6163a.ts.net", back.host(9))
        assertEquals("sftp://comrade@comrade.taile6163a.ts.net:22", back.spec(9))

        // A user-added place has one host.
        assertEquals(1, sftp().hosts.size)
        assertEquals(1, NetPlaces.parseNewPlace("n", "u@h:22", "/", 100).getOrThrow().hosts.size)
    }
}
