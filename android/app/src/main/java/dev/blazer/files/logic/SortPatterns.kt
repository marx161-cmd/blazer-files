package dev.blazer.files.logic

/**
 * The sorter's pattern boxes, following FilePipe's convention (3.14):
 * - one pattern per line; only the line break separates lines (spaces are
 *   part of a pattern: `^ ` = a name starting with a space), fully empty lines
 *   are skipped, commas are ordinary characters; a line of spaces only is an
 *   error at save (Rust validates);
 * - one RegEx switch per box: off = wildcards (`*` any run, `?` one
 *   character, the whole name, case-insensitive), on = regular expressions
 *   (found anywhere in the name, case-insensitive);
 * - in the Exclude box a line ending in `/` is a FOLDER: a bare name skips
 *   that folder at any depth, a line starting with `/` or holding a `/`
 *   matches the path below the source folder (`/cache/` = only the `cache`
 *   folder directly in it).  In RegEx mode an escaped `\/` at the end is a
 *   literal slash, not a folder line.
 * - flipping the switch rewrites the box so the rule matches exactly the same
 *   names: every wildcard has a RegEx (`IMG_*` -> `(?s)^IMG_.*$`; `(?s)` so
 *   `.` also matches a line break inside a name, as `*` and `?` do).  If ANY
 *   line cannot be rewritten exactly (a real RegEx, a blank line, a folder
 *   line naming no folder, …) the switch is refused as a whole ([convert]
 *   names the lines) and the box stays as it is.
 *
 * Exact here means: the same names for the Rust matcher (`fs_sort::compile`,
 * `glob_match` vs the `regex` crate, case-insensitive both).  The one known
 * difference left is Unicode case mapping beyond simple 1:1 folding (Turkish
 * dotted I, final sigma, long s), where the wildcard lower-cases the whole
 * name and the RegEx folds per character.
 *
 * Our own code; the behaviour mirrors FilePipe's `FileScanFilters.kt`.
 */
object SortPatterns {

    /** Characters a wildcard takes literally that a RegEx would not. */
    private const val LITERAL_IN_GLOB = ".()[]^$+{}|\\"

    /** RegEx syntax with no wildcard counterpart (besides `.` and `.*`). */
    private const val REGEX_ONLY = "()[]^$+{}|*?"

    /** Every converted RegEx starts with this: `.` matches any character, line breaks too. */
    const val DOT_ALL = "(?s)"

    /** The patterns of a box: its lines, without the line breaks; fully empty lines skipped. */
    fun lines(text: String): List<String> = text.lines().filter { it.isNotEmpty() }

    fun isFolderLine(line: String, regex: Boolean): Boolean =
        line.endsWith("/") && (!regex || !line.endsWith("\\/"))

    /** An Exclude box split into file-name lines and folder lines (folder lines keep their `/`). */
    fun splitExclude(lines: List<String>, regex: Boolean): Pair<List<String>, List<String>> =
        lines.partition { !isFolderLine(it, regex) }

    /** The RegEx body for a wildcard, without anchors and flag. */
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

    /** The RegEx matching exactly the names a wildcard matches. */
    fun globToRegex(glob: String): String = DOT_ALL + "^" + globToRegexBody(glob) + "$"

    /**
     * The wildcard a RegEx stands for when it is exactly [globToRegex]'s
     * output, else null.  A RegEx without `(?s)` is not one: its `.` does not
     * match a line break, a wildcard's `?` does.
     */
    fun regexToWildcard(regex: String): String? {
        val head = DOT_ALL + "^"
        if (regex.length < head.length + 1 || !regex.startsWith(head) || !regex.endsWith('$')) return null
        val inner = regex.substring(head.length, regex.length - 1)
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

    /** One wildcard line as RegEx, or null when it cannot be one exactly. */
    private fun lineToRegex(line: String, folders: Boolean): String? {
        if (line.isBlank()) return null
        if (folders && isFolderLine(line, regex = false)) {
            val folder = line.trimEnd('/')
            val rooted = folder.startsWith('/')
            val body = folder.trimStart('/')
            if (body.isBlank()) return null
            return (if (rooted) "/" else "") + globToRegex(body) + "/"
        }
        return globToRegex(line)
    }

    /** One RegEx line as wildcard, or null when it cannot be one exactly. */
    private fun lineToWildcard(line: String, folders: Boolean): String? {
        if (line.isBlank()) return null
        if (folders && isFolderLine(line, regex = true)) {
            val folder = line.trimEnd('/')
            val rooted = folder.startsWith('/')
            val body = folder.trimStart('/')
            if (body.isBlank()) return null
            val w = regexToWildcard(body) ?: return null
            if (w.isBlank() || w.endsWith('/')) return null
            return (if (rooted) "/" else "") + w + "/"
        }
        val w = regexToWildcard(line) ?: return null
        // a file line must stay a file line (a wildcard ending in `/` is a folder)
        if (folders && isFolderLine(w, regex = false)) return null
        // a leading `/` belongs to folder lines only; as a file name it never matches either way
        return w
    }

    /**
     * The result of flipping a box's RegEx switch: the new text, or null with
     * the 1-based numbers of the lines that cannot be rewritten exactly.
     */
    data class Conversion(val text: String?, val badLines: List<Int>)

    /**
     * A box's text rewritten for RegEx on ([toRegex] true) or off, all lines
     * or none: any line that cannot be rewritten exactly — checked both ways,
     * a line must also turn back into itself — refuses the whole switch.
     * Fully empty lines stay as they are.
     */
    fun convert(text: String, folders: Boolean, toRegex: Boolean): Conversion {
        val bad = ArrayList<Int>()
        val out = text.lines().mapIndexed { i, line ->
            if (line.isEmpty()) return@mapIndexed line
            val there = if (toRegex) lineToRegex(line, folders) else lineToWildcard(line, folders)
            val back = there?.let { if (toRegex) lineToWildcard(it, folders) else lineToRegex(it, folders) }
            if (there == null || back != line) {
                bad.add(i + 1)
                line
            } else {
                there
            }
        }
        return if (bad.isEmpty()) Conversion(out.joinToString("\n"), emptyList()) else Conversion(null, bad)
    }

    /** [convert] to RegEx of single lines; null when any cannot be rewritten exactly. */
    fun toRegexLines(lines: List<String>, folders: Boolean): List<String>? =
        if (lines.isEmpty()) emptyList() else convert(lines.joinToString("\n"), folders, toRegex = true).text?.lines()
}
