package dev.blazer.files

import dev.blazer.files.logic.OwnDataGuard
import dev.blazer.files.logic.OwnDataGuard.Key
import dev.blazer.files.logic.OwnDataGuard.Verdict
import dev.blazer.files.logic.PathRules
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Fix round 1, finding 2: the provider's uid-0 roots never reach the app's own
 * data dirs, by any alias spelling (text) or any mount of them (identity).
 */
class OwnDataGuardTest {

    private val data = "/data/user/0/dev.blazer.files"

    @Test
    fun aliasSpellingsAreRefusedByText() {
        for (p in listOf(
            "/data_mirror/data_ce/null/0/dev.blazer.files/shared_prefs/blazer_secrets.xml",
            "/data_mirror/data_de/null/0/dev.blazer.files/x",
            "/data_mirror/data_ce/1234-abcd/0/dev.blazer.files",
            "/proc/1/root/data/data/dev.blazer.files/shared_prefs/x.xml",
            "/proc/self/root/data/user/0/dev.blazer.files/x",
            "/proc/thread-self/root/data/user_de/0/dev.blazer.files",
            "/proc/1/task/7/root/data/data/dev.blazer.files/x",
            "/proc/1/root/proc/self/root/data/data/dev.blazer.files/x",
            "/proc/self/root/data_mirror/data_ce/null/0/dev.blazer.files/x",
            "/mnt/expand/0000-1111/user/0/dev.blazer.files/x",
            "/mnt/expand/0000-1111/user_de/0/dev.blazer.files/x",
            "/proc/self/fd/12",
            "/proc/4321/cwd/shared_prefs/x.xml",
            "/proc/4321/map_files/7f00-7f01",
            "/proc/1/root/proc/99/fd/3",
        )) {
            assertTrue(p, PathRules.isPrivateAppPath(p, data))
        }
    }

    @Test
    fun aliasFoldingLeavesOtherPathsAlone() {
        for (p in listOf(
            "/data_mirror/data_ce/null/0/com.termux/files",
            "/proc/1/root/data/data/com.termux/x",
            "/proc/self/status",
            "/proc/1/rootx/data/data/dev.blazer.files",
            "/mnt/expand/0000-1111/app/dev.blazer.files",
            "/data/data/dev.blazer.files2/x",
            "/storage/emulated/0/Download",
        )) {
            assertFalse(p, PathRules.isPrivateAppPath(p, data))
        }
        assertEquals("/data/user/0/p/x", PathRules.withoutAliases("/proc/self/root/data/user/0/p/x"))
        assertEquals("/", PathRules.withoutAliases("/proc/1/root"))
        assertEquals("/data/user_de/0/p", PathRules.withoutAliases("/data_mirror/data_de/null/0/p"))
    }

    @Test
    fun prefixesWalkFromTheTop() {
        val got = OwnDataGuard.prefixes("/data/data/p/x".toByteArray()).map { String(it) }
        assertEquals(listOf("/data", "/data/data", "/data/data/p", "/data/data/p/x"), got)
        assertEquals(emptyList<String>(), OwnDataGuard.prefixes("/".toByteArray()).map { String(it) })
    }

    @Test
    fun devFormsDecodeTheKernelEncoding() {
        // major 253, minor 43 (dm-43): new_encode_dev = 43 | 253 << 8.
        val raw = 43L or (253L shl 8)
        assertEquals(setOf(raw, (253L shl 32) or 43L), OwnDataGuard.devForms(raw))
        // A minor above 255 spreads into the high bits.
        val big = (0x123L and 0xff) or (8L shl 8) or ((0x123L and 0xff00) shl 12)
        assertTrue(OwnDataGuard.devForms(big).contains((8L shl 32) or 0x123L))
    }

    private val ownCe = Key((253L shl 32) or 43L, 1000L)
    private val ownDe = Key((253L shl 32) or 43L, 2000L)
    private val own = OwnDataGuard.ownKeys(43L or (253L shl 8), 1000L) +
        OwnDataGuard.ownKeys(43L or (253L shl 8), 2000L)

    /** A fake daemon: a bind mount of the CE dir under a name no text rule knows. */
    private val tree = mapOf(
        "/data" to Key(ownCe.dev, 2L),
        "/data/data" to Key(ownCe.dev, 3L),
        "/data/data/dev.blazer.files" to ownCe,
        "/data/data/dev.blazer.files/shared_prefs" to Key(ownCe.dev, 1001L),
        "/data/user_de" to Key(ownCe.dev, 4L),
        "/data/user_de/0" to Key(ownCe.dev, 5L),
        "/data/user_de/0/dev.blazer.files" to ownDe,
        "/mnt" to Key(7L, 1L),
        "/mnt/elsewhere" to Key(7L, 2L),
        "/mnt/elsewhere/sneaky" to ownCe,
        "/mnt/elsewhere/sneaky/shared_prefs" to Key(ownCe.dev, 1001L),
        "/data/data/com.termux" to Key(ownCe.dev, 9L),
        "/data/data/com.termux/x" to Key(ownCe.dev, 10L),
    )

    private fun stat(p: ByteArray): Key? = tree[String(p)]

    private fun check(p: String) = OwnDataGuard.check(p.toByteArray(), own, ::stat)

    @Test
    fun identityCatchesEveryMountOfOurDirs() {
        assertEquals(Verdict.OWN_DATA, check("/data/data/dev.blazer.files"))
        assertEquals(Verdict.OWN_DATA, check("/data/data/dev.blazer.files/shared_prefs/blazer_secrets.xml"))
        assertEquals(Verdict.OWN_DATA, check("/data/user_de/0/dev.blazer.files/x"))
        assertEquals(Verdict.OWN_DATA, check("/mnt/elsewhere/sneaky/shared_prefs/blazer_secrets.xml"))
        assertEquals(Verdict.OWN_DATA, check("/mnt/elsewhere/sneaky/new-file"))
    }

    @Test
    fun otherPathsPassAndMissingTargetsAreFine() {
        assertEquals(Verdict.OUTSIDE, check("/data/data/com.termux/x"))
        // A create: the document itself does not exist yet.
        assertEquals(Verdict.OUTSIDE, check("/data/data/com.termux/new"))
        // A raw dev that differs is not ours.
        assertEquals(Verdict.OUTSIDE, OwnDataGuard.check("/mnt/elsewhere".toByteArray(), own) { Key(1L, 1000L) })
    }

    @Test
    fun anUnstatableAncestorIsRefused() {
        assertEquals(Verdict.UNKNOWN, check("/nowhere/deeper/file"))
        assertEquals(Verdict.UNKNOWN, OwnDataGuard.check("/data/x".toByteArray(), emptySet(), ::stat))
        assertEquals(Verdict.UNKNOWN, OwnDataGuard.check("relative".toByteArray(), own, ::stat))
    }
}
