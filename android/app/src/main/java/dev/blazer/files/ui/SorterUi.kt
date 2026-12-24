package dev.blazer.files.ui

import android.content.Context
import android.os.Bundle
import android.text.InputType
import android.view.Gravity
import android.view.View
import android.view.ViewGroup
import android.widget.AdapterView
import android.widget.ArrayAdapter
import android.widget.BaseAdapter
import android.widget.Button
import android.widget.CheckBox
import android.widget.EditText
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.ListView
import android.widget.ScrollView
import android.widget.Spinner
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.app.AppCompatActivity
import dev.blazer.files.Core
import dev.blazer.files.Format
import dev.blazer.files.NativeBridge
import dev.blazer.files.R
import dev.blazer.files.logic.MiniJson
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.RuleStore
import dev.blazer.files.logic.SortPatterns
import dev.blazer.files.logic.SortRuleSpec
import dev.blazer.files.logic.SortSchedule
import dev.blazer.files.wire.JobSnapshot
import java.io.File
import java.math.BigDecimal
import java.math.RoundingMode
import java.time.LocalDate

/**
 * The sorter's rules, kept as lines in the app's own preferences (see
 * [SortRuleSpec.encode]).  The journal every run writes (and undo reads) is
 * `files/sorter/journal.jsonl`.
 */
object SorterStore {
    private const val PREFS = "blazer_sorter"
    private const val KEY = "rules"

    /**
     * Every change to the list goes through one [RuleStore] (serialized for
     * the process), so an import on the background thread cannot race a
     * toggle or a save on the main thread.
     */
    private fun store(context: Context): RuleStore {
        val prefs = context.getSharedPreferences(PREFS, Context.MODE_PRIVATE)
        return RuleStore({ prefs.getString(KEY, "").orEmpty() }, { prefs.edit().putString(KEY, it).apply() })
    }

    fun rules(context: Context): List<SortRuleSpec> = store(context).rules()

    /** Stored lines of a newer app's rules: not loaded, kept as they are (S5). */
    fun newerCount(context: Context): Int = store(context).newerLines().size

    /** Stored lines of a known version that do not read: listed as damaged (S5). */
    fun damagedLines(context: Context): List<String> = store(context).damagedLines()

    fun removeLine(context: Context, line: String) = store(context).removeLine(line)

    fun save(context: Context, rule: SortRuleSpec) = store(context).save(rule)

    fun remove(context: Context, id: Long) = store(context).remove(id)

    /** Turns the stored rule [id] on/off (not a possibly stale copy); null when it is gone. */
    fun setEnabled(context: Context, id: Long, on: Boolean): SortRuleSpec? = store(context).setEnabled(id, on)

    /** Adds [rule] under a new id (or its own when [keepId] and still free); see [RuleStore.add]. */
    fun add(context: Context, rule: SortRuleSpec, keepId: Boolean = false, uniqueName: Boolean = true): SortRuleSpec =
        store(context).add(rule, keepId, uniqueName)

    fun nextId(context: Context): Long = store(context).nextId()

    fun journal(context: Context): File = File(File(context.filesDir, "sorter"), "journal.jsonl")

    /**
     * The sorter's trash on every volume its Delete runs used
     * (`<volume>/.blazer-trash`, plus an old in-app trash if a journal still
     * names one): 0 usage, 1 Empty trash (for good), 2 expiry (> 30 days).
     * Null on error.  Blocking: off the main thread.
     */
    fun trash(context: Context, action: Int): Map<String, Any?>? =
        NativeBridge.nativeSortTrash(journal(context).absolutePath.toByteArray(Charsets.UTF_8), action)
            ?.let { MiniJson.obj(MiniJson.parse(String(it, Charsets.UTF_8))) }

    /**
     * Drops journal runs older than 90 days (never one whose trash still
     * exists or whose undone file still waits unchanged).  Blocking: off main.
     */
    fun prune(context: Context): Long {
        val j = journal(context)
        if (!j.exists()) return 0
        return NativeBridge.nativeSortPrune(j.absolutePath.toByteArray(Charsets.UTF_8))
    }

    /** The export file: our own versioned envelope around the core's rule JSON. */
    fun exportText(rules: List<SortRuleSpec>, date: String): String = buildString {
        append("{\"format\":").append(SortRuleSpec.q(EXPORT_FORMAT))
        // version 1 while no rule uses a round-4 setting, so an older app
        // still imports such a file; else 2 (an older app refuses the file
        // instead of dropping the schedule / main-button setting)
        val v = if (rules.any { it.schedule != null || it.primaryRun }) EXPORT_VERSION else 1
        append(",\"version\":").append(v)
        append(",\"exported\":").append(SortRuleSpec.q(date))
        append(",\"rules\":[")
        append(rules.joinToString(",") { it.toJson() })
        append("]}")
    }

    /**
     * The rules of an export file as editor rules (id 0, OFF), plus the
     * reasons for those it cannot hold.  Null when it is no such file.  A
     * file from a newer app (a higher version) imports nothing and says so.
     */
    fun parseExport(text: String): Pair<List<SortRuleSpec>, List<String>>? {
        val root = runCatching { MiniJson.obj(MiniJson.parse(text)) }.getOrNull() ?: return null
        if (MiniJson.str(root["format"]) != EXPORT_FORMAT) return null
        val version = root["version"] as? Long ?: return null
        if (version > EXPORT_VERSION) {
            return emptyList<SortRuleSpec>() to listOf("the file is version $version, made by a newer app (this one reads up to $EXPORT_VERSION): update the app")
        }
        if (version < 1) return null
        val ok = ArrayList<SortRuleSpec>()
        val refused = ArrayList<String>()
        for (raw in MiniJson.arr(root["rules"])) {
            val (rule, why) = SortRuleSpec.fromCore(MiniJson.obj(raw))
            if (rule != null) ok.add(rule) else refused.add(MiniJson.str(MiniJson.obj(raw)["name"]) + ": " + why)
        }
        return ok to refused
    }

    /** [name], or `name (2)`, `name (3)`… — the first not in [taken]. */
    fun freeName(name: String, taken: Collection<String>): String = RuleStore.freeName(name, taken)

    const val EXPORT_FORMAT = "blazer-sorter-rules"
    /** 2 (round 4): rules may carry a schedule and the main-button setting. */
    const val EXPORT_VERSION = 2
}

/**
 * The sorter screens, as dialogs over the browser like every other tool here:
 * the rule list, the rule editor, the preview (a dry run in Rust), the run
 * (one job in the job list, with progress and cancel) and the history with
 * undo.  Move, Copy and Delete rules (Delete = into the volume's hidden `.blazer-trash`), run by
 * hand or on arrival (`SorterService`); new Delete rules start off.
 */
