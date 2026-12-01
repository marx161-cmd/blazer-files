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
 * The network gate (task 6, and the final review's Important 2 for the read
 * half), as plain Kotlin.
 *
 * The tests state the **rule**, never today's allowlist:
 *
 * - a place is **published** exactly when its transport passed a provider
 *   **read** round-trip (`NetworkGate.readVerified(proto)`);
 * - it may be **written through** — create, write, delete, rename, and the flags
 *   that promise them — exactly when its transport passed the provider **write**
 *   round-trip (`NetworkGate.verified(proto)`);
 * - both answers are the transport's, never the kind's, so two places of one
 *   kind can differ.
 *
 * Where a case needs an answer the allowlists do not currently give (a transport
 * that has *not* passed), the test asks `NetworkGate.answersFor(proto, read,
 * write)` — the seam the gate itself calls — instead of hardcoding a protocol as
 * unverified.  A test that restated "SMB is off" broke the day SMB was verified
 * on the device (2026-12-01); these cannot.
 */
class NetworkGateTest {

    @After
    fun clearNetworkRoots() {
        DocIds.resetNetworkRoots()
        // Backstop: a test that failed inside the override must not leave it set
        // for the next class.
        NetworkGate.answersOverride = null
    }

    // ------------------------------------------------------- per-place answers

    @Test
    fun everyPlaceIsAnsweredByItsOwnTransport() {
        val sftp = NetPlaces.COMRADE
        val nas = smb("ddrxt4")

        for (place in listOf(sftp, nas)) {
            // The live answers are exactly the two allowlists, for this place's
            // transport: nothing else about the place takes part.
            assertEquals("${place.label}: publish", NetworkGate.readVerified(place.proto), NetworkGate.publishes(place))
            assertEquals("${place.label}: write", NetworkGate.verified(place.proto), NetworkGate.allows(place))

            // Same transport, different id/label/start folder: same answers.
            val renamed = place.copy(id = place.id + 500, label = "renamed", relativePath = "/elsewhere")
            assertEquals(NetworkGate.publishes(place), NetworkGate.publishes(renamed))
            assertEquals(NetworkGate.allows(place), NetworkGate.allows(renamed))

            // And the live answer says which transport it is about.
            val live = NetworkGate.liveAnswers(place)
            assertEquals(place.proto, live.proto)
            assertEquals(NetworkGate.readVerified(place.proto), live.publishes)
            assertEquals(NetworkGate.verified(place.proto), live.allows)
        }

        // Per place, never per kind: two places are one kind (`NETWORK`) and one
        // can be readable without being writable (task 4 minor (f)).  Asserted
        // through the seam, so it holds whatever the allowlists say.
        val readOnly = NetworkGate.answersFor(sftp.proto, readVerified = true, writeVerified = false)
        assertTrue("a read round-trip does not imply a write one", readOnly.publishes)
        assertFalse(readOnly.allows)
        val writable = NetworkGate.answersFor(nas.proto, readVerified = true, writeVerified = true)
        assertTrue(writable.publishes)
        assertTrue(writable.allows)
        // Neither answer is implied by the protocol it is about: the same
        // transport can be answered either way.
        for (proto in Proto.values()) {
            assertFalse(NetworkGate.answersFor(proto, false, false).publishes)
            assertFalse(NetworkGate.answersFor(proto, false, false).allows)
            assertTrue(NetworkGate.answersFor(proto, true, true).publishes)
            assertTrue(NetworkGate.answersFor(proto, true, true).allows)
            assertEquals(proto, NetworkGate.answersFor(proto, true, true).proto)
        }
    }

    // ----------------------------------------------------------- publication

    @Test
    fun aPlaceIsPublishedExactlyWhenItsTransportPassedItsReadRoundTrip() {
        val sftp = NetPlaces.COMRADE
        val nas = smb("ddrxt4")

        // The rule, against the gate (never a literal, so flipping a transport
        // in the allowlists cannot break it).
        for (place in listOf(sftp, nas)) {
            assertEquals(
                "${place.label}: a row iff the read round-trip passed",
                NetworkGate.readVerified(place.proto),
                DocUri.netRootRow(place) != null,
            )
        }

        // Both directions for one place, through the seam: publication is the
        // read answer and nothing else — not the write answer, not the protocol.
        assertNull(
            "write alone publishes nothing",
            DocUri.netRootRow(nas, NetworkGate.answersFor(Proto.SMB, readVerified = false, writeVerified = true)),
        )
        val read = NetworkGate.answersFor(Proto.SMB, readVerified = true, writeVerified = false)
        val row = DocUri.netRootRow(nas, read)
            ?: throw AssertionError("a read-verified place is published")
        assertEquals(DocIds.netRootId(nas.id), row.id)
        assertEquals(nas.label, row.title)
        assertEquals(DocIds.Kind.NETWORK, row.kind)
        assertEquals("/ddrxt4", row.path)

        // Read-verified is not enough on its own: a place with no provider root
        // (an SMB place whose share did not parse) has no row to offer.
        assertNull(DocUri.netRootRow(smb("", id = 101), read))

        // The aggregates are the leaf: same answer, one row per root id.
        val places = listOf(sftp, nas, smb("", id = 101))
        val published = places.filter { DocUri.netRootRow(it) != null }
        assertEquals(published.map { DocIds.netRootId(it.id) }, DocUri.netRootRows(places).map { it.id })
        assertEquals(published.map { it.id }.toSet(), DocUri.supportedPlaceIds(places))
    }

