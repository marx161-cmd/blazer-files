package dev.blazer.files.ui

import android.content.Context
import android.content.SharedPreferences

/**
 * UI preferences.  Row height and text size are the two independent
 * three-step scales of twig (36/44/54 dp rows; 12.5/14/15.5 sp names).
 */
class Prefs private constructor(context: Context) {

    private val sp: SharedPreferences =
        context.applicationContext.getSharedPreferences("blazer_prefs", Context.MODE_PRIVATE)

    var rowHeight: Int
        get() = sp.getInt("row_height", 1).coerceIn(0, 2)
        set(value) = sp.edit().putInt("row_height", value.coerceIn(0, 2)).apply()

    var textSize: Int
        get() = sp.getInt("text_size", 1).coerceIn(0, 2)
        set(value) = sp.edit().putInt("text_size", value.coerceIn(0, 2)).apply()

    /** 0 glass (default), 1 light, 2 dark, 3 OLED, 4 follow system */
    var theme: Int
        get() = sp.getInt("theme", 0).coerceIn(0, 4)
        set(value) = sp.edit().putInt("theme", value.coerceIn(0, 4)).apply()

    /** 0 off, 1 light (default), 2 strong */
    var holoMode: Int
        get() = sp.getInt("holo_mode", 1).coerceIn(0, 2)
        set(value) = sp.edit().putInt("holo_mode", value.coerceIn(0, 2)).apply()

    var notificationAsked: Boolean
        get() = sp.getBoolean("notification_asked", false)
        set(value) = sp.edit().putBoolean("notification_asked", value).apply()

    var showHidden: Boolean
        get() = sp.getBoolean("show_hidden", false)
        set(value) = sp.edit().putBoolean("show_hidden", value).apply()

    /** 0 name, 1 size, 2 date, 3 type */
    var sortKey: Int
        get() = sp.getInt("sort_key", 0).coerceIn(0, 3)
        set(value) = sp.edit().putInt("sort_key", value.coerceIn(0, 3)).apply()

    var sortReverse: Boolean
        get() = sp.getBoolean("sort_reverse", false)
        set(value) = sp.edit().putBoolean("sort_reverse", value).apply()

    /** 0 follow orientation, 1 single, 2 dual */
    var paneMode: Int
        get() = sp.getInt("pane_mode", 0).coerceIn(0, 2)
        set(value) = sp.edit().putInt("pane_mode", value.coerceIn(0, 2)).apply()

    /**
     * Favourite folders, both panes, in the owner's order: one
     * [dev.blazer.files.logic.SavedLocation] per line (`kind:place:base64 path`).
     */
    var favourites: String
        get() = sp.getString("favourites", "") ?: ""
        set(value) = sp.edit().putString("favourites", value).apply()

    /** Recently visited folders, newest first, same encoding as [favourites]. */
    var recentLocations: String
        get() = sp.getString("recent_locations", "") ?: ""
        set(value) = sp.edit().putString("recent_locations", value).apply()

    /**
     * Folders with their own sort order ([dev.blazer.files.logic.FolderSorts]):
     * `kind:place:base64 path|key|reverse` per line, newest first, at most 200.
     */
    var folderSorts: String
        get() = sp.getString("folder_sorts", "") ?: ""
        set(value) = sp.edit().putString("folder_sorts", value).apply()

    /** "12 items" under folder rows (⋮ -> Display), default on. */
    var folderCounts: Boolean
        get() = sp.getBoolean("folder_counts", true)
        set(value) = sp.edit().putBoolean("folder_counts", value).apply()

    // --- Settings page (round 5, ui/SettingsActivity) -------------------
    // The page and the ⋮ menu read and write these same keys.

    /** [dev.blazer.files.logic.DisplayFormats.DateStyle] ordinal: 0 system (default), 1 dd/MM/yyyy, 2 ISO, 3 relative. */
    var dateStyle: Int
        get() = PrefRead.int(sp, "date_style", 0, 0, 3)
        set(value) {
            sp.edit().putInt("date_style", value.coerceIn(0, 3)).apply()
            pushFormats()
        }

    /** Sizes in decimal kB/MB (1000) instead of the binary 1024 steps (default). */
    var decimalSizes: Boolean
        get() = PrefRead.bool(sp, "decimal_sizes", false)
        set(value) {
            sp.edit().putBoolean("decimal_sizes", value).apply()
            pushFormats()
        }

    /** Hidden files when the browser starts: 0 as last left (default), 1 hidden, 2 shown. */
    var hiddenAtStart: Int
        get() = PrefRead.int(sp, "hidden_at_start", 0, 0, 2)
        set(value) = sp.edit().putInt("hidden_at_start", value.coerceIn(0, 2)).apply()

