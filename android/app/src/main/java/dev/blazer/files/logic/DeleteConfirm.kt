package dev.blazer.files.logic

/**
 * The confirmation steps a destructive action needs (review 14, M3).
 *
 * Every delete — including one in ordinary user storage, which the app owns as
 * uid 1000 — shows a dialog **before** the job engine sees it; a path that
 * [PathDanger] grades STRONG or DOUBLE adds its stronger dialogs on top.  The
 * plan is never empty, so "the Delete action cannot reach the job engine
 * without a confirmation result" is a property of the one decision, not of a
 * button handler.
 *
 * The messages are built here, not in the activity, so a JVM test can check
 * that a delete in `/storage/emulated/0` still asks.
 */
object DeleteConfirm {

    /** How many names a dialog lists before "… and N more". */
    const val MAX_NAMES = 6

    /** How many folders a dialog lists before "… in N more folders". */
    const val MAX_FOLDERS = 4

    /**
     * One dialog of the chain.  [titleRes] is a string resource id the caller
     * supplies (this object stays free of resources so it can be unit tested).
     */
    data class Step(
        val titleRes: Int,
        val message: String,
        /** The last, strongest dialog: "this is a system path". */
        val systemPath: Boolean = false,
        val grade: PathDanger.Grade = PathDanger.Grade.NONE,
    )

    /**
     * The dialogs for one destructive action, weakest first.  The last step's
     * positive button is what may run the job.
     */
    fun plan(
        actionTitleRes: Int,
        systemTitleRes: Int,
        targets: List<SelectionEntry>,
        appDataDir: String?,
    ): List<Step> {
        var grade = PathDanger.gradeOf(targets.map { it.displayPath }, appDataDir)
        // A root target never gets less than the strong dialog: it runs as
        // uid 0 even inside user storage.
        if (targets.any { it.kind == 2 } && grade.ordinal < PathDanger.Grade.STRONG.ordinal) {
            grade = PathDanger.Grade.STRONG
        }
        val steps = ArrayList<Step>(3)
        // M3: at least this one, whatever the path is.
        steps.add(Step(actionTitleRes, plainMessage(targets), grade = grade))
        if (grade != PathDanger.Grade.NONE) {
            steps.add(Step(actionTitleRes, strongMessage(targets), grade = grade))
        }
        if (grade == PathDanger.Grade.DOUBLE) {
            steps.add(
                Step(
                    systemTitleRes,
                    systemMessage(targets, appDataDir),
                    systemPath = true,
                    grade = grade,
                ),
            )
        }
        return steps
    }

    /**
     * The ordinary dialog: how many, the first names and the folders they are
     * in, plus the total size when it is known (all targets are plain files
     * with a listing behind them).
     */
    fun plainMessage(targets: List<SelectionEntry>): String {
        if (targets.isEmpty()) return "Nothing is selected."
        return plainText(
            headline(targets),
            targets.take(MAX_NAMES).map { it.name },
            maxOf(0, targets.size - MAX_NAMES),
            folderLines(targets),
            totalBytes(targets),
        )
    }

    /** The body of the ordinary dialog, from parts (unit-testable as is). */
    fun plainText(
        headline: String,
        names: List<String>,
        more: Int,
        folders: String,
        total: Long?,
    ): String = buildString {
        append(headline)
        if (names.isNotEmpty()) {
            append('\n')
            append(names.joinToString("\n") { "• $it" })
            if (more > 0) append("\n… and $more more")
        }
        if (folders.isNotEmpty()) append('\n').append(folders)
        if (total != null) append('\n').append("Total: ").append(humanBytes(total))
    }

    /**
     * The strong dialog: every path as it really is, `root:` marked, so a
     * system target cannot hide behind a friendly name.
     */
    fun strongMessage(targets: List<SelectionEntry>): String {
        val titles = targets.take(MAX_NAMES).joinToString("\n") {
            if (it.kind == 2) "root:${it.displayPath}" else "• ${it.name}"
        } + if (targets.size > MAX_NAMES) "\n… and ${targets.size - MAX_NAMES} more" else ""
        val folders = folderLines(targets)
        return if (folders.isEmpty()) titles else "$titles\n\n$folders"
    }

    /** The last dialog: the system paths this action would change. */
    fun systemMessage(targets: List<SelectionEntry>, appDataDir: String?): String {
        val hard = targets.filter { PathDanger.grade(it.displayPath, appDataDir) == PathDanger.Grade.DOUBLE }
        val names = hard.joinToString("\n") {
            if (it.kind == 2) "root:${it.displayPath}" else it.displayPath
        }
        return "This is a system path. Changing it can break the phone:\n\n$names"
    }

    private fun headline(targets: List<SelectionEntry>): String {
        if (targets.size == 1) {
            val only = targets[0]
            return if (only.isDir) {
                "The folder “${only.name}” and everything in it"
            } else {
                "1 item"
            }
        }
        return "${targets.size} items"
    }

    private fun folderLines(targets: List<SelectionEntry>): String {
        val byFolder = targets.groupBy { it.parent.display }
        if (byFolder.size == 1 && targets.size == 1 && !targets[0].isDir) return ""
        val lines = byFolder.entries.take(MAX_FOLDERS).joinToString("\n") { (dir, items) ->
            "${items.size} in $dir"
        }
        return if (byFolder.size > MAX_FOLDERS) {
            "$lines\n… in ${byFolder.size - MAX_FOLDERS} more folders"
        } else {
            lines
        }
    }

    /**
     * The summed size of the selection, or null when it is not known: a folder
     * is not its own size, so any folder makes the total a lie.
     */
    fun totalBytes(targets: List<SelectionEntry>): Long? {
        if (targets.isEmpty()) return null
        var sum = 0L
        for (t in targets) {
            if (t.isDir) return null
            val m = t.model ?: return null
            if (t.entry < 0) return null
            sum += m.size(t.entry)
        }
        return sum
    }

    fun humanBytes(bytes: Long): String {
        val units = arrayOf("B", "KB", "MB", "GB", "TB")
        var v = bytes.toDouble()
        var i = 0
        while (v >= 1024 && i < units.size - 1) {
            v /= 1024
            i++
        }
        return if (i == 0) "${bytes} ${units[i]}" else String.format("%.1f %s", v, units[i])
    }
}
