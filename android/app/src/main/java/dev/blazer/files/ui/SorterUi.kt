package dev.blazer.files.ui

import android.content.Context
import android.text.InputType
import android.view.View
import android.widget.AdapterView
import android.widget.ArrayAdapter
import android.widget.CheckBox
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.Spinner
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AlertDialog
import dev.blazer.files.Core
import dev.blazer.files.Format
import dev.blazer.files.NativeBridge
import dev.blazer.files.R
import dev.blazer.files.logic.MiniJson
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.SortRuleSpec
import dev.blazer.files.wire.JobSnapshot
import java.io.File

/**
 * The sorter's rules, kept as lines in the app's own preferences (see
 * [SortRuleSpec.encode]).  The journal every run writes (and undo reads) is
 * `files/sorter/journal.jsonl`.
 */
object SorterStore {
    private const val PREFS = "blazer_sorter"
    private const val KEY = "rules"

    fun rules(context: Context): List<SortRuleSpec> =
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
            .getString(KEY, "").orEmpty()
            .lines().filter { it.isNotBlank() }
            .mapNotNull { SortRuleSpec.decode(it) }

    fun save(context: Context, rule: SortRuleSpec) {
        val list = rules(context).filter { it.id != rule.id } + rule
        write(context, list.sortedBy { it.id })
    }

    fun remove(context: Context, id: Long) = write(context, rules(context).filter { it.id != id })

    fun nextId(context: Context): Long = (rules(context).maxOfOrNull { it.id } ?: 0L) + 1

    fun journal(context: Context): File = File(File(context.filesDir, "sorter"), "journal.jsonl")

    private fun write(context: Context, list: List<SortRuleSpec>) {
        context.getSharedPreferences(PREFS, Context.MODE_PRIVATE).edit()
            .putString(KEY, list.joinToString("\n") { it.encode() })
            .apply()
    }
}

/**
 * The sorter screens, as dialogs over the browser like every other tool here:
 * the rule list, the rule editor, the preview (a dry run in Rust), the run
 * (one job in the job list, with progress and cancel) and the history with
 * undo.  Move and Copy rules, run by hand; nothing runs by itself.
 */
