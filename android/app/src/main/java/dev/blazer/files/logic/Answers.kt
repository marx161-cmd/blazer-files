package dev.blazer.files.logic

import dev.blazer.files.wire.QuestionRecord

/**
 * The answers a question may be closed with.
 *
 * The core publishes an exact bitmask per question and rejects anything else
 * (review R1: the old dialog always answered R_RETRY, which "into itself" and
 * "file onto folder" do not allow, so those jobs parked forever).  The dialog
 * is built from this list, and dismissing it always sends an answer the core
 * accepts.
 */
class AnswerOption(val bit: Int, val label: String, val supportsApplyAll: Boolean)

object Answers {

    private const val APPLY_ALL_LABEL = "Apply to all"

    private fun label(bit: Int): String = when (bit) {
        QuestionRecord.A_REPLACE -> "Replace"
        QuestionRecord.A_MERGE -> "Merge"
        QuestionRecord.A_SKIP -> "Skip"
        QuestionRecord.A_RENAME -> "Rename"
        QuestionRecord.A_KEEP_BOTH -> "Keep both"
        QuestionRecord.A_RETRY -> "Retry"
        QuestionRecord.A_CANCEL -> "Cancel"
        QuestionRecord.A_REMOUNT -> "Remount"
        QuestionRecord.A_USER_ACTION_DONE -> "Done"
        else -> "Answer 0x${Integer.toHexString(bit)}"
    }

    private fun order(kind: Int): IntArray = when (kind) {
        QuestionRecord.Q_CONFLICT -> intArrayOf(
            QuestionRecord.A_REPLACE,
            QuestionRecord.A_MERGE,
            QuestionRecord.A_KEEP_BOTH,
            QuestionRecord.A_SKIP,
            QuestionRecord.A_RENAME,
            QuestionRecord.A_CANCEL,
        )
        QuestionRecord.Q_ERROR -> intArrayOf(
            QuestionRecord.A_RETRY,
            QuestionRecord.A_SKIP,
            QuestionRecord.A_REMOUNT,
            QuestionRecord.A_CANCEL,
        )
        QuestionRecord.Q_INTO_ITSELF, QuestionRecord.Q_OVER_ITSELF -> intArrayOf(
            QuestionRecord.A_SKIP,
            QuestionRecord.A_CANCEL,
        )
        QuestionRecord.Q_USER_ACTION -> intArrayOf(
            QuestionRecord.A_USER_ACTION_DONE,
            QuestionRecord.A_CANCEL,
        )
        else -> intArrayOf(
            QuestionRecord.A_CANCEL,
        )
    }

    /** Highest preference first; never empty for a question the core asks. */
    fun offered(question: QuestionRecord): List<AnswerOption> {
        val out = ArrayList<AnswerOption>(4)
        for (bit in order(question.kind)) {
            if (!question.allows(bit)) continue
            if (bit == QuestionRecord.A_RENAME && question.suggestedName.isEmpty() &&
                question.srcName.isEmpty()
            ) continue
            out.add(
                AnswerOption(
                    bit = bit,
                    label = label(bit),
                    supportsApplyAll = bit == QuestionRecord.A_REPLACE ||
                        bit == QuestionRecord.A_MERGE ||
                        bit == QuestionRecord.A_SKIP ||
                        bit == QuestionRecord.A_KEEP_BOTH,
                )
            )
        }
        if (out.isEmpty()) {
            // Defensive: an unknown mask still has to end in an answer.
            if (question.allows(QuestionRecord.A_CANCEL)) {
                out.add(AnswerOption(QuestionRecord.A_CANCEL, label(QuestionRecord.A_CANCEL), false))
            } else {
                for (bit in intArrayOf(
                    QuestionRecord.A_SKIP,
                    QuestionRecord.A_REPLACE,
                    QuestionRecord.A_RETRY,
                )) {
                    if (question.allows(bit)) {
                        out.add(AnswerOption(bit, label(bit), false))
                        break
                    }
                }
            }
        }
        return out
    }

    fun supportsApplyAll(question: QuestionRecord): Boolean =
        offered(question).any { it.supportsApplyAll }

    /**
     * The bit sent when the dialog is dismissed (Back, outside tap, activity
     * going away).  Always one the core accepts: Cancel when offered, else
     * Skip, else the first offered answer.
     */
    fun dismissBit(question: QuestionRecord): Int {
        for (bit in intArrayOf(
            QuestionRecord.A_CANCEL,
            QuestionRecord.A_SKIP,
            QuestionRecord.A_KEEP_BOTH,
        )) {
            if (question.allows(bit)) return bit
        }
        return offered(question).firstOrNull()?.bit ?: QuestionRecord.A_CANCEL
    }

    /** Title for a question, from its kind (N1: the old title was always "Copy"). */
    fun titleFor(question: QuestionRecord, kind: Int): String = when (question.kind) {
        QuestionRecord.Q_CONFLICT -> if (kind == 3) "Delete conflict" else "Name conflict"
        QuestionRecord.Q_INTO_ITSELF -> "Cannot copy into itself"
        QuestionRecord.Q_OVER_ITSELF -> "Source and target are the same"
        QuestionRecord.Q_ERROR -> "Operation failed"
        QuestionRecord.Q_USER_ACTION -> "Action required"
        else -> "Question"
    }

    const val APPLY_ALL = APPLY_ALL_LABEL
}
