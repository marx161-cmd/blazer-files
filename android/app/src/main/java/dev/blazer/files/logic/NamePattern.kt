package dev.blazer.files.logic

/**
 * "Select by pattern" (twig 1.19): one text field, matched against the names
 * of the rows in the current folder.
 *
 * - With `*` (any run, also empty) or `?` (exactly one character) the pattern
 *   must match the **whole** name, case-insensitively (`*.JPG` ticks
 *   `a.jpg`).
 * - Without a wildcard it is a case-insensitive substring (as twig's own
 *   matcher), so `holiday` ticks `Holiday 2026.mp4`.
 * - A blank pattern matches nothing (no silent "select all").
 *
 * The glob is matched by the classic two-pointer walk with one backtrack
 * point, so a pattern of many stars stays linear-ish and never explodes the
 * way a naive regex can.
 */
object NamePattern {

    fun hasWildcard(pattern: String): Boolean = pattern.any { it == '*' || it == '?' }

    fun matcher(pattern: String): (String) -> Boolean {
        val p = pattern.trim()
        if (p.isEmpty()) return { false }
        if (!hasWildcard(p)) return { name -> name.contains(p, ignoreCase = true) }
        return { name -> globMatches(p, name) }
    }

    fun matches(pattern: String, name: String): Boolean = matcher(pattern)(name)

    /** Full-name, case-insensitive glob with `*` and `?`. */
    fun globMatches(pattern: String, name: String): Boolean {
        var p = 0
        var n = 0
        var starP = -1
        var starN = 0
        while (n < name.length) {
            if (p < pattern.length && (pattern[p] == '?' || same(pattern[p], name[n]))) {
                p++
                n++
            } else if (p < pattern.length && pattern[p] == '*') {
                starP = p++
                starN = n
            } else if (starP >= 0) {
                p = starP + 1
                n = ++starN
            } else {
                return false
            }
        }
        while (p < pattern.length && pattern[p] == '*') p++
        return p == pattern.length
    }

    private fun same(a: Char, b: Char): Boolean = a == b || a.equals(b, ignoreCase = true)
}
