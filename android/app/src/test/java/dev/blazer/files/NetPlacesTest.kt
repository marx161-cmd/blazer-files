package dev.blazer.files

import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.PlaceError
import dev.blazer.files.logic.PlaceField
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

    @Test
    fun aPlacesPanePathIsTheAbsolutePathItsRootRowOpens() {
        // SFTP: the stored start folder is already absolute.
        assertEquals("/home/comrade", NetPlaces.COMRADE.panePath())
        assertEquals("/data", sftp().panePath())
        // SMB: the stored folder is share-relative, so the pane's path joins the
        // share to the server root — the row's own path must be one the backend
        // can list, and a share-relative one cannot be opened at all.
        assertEquals("/DDRXT4/media", smb().panePath())
        assertEquals("/DDRXT4", smb().copy(relativePath = "DDRXT4").panePath())
        // A stray leading or trailing slash is not doubled.
        assertEquals("/DDRXT4/media", smb().copy(relativePath = "/DDRXT4/media/").panePath())
        // The stored form is untouched: the codec keeps the share-relative text.
        assertEquals("DDRXT4/media", smb().relativePath)
        // A share the store let through without one still yields the root.
        assertEquals("/", smb().copy(relativePath = "").panePath())
    }

    @Test
    fun theDialogBuildsAnSmbPlaceWithItsShareAndDomain() {
        val place = NetPlaces.parseNewPlace(
            label = "archive",
            address = "alice@nas.lan",
            startPath = "DDRXT4/media",
            id = 100,
            proto = Proto.SMB,
            domain = "WORKGROUP",
        ).getOrThrow()
        assertEquals(Proto.SMB, place.proto)
        // SMB's default port is 445, not SFTP's 22.
        assertEquals(445, place.port)
        assertEquals("WORKGROUP", place.domain)
        assertEquals("alice", place.user)
        assertEquals("DDRXT4/media", place.relativePath)
        assertEquals("/DDRXT4/media", place.panePath())
        assertEquals("smb://WORKGROUP\\alice@nas.lan:445", place.spec())
        // The dialog's answer is a place the store can hold and read back.
        assertEquals(place, NetPlaces.decode(NetPlaces.encode(place), 999))

        // The domain is optional, and a port may be typed.
        val plain = NetPlaces.parseNewPlace(
            "", "bob@nas.lan:1445", "/share/x", 101, Proto.SMB, " ",
        ).getOrThrow()
        assertNull(plain.domain)
        assertEquals(1445, plain.port)
        // The leading slash of a pasted folder is dropped: the store keeps the
        // share-relative form, and `panePath()` puts the one slash back.
        assertEquals("share/x", plain.relativePath)
        assertEquals("/share/x", plain.panePath())
        assertEquals("nas.lan", plain.label)

        // A place with no share has no root to open, so it is refused — and the
        // dialog points at the folder field, not at the address.
        val noShare = NetPlaces.parseNewPlace("nas", "u@h", "/", 100, Proto.SMB, null)
            .exceptionOrNull()
        assertTrue("a share is required: $noShare", noShare is PlaceError)
        assertEquals(PlaceField.PATH, (noShare as PlaceError).field)
        assertTrue(noShare.message!!.contains("share"))
        // A backslash cannot survive the store line's `/`-shaped folder.
        val backslash = NetPlaces.parseNewPlace("nas", "u@h", "share\\x", 100, Proto.SMB, null)
            .exceptionOrNull()
        assertEquals(PlaceField.PATH, (backslash as PlaceError).field)
        // A domain travels in front of the user as one backslash, so it may not
        // carry one of its own.
        val badDomain = NetPlaces.parseNewPlace("nas", "u@h", "share", 100, Proto.SMB, "a\\b")
            .exceptionOrNull()
        assertEquals(PlaceField.DOMAIN, (badDomain as PlaceError).field)
    }

    @Test
    fun aDomainInTheAddressIsRefusedWhenTheDomainFieldAlreadyHasIt() {
        // The address and the domain field are two spellings of one authority.
        // `WORKGROUP\alice@nas` with the domain field set to `WORKGROUP` used to
        // be accepted, stored as user `WORKGROUP\alice` and read back as
        // `smb://WORKGROUP\WORKGROUP\alice@nas:445` — an account that cannot
        // authenticate, with nothing on screen saying why.
        val refused = NetPlaces.parseNewPlace(
            "nas", "WORKGROUP\\alice@nas.lan", "DDRXT4", 100, Proto.SMB, "WORKGROUP",
        ).exceptionOrNull()
        assertTrue("one domain, one field: $refused", refused is PlaceError)
        assertEquals(PlaceField.ADDRESS, (refused as PlaceError).field)

        // Without the domain field the same address still parses, and it round-
        // trips through the store line unchanged (one `WORKGROUP\`, not two).
        val once = NetPlaces.parseNewPlace(
            "nas", "WORKGROUP\\alice@nas.lan", "DDRXT4", 100, Proto.SMB, null,
        ).getOrThrow()
        assertEquals("WORKGROUP", once.domain)
        assertEquals("alice", once.user)
        assertEquals(once, NetPlaces.decode(NetPlaces.encode(once), 999))
    }

    @Test
    fun theDialogRefusesABackslashInAnSftpAddress() {
        // SFTP has no domain: `a\b@host` would be stored, then silently dropped
        // by the next read (the codec refuses it), so the dialog stops it first.
        val refused = NetPlaces.parseNewPlace("nas", "WORKGROUP\\alice@nas.lan", "/data", 101)
            .exceptionOrNull()
        assertTrue("a backslash must not reach the store: $refused", refused is PlaceError)
        assertEquals(PlaceField.ADDRESS, (refused as PlaceError).field)

        // The same address is fine as SMB, where the domain is part of it.
        val smb = NetPlaces.parseNewPlace(
            "nas", "WORKGROUP\\alice@nas.lan", "DDRXT4", 101, Proto.SMB, null,
        ).getOrThrow()
        assertEquals("WORKGROUP", smb.domain)
        assertEquals("alice", smb.user)
        assertEquals("DDRXT4", smb.relativePath)

        // Which field a refusal names, so the dialog can mark it.
        assertEquals(
            PlaceField.ADDRESS,
            (NetPlaces.parseNewPlace("n", "no-at-sign", "/", 100).exceptionOrNull() as PlaceError).field,
        )
        assertEquals(
            PlaceField.PATH,
            (NetPlaces.parseNewPlace("n", "u@h", "relative", 100).exceptionOrNull() as PlaceError).field,
        )
        assertEquals(
            PlaceField.NAME,
            (NetPlaces.parseNewPlace("a|b", "u@h", "/", 100).exceptionOrNull() as PlaceError).field,
        )
        assertEquals(
            PlaceField.PATH,
            (NetPlaces.parseNewPlace("n", "u@h", "/a|b", 100).exceptionOrNull() as PlaceError).field,
        )
        // Still the SFTP default for the four-argument shape of the old dialog.
        assertEquals(Proto.SFTP, NetPlaces.parseNewPlace("n", "u@h", "/", 100).getOrThrow().proto)
    }

    @Test
    fun switchingAnSmbPlaceToSftpDropsItsDomainAndItsSmbPort() {
        // The edit dialog prefills from the stored place: address
        // `user@host:port` (no domain) and the domain in its own field.
        val smb = NetPlaces.decode("smb|archive|WORKGROUP\\alice@nas.lan:445|DDRXT4/media|100", 100)!!
        assertEquals("alice@nas.lan:445", "alice@${smb.hosts.first()}:${smb.port}")

        // On a switch to SFTP the dialog hides AND clears the domain field, and
        // moves a default port to the new protocol's default.  A hidden field
        // must not travel: the leftover domain used to reach the parser and
        // refuse the very address the owner saw ("An SFTP address cannot
        // contain a backslash" on the address row).
        assertEquals(22, NetPlaces.defaultPort(Proto.SFTP))
        assertEquals(445, NetPlaces.defaultPort(Proto.SMB))
        assertEquals(
            "alice@nas.lan:22",
            NetPlaces.addressForSwitch("alice@nas.lan:445", Proto.SMB, Proto.SFTP),
        )
        assertEquals(
            "alice@nas.lan:445",
            NetPlaces.addressForSwitch("alice@nas.lan:22", Proto.SFTP, Proto.SMB),
        )
        // A port the owner typed is left alone, and so is an address with none
        // (the new protocol's default then applies).
        assertEquals(
            "alice@nas.lan:1445",
            NetPlaces.addressForSwitch("alice@nas.lan:1445", Proto.SMB, Proto.SFTP),
        )
        assertEquals(
            "alice@nas.lan",
            NetPlaces.addressForSwitch("alice@nas.lan", Proto.SMB, Proto.SFTP),
        )
        // A pasted domain in the address survives the switch as text; the parser
        // refuses it for SFTP, which is why the dialog clears its own field.
        assertEquals(
            "WORKGROUP\\alice@nas.lan:22",
            NetPlaces.addressForSwitch("WORKGROUP\\alice@nas.lan:445", Proto.SMB, Proto.SFTP),
        )

        // What the dialog now hands the parser (SFTP, no domain, port switched)
        // is a place that saves and reads back.
        val switched = NetPlaces.parseNewPlace(
            label = smb.label,
            address = NetPlaces.addressForSwitch("alice@nas.lan:445", Proto.SMB, Proto.SFTP),
            startPath = "/srv/media",
            id = smb.id,
            proto = Proto.SFTP,
            domain = null,
        ).getOrThrow()
        assertEquals(Proto.SFTP, switched.proto)
        assertNull(switched.domain)
        assertEquals("alice", switched.user)
        assertEquals(listOf("nas.lan"), switched.hosts)
        assertEquals(22, switched.port)
        assertEquals("/srv/media", switched.relativePath)
        assertEquals("/srv/media", switched.panePath())
        assertEquals("sftp://alice@nas.lan:22", switched.spec())
        assertEquals(switched, NetPlaces.decode(NetPlaces.encode(switched), 999))

        // The bug itself, pinned: the same switch with the domain still in the
        // field is refused, so clearing it is what makes the switch work.
        val leftover = NetPlaces.parseNewPlace(
            smb.label, "alice@nas.lan", "/srv/media", 100, Proto.SFTP, "WORKGROUP",
        ).exceptionOrNull()
        assertTrue("a domain is not an SFTP address part: $leftover", leftover is PlaceError)
        assertEquals(PlaceField.ADDRESS, (leftover as PlaceError).field)
    }

    private fun illegalArgument(block: () -> Unit): IllegalArgumentException? = try {
        block()
        null
    } catch (e: IllegalArgumentException) {
        e
    }

    // ---- share discovery

    @Test
    fun discoverySpecUsesTheSameParseAsASavedPlace() {
        assertEquals("smb://blazer@100.108.8.60:445", NetPlaces.discoverySpec("blazer@100.108.8.60", null).getOrThrow())
        assertEquals("smb://WG\\alice@nas:4450", NetPlaces.discoverySpec("alice@nas:4450", "WG").getOrThrow())
        assertTrue(NetPlaces.discoverySpec("", null).isFailure)
        assertTrue(NetPlaces.discoverySpec("WG\\alice@nas", "WG").isFailure)
    }

    @Test
    fun foundSharesKeepServerOrderAndDropNamesAPlaceCannotHold() {
        val found = NetPlaces.sharesFromJson(
            """[{"name":"comrade","remark":""},{"name":"DDRXT4","remark":"disk"},{"name":"a|b","remark":""},{"name":"","remark":"x"}]"""
        )
        assertEquals(listOf("comrade", "DDRXT4"), found.map { it.name })
        assertEquals("DDRXT4 — disk", found[1].row)
        assertEquals("comrade", found[0].row)
        assertTrue(NetPlaces.sharesFromJson("[]").isEmpty())
    }

    @Test
    fun pickingAShareKeepsAFolderTypedUnderTheSameShare() {
        assertEquals("DDRXT4", NetPlaces.startWithShare("", "DDRXT4"))
        assertEquals("DDRXT4/music", NetPlaces.startWithShare("ddrxt4/music", "DDRXT4"))
        assertEquals("pixel", NetPlaces.startWithShare("DDRXT4/music", "pixel"))
        assertEquals("pixel", NetPlaces.startWithShare("/pixel/", "pixel"))
    }
}
