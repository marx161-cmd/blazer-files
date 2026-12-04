package dev.blazer.files.logic

/**
 * What an Immich place offers, as pure rules (the tree itself is served by
 * `fs_net::immich`):
 *
 * ```
 * /Timeline/<yyyy>/<mm>/   uploads go here (library only)
 * /Albums/                 a new folder here is a new album
 * /Albums/<album>/         uploads go here and into the album
 * /People/<name>/          read only
 * /Search/<query>/         file-name matches, then smart search results, read only
 * /Archive/<yyyy>/<mm>/    archived assets (hidden from Timeline), read only
 * ```
 *
 * Nothing on the server is ever deleted, renamed, moved or changed from this
 * app (the backend refuses it); the pane and the provider therefore never
 * offer it.
 */
object ImmichRules {

    const val TIMELINE = "/Timeline"
    const val ALBUMS = "/Albums"
    const val SEARCH = "/Search"
    const val ARCHIVE = "/Archive"

    /** Longest query kept as a folder name. */
    private const val MAX_QUERY = 120

    /** The `/Search/<query>` folder a pane search or a provider search lists. */
    fun searchPath(query: String): String? {
        val q = query.replace('/', ' ').replace('\u0000', ' ').trim().take(MAX_QUERY).trim()
        if (q.isEmpty() || q == "." || q == "..") return null
        return "$SEARCH/$q"
    }

    /** True when files copied into [path] (a place path) are uploaded. */
    fun acceptsUploads(path: String): Boolean {
        val p = path.trimEnd('/')
        if (p == TIMELINE || p.startsWith("$TIMELINE/")) return true
        if (!p.startsWith("$ALBUMS/")) return false
        val album = p.removePrefix("$ALBUMS/")
        return album.isNotEmpty() && !album.contains('/')
    }

    /** True when a folder made in [path] becomes something (an album). */
    fun acceptsFolders(path: String): Boolean = path.trimEnd('/') == ALBUMS

    /** True when [path] can receive anything at all from a copy or a paste. */
    fun acceptsPaste(path: String): Boolean = acceptsUploads(path) || acceptsFolders(path)

    /** The refusal the pane shows for a change it does not offer here. */
    const val NO_CHANGES = "Immich: nothing on the server is deleted, renamed or moved from here (copy instead)"
    const val NO_PASTE_HERE = "Immich: paste into Timeline, into Albums (a folder = a new album) or into an album"

    /**
     * Provider flags of one Immich document: files offer a thumbnail and
     * nothing else; a folder takes a create (an upload, or an album in
     * `/Albums`) once the transport may be written to.
     */
    fun documentFlags(isDirectory: Boolean, path: String, netWrites: Boolean): Int {
        if (!isDirectory) return FLAG_SUPPORTS_THUMBNAIL
        return if (netWrites && acceptsPaste(path)) FLAG_DIR_SUPPORTS_CREATE else 0
    }

    /** Provider flags of an Immich root: search, and create once writable. */
    fun rootFlags(netWrites: Boolean): Int =
        ROOT_FLAG_SUPPORTS_SEARCH or (if (netWrites) ROOT_FLAG_SUPPORTS_CREATE else 0)

    // DocumentsContract values (anchored on the framework constants in the tests).
    const val FLAG_SUPPORTS_THUMBNAIL = 1
    const val FLAG_DIR_SUPPORTS_CREATE = 8
    const val ROOT_FLAG_SUPPORTS_CREATE = 1
    const val ROOT_FLAG_SUPPORTS_SEARCH = 8
}
