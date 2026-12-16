package dev.blazer.files.logic

/**
 * "Select by pattern" (twig 1.19): one text field, matched against the names
 * of the rows in the current folder.
 *
 * - With `*` (any run, also empty) or `?` (exactly one character — one code
 *   point, so an emoji or another non-BMP character is one `?`) the pattern
 *   must match the **whole** name, case-insensitively (`*.JPG` ticks
 *   `a.jpg`).
 * - Without a wildcard it is a case-insensitive substring (as twig's own
 *   matcher), so `holiday` ticks `Holiday 2026.mp4`.
 * - A blank (whitespace-only) pattern matches nothing (no silent "select
 *   all").  Otherwise the pattern is used exactly as typed: spaces are part
 *   of it, leading and trailing ones included (`" 2"` is not `"2"`).
 *
 * The glob is matched by the classic two-pointer walk with one backtrack
 * point, so a pattern of many stars stays linear-ish and never explodes the
 * way a naive regex can.
 */
object NamePattern {

    /**
     * The folder "Select by pattern" works in, as the dialog names it: the
     * last segment of [path] (the current folder only — other folders' rows
     * visible in the tree are not matched), `/` for the root.
     */
    fun folderLabel(path: PathBytes): String =
        if (path.isRoot || path.bytes.isEmpty()) "/" else path.name.ifEmpty { path.display }

    fun hasWildcard(pattern: String): Boolean = pattern.any { it == '*' || it == '?' }

    fun matcher(pattern: String): (String) -> Boolean {
        if (pattern.isBlank()) return { false }
        val p = pattern
        if (!hasWildcard(p)) return { name -> name.contains(p, ignoreCase = true) }
        return { name -> globMatches(p, name) }
    }

    fun matches(pattern: String, name: String): Boolean = matcher(pattern)(name)

    /** Full-name, case-insensitive glob with `*` and `?`, by code point. */
    fun globMatches(patternText: String, nameText: String): Boolean {
        val pattern = patternText.codePoints().toArray()
        val name = nameText.codePoints().toArray()
        var p = 0
        var n = 0
        var starP = -1
        var starN = 0
        while (n < name.size) {
            if (p < pattern.size && (pattern[p] == Q || same(pattern[p], name[n]))) {
                p++
                n++
            } else if (p < pattern.size && pattern[p] == STAR) {
                starP = p++
                starN = n
            } else if (starP >= 0) {
                p = starP + 1
                n = ++starN
            } else {
                return false
            }
        }
        while (p < pattern.size && pattern[p] == STAR) p++
        return p == pattern.size
    }

    private const val STAR = '*'.code
    private const val Q = '?'.code

    private fun same(a: Int, b: Int): Boolean =
        a == b ||
            Character.toUpperCase(a) == Character.toUpperCase(b) ||
            Character.toLowerCase(a) == Character.toLowerCase(b)
}