class SorterUi(
    /** The browser ([PaneActivity]) or the History opened from a run's notification. */
    private val activity: AppCompatActivity,
    /** The local folder the active pane shows, or null (a place, an archive). */
    private val activeFolder: () -> String?,
    /** The local folder the other pane shows, or null. */
    private val otherFolder: () -> String?,
    private val showProgress: () -> Unit,
    /** Set: closing the History closes this screen ([SorterHistoryActivity]) instead of showing the rules. */
    private val onClose: (() -> Unit)? = null,
) {
    private val ctx: Context get() = activity

    private fun dp(v: Int) = (v * activity.resources.displayMetrics.density).toInt()

    private fun toast(text: String) = Toast.makeText(activity, text, Toast.LENGTH_LONG).show()

    /**
     * The rule list: tap a rule for its actions; then "Undo delete" (when a
     * rule was deleted this session), Import and Export; New rule; History.
     */
    fun showRules() {
        val rules = SorterStore.rules(ctx)
        val labels = ArrayList<String>()
        val actions = ArrayList<() -> Unit>()
        if (rules.isEmpty()) {
            labels.add(ctx.getString(R.string.sorter_empty_new))
            actions.add { showEditor(null) }
        }
        val firstRule = labels.size
        for (r in rules) {
            labels.add("${r.name}\n${r.summary()}")
            actions.add { showRuleActions(r) }
        }
        lastDeleted?.let { gone ->
            labels.add(ctx.getString(R.string.sorter_undo_delete, gone.name))
            actions.add { restoreDeleted(gone) }
        }
        val newer = SorterStore.newerCount(ctx)
        if (newer > 0) {
            labels.add(ctx.resources.getQuantityString(R.plurals.sorter_rules_newer, newer, newer))
            actions.add { showRules() }
        }
        for (line in SorterStore.damagedLines(ctx)) {
            labels.add(ctx.getString(R.string.sorter_rule_damaged))
            actions.add { showDamaged(line) }
        }
        labels.add(ctx.getString(R.string.sorter_import))
        actions.add { importRules() }
        if (rules.isNotEmpty()) {
            labels.add(ctx.getString(R.string.sorter_export))
            actions.add { exportRules(rules) }
        }
        lateinit var dialog: AlertDialog
        // A rule row: its text (tap = the rule's actions) and its main button
        // (Preview, or Run when the rule is set so); other rows are plain.
        val adapter = object : BaseAdapter() {
            override fun getCount() = labels.size
            override fun getItem(position: Int) = labels[position]
            override fun getItemId(position: Int) = position.toLong()
            override fun getViewTypeCount() = 2
            override fun getItemViewType(position: Int) = if (ruleAt(position) != null) 1 else 0
            private fun ruleAt(position: Int) = rules.getOrNull(position - firstRule)?.takeIf { position >= firstRule }
            override fun getView(position: Int, convertView: View?, parent: ViewGroup): View {
                val rule = ruleAt(position)
                val row = (convertView as? LinearLayout) ?: LinearLayout(activity).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = android.view.Gravity.CENTER_VERTICAL
                    setPadding(dp(24), dp(10), dp(12), dp(10))
                    addView(dev.blazer.files.ui.TextFonts.body(TextView(activity), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply { textSize = 15f }, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
                    if (rule != null) {
                        addView(Button(activity, null, android.R.attr.buttonStyleSmall).apply { isFocusable = false })
                    }
                }
                (row.getChildAt(0) as TextView).text = labels[position]
                if (rule != null) {
                    (row.getChildAt(1) as Button).apply {
                        text = ctx.getString(if (rule.mainRuns) R.string.sorter_run else R.string.sorter_preview)
                        setOnClickListener {
                            dialog.dismiss()
                            mainAction(rule)
                        }
                    }
                }
                return row
            }
        }
        dialog = AlertDialog.Builder(activity).setTitle(R.string.sorter_title)
            .setAdapter(adapter) { _, which -> actions[which]() }
            .setPositiveButton(R.string.sorter_new) { _, _ -> showEditor(null) }
            .setNeutralButton(R.string.sorter_history) { _, _ -> showHistory() }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    /** A damaged stored rule: its raw line (nothing lost silently) and Delete. */
    private fun showDamaged(line: String) {
        AlertDialog.Builder(activity)
            .setTitle(R.string.sorter_rule_damaged)
            .setMessage(ctx.getString(R.string.sorter_rule_damaged_info, line))
            .setPositiveButton(R.string.sorter_kept_delete) { _, _ ->
                SorterStore.removeLine(ctx, line)
                showRules()
            }
            .setNegativeButton(R.string.action_cancel) { _, _ -> showRules() }
            .show()
    }

    /**
     * A rule row's main button: the preview, or (the rule's Advanced setting
     * "main button runs") plan + run in one go, as a scheduled run would.
     */
    private fun mainAction(rule: SortRuleSpec) {
        if (!rule.mainRuns) {
            preview(rule)
            return
        }
        if (!rule.enabled) {
            toast(ctx.getString(R.string.sorter_is_off))
            return
        }
        toast(ctx.getString(R.string.sorter_planning))
        val journal = SorterStore.journal(ctx).absolutePath.toByteArray(Charsets.UTF_8)
        Core.background {
            val job = runCatching {
                NativeBridge.nativeSortRun(Core.ctx, rule.toJson().toByteArray(Charsets.UTF_8), journal, trashBytes())
            }.getOrDefault(-1L)
            val error = if (job < 0) Core.lastError() else null
            Core.main {
                when {
                    job < 0 -> toast(error ?: ctx.getString(R.string.error_generic))
                    job == 0L -> toast(ctx.getString(R.string.sorter_nothing_to_do))
                    else -> {
                        Transfers.adopt(activity, job, JobSnapshot.JOB_RUN_PLAN, PathBytes.of(rule.dest))
                        showProgress()
                    }
                }
            }
        }
    }

    private fun showRuleActions(rule: SortRuleSpec) {
        val items = arrayOf(
            ctx.getString(R.string.sorter_preview),
            ctx.getString(R.string.sorter_run),
            ctx.getString(if (rule.enabled) R.string.sorter_turn_off else R.string.sorter_turn_on),
            ctx.getString(R.string.sorter_edit),
            ctx.getString(R.string.sorter_duplicate),
            ctx.getString(R.string.sorter_delete),
        )
        AlertDialog.Builder(activity)
            .setTitle(rule.name)
            .setItems(items) { _, which ->
                when (which) {
                    0 -> preview(rule)
                    1 -> if (rule.enabled) preview(rule, runAfter = true) else toast(ctx.getString(R.string.sorter_is_off))
                    2 -> toggle(rule)
                    3 -> showEditor(rule)
                    4 -> duplicate(rule)
                    5 -> AlertDialog.Builder(activity)
                        .setTitle(R.string.sorter_delete)
                        .setMessage(ctx.getString(R.string.sorter_delete_message, rule.name))
                        .setPositiveButton(R.string.sorter_delete) { _, _ ->
                            SorterStore.remove(ctx, rule.id)
                            lastDeleted = rule
                            SorterService.sync(ctx)
                            toast(ctx.getString(R.string.sorter_deleted))
                            showRules()
                        }
                        .setNegativeButton(R.string.action_cancel, null)
                        .show()
                }
            }
            .setNegativeButton(R.string.action_cancel) { _, _ -> showRules() }
            .show()
    }

    /** A copy of [rule], saved OFF under a new id and name, opened in the editor. */
    private fun duplicate(rule: SortRuleSpec) {
        val copy = SorterStore.add(ctx, rule.copy(name = ctx.getString(R.string.sorter_copy_suffix, rule.name), enabled = false))
        toast(ctx.getString(R.string.sorter_duplicated))
        showEditor(copy)
    }

    /**
     * Brings the rule deleted this session back.  A Delete or on-arrival rule
     * comes back OFF; its id is kept unless another rule took it meanwhile.
     */
    private fun restoreDeleted(rule: SortRuleSpec) {
        val off = rule.isDelete || rule.byItself
        SorterStore.add(ctx, rule.copy(enabled = rule.enabled && !off), keepId = true, uniqueName = false)
        lastDeleted = null
        SorterService.sync(ctx)
        toast(ctx.getString(if (off && rule.enabled) R.string.sorter_restored_off else R.string.sorter_restored))
        showRules()
    }

    private fun exportRules(rules: List<SortRuleSpec>) {
        FolderChooser(activity, ctx.getString(R.string.sorter_export_to)) { dir ->
            Core.background {
                val date = LocalDate.now().toString()
                var file = File(dir, "blazer-sorter-rules-$date.json")
                var n = 2
                while (file.exists()) file = File(dir, "blazer-sorter-rules-$date-${n++}.json")
                val result = runCatching { file.writeText(SorterStore.exportText(rules, date)) }
                Core.main {
                    toast(
                        result.fold(
                            { ctx.getString(R.string.sorter_exported, rules.size, file.path) },
                            { it.message ?: ctx.getString(R.string.error_generic) },
                        )
                    )
                    showRules()
                }
            }
        }.show(DOWNLOAD)
    }

    /**
     * Reads an export file; each rule is checked by Rust and added OFF under a
     * new id; a name that exists gets " (2)"…; nothing is overwritten.
     */
    private fun importRules() {
        FolderChooser(activity, ctx.getString(R.string.sorter_import_from), fileSuffix = ".json") { path ->
            Core.background {
                val parsed = runCatching { File(path).readText() }.getOrNull()?.let { SorterStore.parseExport(it) }
                val refused = ArrayList<String>()
                var added = 0
                if (parsed != null) {
                    refused.addAll(parsed.second)
                    for (r in parsed.first) {
                        val answer = runCatching { NativeBridge.nativeSortValidate(r.toJson().toByteArray(Charsets.UTF_8)) }.getOrNull()
                        val errors = answer?.let { MiniJson.arr(MiniJson.obj(MiniJson.parse(String(it, Charsets.UTF_8)))["errors"]) }
                        if (errors == null || errors.isNotEmpty()) {
                            refused.add(r.name + ": " + (errors?.firstOrNull()?.let { MiniJson.str(it) } ?: Core.lastError()))
                            continue
                        }
                        // the one serialized path: id and free name taken atomically
                        SorterStore.add(ctx, r.copy(enabled = false))
                        added++
                    }
                }
                Core.main {
                    if (parsed == null) {
                        toast(ctx.getString(R.string.sorter_import_bad_file))
                        return@main
                    }
                    val text = buildString {
                        append(ctx.getString(R.string.sorter_imported, added))
                        if (refused.isNotEmpty()) {
                            append("\n\n").append(ctx.getString(R.string.sorter_import_refused, refused.size))
                            refused.take(10).forEach { append("\n· ").append(it) }
                        }
                    }
                    AlertDialog.Builder(activity).setTitle(R.string.sorter_import).setMessage(text)
                        .setPositiveButton(R.string.action_ok) { _, _ -> showRules() }
                        .show()
                }
            }
        }.show(DOWNLOAD)
    }

    /** On/off.  Turning a Delete rule on always asks first. */
    private fun toggle(rule: SortRuleSpec) {
        fun apply(on: Boolean) {
            // the stored rule, not this dialog's copy (an edit or import may have changed it)
            SorterStore.setEnabled(ctx, rule.id, on)
            SorterService.sync(ctx)
            showRules()
        }
        if (rule.enabled) {
            apply(false)
            return
        }
        if (!rule.isDelete) {
            confirmExisting(rule.copy(enabled = true), onNow = { apply(true) }, onOff = null)
            return
        }
        val arrival = when {
            rule.onArrival -> ctx.getString(R.string.sorter_turn_on_delete_arrival)
            rule.schedule != null -> ctx.getString(R.string.sorter_turn_on_delete_schedule)
            else -> ""
        }
        AlertDialog.Builder(activity)
            .setTitle(R.string.sorter_turn_on)
            .setMessage(ctx.getString(R.string.sorter_turn_on_delete, rule.name, arrival))
            .setPositiveButton(R.string.sorter_turn_on) { _, _ -> apply(true) }
            .setNegativeButton(R.string.action_cancel) { _, _ -> showRules() }
            .show()
    }

    /**
     * Before a rule starts WATCHING (saved on, or turned on): a dry run counts
     * the files already in its folders that it would take at once, and asks.
     * [onNow] saves / turns on (the catch-up then sorts them), [onOff] saves
     * the rule turned off (null: no such button).  A rule that is not watched,
     * or with nothing to take, or a dry run that fails, goes straight to [onNow]
     * (Rust validated the rule before; a count never blocks saving).
     */
    private fun confirmExisting(rule: SortRuleSpec, onNow: () -> Unit, onOff: (() -> Unit)?) {
        if (!rule.watched) {
            onNow()
            return
        }
        val journal = SorterStore.journal(ctx).absolutePath.toByteArray(Charsets.UTF_8)
        Core.background {
            val plan = runCatching {
                NativeBridge.nativeSortPreview(Core.ctx, rule.toJson().toByteArray(Charsets.UTF_8), journal, trashBytes())
            }.getOrNull()?.let { runCatching { MiniJson.obj(MiniJson.parse(String(it, Charsets.UTF_8))) }.getOrNull() }
            val n = if (plan == null || MiniJson.arr(plan["errors"]).isNotEmpty()) 0L
            else MiniJson.long(plan["proceed"]) + MiniJson.long(plan["replace"])
            Core.main {
                if (activity.isFinishing) return@main
                if (n <= 0L) {
                    onNow()
                    return@main
                }
                val b = AlertDialog.Builder(activity)
                    .setTitle(rule.name)
                    .setMessage(
                        ctx.resources.getQuantityString(R.plurals.sorter_existing, n.toInt().coerceAtLeast(1), n, rule.action.verb)
                    )
                    .setPositiveButton(R.string.sorter_existing_now) { _, _ -> onNow() }
                    .setNegativeButton(R.string.action_cancel, null)
                if (onOff != null) b.setNeutralButton(R.string.sorter_existing_off) { _, _ -> onOff() }
                b.show()
            }
        }
    }

    // ------------------------------------------------------------------
    // editor

    private fun label(textRes: Int) = dev.blazer.files.ui.TextFonts.body(TextView(activity), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
        text = ctx.getString(textRes)
        setPadding(0, dp(10), 0, 0)
    }

    private fun spinner(labels: List<String>, selected: Int) = Spinner(activity).apply {
        adapter = ArrayAdapter(activity, android.R.layout.simple_spinner_dropdown_item, labels)
        setSelection(selected.coerceIn(0, labels.size - 1))
    }

    /** A path field with a "Browse…" button that fills it from [FolderChooser]. */
    private fun pathRow(field: EditText, extra: View? = null): LinearLayout = LinearLayout(activity).apply {
        orientation = LinearLayout.HORIZONTAL
        gravity = Gravity.CENTER_VERTICAL
        addView(field, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        addView(Button(activity).apply {
            text = ctx.getString(R.string.sorter_browse)
            setOnClickListener {
                FolderChooser(activity, ctx.getString(R.string.sorter_browse)) { field.setText(it) }
                    .show(field.text.toString().trim().ifEmpty { null })
            }
        })
        if (extra != null) addView(extra)
    }

    private fun pathField(value: String, hintRes: Int) = EditText(activity).apply {
        hint = ctx.getString(hintRes)
        setSingleLine(true)
        setText(value)
    }

    private fun multiLine(value: List<String>, hintRes: Int) = EditText(activity).apply {
        hint = ctx.getString(hintRes)
        inputType = InputType.TYPE_CLASS_TEXT or InputType.TYPE_TEXT_FLAG_MULTI_LINE or InputType.TYPE_TEXT_FLAG_NO_SUGGESTIONS
        minLines = 2
        gravity = Gravity.TOP or Gravity.START
        setText(value.joinToString("\n"))
    }

    /**
     * A RegEx switch that rewrites its box so the rule keeps matching exactly
     * the same names (FilePipe).  If any line cannot be rewritten exactly, the
     * switch is refused: it flips back, the text stays untouched, and the
     * lines are named (a wildcard left over from a RegEx would match other
     * names — for an Exclude box of a Delete rule, trash more files).
     */
    private fun regexSwitch(box: EditText, on: Boolean, folders: Boolean) = CheckBox(activity).apply {
        text = ctx.getString(R.string.sorter_regex)
        isChecked = on
        var reverting = false
        setOnCheckedChangeListener { button, checked ->
            if (reverting) return@setOnCheckedChangeListener
            val c = SortPatterns.convert(box.text.toString(), folders, toRegex = checked)
            if (c.text == null) {
                reverting = true
                button.isChecked = !checked
                reverting = false
                val why = ctx.getString(R.string.sorter_regex_kept, c.badLines.joinToString(", "))
                box.error = why
                toast(why)
            } else {
                box.setText(c.text)
                box.error = null
            }
        }
    }

    private fun number(value: String, hintRes: Int, decimal: Boolean = false) = EditText(activity).apply {
        hint = ctx.getString(hintRes)
        inputType = if (decimal) InputType.TYPE_CLASS_NUMBER or InputType.TYPE_NUMBER_FLAG_DECIMAL else InputType.TYPE_CLASS_NUMBER
        setSingleLine(true)
        setText(value)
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
        val source = pathField(existing?.source ?: activeFolder() ?: "/storage/emulated/0/Download", R.string.sorter_source)
        val recursive = CheckBox(activity).apply {
            text = ctx.getString(R.string.sorter_recursive)
            isChecked = existing?.recursive ?: false
        }
        val acts = SortRuleSpec.Act.values()
        val actionSpinner = spinner(
            listOf(
                ctx.getString(R.string.action_move),
                ctx.getString(R.string.action_copy),
                ctx.getString(R.string.sorter_action_delete),
            ),
            acts.indexOf(existing?.action ?: SortRuleSpec.Act.MOVE),
        )
        val onArrival = CheckBox(activity).apply {
            text = ctx.getString(R.string.sorter_on_arrival)
            isChecked = existing?.onArrival ?: false
        }
        val dest = pathField(existing?.dest ?: otherFolder() ?: "", R.string.sorter_dest)
        val templateLabels = SortRuleSpec.TEMPLATES.map { if (it.isEmpty()) ctx.getString(R.string.sorter_flat) else it }
        val templates = SortRuleSpec.TEMPLATES.toMutableList()
        val labelsAll = templateLabels.toMutableList()
        // an imported template the list does not offer stays selectable
        val tpl = existing?.template ?: ""
        if (tpl !in templates) {
            templates.add(tpl)
            labelsAll.add(tpl)
        }
        val template = spinner(labelsAll, templates.indexOf(tpl))
        // Types: several kinds may be ticked; extensions only when none is.
        val chosenKinds = (existing?.kinds ?: emptyList()).toMutableList()
        val exts = EditText(activity).apply {
            hint = ctx.getString(R.string.sorter_extensions)
            setSingleLine(true)
            setText(existing?.extensions?.joinToString(", ") ?: "")
        }
        val kindButton = Button(activity)
        fun showKinds() {
            kindButton.text = if (chosenKinds.isEmpty()) ctx.getString(R.string.sorter_any_type) else chosenKinds.joinToString(", ")
            exts.visibility = if (chosenKinds.isEmpty()) View.VISIBLE else View.GONE
        }
        kindButton.setOnClickListener {
            val all = SortRuleSpec.KINDS
            val ticked = BooleanArray(all.size) { all[it] in chosenKinds }
            AlertDialog.Builder(activity).setTitle(R.string.sorter_choose_types)
                .setMultiChoiceItems(all.toTypedArray(), ticked) { _, i, on -> ticked[i] = on }
                .setPositiveButton(R.string.action_ok) { _, _ ->
                    chosenKinds.clear()
                    chosenKinds.addAll(all.filterIndexed { i, _ -> ticked[i] })
                    showKinds()
                }
                .setNegativeButton(R.string.action_cancel, null)
                .show()
        }
        showKinds()
        val conflictLabels = SortRuleSpec.Conflict.values().map { it.label }
        val conflict = spinner(conflictLabels, SortRuleSpec.Conflict.values().indexOf(existing?.conflict ?: SortRuleSpec.Conflict.KEEP_BOTH))
        val minAge = number(existing?.minAgeDays?.toString() ?: "", R.string.sorter_min_age)

        box.addView(name)
        box.addView(label(R.string.sorter_source))
        box.addView(pathRow(source))
        box.addView(recursive)
        box.addView(label(R.string.sorter_action))
        box.addView(actionSpinner)
        val destLabel = label(R.string.sorter_dest)
        val destRow = pathRow(dest)
        val layoutLabel = label(R.string.sorter_layout)
        box.addView(destLabel)
        box.addView(destRow)
        box.addView(layoutLabel)
        box.addView(template)
        box.addView(label(R.string.sorter_types))
        box.addView(kindButton)
        box.addView(exts)
        box.addView(label(R.string.sorter_conflict))
        val conflictLabel = box.getChildAt(box.childCount - 1)
        box.addView(conflict)
        box.addView(minAge)
        box.addView(onArrival)

        // ---- Schedule: off / every N hours / daily / weekly at a time
        val sched = existing?.schedule
        val schedKinds = listOf(null) + SortSchedule.Kind.values().toList()
        box.addView(label(R.string.sorter_schedule))
        val schedSpinner = spinner(
            listOf(
                ctx.getString(R.string.sorter_schedule_off),
                ctx.getString(R.string.sorter_schedule_hours),
                ctx.getString(R.string.sorter_schedule_daily),
                ctx.getString(R.string.sorter_schedule_weekly),
            ),
            schedKinds.indexOf(sched?.kind),
        )
        box.addView(schedSpinner)
        val schedHours = number(if (sched?.kind == SortSchedule.Kind.EVERY_HOURS) sched.hours.toString() else "6", R.string.sorter_schedule_hours_hint)
        val schedTime = EditText(activity).apply {
            hint = ctx.getString(R.string.sorter_schedule_time_hint)
            setSingleLine(true)
            inputType = InputType.TYPE_CLASS_DATETIME or InputType.TYPE_DATETIME_VARIATION_TIME
            setText(SortSchedule.clock(if (sched != null && sched.kind != SortSchedule.Kind.EVERY_HOURS) sched.minute else 9 * 60))
        }
        val dayBoxes = SortSchedule.DAY_NAMES.mapIndexed { i, n ->
            CheckBox(activity).apply {
                text = n
                isChecked = sched?.kind == SortSchedule.Kind.WEEKLY && (i + 1) in sched.days
            }
        }
        val daysRow = HorizontalScrollView(activity).apply {
            addView(LinearLayout(activity).apply {
                orientation = LinearLayout.HORIZONTAL
                dayBoxes.forEach { addView(it) }
            })
        }
        box.addView(schedHours)
        box.addView(schedTime)
        box.addView(daysRow)
        fun showSched(kind: SortSchedule.Kind?) {
            schedHours.visibility = if (kind == SortSchedule.Kind.EVERY_HOURS) View.VISIBLE else View.GONE
            schedTime.visibility = if (kind == SortSchedule.Kind.DAILY || kind == SortSchedule.Kind.WEEKLY) View.VISIBLE else View.GONE
            daysRow.visibility = if (kind == SortSchedule.Kind.WEEKLY) View.VISIBLE else View.GONE
        }
        showSched(sched?.kind)
        schedSpinner.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: AdapterView<*>?, view: View?, position: Int, id: Long) = showSched(schedKinds[position])
            override fun onNothingSelected(parent: AdapterView<*>?) {}
        }

        // ---- Advanced (collapsed unless the rule uses it)
        val adv = LinearLayout(activity).apply { orientation = LinearLayout.VERTICAL }
        val advHeader = dev.blazer.files.ui.TextFonts.body(TextView(activity), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
            setPadding(0, dp(14), 0, dp(6))
            textSize = 16f
            isClickable = true
        }
        fun showAdv(open: Boolean) {
            adv.visibility = if (open) View.VISIBLE else View.GONE
            advHeader.text = (if (open) "▾  " else "▸  ") + ctx.getString(R.string.sorter_advanced)
        }
        advHeader.setOnClickListener { showAdv(adv.visibility != View.VISIBLE) }
        showAdv(existing?.usesAdvanced == true)
        box.addView(advHeader)
        box.addView(adv)

        adv.addView(label(R.string.sorter_more_sources))
        val extraBox = LinearLayout(activity).apply { orientation = LinearLayout.VERTICAL }
        val extraFields = ArrayList<EditText>()
        fun addExtra(path: String) {
            val f = pathField(path, R.string.sorter_source)
            extraFields.add(f)
            lateinit var row: LinearLayout
            val remove = Button(activity).apply {
                text = "✕"
                contentDescription = ctx.getString(R.string.sorter_remove)
                setOnClickListener {
                    extraFields.remove(f)
                    extraBox.removeView(row)
                }
            }
            row = pathRow(f, remove)
            extraBox.addView(row)
        }
        existing?.extraSources?.forEach { addExtra(it) }
        adv.addView(extraBox)
        adv.addView(Button(activity).apply {
            text = ctx.getString(R.string.sorter_add_source)
            setOnClickListener { addExtra("") }
        })
        adv.addView(label(R.string.sorter_name_patterns))
        val namePatterns = multiLine(existing?.namePatterns ?: emptyList(), R.string.sorter_regex)
        namePatterns.hint = "IMG_*"
        adv.addView(namePatterns)
        val nameRegex = regexSwitch(namePatterns, existing?.nameRegex ?: false, folders = false)
        adv.addView(nameRegex)
        adv.addView(label(R.string.sorter_exclude_patterns))
        val excludePatterns = multiLine(existing?.excludePatterns ?: emptyList(), R.string.sorter_regex)
        excludePatterns.hint = "*.tmp\ncache/"
        adv.addView(excludePatterns)
        val excludeRegex = regexSwitch(excludePatterns, existing?.excludeRegex ?: false, folders = true)
        adv.addView(excludeRegex)
        val minSize = number(mb(existing?.minSizeBytes), R.string.sorter_min_size, decimal = true)
        val maxSize = number(mb(existing?.maxSizeBytes), R.string.sorter_max_size, decimal = true)
        val maxAge = number(existing?.maxAgeDays?.toString() ?: "", R.string.sorter_max_age)
        adv.addView(minSize)
        adv.addView(maxSize)
        adv.addView(maxAge)
        val hidden = CheckBox(activity).apply {
            text = ctx.getString(R.string.sorter_include_hidden)
            isChecked = existing?.includeHidden ?: false
        }
        val mirror = CheckBox(activity).apply {
            text = ctx.getString(R.string.sorter_mirror)
            isChecked = existing?.mirror ?: false
        }
        adv.addView(hidden)
        adv.addView(mirror)
        val primaryRun = CheckBox(activity).apply {
            text = ctx.getString(R.string.sorter_primary_run)
            isChecked = existing?.primaryRun ?: false
        }
        adv.addView(primaryRun)

        actionSpinner.onItemSelectedListener = object : AdapterView.OnItemSelectedListener {
            override fun onItemSelected(parent: AdapterView<*>?, view: View?, position: Int, id: Long) {
                // A Delete rule has no destination, layout or conflict: its
                // files go to the trash and never replace anything there.
                val vis = if (acts[position] == SortRuleSpec.Act.DELETE) View.GONE else View.VISIBLE
                for (v in listOf(destLabel, destRow, layoutLabel, template, conflictLabel, conflict, mirror)) v.visibility = vis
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
                val extensions = if (chosenKinds.isEmpty()) SortRuleSpec.parseExtensions(exts.text.toString()) else emptyList()
                if (extensions == null) {
                    exts.error = ctx.getString(R.string.sorter_bad_extensions)
                    return@setOnClickListener
                }
                val sizes = listOf(minSize, maxSize).map { f -> f to parseMb(f.text.toString()) }
                sizes.firstOrNull { it.second == BAD }?.let {
                    showAdv(true)
                    it.first.error = ctx.getString(R.string.sorter_bad_size)
                    return@setOnClickListener
                }
                val days = listOf(minAge, maxAge).map { f -> f to f.text.toString().trim().let { t -> if (t.isEmpty()) null else t.toIntOrNull() ?: -1 } }
                days.firstOrNull { it.second == -1 }?.let {
                    if (it.first === maxAge) showAdv(true)
                    it.first.error = ctx.getString(R.string.sorter_bad_days)
                    return@setOnClickListener
                }
                val schedule = when (val k = schedKinds[schedSpinner.selectedItemPosition]) {
                    null -> null
                    SortSchedule.Kind.EVERY_HOURS -> {
                        val h = schedHours.text.toString().trim().toIntOrNull()
                        if (h == null || h !in 1..SortSchedule.MAX_HOURS) {
                            schedHours.error = ctx.getString(R.string.sorter_schedule_bad_hours, SortSchedule.MAX_HOURS)
                            return@setOnClickListener
                        }
                        SortSchedule(k, hours = h)
                    }
                    else -> {
                        val m = SortSchedule.parseClock(schedTime.text.toString())
                        if (m == null) {
                            schedTime.error = ctx.getString(R.string.sorter_schedule_bad_time)
                            return@setOnClickListener
                        }
                        val days = dayBoxes.indices.filter { dayBoxes[it].isChecked }.map { it + 1 }
                        if (k == SortSchedule.Kind.WEEKLY && days.isEmpty()) {
                            schedTime.error = ctx.getString(R.string.sorter_schedule_no_days)
                            return@setOnClickListener
                        }
                        SortSchedule(k, minute = m, days = if (k == SortSchedule.Kind.WEEKLY) days else emptyList())
                    }
                }
                val edited = SortRuleSpec(
                    id = existing?.id ?: SorterStore.nextId(ctx),
                    name = name.text.toString().trim(),
                    source = cleanPath(source.text.toString()),
                    recursive = recursive.isChecked,
                    action = acts[actionSpinner.selectedItemPosition],
                    dest = cleanPath(dest.text.toString()),
                    template = templates[template.selectedItemPosition],
                    extensions = extensions,
                    kinds = SortRuleSpec.KINDS.filter { it in chosenKinds },
                    conflict = SortRuleSpec.Conflict.values()[conflict.selectedItemPosition],
                    minAgeDays = days[0].second,
                    onArrival = onArrival.isChecked,
                    extraSources = extraFields.map { it.text.toString().trim() }.filter { it.isNotEmpty() }.map { cleanPath(it) },
                    namePatterns = SortPatterns.lines(namePatterns.text.toString()),
                    nameRegex = nameRegex.isChecked,
                    excludePatterns = SortPatterns.lines(excludePatterns.text.toString()),
                    excludeRegex = excludeRegex.isChecked,
                    minSizeBytes = sizes[0].second,
                    maxSizeBytes = sizes[1].second,
                    maxAgeDays = days[1].second,
                    includeHidden = hidden.isChecked,
                    mirror = mirror.isChecked,
                    primaryRun = primaryRun.isChecked,
                    schedule = schedule,
                )
                val rule = SortRuleSpec.forSave(edited, existing)
                val local = SortRuleSpec.localProblems(rule)
                if (local.isNotEmpty()) {
                    name.error = local.joinToString("\n")
                    return@setOnClickListener
                }
                fun store(rule: SortRuleSpec) {
                    // a new rule takes its id inside the serialized store (an
                    // import running meanwhile may have used the one shown)
                    if (existing == null) SorterStore.add(ctx, rule, uniqueName = false) else SorterStore.save(ctx, rule)
                    SorterService.sync(ctx)
                    if (rule.isDelete && !rule.enabled && existing?.isDelete != true) {
                        toast(ctx.getString(R.string.sorter_delete_starts_off))
                    }
                    dialog.dismiss()
                    showRules()
                }
                // A watched rule sorts what is ALREADY in its folder as soon as
                // it is saved (the catch-up at watch start): say how many first.
                fun commit() = confirmExisting(rule, onNow = { store(rule) }, onOff = { store(rule.copy(enabled = false)) })
                // Rust is the validator: ask it before saving; then warn (never
                // block) about other rules that may take the same files.
                Core.background {
                    val json = rule.toJson().toByteArray(Charsets.UTF_8)
                    val answer = runCatching { NativeBridge.nativeSortPlan(Core.ctx, json, trashBytes()) }.getOrNull()
                    val errors = answer?.let { MiniJson.arr(MiniJson.obj(MiniJson.parse(String(it, Charsets.UTF_8)))["errors"]) }
                    val warnings = if (errors.isNullOrEmpty() && answer != null) overlapsOf(rule) else emptyList()
                    Core.main {
                        if (answer == null) {
                            name.error = Core.lastError()
                        } else if (!errors.isNullOrEmpty()) {
                            name.error = errors.joinToString("\n") { MiniJson.str(it) }
                        } else if (warnings.isNotEmpty()) {
                            AlertDialog.Builder(activity)
                                .setTitle(R.string.sorter_overlap_title)
                                .setMessage(warnings.joinToString("\n\n"))
                                .setPositiveButton(R.string.sorter_save_anyway) { _, _ -> commit() }
                                .setNegativeButton(R.string.sorter_back_to_editor, null)
                                .show()
                        } else {
                            commit()
                        }
                    }
                }
            }
        }
        dialog.show()
    }

    private fun cleanPath(p: String) = p.trim().trimEnd('/').ifEmpty { "/" }

    /**
     * Background thread: the overlap warnings for saving [rule] next to the
     * other ENABLED rules (Rust decides, `fs_sort::overlaps`), one text each:
     * which rule and why.  Empty on any error (a warning never blocks).
     */
    private fun overlapsOf(rule: SortRuleSpec): List<String> {
        val others = SorterStore.rules(ctx).filter { it.enabled && it.id != rule.id }
        if (others.isEmpty()) return emptyList()
        val all = "[" + others.joinToString(",") { it.toJson() } + "]"
        val bytes = runCatching {
            NativeBridge.nativeSortOverlaps(rule.toJson().toByteArray(Charsets.UTF_8), all.toByteArray(Charsets.UTF_8))
        }.getOrNull() ?: return emptyList()
        return runCatching { MiniJson.arr(MiniJson.parse(String(bytes, Charsets.UTF_8))) }.getOrDefault(emptyList())
            .map { MiniJson.obj(it) }
            .map { w ->
                val head = ctx.getString(
                    when (MiniJson.str(w["kind"])) {
                        "feeds" -> R.string.sorter_overlap_feeds
                        "fed_by" -> R.string.sorter_overlap_fed_by
                        else -> if (w["certain"] == true) R.string.sorter_overlap_same else R.string.sorter_overlap_may
                    },
                    MiniJson.str(w["rule_name"]),
                )
                head + "\n" + MiniJson.str(w["why"])
            }
    }

    // ------------------------------------------------------------------
    // preview / run

    /**
     * A dry run in Rust that lists every planned file; its Run button runs
     * exactly that plan (files changed since are left out and counted).
     */
    fun preview(rule: SortRuleSpec, runAfter: Boolean = false) {
        toast(ctx.getString(R.string.sorter_planning))
        val journal = SorterStore.journal(ctx).absolutePath.toByteArray(Charsets.UTF_8)
        Core.background {
            val bytes = runCatching {
                NativeBridge.nativeSortPreview(Core.ctx, rule.toJson().toByteArray(Charsets.UTF_8), journal, trashBytes())
            }.getOrNull()
            val error = if (bytes == null) Core.lastError() else null
            val plan = bytes?.let { runCatching { MiniJson.obj(MiniJson.parse(String(it, Charsets.UTF_8))) }.getOrNull() }
            Core.main {
                if (activity.isFinishing) return@main
                if (plan == null) {
                    toast(error ?: ctx.getString(R.string.error_generic))
                    return@main
                }
                showPlan(rule, plan)
            }
        }
    }

    /** One preview row: `name  →  where (tag)`. */
    private fun planRow(rule: SortRuleSpec, item: Map<String, Any?>): String {
        val src = MiniJson.str(item["src"]).substringAfterLast('/')
        val dst = MiniJson.str(item["dst"]).let { d ->
            if (rule.isDelete) ".blazer-trash/" + d.substringAfter("/.blazer-trash/next/")
            else d.removePrefix(rule.dest).removePrefix("/")
        }
        val tag = when (MiniJson.str(item["outcome"])) {
            "skip" -> "  (skip)"
            "replace" -> "  (replace)"
            else -> ""
        }
        return "$src  →  $dst$tag"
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
        val planId = MiniJson.long(plan["plan_id"])
        val items = MiniJson.arr(plan["items"])
        val header = dev.blazer.files.ui.TextFonts.body(TextView(activity), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
            setPadding(dp(24), dp(8), dp(24), dp(8))
            text = buildString {
                append(ctx.getString(R.string.sorter_preview_count, total)).append(" · ")
                append(ctx.getString(R.string.sorter_plan_counts, proceed, rule.action.verb, replace, skip, rejected))
                val warnings = MiniJson.arr(plan["warnings"])
                if (warnings.isNotEmpty()) append("\n").append(warnings.size).append(" warnings")
            }
        }
        // Rows are formatted only when shown, so thousands stay fast.
        val adapter = object : BaseAdapter() {
            override fun getCount() = items.size
            override fun getItem(position: Int) = items[position]
            override fun getItemId(position: Int) = position.toLong()
            override fun getView(position: Int, convertView: View?, parent: ViewGroup): View {
                val v = (convertView as? TextView) ?: dev.blazer.files.ui.TextFonts.body(TextView(activity), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
                    setPadding(dp(24), dp(4), dp(24), dp(4))
                    textSize = 13f
                }
                v.text = planRow(rule, MiniJson.obj(items[position]))
                return v
            }
        }
        val content = LinearLayout(activity).apply {
            orientation = LinearLayout.VERTICAL
            addView(header)
            if (items.isNotEmpty()) {
                // Phone check 2026-12-16: a row is ~44dp with the app font; 26dp cut a 3-row list to 2.
                val rowsHeight = dp(46) * items.size + dp(8)
                val cap = (activity.resources.displayMetrics.heightPixels * 0.55).toInt()
                addView(
                    ListView(activity).apply {
                        this.adapter = adapter
                        isFastScrollEnabled = items.size > 200
                    },
                    LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, minOf(rowsHeight, cap)),
                )
            }
        }
        val builder = AlertDialog.Builder(activity)
            .setTitle(ctx.getString(R.string.sorter_preview_title, rule.name))
            .setView(content)
            .setNegativeButton(R.string.action_cancel, null)
        if (proceed + replace > 0 && rule.enabled && planId > 0) {
            builder.setPositiveButton(R.string.sorter_run) { _, _ -> runPreview(rule, planId) }
        }
        builder.show()
    }

    /**
     * Runs the previewed plan [planId] as it was shown.  Rust compares the
     * previewed rule with the rule as STORED now (not this dialog's copy): if
     * it was edited, turned off or deleted since the preview, nothing runs.
     */
    private fun runPreview(rule: SortRuleSpec, planId: Long) {
        val journal = SorterStore.journal(ctx).absolutePath.toByteArray(Charsets.UTF_8)
        Core.background {
            val stored = SorterStore.rules(ctx).firstOrNull { it.id == rule.id }
            val refusal = when {
                stored == null -> ctx.getString(R.string.sorter_deleted)
                !stored.enabled -> ctx.getString(R.string.sorter_is_off)
                else -> null
            }
            if (refusal != null) {
                Core.main { toast(ctx.getString(R.string.sorter_preview_gone, refusal)) }
                return@background
            }
            val bytes = runCatching {
                NativeBridge.nativeSortRunPreview(Core.ctx, planId, stored!!.toJson().toByteArray(Charsets.UTF_8), journal)
            }.getOrNull()
            val error = if (bytes == null) Core.lastError() else null
            // S2: the rule is running (a background run): said as it is, the preview stays
            val busy = bytes == null && Core.lastErrorCode() == ERROR_BUSY
            val r = bytes?.let { runCatching { MiniJson.obj(MiniJson.parse(String(it, Charsets.UTF_8))) }.getOrNull() }
            Core.main {
                if (r == null) {
                    toast(
                        if (busy) error ?: ctx.getString(R.string.error_generic)
                        else ctx.getString(R.string.sorter_preview_gone, error ?: ctx.getString(R.string.error_generic))
                    )
                    return@main
                }
                val job = MiniJson.long(r["job"])
                val stale = MiniJson.long(r["stale_count"])
                if (stale > 0) toast(ctx.getString(R.string.sorter_stale, stale))
                if (job == 0L) {
                    if (stale == 0L) toast(ctx.getString(R.string.sorter_nothing_to_do))
                } else {
                    val target = if (rule.isDelete) rule.source else rule.dest
                    Transfers.adopt(activity, job, JobSnapshot.JOB_RUN_PLAN, PathBytes.of(target))
                    showProgress()
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // history / undo

    /** The run list; [focusRun] (from a run's notification) is marked and scrolled to. */
    fun showHistory(focusRun: Long = 0L) {
        if (focusRun != 0L) focus = focusRun
        val journal = SorterStore.journal(ctx).absolutePath.toByteArray(Charsets.UTF_8)
        Core.background {
            SorterStore.prune(ctx)
            val bytes = NativeBridge.nativeSortHistory(journal)
            val runs = bytes?.let { MiniJson.arr(MiniJson.parse(String(it, Charsets.UTF_8))) }.orEmpty()
                .map { MiniJson.obj(it) }
            // S3: a scheduled run that could not start is never silent
            val failed = SorterSchedules.failures(ctx).map { (at, rule, why) ->
                ctx.getString(R.string.sorter_history_sched_failed, Format.dateExact(at * 1_000_000L), rule.ifEmpty { "schedule" }, why)
            }
            // item 2 (review 5): files left in the trash are counted up front
            val keptTotal = keptCount(runs)
            Core.main {
                if (activity.isFinishing) return@main
                val builder = AlertDialog.Builder(activity)
                if (keptTotal > 0) {
                    builder.setTitle(ctx.resources.getQuantityString(R.plurals.sorter_history_kept_count, keptTotal, keptTotal))
                } else {
                    builder.setTitle(R.string.sorter_history)
                }
                if (runs.isEmpty() && failed.isEmpty()) {
                    builder.setMessage(R.string.sorter_history_empty)
                } else {
                    val labels = failed + runs.map { r ->
                        val id = MiniJson.long(r["run_id"])
                        val done = MiniJson.long(r["done"])
                        val undone = MiniJson.long(r["undone"])
                        val failed = MiniJson.long(r["failed"])
                        buildString {
                            if (id == focus) append("▶ ")
                            // said up front: Undo cannot bring these back
                            val gone = MiniJson.long(r["kept_gone"])
                            if (gone > 0) append("⚠ ").append(ctx.getString(R.string.sorter_history_kept_gone, gone)).append("\n")
                            append(MiniJson.str(r["rule_name"]).ifEmpty { "run" })
                            append(" · ").append(Format.dateExact(id * 1_000_000L))
                            val op = MiniJson.str(r["op"]).let { if (it == "trash") "to trash" else it.ifEmpty { "done" } }
                            append("\n").append(done).append(' ').append(op)
                            val replaced = MiniJson.long(r["replaced"])
                            if (replaced > 0) append(" · ").append(ctx.getString(R.string.sorter_history_replaced, replaced))
                            if (failed > 0) append(" · ").append(failed).append(" failed")
                            val aside = MiniJson.long(r["kept_aside"])
                            if (aside > 0) append(" · ").append(ctx.getString(R.string.sorter_history_kept_aside, aside))
                            val held = MiniJson.long(r["held"])
                            if (held > 0) append(" · ").append(ctx.getString(R.string.sorter_history_held, held))
                            if (undone > 0) append(" · undone ").append(undone)
                        }
                    }
                    builder.setItems(labels.toTypedArray()) { _, which ->
                        when {
                            which < failed.size -> clearScheduleFailures()
                            keptFilesOf(runs[which - failed.size]).isNotEmpty() -> showKept(runs[which - failed.size])
                            else -> confirmUndo(runs[which - failed.size])
                        }
                    }
                }
                builder.setNeutralButton(R.string.sorter_trash) { _, _ -> showTrash() }
                builder.setNegativeButton(R.string.action_cancel) { _, _ -> onClose?.invoke() ?: showRules() }
                builder.setOnCancelListener { onClose?.invoke() }
                val dialog = builder.show()
                val at = runs.indexOfFirst { MiniJson.long(it["run_id"]) == focus }
                if (at >= 0) dialog.listView?.setSelection(at + failed.size)
            }
        }
    }

    /** Null = the source volume's own `.blazer-trash` (chosen in Rust). */
    private fun trashBytes(): ByteArray? = null

    /**
     * A run that left files in the trash (kept aside for an item that did
     * not complete, their name taken): each file with Restore / Delete, and
     * the run's Undo below them.
     */
    private fun showKept(run: Map<String, Any?>) {
        val files = keptFilesOf(run)
        val labels = files.map { f ->
            ctx.getString(R.string.sorter_kept_item, f.name, f.why ?: ctx.getString(R.string.sorter_kept_why_unknown))
        } + ctx.getString(R.string.sorter_kept_undo_item)
        AlertDialog.Builder(activity)
            .setTitle(MiniJson.str(run["rule_name"]).ifEmpty { "run" } + " · " + Format.dateExact(MiniJson.long(run["run_id"]) * 1_000_000L))
            .setItems(labels.toTypedArray()) { _, which ->
                if (which < files.size) keptActions(files[which]) else confirmUndo(run)
            }
            .setNegativeButton(R.string.action_cancel) { _, _ -> showHistory() }
            .setOnCancelListener { showHistory() }
            .show()
    }

    private fun keptActions(f: KeptFile) {
        AlertDialog.Builder(activity)
            .setTitle(f.name)
            .setMessage(ctx.getString(R.string.sorter_kept_info, f.kept, f.dst, f.why ?: ctx.getString(R.string.sorter_kept_why_unknown)))
            .setPositiveButton(R.string.sorter_kept_restore) { _, _ -> restoreKept(f, null) }
            .setNeutralButton(R.string.sorter_kept_delete) { _, _ ->
                AlertDialog.Builder(activity)
                    .setMessage(ctx.getString(R.string.sorter_kept_delete_confirm, f.name))
                    .setPositiveButton(R.string.sorter_kept_delete) { _, _ -> keptAction(f, 2, null) }
                    .setNegativeButton(R.string.action_cancel) { _, _ -> showHistory() }
                    .show()
            }
            .setNegativeButton(R.string.action_cancel) { _, _ -> showHistory() }
            .show()
    }

    /** Restore never replaces: a taken name offers "Restore as name (1)". */
    private fun restoreKept(f: KeptFile, asName: String?) = keptAction(f, 1, asName)

    private fun keptAction(f: KeptFile, action: Int, asName: String?) {
        val journal = SorterStore.journal(ctx).absolutePath.toByteArray(Charsets.UTF_8)
        Core.background {
            val bytes = NativeBridge.nativeSortKept(
                journal, action, f.runId, f.kept.toByteArray(Charsets.UTF_8), asName?.toByteArray(Charsets.UTF_8),
            )
            val error = if (bytes == null) Core.lastError() else null
            val r = bytes?.let { runCatching { MiniJson.obj(MiniJson.parse(String(it, Charsets.UTF_8))) }.getOrNull() }
            Core.main {
                if (activity.isFinishing) return@main
                when {
                    r == null -> {
                        toast(error ?: ctx.getString(R.string.error_generic))
                        showHistory()
                    }
                    r["taken"] == true -> {
                        val suggest = MiniJson.str(r["suggest"])
                        AlertDialog.Builder(activity)
                            .setMessage(ctx.getString(R.string.sorter_kept_taken, asName ?: f.name, suggest))
                            .setPositiveButton(ctx.getString(R.string.sorter_kept_restore_as, suggest)) { _, _ -> restoreKept(f, suggest) }
                            .setNegativeButton(R.string.action_cancel) { _, _ -> showHistory() }
                            .show()
                    }
                    r.containsKey("restored") -> {
                        toast(ctx.getString(R.string.sorter_kept_restored, MiniJson.str(r["restored"])))
                        showHistory()
                    }
                    else -> {
                        toast(ctx.getString(R.string.sorter_kept_deleted))
                        showHistory()
                    }
                }
            }
        }
    }

    /** Tapping a "scheduled run could not start" note offers to clear the notes. */
    private fun clearScheduleFailures() {
        AlertDialog.Builder(activity)
            .setMessage(R.string.sorter_history_sched_failed_clear)
            .setPositiveButton(R.string.action_ok) { _, _ ->
                SorterSchedules.clearFailures(ctx)
                showHistory()
            }
            .setNegativeButton(R.string.action_cancel) { _, _ -> showHistory() }
            .show()
    }

    /** The trash's size, and Empty trash (asks first; runs in it can no longer be undone). */
    private fun showTrash() {
        Core.background {
            val usage = SorterStore.trash(ctx, 0)
            val files = MiniJson.long(usage?.get("files")).toInt()
            val bytes = MiniJson.long(usage?.get("bytes"))
            Core.main {
                if (activity.isFinishing) return@main
                val b = AlertDialog.Builder(activity)
                    .setTitle(R.string.sorter_trash)
                    .setMessage(ctx.getString(R.string.sorter_trash_info, files, Format.size(bytes)))
                    .setNegativeButton(R.string.action_cancel) { _, _ -> showHistory() }
                if (files > 0) {
                    b.setPositiveButton(R.string.sorter_trash_empty) { _, _ ->
                        AlertDialog.Builder(activity)
                            .setTitle(R.string.sorter_trash_empty)
                            .setMessage(ctx.getString(R.string.sorter_trash_empty_message, files))
                            .setPositiveButton(R.string.sorter_trash_empty) { _, _ ->
                                Core.background {
                                    val ok = SorterStore.trash(ctx, 1)?.let { MiniJson.long(it["files"]) == 0L } ?: false
                                    Core.main {
                                        toast(if (ok) ctx.getString(R.string.sorter_trash_emptied) else ctx.getString(R.string.error_generic))
                                    }
                                }
                            }
                            .setNegativeButton(R.string.action_cancel, null)
                            .show()
                    }
                }
                b.show()
            }
        }
    }

    private fun confirmUndo(run: Map<String, Any?>) {
        val id = MiniJson.long(run["run_id"])
        val done = MiniJson.long(run["done"])
        val undone = MiniJson.long(run["undone"])
        if (done == 0L || undone >= done) {
            toast(ctx.getString(R.string.sorter_nothing_to_undo))
            showHistory()
            return
        }
        val gone = MiniJson.long(run["kept_gone"])
        val message = ctx.getString(R.string.sorter_undo_message, done - undone, MiniJson.str(run["rule_name"])) +
            (if (gone > 0) "\n\n" + ctx.getString(R.string.sorter_undo_kept_gone, gone) else "")
        val dialog = AlertDialog.Builder(activity)
            .setTitle(R.string.sorter_undo)
            .setMessage(message)
            .setPositiveButton(R.string.sorter_undo) { _, _ -> undo(id) }
            .setNegativeButton(R.string.action_cancel) { _, _ -> showHistory() }
            .setOnCancelListener { showHistory() }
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
                val text = buildString {
                    append(
                        ctx.getString(
                            R.string.sorter_undo_report,
                            MiniJson.long(r["restored"]),
                            MiniJson.long(r["deleted_copies"]),
                            MiniJson.long(r["modified"]),
                            MiniJson.long(r["failed"]),
                        )
                    )
                    val back = MiniJson.long(r["restored_replaced"])
                    val lost = MiniJson.long(r["lost_overwrites"])
                    if (back > 0) append("\n").append(ctx.getString(R.string.sorter_undo_replaced_back, back))
                    if (lost > 0) append("\n").append(ctx.getString(R.string.sorter_undo_replaced_lost, lost))
                }
                AlertDialog.Builder(activity)
                    .setTitle(R.string.sorter_undo)
                    .setMessage(text)
                    .setPositiveButton(R.string.action_ok) { _, _ -> showHistory() }
                    .show()
                (activity as? PaneActivity)?.refreshPanes()
            }
        }
    }

    /** The run the History marks (from a notification), kept while this screen lives. */
    private var focus = 0L

    companion object {
        /** The rule deleted last in this process (session), for "Undo delete". */
        @Volatile
        var lastDeleted: SortRuleSpec? = null

        private const val DOWNLOAD = "/storage/emulated/0/Download"

        /** Marks a size field that is not a number. */
        const val BAD = -1L

        /** `FsErrorKind::Busy`'s code: the rule's run is going (one run per rule). */
        const val ERROR_BUSY = 23

        /** Bytes as MB text, exact (1 MB = 1,048,576 bytes); empty for null. */
        fun mb(bytes: Long?): String = bytes?.let {
            BigDecimal(it).divide(BigDecimal(MB)).stripTrailingZeros().toPlainString()
        } ?: ""

        /** MB text as bytes: null when empty, [BAD] when not a non-negative number. */
        fun parseMb(text: String): Long? {
            val t = text.trim().replace(',', '.')
            if (t.isEmpty()) return null
            val v = runCatching { BigDecimal(t) }.getOrNull() ?: return BAD
            if (v.signum() < 0) return BAD
            return v.multiply(BigDecimal(MB)).setScale(0, RoundingMode.HALF_UP).toLong()
        }

        private const val MB = 1_048_576L

        /** One file a run left in the trash (`fs_sort::KeptFile`, a run's `kept_files`). */
        data class KeptFile(val runId: Long, val kept: String, val dst: String, val why: String?) {
            val name: String get() = kept.substringAfterLast('/')
        }

        /** The files [run] (a history JSON object) left in the trash. */
        fun keptFilesOf(run: Map<String, Any?>): List<KeptFile> = MiniJson.arr(run["kept_files"]).map {
            val o = MiniJson.obj(it)
            KeptFile(MiniJson.long(o["run_id"]), MiniJson.str(o["kept"]), MiniJson.str(o["dst"]), o["why"] as? String)
        }

        /** History's header count: every file still left in the trash, all runs. */
        fun keptCount(runs: List<Map<String, Any?>>): Int = runs.sumOf { keptFilesOf(it).size }
    }
}

/**
 * The sorter's History on its own, opened from a run's notification
 * ([SorterService]) at that run ([EXTRA_RUN] is marked and scrolled to); Undo
 * works as in the browser.  Closing the History closes this screen.
 */
class SorterHistoryActivity : BlazerActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val run = intent.getLongExtra(EXTRA_RUN, 0L)
        SorterUi(this, activeFolder = { null }, otherFolder = { null }, showProgress = {}, onClose = { finish() })
            .showHistory(focusRun = run)
    }

    companion object {
        const val EXTRA_RUN = "dev.blazer.files.sorter.RUN"
    }
}
