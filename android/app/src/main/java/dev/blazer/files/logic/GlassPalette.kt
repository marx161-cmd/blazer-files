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

    // -- Tree layer colours ---------------------------------------------------
    //
    // Owner 2026-12-24: one colour per tree layer.  Layer 0 (the places) red,
    // layer 1 the bright teal, then step by step toward blue (hue 240) and a little
    // darker; from LAYER_LAST_DEPTH on every deeper row keeps the last colour.
    // Each colour is then lifted (dark styles) or lowered (light style) in HSL
    // lightness, hue kept, until it reaches MIN_TEXT_CONTRAST over the style's
    // row background, so deep layers never become unreadable.

    /**
     * Layer 0.  A warm tomato red (hue ~6 deg), deliberately not the hot
     * magenta-red DANGER (hue ~337 deg) that Delete and an unreachable place use.
     */
    const val LAYER_RED = 0xFFFF4B3A.toInt()

    /** The deepest layer that still changes colour. */
    const val LAYER_LAST_DEPTH = 6

    /** Where the teal-to-blue walk ends (HSV hue, saturation, value). */
    private const val LAYER_BLUE_HUE = 240f
    private const val LAYER_BLUE_SAT = 0.85f
    private const val LAYER_VALUE_DROP = 0.25f

    /**
     * Ease-out of the walk (t^0.6): the first steps move furthest, so layer 2
     * is already clearly bluer than the teal of layer 1.
     */
    private const val LAYER_EASE = 0.6

    /** Light or dark when the stored style is "follow system". */
    fun resolve(style: Style, night: Boolean): Style =
        if (style == Style.SYSTEM) (if (night) Style.DARK else Style.LIGHT) else style

    /**
     * The opaque colours a tree row's name can sit on for this style: the row
     * scrim over the panel, for a translucent style over both a white and a
     * black wallpaper (the two worst cases).
     */
    fun rowBackgrounds(style: Style): List<Int> {
        val t = tokensFor(style)
        return if (t.translucent) listOf(onRowBg(t, WHITE_WALLPAPER), onRowBg(t, BLACK_WALLPAPER))
        else listOf(onRowBg(t, composite(t.panel, BLACK_WALLPAPER)))
    }

    /** The ramp before the contrast rule: red, teal, then toward blue. */
    fun layerBase(depth: Int): Int {
        val d = depth.coerceIn(0, LAYER_LAST_DEPTH)
        if (d == 0) return LAYER_RED
        if (d == 1) return TEAL
        val teal = toHsv(TEAL)
        val t = Math.pow((d - 1).toDouble() / (LAYER_LAST_DEPTH - 1), LAYER_EASE).toFloat()
        return fromHsv(
            teal[0] + (LAYER_BLUE_HUE - teal[0]) * t,
            teal[1] + (LAYER_BLUE_SAT - teal[1]) * t,
            teal[2] - LAYER_VALUE_DROP * t,
        )
    }

    /** The colour of a tree row's icon and name at [depth] (0 = the places). */
    fun layerColor(style: Style, depth: Int): Int {
        val key = style.ordinal * (LAYER_LAST_DEPTH + 1) + depth.coerceIn(0, LAYER_LAST_DEPTH)
        return layerCache[key]
    }

    private val layerCache: IntArray by lazy {
        IntArray(Style.values().size * (LAYER_LAST_DEPTH + 1)) { key ->
            val style = Style.values()[key / (LAYER_LAST_DEPTH + 1)]
            readable(layerBase(key % (LAYER_LAST_DEPTH + 1)), rowBackgrounds(style), style == Style.LIGHT)
        }
    }

    /** Step the HSL lightness (hue and saturation kept) until every background passes. */
    fun readable(base: Int, backgrounds: List<Int>, darken: Boolean): Int {
        fun ok(c: Int) = backgrounds.all { contrast(c, it) >= MIN_TEXT_CONTRAST }
        if (ok(base)) return base
        val hsl = toHsl(base)
        var l = hsl[2]
        var c = base
        for (i in 0 until 100) {
            l = (if (darken) l - 0.01f else l + 0.01f).coerceIn(0f, 1f)
            c = fromHsl(hsl[0], hsl[1], l)
            if (ok(c)) return c
        }
        return c
    }

    /** Hue in degrees, saturation and value 0..1. */
    fun toHsv(argb: Int): FloatArray {
        val r = red(argb) / 255f; val g = green(argb) / 255f; val b = blue(argb) / 255f
        val max = maxOf(r, g, b); val min = minOf(r, g, b); val d = max - min
        val h = hueOf(r, g, b, max, d)
        return floatArrayOf(h, if (max == 0f) 0f else d / max, max)
    }

    /** Hue in degrees, saturation and lightness 0..1. */
    fun toHsl(argb: Int): FloatArray {
        val r = red(argb) / 255f; val g = green(argb) / 255f; val b = blue(argb) / 255f
        val max = maxOf(r, g, b); val min = minOf(r, g, b); val d = max - min
        val l = (max + min) / 2f
        val s = if (d == 0f) 0f else d / (1f - Math.abs(2f * l - 1f))
        return floatArrayOf(hueOf(r, g, b, max, d), s.coerceIn(0f, 1f), l)
    }

    private fun hueOf(r: Float, g: Float, b: Float, max: Float, d: Float): Float {
        if (d == 0f) return 0f
        val h = when (max) {
            r -> 60f * (((g - b) / d) % 6f)
            g -> 60f * ((b - r) / d + 2f)
            else -> 60f * ((r - g) / d + 4f)
        }
        return if (h < 0f) h + 360f else h
    }

    /** Shared tail of HSV / HSL -> RGB: chroma c, offset m. */
    private fun fromChroma(h: Float, c: Float, m: Float): Int {
        val hp = ((h % 360f) + 360f) % 360f / 60f
        val x = c * (1f - Math.abs(hp % 2f - 1f))
        val (r, g, b) = when (hp.toInt()) {
            0 -> Triple(c, x, 0f)
            1 -> Triple(x, c, 0f)
            2 -> Triple(0f, c, x)
            3 -> Triple(0f, x, c)
            4 -> Triple(x, 0f, c)
            else -> Triple(c, 0f, x)
        }
        fun ch(v: Float) = Math.round((v + m) * 255f).coerceIn(0, 255)
        return 0xFF000000.toInt() or (ch(r) shl 16) or (ch(g) shl 8) or ch(b)
    }

    fun fromHsv(h: Float, s: Float, v: Float): Int = (v * s).let { c -> fromChroma(h, c, v - c) }

    fun fromHsl(h: Float, s: Float, l: Float): Int =
        ((1f - Math.abs(2f * l - 1f)) * s).let { c -> fromChroma(h, c, l - c / 2f) }

    /** A short human line for the theme dialog, e.g. "18dp blur / tint only". */
    fun describeBackend(style: Style, sdk: Int, blurSupported: Boolean): String = when {
        style != Style.GLASS -> "solid"
        sdk < 31 -> "tint only (API < 31)"
        !blurSupported -> "tint only (blur refused)"
        else -> "${tokensFor(style).blurRadiusDp}dp blur behind"
    }
}
