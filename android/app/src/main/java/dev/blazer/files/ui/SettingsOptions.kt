package dev.blazer.files.ui

import android.content.Context
import android.os.Build
import dev.blazer.files.R
import dev.blazer.files.logic.GlassPalette

/**
 * The option lists the ⋮ menu dialogs and the Settings page both offer (one
 * definition, so the two can never disagree).  Values are the [Prefs] ints.
 */
object SettingsOptions {

    /** Row height / text size: 0 small, 1 medium, 2 large. */
    fun scaleLabels(ctx: Context): Array<String> = arrayOf(
        ctx.getString(R.string.settings_small),
        ctx.getString(R.string.settings_medium),
        ctx.getString(R.string.settings_large),
    )

    /** The theme styles in the order the dialogs list them. */
    val themeStyles: Array<GlassPalette.Style> = arrayOf(
        GlassPalette.Style.GLASS,
        GlassPalette.Style.LIGHT,
        GlassPalette.Style.DARK,
        GlassPalette.Style.OLED,
        GlassPalette.Style.SYSTEM,
    )

    fun themeLabels(ctx: Context, blurActive: Boolean): Array<String> = arrayOf(
        ctx.getString(R.string.theme_glass) + " · " + GlassPalette.describeBackend(
            GlassPalette.Style.GLASS, Build.VERSION.SDK_INT, blurActive
        ),
        ctx.getString(R.string.theme_light),
        ctx.getString(R.string.theme_dark),
        ctx.getString(R.string.theme_oled),
        ctx.getString(R.string.theme_system),
    )

    /** Short theme name for the Settings row value. */
    fun themeName(ctx: Context, pref: Int): String = when (GlassPalette.styleOf(pref)) {
        GlassPalette.Style.GLASS -> ctx.getString(R.string.theme_glass)
        GlassPalette.Style.LIGHT -> ctx.getString(R.string.theme_light)
        GlassPalette.Style.DARK -> ctx.getString(R.string.theme_dark)
        GlassPalette.Style.OLED -> ctx.getString(R.string.theme_oled)
        GlassPalette.Style.SYSTEM -> ctx.getString(R.string.theme_system)
    }

    /** Holo flicker: 0 off, 1 light, 2 strong. */
    fun holoLabels(ctx: Context): Array<String> = arrayOf(
        ctx.getString(R.string.holo_off),
        ctx.getString(R.string.holo_light),
        ctx.getString(R.string.holo_strong),
    )

    /** Sort keys: 0 name, 1 size, 2 date, 3 type. */
    fun sortKeyLabels(ctx: Context): Array<String> = arrayOf(
        ctx.getString(R.string.sort_name),
        ctx.getString(R.string.sort_size),
        ctx.getString(R.string.sort_date),
        ctx.getString(R.string.sort_type),
    )

    /** Pane layout: 0 follow orientation, 1 single, 2 dual. */
    fun paneModeLabels(ctx: Context): Array<String> = arrayOf(
        ctx.getString(R.string.pane_mode_auto),
        ctx.getString(R.string.pane_mode_single),
        ctx.getString(R.string.pane_mode_dual),
    )

    /** Date format, the [dev.blazer.files.logic.DisplayFormats.DateStyle] ordinals. */
    fun dateLabels(ctx: Context): Array<String> = arrayOf(
        ctx.getString(R.string.set_date_system),
        ctx.getString(R.string.set_date_dmy),
        ctx.getString(R.string.set_date_iso),
        ctx.getString(R.string.set_date_relative),
    )

    /** Hidden files at start, the [dev.blazer.files.logic.SettingsRules] HIDDEN_* values. */
    fun hiddenStartLabels(ctx: Context): Array<String> = arrayOf(
        ctx.getString(R.string.set_hidden_as_left),
        ctx.getString(R.string.set_hidden_always_off),
        ctx.getString(R.string.set_hidden_always_on),
    )
}