class SorterUi(
    private val activity: PaneActivity,
    /** The local folder the active pane shows, or null (a place, an archive). */
    private val activeFolder: () -> String?,
    /** The local folder the other pane shows, or null. */
    private val otherFolder: () -> String?,
    private val showProgress: () -> Unit,
) {
    private val ctx: Context get() = activity

    private fun dp(v: Int) = (v * activity.resources.displayMetrics.density).toInt()

    private fun toast(text: String) = Toast.makeText(activity, text, Toast.LENGTH_LONG).show()

    /** The rule list: tap a rule for its actions; New rule; History. */
    fun showRules() {
        val rules = SorterStore.rules(ctx)
        val builder = AlertDialog.Builder(activity).setTitle(R.string.sorter_title)
        if (rules.isEmpty()) {
            builder.setMessage(R.string.sorter_empty)
        } else {
            val labels = rules.map { "${it.name}\n${it.summary()}" }.toTypedArray()
            builder.setItems(labels) { _, which -> showRuleActions(rules[which]) }
        }
        builder.setPositiveButton(R.string.sorter_new) { _, _ -> showEditor(null) }
            .setNeutralButton(R.string.sorter_history) { _, _ -> showHistory() }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    private fun showRuleActions(rule: SortRuleSpec) {
        val items = arrayOf(
            ctx.getString(R.string.sorter_preview),
            ctx.getString(R.string.sorter_run),
            ctx.getString(R.string.sorter_edit),
            ctx.getString(R.string.sorter_delete),
        )
        AlertDialog.Builder(activity)
            .setTitle(rule.name)
            .setItems(items) { _, which ->
                when (which) {
                    0 -> preview(rule)
                    1 -> preview(rule, runAfter = true)
                    2 -> showEditor(rule)
                    3 -> AlertDialog.Builder(activity)
                        .setTitle(R.string.sorter_delete)
                        .setMessage(ctx.getString(R.string.sorter_delete_message, rule.name))
                        .setPositiveButton(R.string.sorter_delete) { _, _ ->
                            SorterStore.remove(ctx, rule.id)
                            showRules()
                        }
                        .setNegativeButton(R.string.action_cancel, null)
                        .show()
                }
            }
            .setNegativeButton(R.string.action_cancel) { _, _ -> showRules() }
            .show()
    }

    // ------------------------------------------------------------------
    // editor

    private fun label(textRes: Int) = TextView(activity).apply {
        text = ctx.getString(textRes)
        setPadding(0, dp(10), 0, 0)
    }

    private fun spinner(labels: List<String>, selected: Int) = Spinner(activity).apply {
        adapter = ArrayAdapter(activity, android.R.layout.simple_spinner_dropdown_item, labels)
        setSelection(selected.coerceIn(0, labels.size - 1))
    }

    fun showEditor(existing: SortRuleSpec?) {
        val box = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(dp(24), dp(8), dp(24), dp(8))
        }
        val name = EditText(activity).apply {
            hint = ctx.getString(R.string.sorter_name)
            setSingleLine(true)
            setText(existing?.name ?: "")
        }
        val source = EditText(activity).apply {
            hint = ctx.getString(R.string.sorter_source)
            setSingleLine(true)
            setText(existing?.source ?: activeFolder() ?: "/storage/emulated/0/Download")
        }
        val recursive = CheckBox(activity).apply {
            text = ctx.getString(R.string.sorter_recursive)
            isChecked = existing?.recursive ?: false
        }
        val actionSpinner = spinner(
            listOf(ctx.getString(R.string.action_move), ctx.getString(R.string.action_copy)),
            if (existing?.copy == true) 1 else 0,
        )
        val dest = EditText(activity).apply {
            hint = ctx.getString(R.string.sorter_dest)
            setSingleLine(true)
            setText(existing?.dest ?: otherFolder() ?: "")
        }
        val templateLabels = SortRuleSpec.TEMPLATES.map { if (it.isEmpty()) ctx.getString(R.string.sorter_flat) else it }
        val template = spinner(templateLabels, SortRuleSpec.TEMPLATES.indexOf(existing?.template ?: ""))
        val kindLabels = listOf(ctx.getString(R.string.sorter_any_type)) + SortRuleSpec.KINDS
        val kind = spinner(kindLabels, existing?.kinds?.firstOrNull()?.let { SortRuleSpec.KINDS.indexOf(it) + 1 } ?: 0)
        val exts = EditText(activity).apply {
            hint = ctx.getString(R.string.sorter_extensions)
            setSingleLine(true)
            setText(existing?.extensions?.joinToString(", ") ?: "")
        }
        val conflictLabels = SortRuleSpec.Conflict.values().map { it.label }
        val conflict = spinner(conflictLabels, SortRuleSpec.Conflict.values().indexOf(existing?.conflict ?: SortRuleSpec.Conflict.KEEP_BOTH))
        val minAge = EditText(activity).apply {
            hint = ctx.getString(R.string.sorter_min_age)
            inputType = InputType.TYPE_CLASS_NUMBER
            setSingleLine(true)
            setText(existing?.minAgeDays?.toString() ?: "")
        }

        box.addView(name)
        box.addView(label(R.string.sorter_source))
        box.addView(source)
        box.addView(recursive)
        box.addView(label(R.string.sorter_action))
        box.addView(actionSpinner)
        box.addView(label(R.string.sorter_dest))
        box.addView(dest)
        box.addView(label(R.string.sorter_layout))
        box.addView(template)
        box.addView(label(R.string.sorter_types))
        box.addView(kind)
        box.addView(exts)
        box.addView(label(R.string.sorter_conflict))
        box.addView(conflict)
        box.addView(minAge)
        kind.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: AdapterView<*>?, view: View?, position: Int, id: Long) {
                // A kind and an extension list together would be an AND the
                // editor cannot show; one or the other.
                exts.visibility = if (position == 0) View.VISIBLE else View.GONE
            }

            override fun onNothingSelected(parent: AdapterView<*>?) {}
        }

        val dialog = AlertDialog.Builder(activity)
            .setTitle(if (existing == null) R.string.sorter_new else R.string.sorter_edit)
            .setView(ScrollView(activity).apply { addView(box) })
            .setPositiveButton(R.string.sorter_save, null)
            .setNegativeButton(R.string.action_cancel) { _, _ -> showRules() }
            .create()
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val kindPos = kind.selectedItemPosition
                val extensions = if (kindPos == 0) SortRuleSpec.parseExtensions(exts.text.toString()) else emptyList()
                if (extensions == null) {
                    exts.error = ctx.getString(R.string.sorter_bad_extensions)
                    return@setOnClickListener
                }
                val rule = SortRuleSpec(
                    id = existing?.id ?: SorterStore.nextId(ctx),
                    name = name.text.toString().trim(),
                    source = source.text.toString().trim().trimEnd('/').ifEmpty { "/" },
                    recursive = recursive.isChecked,
                    copy = actionSpinner.selectedItemPosition == 1,
                    dest = dest.text.toString().trim().trimEnd('/').ifEmpty { "/" },
                    template = SortRuleSpec.TEMPLATES[template.selectedItemPosition],
                    extensions = extensions,
                    kinds = if (kindPos == 0) emptyList() else listOf(SortRuleSpec.KINDS[kindPos - 1]),
                    conflict = SortRuleSpec.Conflict.values()[conflict.selectedItemPosition],
                    minAgeDays = minAge.text.toString().trim().toIntOrNull(),
                )
                val local = SortRuleSpec.localProblems(rule)
                if (local.isNotEmpty()) {
                    name.error = local.joinToString("\n")
                    return@setOnClickListener
                }
                // Rust is the validator: ask it before saving.
                Core.background {
                    val answer = runCatching {
                        NativeBridge.nativeSortPlan(Core.ctx, rule.toJson().toByteArray(Charsets.UTF_8))
                    }.getOrNull()
                    val errors = answer?.let { MiniJson.arr(MiniJson.obj(MiniJson.parse(String(it, Charsets.UTF_8)))["errors"]) }
                    Core.main {
                        if (answer == null) {
                            name.error = Core.lastError()
                        } else if (!errors.isNullOrEmpty()) {
                            name.error = errors.joinToString("\n") { MiniJson.str(it) }
                        } else {
                            SorterStore.save(ctx, rule)
                            dialog.dismiss()
                            showRules()
                        }
                    }
                }
            }
        }
        dialog.show()
    }

    // ------------------------------------------------------------------
    // preview / run

    /** A dry run in Rust; with [runAfter] the dialog's button starts the run. */
    fun preview(rule: SortRuleSpec, runAfter: Boolean = false) {
        toast(ctx.getString(R.string.sorter_planning))
        Core.background {
            val bytes = runCatching {
                NativeBridge.nativeSortPlan(Core.ctx, rule.toJson().toByteArray(Charsets.UTF_8))
            }.getOrNull()
            val error = if (bytes == null) Core.lastError() else null
            Core.main {
                if (activity.isFinishing) return@main
                if (bytes == null) {
                    toast(error ?: ctx.getString(R.string.error_generic))
                    return@main
                }
                val plan = MiniJson.obj(MiniJson.parse(String(bytes, Charsets.UTF_8)))
                showPlan(rule, plan)
            }
        }
    }

    private fun showPlan(rule: SortRuleSpec, plan: Map<String, Any?>) {
        val errors = MiniJson.arr(plan["errors"])
        if (errors.isNotEmpty()) {
            AlertDialog.Builder(activity)
                .setTitle(rule.name)
                .setMessage(errors.joinToString("\n") { MiniJson.str(it) })
                .setPositiveButton(R.string.sorter_edit) { _, _ -> showEditor(rule) }
                .setNegativeButton(R.string.action_cancel, null)
                .show()
            return
        }
        val total = MiniJson.long(plan["total"])
        val proceed = MiniJson.long(plan["proceed"])
        val replace = MiniJson.long(plan["replace"])
        val skip = MiniJson.long(plan["skip"])
        val rejected = MiniJson.long(plan["rejected"])
        val text = buildString {
            append(ctx.getString(R.string.sorter_plan_counts, proceed, if (rule.copy) "copy" else "move", replace, skip, rejected))
            val warnings = MiniJson.arr(plan["warnings"])
            if (warnings.isNotEmpty()) append("\n").append(warnings.size).append(" warnings")
            val items = MiniJson.arr(plan["items"])
            if (items.isNotEmpty()) append("\n")
            for (raw in items.take(60)) {
                val it = MiniJson.obj(raw)
                val src = MiniJson.str(it["src"]).substringAfterLast('/')
                val dst = MiniJson.str(it["dst"]).removePrefix(rule.dest).removePrefix("/")
                val tag = when (MiniJson.str(it["outcome"])) {
                    "skip" -> "  (skip)"
                    "replace" -> "  (replace)"
                    else -> ""
                }
                append("\n").append(src).append("  →  ").append(dst).append(tag)
            }
            if (items.size > 60 || total > items.size) append("\n…")
        }
        val builder = AlertDialog.Builder(activity)
            .setTitle(ctx.getString(R.string.sorter_preview_title, rule.name))
            .setMessage(text)
            .setNegativeButton(R.string.action_cancel, null)
        if (proceed + replace > 0) {
            builder.setPositiveButton(R.string.sorter_run) { _, _ -> run(rule) }
        }
        builder.show()
    }

    private fun run(rule: SortRuleSpec) {
        val journal = SorterStore.journal(ctx).absolutePath.toByteArray(Charsets.UTF_8)
        Core.background {
            val job = NativeBridge.nativeSortRun(Core.ctx, rule.toJson().toByteArray(Charsets.UTF_8), journal)
            val error = if (job <= 0) Core.lastError() else null
            Core.main {
                if (job <= 0) {
                    toast(error ?: ctx.getString(R.string.error_generic))
                } else {
                    Transfers.adopt(activity, job, JobSnapshot.JOB_RUN_PLAN, PathBytes.of(rule.dest))
                    showProgress()
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // history / undo

    fun showHistory() {
        val journal = SorterStore.journal(ctx).absolutePath.toByteArray(Charsets.UTF_8)
        Core.background {
            val bytes = NativeBridge.nativeSortHistory(journal)
            val runs = bytes?.let { MiniJson.arr(MiniJson.parse(String(it, Charsets.UTF_8))) }.orEmpty()
                .map { MiniJson.obj(it) }
            Core.main {
                if (activity.isFinishing) return@main
                val builder = AlertDialog.Builder(activity).setTitle(R.string.sorter_history)
                if (runs.isEmpty()) {
                    builder.setMessage(R.string.sorter_history_empty)
                } else {
                    val labels = runs.map { r ->
                        val id = MiniJson.long(r["run_id"])
                        val done = MiniJson.long(r["done"])
                        val undone = MiniJson.long(r["undone"])
                        val failed = MiniJson.long(r["failed"])
                        buildString {
                            append(MiniJson.str(r["rule_name"]).ifEmpty { "run" })
                            append(" · ").append(Format.date(id * 1_000_000L))
                            append("\n").append(done).append(' ').append(MiniJson.str(r["op"]).ifEmpty { "done" })
                            if (failed > 0) append(" · ").append(failed).append(" failed")
                            if (undone > 0) append(" · undone ").append(undone)
                        }
                    }.toTypedArray()
                    builder.setItems(labels) { _, which -> confirmUndo(runs[which]) }
                }
                builder.setNegativeButton(R.string.action_cancel) { _, _ -> showRules() }.show()
            }
        }
    }

    private fun confirmUndo(run: Map<String, Any?>) {
        val id = MiniJson.long(run["run_id"])
        val done = MiniJson.long(run["done"])
        val undone = MiniJson.long(run["undone"])
        if (done == 0L || undone >= done) {
            toast(ctx.getString(R.string.sorter_nothing_to_undo))
            return
        }
        val dialog = AlertDialog.Builder(activity)
            .setTitle(R.string.sorter_undo)
            .setMessage(ctx.getString(R.string.sorter_undo_message, done - undone, MiniJson.str(run["rule_name"])))
            .setPositiveButton(R.string.sorter_undo) { _, _ -> undo(id) }
            .setNegativeButton(R.string.action_cancel, null)
            .create()
        dialog.show()
    }

    private fun undo(runId: Long) {
        val journal = SorterStore.journal(ctx).absolutePath.toByteArray(Charsets.UTF_8)
        Core.background {
            val bytes = NativeBridge.nativeSortUndo(Core.ctx, journal, runId)
            val error = if (bytes == null) Core.lastError() else null
            Core.main {
                if (bytes == null) {
                    toast(error ?: ctx.getString(R.string.error_generic))
                    return@main
                }
                val r = MiniJson.obj(MiniJson.parse(String(bytes, Charsets.UTF_8)))
                val text = ctx.getString(
                    R.string.sorter_undo_report,
                    MiniJson.long(r["restored"]),
                    MiniJson.long(r["deleted_copies"]),
                    MiniJson.long(r["modified"]),
                    MiniJson.long(r["failed"]),
                )
                AlertDialog.Builder(activity)
                    .setTitle(R.string.sorter_undo)
                    .setMessage(text)
                    .setPositiveButton(R.string.action_ok) { _, _ -> showHistory() }
                    .show()
                activity.refreshPanes()
            }
        }
    }
}
