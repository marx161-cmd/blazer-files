package dev.blazer.files.logic

/**
 * The "Glass" look: one place for the panel tints, the hairlines, the text
 * colours and the numbers that say the text is still readable over a busy
 * wallpaper.
 *
 * Everything here is pure arithmetic on ARGB ints, so the contrast claims are a
 * unit test (`GlassThemeTest`) rather than a comment.
 */
object GlassPalette {

    /** The phone's two accents (Daemon icon set ships the teal). */
    const val TEAL = 0xFF66FFE8.toInt()
    const val DANGER = 0xFFFF0062.toInt()

    /** WCAG AA for normal-size text. */
    const val MIN_TEXT_CONTRAST = 4.5

    /** Stored theme values.  0 is the new default; 1-3 keep their old meaning. */
    enum class Style { GLASS, LIGHT, DARK, OLED, SYSTEM }

    data class Tokens(
        /** The pane / strip / bar slab over the wallpaper. */
        val panel: Int,
        /** Toolbar, dialogs: a little more opaque because reading matters more. */
        val panelStrong: Int,
        /** Extra tint behind a text row (drawn as a scrim, not a solid). */
        val rowScrim: Int,
        /** Thin luminous divider. */
        val hairline: Int,
        /** Divider on a selected row. */
        val hairlineActive: Int,
        val text: Int,
        val textSecondary: Int,
        val accent: Int,
        val danger: Int,
        /** Selection highlight on a row. */
        val selection: Int,
        /** Selection highlight when the row is also the un-checked danger case. */
        val dangerSelection: Int,
        val icon: Int,
        val blurRadiusDp: Int,
        /** The activity window shows the wallpaper behind everything. */
        val translucent: Boolean,
        /** Fallback background when the wallpaper is not drawn at all. */
        val fallbackBackground: Int,
    )

    /** Glass over the wallpaper.  Alpha numbers are the design, not a guess. */
    private val GLASS = Tokens(
        panel = 0xB80A1114.toInt(),        // #0A1114 at 72 %
        panelStrong = 0xDB060C0F.toInt(),  // #060C0F at 86 %
        rowScrim = 0x33000000,             // black at 20 %, per row
        hairline = 0x8C66FFE8.toInt(),      // teal at 55 %: 3.07:1 over white wallpaper
        hairlineActive = 0xCC66FFE8.toInt(), // teal at 80 %
        text = 0xFFF2FBFF.toInt(),
        textSecondary = 0xFFD6F0F5.toInt(),
        accent = TEAL,
        danger = DANGER,
        selection = 0x4066FFE8,            // teal at 25 %
        dangerSelection = 0x40FF0062,
        icon = TEAL,
        blurRadiusDp = 18,
        translucent = true,
        fallbackBackground = 0xFF0A1114.toInt(),
    )

    /** Solid light: the old twig palette, kept as an option. */
    private val LIGHT = Tokens(
        panel = 0xFFFAFAFA.toInt(),
        panelStrong = 0xFFFFFFFF.toInt(),
        rowScrim = 0x00000000,
        hairline = 0xFFE0E0E0.toInt(),
        hairlineActive = 0xFF2E7D32.toInt(),
        text = 0xFF212121.toInt(),
        textSecondary = 0xFF5F6368.toInt(),
        accent = 0xFF2E7D32.toInt(),
        danger = 0xFFD32F2F.toInt(),
        selection = 0xFFC8E6C9.toInt(),
        dangerSelection = 0xFFFFCDD2.toInt(),
        icon = 0xFF2E7D32.toInt(),
        blurRadiusDp = 0,
        translucent = false,
        fallbackBackground = 0xFFFAFAFA.toInt(),
    )

    /** Solid dark: no wallpaper, opaque panels, same teal accents. */
    private val DARK = Tokens(
        panel = 0xFF12171A.toInt(),
        panelStrong = 0xFF0C1113.toInt(),
        rowScrim = 0x00000000,
        hairline = 0x3366FFE8,
        hairlineActive = 0x9966FFE8.toInt(),
        text = 0xFFEAF6FA.toInt(),
        textSecondary = 0xFFB7CDD4.toInt(),
        accent = TEAL,
        danger = DANGER,
        selection = 0x3366FFE8,
        dangerSelection = 0x33FF0062,
        icon = TEAL,
        blurRadiusDp = 0,
        translucent = false,
        fallbackBackground = 0xFF12171A.toInt(),
    )