    // ------------------------------------------------------------ root flags

    @Test
    fun theRootFlagIsTheWriteAnswerAndNeverClaimsLocalOnly() {
        for (place in listOf(NetPlaces.COMRADE, smb("ddrxt4"))) {
            val flags = DocumentOps.rootFlags(DocIds.Kind.NETWORK, netWrites = NetworkGate.allows(place))
            assertEquals(
                "${place.label}: create iff the write round-trip passed",
                NetworkGate.allows(place),
                DocumentOps.rootSupportsCreate(flags),
            )
            assertEquals("${place.label}: a place is never local", 0, flags and DocumentOps.ROOT_FLAG_LOCAL_ONLY)
        }

        // Both answers, through the seam: `Root.FLAG_SUPPORTS_CREATE` present
        // exactly when the write answer is.
        for (writes in listOf(false, true)) {
            val answers = NetworkGate.answersFor(Proto.SMB, readVerified = true, writeVerified = writes)
            assertEquals(
                writes,
                DocumentOps.rootSupportsCreate(
                    DocumentOps.rootFlags(DocIds.Kind.NETWORK, netWrites = answers.allows)
                ),
            )
        }

        // The default is the closed one, so a call site that forgets the answer
        // cannot open a transport by accident.
        assertEquals(0, DocumentOps.rootFlags(DocIds.Kind.NETWORK))
    }

    // -------------------------------------------------------- document flags

    @Test
    fun aDocumentsFlagsAreTheSameWriteAnswer() {
        val fileFlags = DocumentOps.FLAG_SUPPORTS_WRITE or
            DocumentOps.FLAG_SUPPORTS_DELETE or DocumentOps.FLAG_SUPPORTS_RENAME
        val dirFlags = DocumentOps.FLAG_DIR_SUPPORTS_CREATE or
            DocumentOps.FLAG_SUPPORTS_DELETE or DocumentOps.FLAG_SUPPORTS_RENAME

        for (place in listOf(NetPlaces.COMRADE, smb("ddrxt4"))) {
            val writes = NetworkGate.allows(place)
            val file = DocumentOps.documentFlags(
                kind = DocIds.Kind.NETWORK,
                isDirectory = false,
                isRoot = false,
                canCreate = DocumentOps.canCreateIn(DocIds.Kind.NETWORK, hasPath = true, netWrites = writes),
                netWrites = writes,
            )
            val dir = DocumentOps.documentFlags(
                kind = DocIds.Kind.NETWORK,
                isDirectory = true,
                isRoot = false,
                canCreate = DocumentOps.canCreateIn(DocIds.Kind.NETWORK, hasPath = true, netWrites = writes),
                netWrites = writes,
            )
            assertEquals("${place.label} file", if (writes) fileFlags else 0, file)
            assertEquals("${place.label} dir", if (writes) dirFlags else 0, dir)
        }

        // Both answers for one place: an unverified transport's rows promise
        // nothing, a verified one's promise exactly what the provider serves.
        assertTrue(
            "nothing at all",
            DocumentOps.documentFlags(
                kind = DocIds.Kind.NETWORK,
                isDirectory = false,
                isRoot = false,
                canCreate = DocumentOps.canCreateIn(DocIds.Kind.NETWORK, hasPath = true, netWrites = false),
                netWrites = NetworkGate.answersFor(Proto.SMB, true, false).allows,
            ) == 0,
        )
        assertEquals(
            fileFlags,
            DocumentOps.documentFlags(
                kind = DocIds.Kind.NETWORK,
                isDirectory = false,
                isRoot = false,
                canCreate = DocumentOps.canCreateIn(DocIds.Kind.NETWORK, hasPath = true, netWrites = true),
                netWrites = NetworkGate.answersFor(Proto.SMB, true, true).allows,
            ),
        )
    }

