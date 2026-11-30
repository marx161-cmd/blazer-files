package dev.blazer.files.provider

/**
 * What counts as an application under `/data/data`.
 *
 * The `apps` root publishes the children of `/data/data` whose name looks like a
 * package name.  The directory also holds non-package entries — `app`, `misc`,
 * `user` from the multi-user layout, sometimes `lost+found` — and none of those
 * are applications.
 *
 * The rule is the Java package-name grammar, ASCII only, at least two segments:
 * every dot-separated segment starts with a letter or `_` and continues with
 * letters, digits or `_`.  It is a heuristic by design (the provider cannot ask
 * `PackageManager` about 400 names cheaply), so it is kept in one place with its
 * own test.  Pure Kotlin: no Android, testable on the host.
 */
internal object PackageNames {

    /** Longest name that can still be a package name (and a path segment). */
    const val MAX_LEN = 255

    fun looksLike(name: String): Boolean {
        if (name.isEmpty() || name.length > MAX_LEN) return false
        var segments = 0
        var i = 0
        while (i < name.length) {
            if (!isStart(name[i])) return false
            i++
            while (i < name.length && name[i] != '.') {
                if (!isPart(name[i])) return false
                i++
            }
            segments++
            if (i < name.length) {
                i++ // the '.'
                if (i == name.length) return false // trailing dot
            }
        }
        return segments >= 2
    }

    private fun isStart(c: Char): Boolean =
        c in 'a'..'z' || c in 'A'..'Z' || c == '_'

    private fun isPart(c: Char): Boolean = isStart(c) || c in '0'..'9'
}