    /** OLED: unlit slabs, hairlines only. */
    private val OLED = Tokens(
        panel = 0xFF000000.toInt(),
        panelStrong = 0xFF000000.toInt(),
        rowScrim = 0x00000000,
        hairline = 0x1F66FFE8,
        hairlineActive = 0x8012FFE1.toInt(),
        text = 0xFFE8F8FB.toInt(),
        textSecondary = 0xFFA9C1C8.toInt(),
        accent = TEAL,
        danger = DANGER,
        selection = 0x2A66FFE8,
        dangerSelection = 0x2AFF0062,
        icon = TEAL,
        blurRadiusDp = 0,
        translucent = false,
        fallbackBackground = 0xFF000000.toInt(),
    )

    fun tokensFor(style: Style): Tokens = when (style) {
        Style.GLASS -> GLASS
        Style.LIGHT -> LIGHT
        Style.DARK, Style.SYSTEM -> DARK
        Style.OLED -> OLED
    }

    /** 0 glass, 1 light, 2 dark, 3 OLED, 4 follow system. */
    fun styleOf(pref: Int): Style = when (pref) {
        1 -> Style.LIGHT
        2 -> Style.DARK
        3 -> Style.OLED
        4 -> Style.SYSTEM
        else -> Style.GLASS
    }

    fun prefOf(style: Style): Int = when (style) {
        Style.GLASS -> 0
        Style.LIGHT -> 1
        Style.DARK -> 2
        Style.OLED -> 3
        Style.SYSTEM -> 4
    }

    /**
     * Blur behind the window is a platform feature from API 31.  On anything
     * older (or when the window manager refuses cross-window blur) the look
     * degrades to the tint alone; nothing else changes.
     */
    fun blurRadiusFor(style: Style, sdk: Int, blurSupported: Boolean): Int =
        if (style == Style.GLASS && sdk >= 31 && blurSupported) tokensFor(style).blurRadiusDp else 0

    // -- Argb arithmetic ------------------------------------------------------

    fun alpha(argb: Int): Int = argb ushr 24 and 0xFF
    fun red(argb: Int): Int = argb ushr 16 and 0xFF
    fun green(argb: Int): Int = argb ushr 8 and 0xFF
    fun blue(argb: Int): Int = argb and 0xFF

    fun withAlpha(argb: Int, alpha: Int): Int =
        (argb and 0x00FFFFFF) or ((alpha.coerceIn(0, 255)) shl 24)

    /** Source-over composite of a translucent `top` on an **opaque** `bottom`. */
    fun composite(top: Int, bottom: Int): Int {
        val a = alpha(top) / 255.0
        fun channel(t: Int, b: Int): Int = (t * a + b * (1 - a)).toInt().coerceIn(0, 255)
        return 0xFF000000.toInt() or
            (channel(red(top), red(bottom)) shl 16) or
            (channel(green(top), green(bottom)) shl 8) or
            channel(blue(top), blue(bottom))
    }

    private fun linear(channel: Int): Double {
        val c = channel / 255.0
        return if (c <= 0.04045) c / 12.92 else Math.pow((c + 0.055) / 1.055, 2.4)
    }

    fun relativeLuminance(argb: Int): Double =
        0.2126 * linear(red(argb)) + 0.7152 * linear(green(argb)) + 0.0722 * linear(blue(argb))

    /** WCAG contrast ratio between two opaque colours. */
    fun contrast(fg: Int, bg: Int): Double {
        val a = relativeLuminance(fg)
        val b = relativeLuminance(bg)
        val hi = maxOf(a, b)
        val lo = minOf(a, b)
        return (hi + 0.05) / (lo + 0.05)
    }

    /**
     * What the eye sees for `fg` drawn on a text row over `wallpaper`:
     * wallpaper -> panel slab -> row scrim -> text.
     */
    fun onRowBg(tokens: Tokens, wallpaper: Int): Int =
        composite(tokens.rowScrim, composite(tokens.panel, wallpaper))

    fun textContrastOver(tokens: Tokens, wallpaper: Int): Double =
        contrast(tokens.text, onRowBg(tokens, wallpaper))

    fun secondaryContrastOver(tokens: Tokens, wallpaper: Int): Double =
        contrast(tokens.textSecondary, onRowBg(tokens, wallpaper))

    /** The two wallpapers the worst case is stated for. */
    const val WHITE_WALLPAPER = 0xFFFFFFFF.toInt()
    const val BLACK_WALLPAPER = 0xFF000000.toInt()

    /** A short human line for the theme dialog, e.g. "18dp blur / tint only". */
    fun describeBackend(style: Style, sdk: Int, blurSupported: Boolean): String = when {
        style != Style.GLASS -> "solid"
        sdk < 31 -> "tint only (API < 31)"
        !blurSupported -> "tint only (blur refused)"
        else -> "${tokensFor(style).blurRadiusDp}dp blur behind"
    }
}
