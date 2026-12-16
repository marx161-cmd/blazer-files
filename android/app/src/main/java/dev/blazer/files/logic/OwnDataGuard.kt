package dev.blazer.files.logic

/**
 * Keeps the provider's uid-0 roots out of the app's own data dirs by identity,
 * not by path text.
 *
 * The root daemon walks every path one component at a time with `O_NOFOLLOW`
 * (`fs-root/src/strict.rs`), so a symlink or a `/proc/<pid>/root` magic link
 * is already refused there.  What path text cannot see is a **bind mount**:
 * `/data_mirror/data_ce/<vol>/<n>/<pkg>`, an adopted-storage
 * `/mnt/expand/<uuid>/user/<n>/<pkg>`, or any other mount of the same
 * directory reaches the app's prefs (`blazer_secrets.xml`: place passwords,
 * the Immich token) under a name no list of spellings is ever complete for.
 * A bind mount keeps the directory's device and inode, so every ancestor of a
 * document is stat-ed through the daemon and compared with the app's own data
 * dirs, which the app stats for itself.
 *
 * Android-free: the provider passes the two stat functions in.
 */
object OwnDataGuard {

    /** A directory's identity: device and inode. */
    data class Key(val dev: Long, val ino: Long)

    enum class Verdict {
        /** No ancestor (nor the document) is one of the app's data dirs. */
        OUTSIDE,

        /** The document is one of the app's data dirs or inside one. */
        OWN_DATA,

        /** An ancestor could not be stat-ed: refuse, never guess. */
        UNKNOWN,
    }

    /**
     * Every form the daemon may report [stDev] in.  `Os.stat` gives the
     * kernel's encoded `dev_t` (`new_encode_dev`: minor low byte, major in
     * bits 8..19, the rest of minor above); the daemon's key is
     * `major << 32 | minor` from statx, or the raw `st_dev` on its `stat`
     * fallback.  Both are accepted.
     */
    fun devForms(stDev: Long): Set<Long> {
        val major = ((stDev ushr 8) and 0xfffL) or ((stDev ushr 32) and 0xfffff000L)
        val minor = (stDev and 0xffL) or ((stDev ushr 12) and 0xffffff00L)
        return setOf(stDev, (major shl 32) or minor)
    }

    /** The keys of one of our own data dirs, from the app's own `Os.stat`. */
    fun ownKeys(stDev: Long, ino: Long): Set<Key> = devForms(stDev).mapTo(HashSet()) { Key(it, ino) }

    /**
     * `/a`, `/a/b`, …, [path] itself — every directory a walk from `/`
     * passes, then the document.  `/` alone has no entries.  [path] must be
     * canonical (`PathRules.canonicalizeBytes`).
     */
    fun prefixes(path: ByteArray): List<ByteArray> {
        val out = ArrayList<ByteArray>()
        for (i in 1..path.size) {
            if (i == path.size || path[i] == SLASH) {
                if (i > 1) out.add(path.copyOfRange(0, i))
            }
        }
        return out
    }

    /**
     * Where [path] is relative to [own] (the app's data dirs).  [statKey]
     * stats one path through the daemon (null on failure).  Every proper
     * ancestor must stat; the document itself may be missing (a create).
     */
    fun check(path: ByteArray, own: Set<Key>, statKey: (ByteArray) -> Key?): Verdict {
        val canonical = PathRules.canonicalizeBytes(path) ?: return Verdict.UNKNOWN
        if (own.isEmpty()) return Verdict.UNKNOWN
        val all = prefixes(canonical)
        for ((i, prefix) in all.withIndex()) {
            val key = statKey(prefix)
            if (key == null) {
                if (i == all.size - 1) return Verdict.OUTSIDE
                return Verdict.UNKNOWN
            }
            if (key in own) return Verdict.OWN_DATA
        }
        return Verdict.OUTSIDE
    }

    private const val SLASH: Byte = '/'.code.toByte()
}