    /** The path bar under the list instead of above it (browser only). */
    var pathBarBottom: Boolean
        get() = PrefRead.bool(sp, "path_bar_bottom", false)
        set(value) = sp.edit().putBoolean("path_bar_bottom", value).apply()

    /** A tap on a file ticks it (the icon then opens); default off = a tap opens. */
    var fileTapTicks: Boolean
        get() = PrefRead.bool(sp, "file_tap_ticks", false)
        set(value) = sp.edit().putBoolean("file_tap_ticks", value).apply()

    /** Recent locations are recorded (default on). */
    var recentOn: Boolean
        get() = PrefRead.bool(sp, "recent_on", true)
        set(value) = sp.edit().putBoolean("recent_on", value).apply()

    /** Browser root rows: [dev.blazer.files.logic.RowOrder] text keyed by [RootRowSettings.keyOf]. */
    var rootRowOrder: String
        get() = PrefRead.string(sp, "root_row_order", "", maxOrderText)
        set(value) = sp.edit().putString("root_row_order", value).apply()

    /** Action strip items: [dev.blazer.files.logic.RowOrder] text keyed by the item's view id name. */
    var stripOrder: String
        get() = PrefRead.string(sp, "strip_order", "", maxOrderText)
        set(value) = sp.edit().putString("strip_order", value).apply()

    /**
     * Bumped by the Settings page after every change: an open browser compares
     * it on resume and applies what changed (no restart).  Not stored.
     */
    @Volatile
    var settingsStamp: Long = 0
        private set

    fun touch() {
        settingsStamp++
    }

    /** A stored order text longer than this is ignored (a corrupt value never slows the start). */
    private val maxOrderText = 256 * 1024

    /** The words of a relative date, from `strings.xml` (the app context follows the locale). */
    private class ResourceWords(private val app: Context) : dev.blazer.files.logic.DisplayFormats.RelativeWords {
        override fun justNow(): String = app.getString(dev.blazer.files.R.string.rel_just_now)
        override fun minutes(n: Int): String = app.resources.getQuantityString(dev.blazer.files.R.plurals.rel_minutes, n, n)
        override fun hours(n: Int): String = app.resources.getQuantityString(dev.blazer.files.R.plurals.rel_hours, n, n)
        override fun days(n: Int): String = app.resources.getQuantityString(dev.blazer.files.R.plurals.rel_days, n, n)
    }

    private val words = ResourceWords(context.applicationContext)

    private fun pushFormats() {
        dev.blazer.files.Format.dateStyle = dev.blazer.files.logic.DisplayFormats.DateStyle.of(dateStyle)
        dev.blazer.files.Format.decimalSizes = decimalSizes
        dev.blazer.files.Format.relativeWords = words
    }

    init {
        pushFormats()
    }

    // --- end Settings page ----------------------------------------------

    val rowHeightDp: Int get() = ROW_HEIGHTS[rowHeight]
    val iconDp: Int get() = ICON_SIZES[rowHeight]
    val nameSp: Float get() = NAME_SIZES[textSize]
    val metaSp: Float get() = META_SIZES[textSize]

    companion object {
        private val ROW_HEIGHTS = intArrayOf(36, 44, 54)
        private val ICON_SIZES = intArrayOf(22, 26, 30)
        private val NAME_SIZES = floatArrayOf(12.5f, 14f, 15.5f)
        private val META_SIZES = floatArrayOf(10f, 11f, 12f)

        @Volatile
        private var instance: Prefs? = null

        fun of(context: Context): Prefs =
            instance ?: synchronized(this) {
                instance ?: Prefs(context).also { instance = it }
            }
    }

    // ------------------------------------------------------------------
    // Round 5, grid view (kept at the end of the class on purpose: the
    // Settings round adds its own prefs in parallel).

    /** Grid tile size (⋮ -> Display), one global setting: 0 small, 1 medium, 2 large. */
    var gridTileSize: Int
        get() = PrefRead.int(sp, "grid_tile_size", 1, 0, 2)
        set(value) = sp.edit().putInt("grid_tile_size", value.coerceIn(0, 2)).apply()

    /**
     * One pane's view mode, by [dev.blazer.files.logic.GridRules.modeKey]: a
     * global switch per pane that stays until the owner presses it again
     * (never per folder).
     */
    fun isGrid(key: String): Boolean = sp.getBoolean(key, false)

    fun setGrid(key: String, on: Boolean) = sp.edit().putBoolean(key, on).apply()
}
