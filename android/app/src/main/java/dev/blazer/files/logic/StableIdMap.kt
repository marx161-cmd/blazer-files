package dev.blazer.files.logic

/**
 * Ids for provider roots that survive a rediscovery (review F13).
 *
 * The first time a root is seen it gets the next id; a refresh rebuilds the
 * root list but reuses the ids, so a `/__host/N/...` path can never be
 * renumbered onto another provider.
 */
class StableIdMap {

    private val ids = HashMap<String, Int>()
    private var next = 1

    fun idFor(key: String): Int = ids.getOrPut(key) { next++ }

    fun size(): Int = ids.size
}
