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
        assertEquals("sftp|nas|comrade@nas.local:2222|/data|100", sftpLine)
        assertEquals(sftp(), NetPlaces.decode(sftpLine, 555))

        val smbLine = NetPlaces.encode(smb())
        assertEquals(
            "smb|archive|WORKGROUP\\alice@comrade.taile6163a.ts.net:445|DDRXT4/media|101",
            smbLine,
        )
        assertEquals(smb(), NetPlaces.decode(smbLine, 555))

        // The id is stored, not the caller's guess.
        assertEquals(100, NetPlaces.decode(sftpLine, 999)!!.id)
    }

    @Test
    fun theStoreLineHasFiveFieldsAndNoRoomForASecret() {
        val line = NetPlaces.encode(smb())
        assertEquals(5, line.split('|').size)
        assertEquals("101", line.split('|')[4])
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
    fun theStoredIdSurvivesTheRoundTrip() {
        val line = NetPlaces.encode(sftp(id = 100))
        assertEquals(sftp(id = 100), NetPlaces.decode(line, 999))

        // Two places keep distinct ids even when the caller's guess is the same.
        val two = NetPlaces.decodeAll(
            listOf(NetPlaces.encode(sftp(id = 100)), NetPlaces.encode(smb(id = 101))),
        )
        assertEquals(listOf(100, 101), two.map { it.id })
        assertEquals(listOf(Proto.SFTP, Proto.SMB), two.map { it.proto })

        // A stored id that is missing, not a number, or below 100 is refused.
        assertNull(NetPlaces.decode("sftp|nas|comrade@nas.local:2222|/data|", 100))
        assertNull(NetPlaces.decode("sftp|nas|comrade@nas.local:2222|/data|abc", 100))
        assertNull(NetPlaces.decode("sftp|nas|comrade@nas.local:2222|/data|99", 100))

        assertTrue(NetPlaces.decodeAll(emptyList()).isEmpty())
        assertEquals(100, NetPlaces.nextId(listOf(NetPlaces.COMRADE)))
        assertEquals(101, NetPlaces.nextId(listOf(NetPlaces.COMRADE, two.first())))
        // Ids are not reused: a gap still yields the highest id plus one.
        assertEquals(103, NetPlaces.nextId(listOf(NetPlaces.COMRADE, two.last().copy(id = 102))))
    }

    @Test
    fun legacyLinesGetAnIdFromTheirPositionOnce() {
        // v1: label|user@host:port|start, and the unshipped four-field line.
        val legacy = NetPlaces.decodeAll(
            listOf("nas|comrade@nas.local:2222|/data", "desk|comrade@desk:22|/home/comrade"),
        )
        assertEquals(listOf(100, 101), legacy.map { it.id })
        assertEquals(Proto.SFTP, legacy[0].proto)
        assertEquals("sftp://comrade@desk:22", legacy[1].spec())

        val four = NetPlaces.decodeAll(listOf("sftp|nas|comrade@nas.local:2222|/data"))
        assertEquals(100, four.single().id)

        // The next save writes the id in, so the position no longer matters.
        assertEquals("sftp|nas|comrade@nas.local:2222|/data|100", NetPlaces.encode(four.single()))
        val shifted = NetPlaces.decodeAll(
            listOf(NetPlaces.encode(legacy[1]), NetPlaces.encode(legacy[0])),
        )
        assertEquals(listOf(101, 100), shifted.map { it.id })
    }

    @Test
    fun aPlaceThatCannotBeStoredIsRefused() {
        // A pipe or a line break would break the line, so the writer refuses it.
        assertNotNull(illegalArgument { NetPlaces.encode(sftp().copy(label = "a|b")) })
        assertNotNull(illegalArgument { NetPlaces.encode(sftp().copy(label = "a\nb")) })
        assertNotNull(illegalArgument { NetPlaces.encode(sftp().copy(relativePath = "/a|b")) })
        assertNotNull(illegalArgument { NetPlaces.encode(sftp().copy(relativePath = "/a\nb")) })
        assertNotNull(illegalArgument { NetPlaces.encode(sftp().copy(user = "a|b")) })
        assertNotNull(illegalArgument { NetPlaces.encode(sftp().copy(hosts = listOf("a\nb"))) })
        // A plain place is fine.
        assertNull(illegalArgument { NetPlaces.encode(sftp()) })
    }

    @Test
    fun aDomainBelongsToSmbOnly() {
        // SFTP has no domain: `a\b@nas` would silently reload as user `b`.
        assertNull(NetPlaces.decode("sftp|nas|WORKGROUP\\alice@nas.local:22|/data|100", 100))
        assertNull(NetPlaces.decode("nas|WORKGROUP\\alice@nas.local:22|/data", 100))
        // SMB keeps it, and it round-trips.
        val smb = NetPlaces.decode("smb|nas|WORKGROUP\\alice@nas.local:445|DDRXT4|100", 100)
        assertNotNull(smb)
        assertEquals("WORKGROUP", smb!!.domain)
        assertEquals("alice", smb.user)
        assertEquals("smb://WORKGROUP\\alice@nas.local:445", smb.spec())
    }

    @Test
    fun theHostListKeepsItsOrderAndItsFallback() {
        // A stored place owns an id >= 100; the built-in comrade id is 1.
        val two = NetPlaces.COMRADE.copy(id = 100, label = "desk")
        val line = NetPlaces.encode(two)
        assertEquals(
            "sftp|desk|comrade@comrade.taile6163a.ts.net,100.108.8.60:22|/home/comrade|100",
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

    private fun illegalArgument(block: () -> Unit): IllegalArgumentException? = try {
        block()
        null
    } catch (e: IllegalArgumentException) {
        e
    }
}
