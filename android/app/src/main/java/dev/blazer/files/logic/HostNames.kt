package dev.blazer.files.logic

/**
 * A provider display name is not a path segment: Google Drive allows `/`, and a
 * name may be empty (review F3).  These rules make it one, without losing the
 * distinction between two documents that share a name.
 */
object HostNames {

    const val REPLACEMENT = '\u2215' // DIVISION SLASH

    /** One name, made safe for a path segment. */
    fun sanitiseOne(name: String): String {
        var out = name.replace('/', REPLACEMENT).replace('\u0000', ' ')
        out = out.replace(Regex("[\\u0001-\\u001f]"), " ")
        return out.ifEmpty { "(unnamed)" }
    }

    /**
     * Sanitises a whole directory's names, adding " (2)", " (3)"… to duplicates
     * so every row resolves to its own document.
     */
    fun sanitise(names: List<String>): List<String> {
        val used = HashMap<String, Int>(names.size * 2)
        val out = ArrayList<String>(names.size)
        for (name in names) {
            val base = sanitiseOne(name)
            val seen = used[base] ?: 0
            used[base] = seen + 1
            out.add(if (seen == 0) base else "$base (${seen + 1})")
        }
        return out
    }
}