    // --------------------------------------------------------- picker guard

    @Test
    fun thePickersCreateGuardIsTheRootFlagsArithmeticForEveryPlace() {
        val sftp = NetPlaces.COMRADE
        val nas = smb("ddrxt4")
        register(sftp, nas)

        for (place in listOf(sftp, nas)) {
            assertEquals(
                "${place.label}: the guard is the root flag's arithmetic",
                DocUri.netRootRow(place) != null &&
                    DocumentOps.rootSupportsCreate(
                        DocumentOps.rootFlags(DocIds.Kind.NETWORK, netWrites = NetworkGate.allows(place))
                    ),
                DocUri.netCreateAllowed(place),
            )
        }

        // Both answers matter on their own, through the seam: unpublished is
        // never a create, published-but-read-only is not either.
        assertTrue(DocUri.netCreateAllowed(nas, NetworkGate.answersFor(Proto.SMB, true, true)))
        assertFalse(DocUri.netCreateAllowed(nas, NetworkGate.answersFor(Proto.SMB, true, false)))
        assertFalse("an unpublishable place offers no create", DocUri.netCreateAllowed(nas, NetworkGate.answersFor(Proto.SMB, false, true)))

        // A place the provider does not publish (its root is not registered)
        // offers no create, whatever its transport says.
        assertFalse(DocUri.netCreateAllowed(smb("ddrxt4", id = 200)))
    }

    // ------------------------------------------------------------ live path

    /**
     * The live path — `publishes`, the provider's root table, the picker's rows
     * and guard, the flags — collapses for a transport that has not passed, and
     * only for that transport.  Driven through [NetworkGate.answersOverride]
     * because every transport is verified today: the rule must still be able to
     * show its `false` side, on the code the app actually runs.
     */
    @Test
    fun anUnverifiedTransportIsUnpublishedAndReadOnlyOnTheLivePath() {
        val sftp = NetPlaces.COMRADE
        val nas = smb("ddrxt4")
        register(sftp, nas)

        // SMB "has not passed" either round-trip; every other transport keeps the
        // allowlists' answer (`null` = fall through).
        NetworkGate.answersOverride = { proto ->
            if (proto == Proto.SMB) NetworkGate.answersFor(proto, readVerified = false, writeVerified = false) else null
        }
        try {
            assertNull("an unread place has no root row", DocUri.netRootRow(nas))
            assertFalse("nor a picker row", DocUri.supportedPlaceIds(listOf(sftp, nas)).contains(nas.id))
            assertFalse("nor a create", DocUri.netCreateAllowed(nas))
            assertEquals(
                "nor a create flag",
                0,
                DocumentOps.rootFlags(DocIds.Kind.NETWORK, netWrites = NetworkGate.allows(nas)),
            )
            // The other transport is untouched: the answer is per place.
            assertEquals(NetworkGate.readVerified(Proto.SFTP), DocUri.netRootRow(sftp) != null)
            assertEquals(NetworkGate.readVerified(Proto.SFTP), NetworkGate.publishes(sftp))
            assertEquals(NetworkGate.verified(Proto.SFTP), NetworkGate.allows(sftp))
            assertEquals(NetworkGate.allows(sftp), DocUri.netCreateAllowed(sftp))
            // The public answers are the live answers' own bits, both ways: one
            // source, so neither can drift from what the surfaces ask.
            for (place in listOf(sftp, nas)) {
                assertEquals("${place.label}: publishes == live", NetworkGate.liveAnswers(place).publishes, NetworkGate.publishes(place))
                assertEquals("${place.label}: allows == live", NetworkGate.liveAnswers(place).allows, NetworkGate.allows(place))
            }
        } finally {
            NetworkGate.answersOverride = null
        }

        // Restored: the live answers are the allowlists' again.
        assertEquals(NetworkGate.readVerified(Proto.SMB), NetworkGate.publishes(nas))
        assertEquals(NetworkGate.verified(Proto.SMB), NetworkGate.allows(nas))
        assertEquals(NetworkGate.readVerified(Proto.SMB), DocUri.netRootRow(nas) != null)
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

    /**
     * Register the `net<id>` roots without asking the gate, so a test of the
     * seam does not depend on which transports are published today (the
     * provider's `reloadPlaces` does this for the live answers).
     */
    private fun register(vararg places: Place) {
        DocIds.setNetworkRoots(
            places.map { place ->
                DocIds.Root(
                    id = DocIds.netRootId(place.id),
                    title = place.label,
                    kind = DocIds.Kind.NETWORK,
                    path = place.providerRootPath(),
                )
            }
        )
    }
}
