package dev.blazer.files.ui

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Intent
import android.os.Build
import android.os.Bundle
import android.view.Gravity
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.LinearLayout
import android.widget.ScrollView
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AlertDialog
import androidx.appcompat.widget.Toolbar
import dev.blazer.files.BuildConfig
import dev.blazer.files.Core
import dev.blazer.files.R
import dev.blazer.files.host.HostRegistry
import dev.blazer.files.logic.FolderSorts
import dev.blazer.files.logic.RowOrder
import dev.blazer.files.logic.SavedLocations
import dev.blazer.files.logic.SettingsRules

/**
 * The Settings page (round 5): collects what the ⋮ menu offers in single
 * dialogs and adds the missing settings.  Browser only — the ⋮ entry is
 * removed in the picker and the activity is not exported.
 *
 * Every row: label, one line of what it changes, the current value on the
 * right; a change is written at once to the same [Prefs] keys the menu uses
 * and [Prefs.touch]ed, so an open browser applies it when it resumes
 * ([PaneActivity.applySettings], [PaneFragment.applySettings]).
 *
 * The look is the browser's own: the window theme (Glass = translucent over
 * the wallpaper), the pane surface, the strip's hairlines, the theme's text
 * and icon colours, the row sizes of [Prefs].  No cards, no new colours.
 */
class SettingsActivity : BlazerActivity() {

    private lateinit var content: LinearLayout
    private lateinit var scroll: ScrollView

    /** Root rows the browser offered, plus provider roots found off the main thread. */
    private var rootItems: List<RootRowSettings.Item> = RootRowSettings.catalog

    /** Strip items read from the strip layout itself. */
    private var stripItems: List<StripItems.Item> = emptyList()

    /** (rules on, rules total), null while reading. */
    private var sorterCounts: Pair<Int, Int>? = null

    private var destroyed = false

