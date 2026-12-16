package dev.blazer.files.logic

/**
 * The sorter's pattern boxes, following FilePipe's convention (3.14):
 * - one pattern per line; lines are trimmed, blank lines ignored, commas are
 *   ordinary characters;
 * - one RegEx switch per box: off = wildcards (`*` any run, `?` one
 *   character, the whole name, case-insensitive), on = regular expressions
 *   (found anywhere in the name, case-insensitive);
 * - in the Exclude box a line ending in `/` is a FOLDER: a bare name skips
 *   that folder at any depth, a line starting with `/` or holding a `/`
 *   matches the path below the source folder (`/cache/` = only the `cache`
 *   folder directly in it).  In RegEx mode an escaped `\/` at the end is a
 *   literal slash, not a folder line.
 * - flipping the switch rewrites the box so the rule matches exactly the same
 *   names: every wildcard has a RegEx (`IMG_*` -> `^IMG_.*$`); a RegEx turns
 *   back only when it is one of those, other lines stay and are reported.
 *
 * Our own code; the behaviour mirrors FilePipe's `FileScanFilters.kt`.
 */
object SortPatterns {

    /** Characters a wildcard takes literally that a RegEx would not. */
    private const val LITERAL_IN_GLOB = ".()[]^$+{}|\\"

    /** RegEx syntax with no wildcard counterpart (besides `.` and `.*`). */
    private const val REGEX_ONLY = "()[]^$+{}|*?"

    /** The patterns of a box: trimmed, non-blank lines. */
    fun lines(text: String): List<String> = text.lines().map { it.trim() }.filter { it.isNotEmpty() }

    fun isFolderLine(line: String, regex: Boolean): Boolean {
        val t = line.trim()
        return t.endsWith("/") && (!regex || !t.endsWith("\\/"))
    }

    /** An Exclude box split into file-name lines and folder lines (folder lines keep their `/`). */
    fun splitExclude(lines: List<String>, regex: Boolean): Pair<List<String>, List<String>> =
        lines.partition { !isFolderLine(it, regex) }

    /** The RegEx body for a wildcard, without anchors. */
    fun globToRegexBody(glob: String): String = buildString {
        for (c in glob) {
            when {
                c == '*' -> append(".*")
                c == '?' -> append('.')
                c in LITERAL_IN_GLOB -> append('\\').append(c)
                else -> append(c)
            }
        }
    }

    /** The wildcard a `^…$` RegEx stands for when it is exactly [globToRegexBody]'s output, else null. */
    fun regexToWildcard(regex: String): String? {
        if (regex.length < 2 || !regex.startsWith('^') || !regex.endsWith('$')) return null
        val inner = regex.substring(1, regex.length - 1)
        val out = StringBuilder()
        var i = 0
        while (i < inner.length) {
            val c = inner[i]
            when {
                c == '\\' -> {
                    val e = inner.getOrNull(i + 1)?.takeIf { it in LITERAL_IN_GLOB } ?: return null
                    out.append(e)
                    i += 2
                }
                c == '.' && inner.getOrNull(i + 1) == '*' -> {
                    out.append('*')
                    i += 2
                }
                c == '.' -> {
                    out.append('?')
                    i++
                }
                c in REGEX_ONLY -> return null
                else -> {
                    out.append(c)
                    i++
                }
            }
        }
        return out.toString()
    }

    private fun lineToRegex(line: String, folders: Boolean): String {
        val p = line.trim()
        if (folders && isFolderLine(p, regex = false)) {
            val folder = p.trimEnd('/')
            val rooted = folder.startsWith('/')
            val body = folder.trimStart('/')
            if (body.isEmpty()) return p
            return (if (rooted) "/" else "") + "^" + globToRegexBody(body) + "$/"
        }
        return "^" + globToRegexBody(p) + "$"
    }

    private fun lineToWildcard(line: String, folders: Boolean): String? {
        val p = line.trim()
        if (folders && isFolderLine(p, regex = true)) {
            val folder = p.trimEnd('/')
            val rooted = folder.startsWith('/')
            val w = regexToWildcard(folder.trimStart('/')) ?: return null
            return (if (rooted) "/" else "") + w + "/"
        }
        return regexToWildcard(p)
    }

    /** A box's text for RegEx on: each wildcard line as the RegEx matching the same names. */
    fun toRegex(text: String, folders: Boolean): String =
        text.lines().joinToString("\n") { if (it.isBlank()) it else lineToRegex(it, folders) }

    /**
     * A box's text for RegEx off.  Lines that are no wildcard in disguise stay
     * as typed; their 1-based numbers come back as the second value.
     */
    fun toWildcards(text: String, folders: Boolean): Pair<String, List<Int>> {
        val bad = ArrayList<Int>()
        val out = text.lines().mapIndexed { i, line ->
            if (line.isBlank()) line else lineToWildcard(line, folders) ?: line.trim().also { bad.add(i + 1) }
        }
        return out.joinToString("\n") to bad
    }
}
