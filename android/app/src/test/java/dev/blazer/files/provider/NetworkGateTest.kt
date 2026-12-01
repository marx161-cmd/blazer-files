package dev.blazer.files.provider

import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.NetworkGate
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.Proto
import org.junit.After
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The network-write gate (task 6), as plain Kotlin.
 *
 * A transport may be written through the provider only after its own live
 * provider round-trip — create, write 17 B, read back, rename, delete — has
 * passed against a real server.  The flag is per protocol, defaults to false,
 * and is the **only** source of the provider's write/create flags and of the
 * picker's create guard, so neither can drift from it.
 */
class NetworkGateTest {

    @After
    fun clearNetworkRoots() {
        DocIds.resetNetworkRoots()
    }

    @Test
    fun onlyTheTransportWhoseRoundTripPassedMayBeWrittenThrough() {
        // The fact this pins: on 2026-12-01 the SFTP round-trip ran on comrade
        // and passed; SMB has not run, because its share needs the operator's
        // password, which is not entered yet.  Enabling SMB means running the
        // round-trip on the phone first and then adding it to this set.
        assertEquals(
            "exactly one verified transport, and it is SFTP",
            listOf(Proto.SFTP),
            Proto.values().filter { NetworkGate.verified(it) },
        )
        assertFalse("SMB stays read-only until its own round-trip", NetworkGate.verified(Proto.SMB))
    }

    @Test
    fun theGateAnswersPerPlaceNotPerKind() {
        // Two places are one kind (`NETWORK`) and get two answers: the rule is
        // the transport's, never the kind's (task 4 minor (f)).
        assertTrue("an SFTP place is writable", NetworkGate.allows(NetPlaces.COMRADE))
        assertFalse("an SMB place is not, even though it is a place", NetworkGate.allows(smb("ddrxt4")))
        // Two SFTP places are both writable, whatever their start folders.
        val other = NetPlaces.COMRADE.copy(id = 101, label = "other", relativePath = "/srv")
        assertTrue(NetworkGate.allows(other))
    }

    @Test
    fun theRootFlagsComeFromTheGateAndNeverClaimLocalOnly() {
        publish(NetPlaces.COMRADE, smb("ddrxt4"))
        val sftp = NetPlaces.COMRADE
        val nas = smb("ddrxt4")

        val sftpFlags = DocumentOps.rootFlags(DocIds.Kind.NETWORK, netWrites = NetworkGate.allows(sftp))
        assertEquals(
            "a verified place offers create inside its root",
            DocumentOps.ROOT_FLAG_SUPPORTS_CREATE,
            sftpFlags,
        )
        assertEquals(
            "an unverified place promises nothing",
            0,
            DocumentOps.rootFlags(DocIds.Kind.NETWORK, netWrites = NetworkGate.allows(nas)),
        )
        for (place in listOf(sftp, nas)) {
            val flags = DocumentOps.rootFlags(DocIds.Kind.NETWORK, NetworkGate.allows(place))
            assertEquals(
                "${place.label} is on another machine, never local",
                0,
                flags and DocumentOps.ROOT_FLAG_LOCAL_ONLY,
            )
        }
        // The default is the closed one, so a call site that forgets the flag
        // cannot open a transport by accident.
        assertEquals(0, DocumentOps.rootFlags(DocIds.Kind.NETWORK))
    }