    /** Dialogs this page opened: dismissed with it, so none leaks its window. */
    private val dialogs = ArrayList<android.app.Dialog>()

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(themeColor(R.attr.twigBg))
        }
        val toolbar = Toolbar(this).apply {
            setBackgroundColor(themeColor(R.attr.twigToolbar))
            minimumHeight = actionBarHeight()
        }
        root.addView(toolbar, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, actionBarHeight()))
        scroll = ScrollView(this).apply {
            setBackgroundColor(themeColor(R.attr.twigSurface))
            isFillViewport = true
        }
        content = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setPadding(0, 0, 0, dp(24))
        }
        scroll.addView(content)
        root.addView(scroll, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
        setContentView(root)
        applyEdgeToEdge(root)
        setSupportActionBar(toolbar)
        supportActionBar?.setDisplayHomeAsUpEnabled(true)
        supportActionBar?.title = getString(R.string.set_page_title)

        stripItems = readStripItems()
        render()
        loadInBackground()
    }

    override fun onSupportNavigateUp(): Boolean {
        finish()
        return true
    }

    override fun onDestroy() {
        destroyed = true
        for (d in dialogs.toList()) if (d.isShowing) d.dismiss()
        dialogs.clear()
        super.onDestroy()
    }

    /**
     * Rotation does not recreate the page (manifest configChanges, as
     * PaneActivity): an open dialog stays, the rows re-lay for the new width.
     */
    override fun onConfigurationChanged(newConfig: android.content.res.Configuration) {
        super.onConfigurationChanged(newConfig)
        render()
    }

    private fun track(dialog: android.app.Dialog) {
        dialogs.add(dialog)
        dialog.setOnDismissListener { dialogs.remove(dialog) }
    }

    /** Provider roots and the sorter's rules: both read off the main thread. */
    private fun loadInBackground() {
        val app = applicationContext
        Core.io {
            val hosts = runCatching { HostRegistry.roots(app) }.getOrDefault(emptyList())
            val rules = runCatching { SorterStore.rules(app) }.getOrDefault(emptyList())
            val counts = rules.count { it.enabled } to rules.size
            Core.main {
                if (destroyed) return@main
                val known = rootItems.mapTo(HashSet()) { it.key }
                val extra = hosts.mapNotNull { h ->
                    val k = RootRowSettings.keyOf(h) ?: return@mapNotNull null
                    if (k in known) null else RootRowSettings.Item(k, h.label, h.subtitle)
                }
                if (rootItems.isNotEmpty()) rootItems = rootItems + extra
                sorterCounts = counts
                render()
            }
        }
    }

    /** The strip's items, inflated from its own layout (a new button appears by itself). */
    private fun readStripItems(): List<StripItems.Item> {
        val strip = LayoutInflater.from(this).inflate(R.layout.action_strip, null, false)
        val grid = strip.findViewById<ViewGroup>(R.id.strip_grid) ?: return emptyList()
        return StripItems.items(grid)
    }

    // ------------------------------------------------------------------
    // building the page

    /** Rebuilds the whole page (it is short), keeping the scroll position. */
    private fun render() {
        val y = scroll.scrollY
        content.removeAllViews()
        viewSection()
        panesSection()
        rootsSection()
        stripSection()
        behaviourSection()
        sorterSection()
        networkSection()
        aboutSection()
        scroll.post { scroll.scrollTo(0, y) }
    }

    override fun onFontsChanged() {
        render()
    }

    private fun changed() {
        prefs.touch()
        render()
    }

    private fun viewSection() {
        section(R.string.set_sec_view)
        val scales = SettingsOptions.scaleLabels(this)
        choiceRow(getString(R.string.settings_row_height), getString(R.string.set_row_height_desc), scales, prefs.rowHeight) {
            prefs.rowHeight = it
        }
        choiceRow(getString(R.string.settings_text_size), getString(R.string.set_text_size_desc), scales, prefs.textSize) {
            prefs.textSize = it
        }
        choiceRow(getString(R.string.set_tile_size), getString(R.string.set_tile_size_desc), scales, prefs.gridTileSize) {
            prefs.gridTileSize = it
        }
        val themeLabels = SettingsOptions.themeLabels(this, blurActive)
        val themeIndex = SettingsOptions.themeStyles.indexOf(dev.blazer.files.logic.GlassPalette.styleOf(prefs.theme))
            .coerceAtLeast(0)
        row(getString(R.string.theme_title), getString(R.string.set_theme_desc), SettingsOptions.themeName(this, prefs.theme)) {
            choose(getString(R.string.theme_title), themeLabels, themeIndex) { which ->
                prefs.theme = dev.blazer.files.logic.GlassPalette.prefOf(SettingsOptions.themeStyles[which])
                BlazerActivity.applyNightMode(prefs.theme)
                prefs.touch()
                recreate()
            }
        }
        choiceRow(getString(R.string.theme_holo), getString(R.string.set_holo_desc), SettingsOptions.holoLabels(this), prefs.holoMode) {
            prefs.holoMode = it
        }
        switchRow(getString(R.string.set_counts), getString(R.string.set_counts_desc), prefs.folderCounts) {
            prefs.folderCounts = it
        }
        choiceRow(getString(R.string.set_date), getString(R.string.set_date_desc), SettingsOptions.dateLabels(this), prefs.dateStyle) {
            prefs.dateStyle = it
        }
        val sizes = arrayOf(getString(R.string.set_size_binary), getString(R.string.set_size_decimal))
        choiceRow(getString(R.string.set_size), getString(R.string.set_size_desc), sizes, if (prefs.decimalSizes) 1 else 0) {
            prefs.decimalSizes = it == 1
        }
        val hiddenValue = getString(if (prefs.showHidden) R.string.set_shown else R.string.set_hidden)
        row(getString(R.string.set_hidden_now), getString(R.string.set_hidden_now_desc), hiddenValue) {
            prefs.showHidden = !prefs.showHidden
            changed()
        }
        choiceRow(
            getString(R.string.set_hidden_start),
            getString(R.string.set_hidden_start_desc),
            SettingsOptions.hiddenStartLabels(this),
            prefs.hiddenAtStart,
        ) { prefs.hiddenAtStart = it }
    }

    private fun panesSection() {
        section(R.string.set_sec_panes)
        choiceRow(getString(R.string.set_pane_mode), getString(R.string.set_pane_mode_desc), SettingsOptions.paneModeLabels(this), prefs.paneMode) {
            prefs.paneMode = it
        }
        val bar = arrayOf(getString(R.string.set_path_top), getString(R.string.set_path_bottom))
        choiceRow(getString(R.string.set_path_bar), getString(R.string.set_path_bar_desc), bar, if (prefs.pathBarBottom) 1 else 0) {
            prefs.pathBarBottom = it == 1
        }
    }

    private fun rootsSection() {
        section(R.string.set_sec_roots)
        note(getString(R.string.set_roots_desc))
        if (rootItems.isEmpty()) {
            note(getString(R.string.set_roots_empty))
            return
        }
        val present = rootItems.map { it.key }
        orderList(
            present,
            label = { key ->
                val item = rootItems.first { it.key == key }
                item.label to rootSubtitle(item)
            },
            read = { prefs.rootRowOrder },
            write = { prefs.rootRowOrder = it },
            allHiddenNote = getString(R.string.set_roots_all_hidden),
        )
    }

    /** A network place's row shows its live state, like the browser's root row. */
    private fun rootSubtitle(item: RootRowSettings.Item): String? {
        if (item.key.startsWith("net:")) {
            val id = item.key.removePrefix("net:").toIntOrNull()
            val place = NetSession.place(id) ?: return item.subtitle
            return NetSession.status(place.id).label()
        }
        return item.subtitle
    }

    private fun stripSection() {
        section(R.string.set_sec_strip)
        note(getString(R.string.set_strip_desc))
        if (stripItems.isEmpty()) return
        val present = stripItems.map { it.key }
        orderList(
            present,
            label = { key -> (stripItems.first { it.key == key }.label) to null },
            read = { prefs.stripOrder },
            write = { prefs.stripOrder = it },
            allHiddenNote = null,
        )
    }

    private fun behaviourSection() {
        section(R.string.set_sec_behaviour)
        note(getString(R.string.set_delete_confirm_note))
        val tap = arrayOf(getString(R.string.set_tap_open), getString(R.string.set_tap_tick))
        choiceRow(getString(R.string.set_tap), getString(R.string.set_tap_desc), tap, if (prefs.fileTapTicks) 1 else 0) {
            prefs.fileTapTicks = it == 1
        }
        choiceRow(getString(R.string.set_sort), getString(R.string.set_sort_desc), SettingsOptions.sortKeyLabels(this), prefs.sortKey) {
            prefs.sortKey = it
        }
        val dir = arrayOf(getString(R.string.set_sort_up), getString(R.string.set_sort_down))
        choiceRow(getString(R.string.set_sort_dir), getString(R.string.set_sort_dir_desc), dir, if (prefs.sortReverse) 1 else 0) {
            prefs.sortReverse = it == 1
        }
        val folderSorts = FolderSorts.decode(prefs.folderSorts).size
        row(getString(R.string.set_forget_sorts, folderSorts), getString(R.string.set_forget_sorts_desc), null,
            enabled = folderSorts > 0) {
            prefs.folderSorts = ""
            toast(getString(R.string.set_forgot_sorts))
            changed()
        }
        switchRow(getString(R.string.set_recent), getString(R.string.set_recent_desc), prefs.recentOn) {
            prefs.recentOn = it
        }
        val recent = SavedLocations.decodeList(prefs.recentLocations).size
        row(getString(R.string.set_recent_clear, recent), getString(R.string.set_recent_clear_desc), null, enabled = recent > 0) {
            prefs.recentLocations = ""
            toast(getString(R.string.set_recent_cleared))
            changed()
        }
        val favs = SavedLocations.decodeList(prefs.favourites).size
        row(getString(R.string.set_fav_clear, favs), getString(R.string.set_fav_clear_desc), null, enabled = favs > 0, danger = true) {
            val dialog = AlertDialog.Builder(this)
                .setTitle(getString(R.string.set_fav_clear, favs))
                .setMessage(getString(R.string.set_fav_clear_confirm, favs))
                .setPositiveButton(R.string.recent_clear) { _, _ ->
                    prefs.favourites = ""
                    toast(getString(R.string.set_fav_cleared))
                    changed()
                }
                .setNegativeButton(R.string.action_cancel, null)
                .create()
            dialog.setOnShowListener {
                dialog.getButton(AlertDialog.BUTTON_POSITIVE).setTextColor(themeColor(R.attr.blazerDanger))
            }
            track(dialog)
            dialog.show()
        }
    }

    private fun sorterSection() {
        section(R.string.set_sec_sorter)
        val counts = sorterCounts
        val state = if (counts == null) {
            getString(R.string.set_sorter_loading)
        } else {
            getString(
                R.string.set_sorter_state,
                getString(if (SorterService.instance != null) R.string.set_sorter_running else R.string.set_sorter_stopped),
                counts.first,
                counts.second,
            )
        }
        row(getString(R.string.set_sorter_open), state, "›") {
            // The same rule screen as ⋮ → Sorter; no pane here, so no folder is suggested.
            SorterUi(this, activeFolder = { null }, otherFolder = { null }, showProgress = {}).showRules()
        }
    }

    private fun networkSection() {
        section(R.string.set_sec_network)
        row(getString(R.string.set_add_place), getString(R.string.set_add_place_desc), "›") {
            setResult(RESULT_OK, Intent().putExtra(EXTRA_ACTION, ACTION_ADD_PLACE))
            finish()
        }
        val places = NetSession.places
        if (places.isEmpty()) {
            note(getString(R.string.set_no_places))
            return
        }
        for (place in places) {
            row(place.label, place.subtitle, NetSession.status(place.id).label(), onClick = null)
        }
    }

    private fun aboutSection() {
        section(R.string.set_sec_about)
        val version = getString(R.string.set_version_value, BuildConfig.VERSION_NAME, BuildConfig.VERSION_CODE)
        row(getString(R.string.set_version), null, version, onClick = null)
        row(getString(R.string.set_commit), null, getString(R.string.set_commit_none), onClick = null)
        row(getString(R.string.set_install), null, installText(), onClick = null)
        row(getString(R.string.set_copy_debug), getString(R.string.set_copy_debug_desc), null) { copyDebugInfo() }
    }

    private fun installText(): String = getString(
        when (SettingsRules.installSource(applicationInfo.flags)) {
            SettingsRules.InstallSource.ROM -> R.string.set_install_rom
            SettingsRules.InstallSource.ROM_UPDATED -> R.string.set_install_rom_updated
            SettingsRules.InstallSource.DATA -> R.string.set_install_data
        }
    )

    private fun copyDebugInfo() {
        val stripHidden = RowOrder.decode(prefs.stripOrder).count { !it.shown }
        val rootsHidden = RowOrder.decode(prefs.rootRowOrder).count { !it.shown }
        val lines = listOf(
            "app" to "${BuildConfig.VERSION_NAME} (${BuildConfig.VERSION_CODE}) ${BuildConfig.FLAVOR} ${BuildConfig.BUILD_TYPE}",
            "install" to SettingsRules.installSource(applicationInfo.flags).name.lowercase(),
            "core abi" to runCatching { Core.abiVersion.toString() }.getOrDefault("?"),
            "device" to "${Build.MANUFACTURER} ${Build.MODEL}",
            "android" to "${Build.VERSION.RELEASE} (sdk ${Build.VERSION.SDK_INT})",
            "theme" to dev.blazer.files.logic.GlassPalette.styleOf(prefs.theme).name.lowercase() + if (blurActive) " blur" else "",
            "rows" to "height ${prefs.rowHeight} text ${prefs.textSize} holo ${prefs.holoMode}",
            "date" to dev.blazer.files.logic.DisplayFormats.DateStyle.of(prefs.dateStyle).name.lowercase(),
            "sizes" to if (prefs.decimalSizes) "decimal" else "binary",
            "hidden" to "now ${prefs.showHidden} start ${prefs.hiddenAtStart}",
            "panes" to "mode ${prefs.paneMode} pathbar ${if (prefs.pathBarBottom) "bottom" else "top"}",
            "sort" to "key ${prefs.sortKey} reverse ${prefs.sortReverse} per-folder ${FolderSorts.decode(prefs.folderSorts).size}",
            "tap" to if (prefs.fileTapTicks) "ticks" else "opens",
            "counts" to prefs.folderCounts.toString(),
            "recent" to prefs.recentOn.toString(),
            "favourites" to SavedLocations.decodeList(prefs.favourites).size.toString(),
            "places" to NetSession.places.size.toString(),
            "root rows hidden" to rootsHidden.toString(),
            "strip items hidden" to stripHidden.toString(),
            "sorter rules" to (sorterCounts?.let { "${it.first} on of ${it.second}" } ?: "?"),
            "fonts (Lawnchair)" to LawnchairTypefaces.summary.joinToString("; ").ifEmpty { "not read yet" },
        )
        val text = SettingsRules.debugInfo(lines)
        getSystemService(ClipboardManager::class.java)
            ?.setPrimaryClip(ClipData.newPlainText(getString(R.string.set_copy_debug), text))
        toast(getString(R.string.set_copied))
    }

    // ------------------------------------------------------------------
    // order lists (root rows, strip items)

    /**
     * One line per present key: label, its state; tap toggles shown/hidden,
     * ▲ / ▼ move it; then "Reset to default".
     */
    private fun orderList(
        present: List<String>,
        label: (String) -> Pair<String, String?>,
        read: () -> String,
        write: (String) -> Unit,
        allHiddenNote: String?,
    ) {
        val stored = RowOrder.decode(read())
        val arranged = RowOrder.arranged(stored, present)
        if (allHiddenNote != null && RowOrder.allHidden(stored, present)) note(allHiddenNote)
        for ((i, entry) in arranged.withIndex()) {
            val (title, sub) = label(entry.key)
            val line = row(
                title,
                sub,
                getString(if (entry.shown) R.string.set_shown else R.string.set_hidden),
            ) {
                write(RowOrder.encode(RowOrder.setShown(RowOrder.decode(read()), present, entry.key, !entry.shown)))
                changed()
            }
            if (!entry.shown) line.alpha = 0.6f
            line.addView(arrow(R.string.set_up, R.string.set_move_up, i > 0) {
                write(RowOrder.encode(RowOrder.move(RowOrder.decode(read()), present, entry.key, up = true)))
                changed()
            })
            line.addView(arrow(R.string.set_down, R.string.set_move_down, i < arranged.lastIndex) {
                write(RowOrder.encode(RowOrder.move(RowOrder.decode(read()), present, entry.key, up = false)))
                changed()
            })
        }
        row(getString(R.string.set_reset), getString(R.string.set_reset_desc), null, enabled = read().isNotEmpty()) {
            write("")
            changed()
        }
    }

    private fun arrow(textRes: Int, descRes: Int, enabled: Boolean, onClick: () -> Unit): View =
        dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.SETTINGS_TEXT).apply {
            text = getString(textRes)
            contentDescription = getString(descRes)
            textSize = prefs.nameSp
            gravity = Gravity.CENTER
            setTextColor(themeColor(R.attr.blazerIcon))
            minWidth = dp(40)
            setPadding(dp(6), dp(8), dp(6), dp(8))
            isEnabled = enabled
            alpha = if (enabled) 1f else 0.25f
            background = selectableBackground()
            if (enabled) setOnClickListener { onClick() }
        }

    // ------------------------------------------------------------------
    // rows

    private fun section(titleRes: Int) {
        content.addView(dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.SETTINGS_TEXT).apply {
            text = getString(titleRes)
            textSize = 12f
            setTextColor(themeColor(R.attr.blazerIcon))
            setPadding(dp(16), dp(18), dp(16), dp(4))
        })
        hairline()
    }

    private fun note(text: String) {
        content.addView(dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.SETTINGS_TEXT).apply {
            this.text = text
            textSize = prefs.metaSp
            setTextColor(themeColor(R.attr.blazerTextSecondary))
            setPadding(dp(16), dp(6), dp(16), dp(6))
        })
    }

    private fun hairline() {
        content.addView(
            View(this).apply { setBackgroundColor(themeColor(R.attr.twigDivider)) },
            LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 1),
        )
    }

    /** A label + description + value row; returns the row so a caller can append controls. */
    private fun row(
        label: String,
        desc: String?,
        value: String?,
        enabled: Boolean = true,
        danger: Boolean = false,
        onClick: (() -> Unit)?,
    ): LinearLayout {
        val line = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            minimumHeight = dp(prefs.rowHeightDp)
            setPadding(dp(16), dp(8), dp(8), dp(8))
            if (onClick != null && enabled) {
                background = selectableBackground()
                setOnClickListener { onClick() }
            }
            if (!enabled) alpha = 0.45f
        }
        val texts = LinearLayout(this).apply { orientation = LinearLayout.VERTICAL }
        texts.addView(dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.SETTINGS_TEXT).apply {
            text = label
            textSize = prefs.nameSp
            setTextColor(themeColor(if (danger) R.attr.blazerDanger else R.attr.blazerText))
        })
        if (!desc.isNullOrEmpty()) {
            texts.addView(dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.SETTINGS_TEXT).apply {
                text = desc
                textSize = prefs.metaSp
                setTextColor(themeColor(R.attr.blazerTextSecondary))
            })
        }
        line.addView(texts, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        if (value != null) {
            line.addView(dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.SETTINGS_TEXT).apply {
                text = value
                textSize = prefs.metaSp + 1f
                gravity = Gravity.END
                maxWidth = resources.displayMetrics.widthPixels * 2 / 5
                setTextColor(themeColor(R.attr.blazerIcon))
                setPadding(dp(12), 0, dp(8), 0)
            })
        }
        content.addView(line)
        hairline()
        return line
    }

    private fun switchRow(label: String, desc: String, on: Boolean, set: (Boolean) -> Unit) {
        row(label, desc, getString(if (on) R.string.set_on else R.string.set_off)) {
            set(!on)
            changed()
        }
    }

    private fun choiceRow(label: String, desc: String, options: Array<String>, current: Int, set: (Int) -> Unit) {
        val index = current.coerceIn(0, options.lastIndex)
        row(label, desc, options[index]) {
            choose(label, options, index) { which ->
                set(which)
                changed()
            }
        }
    }

    private fun choose(title: String, options: Array<String>, current: Int, picked: (Int) -> Unit) {
        val dialog = AlertDialog.Builder(this)
            .setTitle(title)
            .setSingleChoiceItems(options, current) { dialog, which ->
                dialog.dismiss()
                if (which != current) picked(which)
            }
            .setNegativeButton(R.string.action_cancel, null)
            .create()
        track(dialog)
        dialog.show()
    }

    private fun selectableBackground(): android.graphics.drawable.Drawable? {
        val tv = android.util.TypedValue()
        theme.resolveAttribute(android.R.attr.selectableItemBackground, tv, true)
        return androidx.core.content.ContextCompat.getDrawable(this, tv.resourceId)
    }

    private fun actionBarHeight(): Int {
        val tv = android.util.TypedValue()
        return if (theme.resolveAttribute(androidx.appcompat.R.attr.actionBarSize, tv, true)) {
            android.util.TypedValue.complexToDimensionPixelSize(tv.data, resources.displayMetrics)
        } else {
            dp(56)
        }
    }

    private fun dp(value: Int): Int = (value * resources.displayMetrics.density).toInt()

    private fun toast(text: String) = Toast.makeText(this, text, Toast.LENGTH_SHORT).show()

    companion object {
        const val EXTRA_ACTION = "dev.blazer.files.settings.action"
        const val ACTION_ADD_PLACE = "add_place"
    }
}
