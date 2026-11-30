package dev.blazer.files.logic

/**
 * The one rule for a new entry name, shared by the New folder / New file
 * dialogs: empty, `.`, `..`, a `/` or a NUL can never be submitted.
 *
 * Callers still send the name as bytes (`name.toByteArray(Charsets.UTF_8)`),
 * never the display string.
 */
object EntryNames {
    /** True when a trimmed [typed] name may be submitted as a new entry. */
    fun isValid(typed: String): Boolean {
        val name = typed.trim()
        if (name.isEmpty() || name == "." || name == "..") return false
        if (name.contains('/')) return false
        if (name.contains('\u0000')) return false
        return true
    }
}
