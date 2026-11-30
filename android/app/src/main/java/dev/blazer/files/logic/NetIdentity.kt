package dev.blazer.files.logic

/**
 * Which SSH identity the app uses for a network place.
 *
 * The app runs as uid 1000, the same user Termux runs as after the UID
 * migration, so it can read Termux's own home.  The identity is therefore
 * resolved exactly the way the phone's `ssh` would: the `Host` block in
 * `~/.ssh/config` first, `~/.ssh/id_ed25519` otherwise.  **No key is invented
 * and no key material is read here** — only the path.
 */
object NetIdentity {

    const val TERMUX_HOME = "/data/data/com.termux/files/home"
    const val DEFAULT_KEY = "$TERMUX_HOME/.ssh/id_ed25519"

    data class Block(
        val patterns: List<String>,
        val values: Map<String, String>,
    )

    data class Resolved(
        val identityFile: String,
        val user: String?,
        val port: Int?,
        val hostName: String?,
    )

    /**
     * Split an ssh_config into `Host` blocks.  `Match` ends the current block
     * (its conditions are not evaluated: the app never uses `Match`).
     * Comments and blank lines are ignored; the first value of a keyword wins,
     * as in OpenSSH.
     */
    fun blocks(configText: String): List<Block> {
        val out = ArrayList<Block>()
        var patterns: List<String> = emptyList()
        var values = LinkedHashMap<String, String>()
        fun flush() {
            if (patterns.isNotEmpty()) out.add(Block(patterns, values.toMap()))
        }
        for (raw in configText.lineSequence()) {
            val line = raw.substringBefore('#').trim()
            if (line.isEmpty()) continue
            val head = line.split(Regex("\\s+"), 2)
            val key = head[0].lowercase()
            val value = head.getOrNull(1)?.trim().orEmpty()
            when (key) {
                "host" -> {
                    flush()
                    patterns = value.split(Regex("\\s+")).filter { it.isNotEmpty() }
                    values = LinkedHashMap()
                }
                "match" -> {
                    flush()
                    patterns = emptyList()
                    values = LinkedHashMap()
                }
                else -> if (patterns.isNotEmpty() && !values.containsKey(key)) {
                    values[key] = value
                }
            }
        }
        flush()
        return out
    }

    /** OpenSSH wildcard match for `Host` patterns (`*` and `?` only). */
    fun matches(pattern: String, host: String): Boolean {
        if (pattern == "*") return true
        val regex = buildString {
            append('^')
            for (c in pattern) {
                when (c) {
                    '*' -> append(".*")
                    '?' -> append('.')
                    else -> append(Regex.escape(c.toString()))
                }
            }
            append('$')
        }
        return Regex(regex, RegexOption.IGNORE_CASE).matches(host)
    }

    fun expandHome(path: String, home: String = TERMUX_HOME): String = when {
        path == "~" -> home
        path.startsWith("~/") -> home + path.substring(1)
        path.contains("%d") -> path.replace("%d", home)
        else -> path
    }

    /**
     * Resolve for `host`.  A block matches when any of its patterns matches the
     * host as written (the app asks for `comrade.taile6163a.ts.net` and
     * `100.108.8.60`, so a `Host comrade*` block covers both).
     */
    fun resolve(
        host: String,
        configText: String?,
        home: String = TERMUX_HOME,
    ): Resolved {
        val block = configText
            ?.let { blocks(it) }
            ?.firstOrNull { b -> b.patterns.any { matches(it, host) } }
        val key = block?.values?.get("identityfile")?.let { expandHome(it, home) }
        return Resolved(
            identityFile = key ?: "$home/.ssh/id_ed25519",
            user = block?.values?.get("user"),
            port = block?.values?.get("port")?.toIntOrNull(),
            hostName = block?.values?.get("hostname"),
        )
    }

    /**
     * Where the app keeps its host keys: its own files dir, so the accepted
     * keys belong to this app (and to its backup) rather than to Termux's
     * ssh.  Host keys stay checked; only the file moved.
     */
    fun knownHosts(appFiles: String): String = "$appFiles/known_hosts"
}
