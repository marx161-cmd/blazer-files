package dev.blazer.files.logic

/**
 * What the bulk selection actions (All, Select by pattern, Invert) may do in
 * the system picker, and what a picker result may contain.  Android-free so
 * the host tests pin it.
 *
 * A picker asked for one document (`GET_CONTENT` / `OPEN_DOCUMENT` without
 * `EXTRA_ALLOW_MULTIPLE`) has no bulk selection at all; a multi-select picker
 * has it, but a bulk action never ticks a file the caller's MIME filter
 * refuses ([rowAllowed]) — the same rule a single row tick follows.  The
 * result is checked once more on Confirm ([resultProblem]), so a tick that got
 * past the UI still cannot leave the picker.
 */
object PickSelectRules {

    /** True when the bulk selection actions are offered. */
    fun bulkAllowed(picker: Boolean, allowMultiple: Boolean): Boolean = !picker || allowMultiple

    /** A bulk action may tick a folder (never returned) or a file the filter accepts. */
    fun rowAllowed(isDir: Boolean, typeAccepted: Boolean): Boolean = isDir || typeAccepted

    /**
     * Why these picked files ([typeAccepted]: one entry per returned file,
     * folders already left out) cannot be returned, or null.
     */
    fun resultProblem(allowMultiple: Boolean, typeAccepted: List<Boolean>): String? = when {
        !allowMultiple && typeAccepted.size > 1 -> "Pick one file"
        typeAccepted.any { !it } -> "This type cannot be picked here"
        else -> null
    }
}
