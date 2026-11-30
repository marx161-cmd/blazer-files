package dev.blazer.files.picker

/**
 * MIME matching exactly as `documentsui/base/MimeTypes.mimeMatches` (study 04
 * §2.3): a filter of `*` + `/` + `*` matches everything, `type/` + `*` is a
 * prefix match, anything else is exact.  An empty filter list matches
 * everything; a null test value matches nothing.
 */
object MimeMatch {

    fun matches(filter: String?, test: String?): Boolean {
        if (filter == null) return true
        if (test == null) return false
        if (filter == "*/*") return true
        if (filter.endsWith("/*")) {
            return test.startsWith(filter.substring(0, filter.length - 1))
        }
        return filter == test
    }

    fun matchesAny(filters: Array<String>, test: String?): Boolean {
        if (filters.isEmpty()) return true
        return filters.any { matches(it, test) }
    }

    fun isVisual(filters: Array<String>): Boolean =
        filters.isNotEmpty() && filters.all { it.startsWith("image/") || it.startsWith("video/") }
}
