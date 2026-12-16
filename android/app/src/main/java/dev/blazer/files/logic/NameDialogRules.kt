package dev.blazer.files.logic

/**
 * New folder / New file / Rename keep their dialog open until the core has
 * answered (round 1, 2026-12-16): the typed name is never lost to an
 * "exists" or "invalid name" answer.
 *
 * Two checks: a cheap one before the job (the folder's current listing
 * already has that name) and the job's own answer (its error code, the core's
 * `FsErrorKind::code`: 2 = exists, 9 = invalid name) for the races the
 * listing cannot see (a name made since the last listing, a server rule).
 */
object NameDialogRules {

    /** `FsErrorKind::Exists`'s stable code. */
    const val ERR_EXISTS = 2

    /** `FsErrorKind::InvalidName`'s stable code. */
    const val ERR_INVALID_NAME = 9

    enum class After {
        /** The job is still running: keep waiting. */
        WAIT,

        /** Done: close the dialog. */
        CLOSE,

        /** Keep the dialog, mark the field "exists". */
        EXISTS,

        /** Keep the dialog, mark the field "invalid". */
        INVALID,

        /** Failed for another reason: close (the job's own failure message is shown). */
        FAILED,

        /**
         * The job's end was never observed (evicted with no kept outcome):
         * keep the dialog and say so — never report a success not seen.
         */
        UNKNOWN,
    }

    /**
     * The answer for a job no longer in the job table: its kept final
     * [state] / [errorCode] when there is one ([known]), else [After.UNKNOWN].
     */
    fun afterEvicted(known: Boolean, failed: Boolean, cancelled: Boolean, errorCode: Int): After =
        if (!known) After.UNKNOWN else after(true, failed, cancelled, errorCode)

    /**
     * What the dialog does once its job reports [finished] (done = no error,
     * else [errorCode]); [cancelled] closes it like a success.
     */
    fun after(finished: Boolean, failed: Boolean, cancelled: Boolean, errorCode: Int): After = when {
        !finished -> After.WAIT
        cancelled -> After.CLOSE
        !failed -> After.CLOSE
        errorCode == ERR_EXISTS -> After.EXISTS
        errorCode == ERR_INVALID_NAME -> After.INVALID
        else -> After.FAILED
    }

    /**
     * True when [name] is already taken in a folder whose listing holds
     * [existing] — except by [self] (a rename that keeps its own name is not a
     * conflict; the caller closes the dialog instead).
     */
    fun taken(name: ByteArray, existing: (ByteArray) -> Boolean, self: ByteArray? = null): Boolean {
        if (self != null && self.contentEquals(name)) return false
        return existing(name)
    }
}
