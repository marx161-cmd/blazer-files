package dev.blazer.files.logic

/**
 * Small pure rules of the Settings page (round 5), kept out of the activity
 * so the host tests pin them.
 */
object SettingsRules {

    // ------------------------------------------------------------------
    // hidden files at start

    const val HIDDEN_AS_LEFT = 0
    const val HIDDEN_OFF = 1
    const val HIDDEN_ON = 2

    /** Whether hidden files show when the browser starts, from the setting and the last state. */
    fun hiddenAtStart(mode: Int, lastShown: Boolean): Boolean = when (mode) {
        HIDDEN_OFF -> false
        HIDDEN_ON -> true
        else -> lastShown
    }

    /** The path bar sits at the bottom only in the browser; a picker keeps it on top. */
    fun pathBarAtBottom(setting: Boolean, browserPane: Boolean): Boolean = setting && browserPane

    // ------------------------------------------------------------------
    // root-row identity

    /**
     * The stable key of a browser root row for the order/visibility store.
     * Never the runtime host-tree number (it can change between starts) and
     * never a label (renamed by a locale or by the owner):
     * - the Favourites header: `fav`;
     * - a network place: `net:<place id>` (the store id favourites use too);
     * - another app's provider root: `host:` + the provider's own identity
     *   (`root:<authority>:<root id>` or `tree:<uri>`, from HostRegistry);
     * - every other row: `<kind>:<path>` — "Device root" (`0:/`) and
     *   "Root (uid 0)" (`2:/`) are two rows.
     * Null when no stable key exists (a provider row without its identity).
     */
    fun rootKey(isFavourites: Boolean, kind: Int, placeId: Int?, hostKey: String?, hostTree: Int, path: String): String? {
        val key = when {
            isFavourites -> "fav"
            hostTree >= 0 -> hostKey?.let { "host:$it" }
            kind == SavedLocation.KIND_NET -> placeId?.let { placeKey(it) }
            else -> "$kind:$path"
        } ?: return null
        return key.takeIf { RowOrder.validKey(it) }
    }

    /** The root-row key of network place [placeId] (`net:<id>`). */
    fun placeKey(placeId: Int): String = "net:$placeId"

    /**
     * The stored root-row order without network place [placeId]'s line: a
     * removed place leaves nothing behind in the order/hidden store.  Text
     * without that line comes back unchanged.
     */
    fun forgetPlace(orderText: String, placeId: Int): String {
        val entries = RowOrder.decode(orderText)
        val key = placeKey(placeId)
        if (entries.none { it.key == key }) return orderText
        return RowOrder.encode(entries.filter { it.key != key })
    }

    // ------------------------------------------------------------------
    // About

    enum class InstallSource { ROM, ROM_UPDATED, DATA }

    /** From `ApplicationInfo.flags`: FLAG_SYSTEM = 1, FLAG_UPDATED_SYSTEM_APP = 0x80. */
    fun installSource(flags: Int): InstallSource = when {
        flags and 0x80 != 0 -> InstallSource.ROM_UPDATED
        flags and 0x1 != 0 -> InstallSource.ROM
        else -> InstallSource.DATA
    }

    /**
     * The "Copy debug info" text: one `name: value` line each.  Only the
     * values passed in are written, and a value that looks like a path, a
     * host or an address is replaced, so no folder, place or secret can leak
     * through a careless caller.
     */
    fun debugInfo(lines: List<Pair<String, String>>): String =
        lines.joinToString("\n") { (k, v) -> "$k: ${safe(v)}" }

    private fun safe(value: String): String {
        val v = value.replace('\n', ' ').take(200)
        if (v.contains('/') || v.contains('\\') || v.contains('@') || v.contains("://")) return "(left out)"
        return v
    }
}