    @Test
    fun aDocumentsFlagsFollowTheSameGate() {
        val sftp = NetPlaces.COMRADE
        val nas = smb("ddrxt4")

        val sftpFile = DocumentOps.documentFlags(
            kind = DocIds.Kind.NETWORK,
            isDirectory = false,
            isRoot = false,
            canCreate = DocumentOps.canCreateIn(DocIds.Kind.NETWORK, hasPath = true, netWrites = true),
            netWrites = NetworkGate.allows(sftp),
        )
        assertEquals(
            DocumentOps.FLAG_SUPPORTS_WRITE or DocumentOps.FLAG_SUPPORTS_DELETE or
                DocumentOps.FLAG_SUPPORTS_RENAME,
            sftpFile,
        )

        val sftpDir = DocumentOps.documentFlags(
            kind = DocIds.Kind.NETWORK,
            isDirectory = true,
            isRoot = false,
            canCreate = DocumentOps.canCreateIn(DocIds.Kind.NETWORK, hasPath = true, netWrites = true),
            netWrites = NetworkGate.allows(sftp),
        )
        assertEquals(
            DocumentOps.FLAG_DIR_SUPPORTS_CREATE or DocumentOps.FLAG_SUPPORTS_DELETE or
                DocumentOps.FLAG_SUPPORTS_RENAME,
            sftpDir,
        )

        // The SMB place's documents advertise nothing at all: the same rows,
        // only the transport differs.
        for (isDir in listOf(false, true)) {
            assertEquals(
                "SMB dir=$isDir",
                0,
                DocumentOps.documentFlags(
                    kind = DocIds.Kind.NETWORK,
                    isDirectory = isDir,
                    isRoot = false,
                    canCreate = DocumentOps.canCreateIn(DocIds.Kind.NETWORK, hasPath = true, netWrites = false),
                    netWrites = NetworkGate.allows(nas),
                ),
            )
        }
    }

    @Test
    fun thePickersCreateGuardIsTheSameArithmeticPerPlace() {
        publish(NetPlaces.COMRADE, smb("ddrxt4"))
        // The picker asks this before it builds a create URI; it must agree with
        // the flag a caller reads from `queryRoots`, per place.
        assertTrue("an SFTP place takes a create", DocUri.netCreateAllowed(NetPlaces.COMRADE))
        assertFalse("an SMB place does not", DocUri.netCreateAllowed(smb("ddrxt4")))
        // A place the provider has not published never offers create, whatever
        // its transport says.
        assertFalse(DocUri.netCreateAllowed(smb("ddrxt4", id = 200)))
        // And it is the root flag's arithmetic, not a second rule.
        for (place in listOf(NetPlaces.COMRADE, smb("ddrxt4"))) {
            assertEquals(
                DocumentOps.rootSupportsCreate(
                    DocumentOps.rootFlags(DocIds.Kind.NETWORK, NetworkGate.allows(place))
                ),
                DocUri.netCreateAllowed(place),
            )
        }
    }

    @Test
    fun onlyAReadVerifiedTransportIsPublished() {
        // A published root row is a promise that the place can be *read*: another
        // app's picker will open it and list it.  SMB has never completed a read
        // against a server (the device place points at TEST-NET-1 and has no
        // password), so it is not offered at all until it has — the publication
        // gate (final review, Important 2).  SFTP passed its round-trip on
        // comrade.
        assertEquals(
            "exactly one read-verified transport, and it is SFTP",
            listOf(Proto.SFTP),
            Proto.values().filter { NetworkGate.readVerified(it) },
        )
        assertFalse(
            "SMB has not read a byte through the provider",
            NetworkGate.readVerified(Proto.SMB),
        )

        val nas = smb("ddrxt4")
        // The provider's root table and the picker's own rows both come from
        // `netRootRow`, so one filtered answer covers `queryRoots` and the
        // picker: an unread place is in neither.
        assertNull("an unread place has no root row", DocUri.netRootRow(nas))
        assertEquals(
            listOf("net1"),
            DocUri.netRootRows(listOf(NetPlaces.COMRADE, nas)).map { it.id },
        )
        assertEquals(setOf(1), DocUri.supportedPlaceIds(listOf(NetPlaces.COMRADE, nas)))
        // Nothing but the transport decides it: the same place over a verified
        // transport is published, so enabling SMB is the gate's one line and
        // nothing else has to be remembered.
        assertNotNull(
            "the same share over a verified transport",
            DocUri.netRootRow(nas.copy(proto = Proto.SFTP)),
        )
    }

    // ---------------------------------------------------------------- helpers

    /** The SMB place the plan names for the second round-trip (a real share). */
    private fun smb(share: String, id: Int = 100): Place = Place(
        id = id,
        label = "nas",
        proto = Proto.SMB,
        user = "u",
        hosts = listOf("nas.lan"),
        port = 445,
        domain = null,
        relativePath = share,
        subtitle = "SMB",
    )

    /** Publish exactly the rows the provider's `queryRoots` would. */
    private fun publish(vararg places: Place) {
        DocIds.setNetworkRoots(DocUri.netRootRows(places.toList()))
    }
}
