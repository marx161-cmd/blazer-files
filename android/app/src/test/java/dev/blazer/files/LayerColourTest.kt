package dev.blazer.files

import dev.blazer.files.logic.GlassPalette
import dev.blazer.files.logic.GlassPalette.Style
import dev.blazer.files.logic.NetStates
import dev.blazer.files.logic.TreeRowTint
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * Tree layer colours (owner 2026-12-24): places red, their children the bright
 * teal, then mint -> emerald -> deep sea-green (second ramp: no blue); every layer readable.
 * Also writes `app/build/layer-colours.txt` for the preview picture
 * (`tools/layer_colours_preview.py`), so the picture uses exactly these ints.
 */
class LayerColourTest {

    private fun hex(c: Int) = "#%08X".format(c)

    @Test
    fun depthZeroIsRedAndDepthOneIsTheTeal() {
        assertEquals(GlassPalette.LAYER_RED, GlassPalette.layerBase(0))
        assertEquals(GlassPalette.TEAL, GlassPalette.layerBase(1))
        // Dark styles keep both untouched; Glass keeps the teal exactly.
        for (style in listOf(Style.GLASS, Style.DARK, Style.OLED)) {
            assertEquals(style.name, GlassPalette.TEAL, GlassPalette.layerColor(style, 1))
        }
        assertEquals(GlassPalette.LAYER_RED, GlassPalette.layerColor(Style.DARK, 0))
        // Layer red is the owner's hot pink-red (hue 330..360), saturated, and not DANGER itself.
        for (style in Style.values()) {
            val hsv = GlassPalette.toHsv(GlassPalette.layerColor(style, 0))
            assertTrue("$style red hue ${hsv[0]}", hsv[0] > 330f)
            assertTrue("$style red saturation ${hsv[1]}", hsv[1] > 0.6f)
            assertNotEquals(GlassPalette.DANGER, GlassPalette.layerColor(style, 0))
        }
    }

    @Test
    fun rampMovesFromTealTowardGreenGetsDeeperNeverPastCyan() {
        for (style in Style.values()) {
            var prev = 999f
            for (d in 1..GlassPalette.LAYER_LAST_DEPTH) {
                val hsv = GlassPalette.toHsv(GlassPalette.layerColor(style, d))
                assertTrue("$style depth $d hue ${hsv[0]} after $prev", hsv[0] < prev)
                // Teal (~171) down to green (~150): never past cyan (180), never blue.
                assertTrue("$style depth $d hue ${hsv[0]}", hsv[0] in 145f..175f)
                assertTrue("$style depth $d saturation ${hsv[1]}", hsv[1] > 0.55f)
                prev = hsv[0]
            }
            // Deeper = darker on the dark styles (and the Light ramp stays dark-on-light).
            if (style != Style.LIGHT && style != Style.SYSTEM) {
                var lum = 2.0
                for (d in 1..GlassPalette.LAYER_LAST_DEPTH) {
                    val now = GlassPalette.relativeLuminance(GlassPalette.layerColor(style, d))
                    assertTrue("$style luminance at $d: $now after $lum", now < lum - 0.03)
                    lum = now
                }
            }
            val last = GlassPalette.layerColor(style, GlassPalette.LAYER_LAST_DEPTH)
            for (d in GlassPalette.LAYER_LAST_DEPTH..40) assertEquals(last, GlassPalette.layerColor(style, d))
            // Negative depth is never asked for; it reads as the places.
            assertEquals(GlassPalette.layerColor(style, 0), GlassPalette.layerColor(style, -3))
        }
        // Before the contrast lift the ramp also gets darker step by step.
        var v = 2f
        for (d in 1..GlassPalette.LAYER_LAST_DEPTH) {
            val now = GlassPalette.toHsv(GlassPalette.layerBase(d))[2]
            assertTrue("value at $d", now < v)
            v = now
        }
    }

    @Test
    fun everyLayerIsReadableOnEveryStyle() {
        for (style in Style.values()) for (d in 0..10) {
            val c = GlassPalette.layerColor(style, d)
            assertEquals(0xFF, GlassPalette.alpha(c))
            for ((bg, min) in GlassPalette.rowFloors(style)) {
                val r = GlassPalette.contrast(c, bg)
                assertTrue("$style depth $d ${hex(c)} on ${hex(bg)} = $r", r >= min)
            }
            // The dark case (panel over a black wallpaper, his real one) is always the full 4.5.
            assertTrue(GlassPalette.rowFloors(style).last().second == GlassPalette.MIN_TEXT_CONTRAST)
        }
        // Light is a dark-on-light ramp; the dark styles are light-on-dark.
        for (d in 0..10) {
            assertTrue(GlassPalette.relativeLuminance(GlassPalette.layerColor(Style.LIGHT, d)) < 0.2)
            assertTrue(GlassPalette.relativeLuminance(GlassPalette.layerColor(Style.GLASS, d)) > 0.2)
        }
    }

    @Test
    fun neighboursDiffer() {
        for (style in Style.values()) for (d in 0 until GlassPalette.LAYER_LAST_DEPTH) {
            assertNotEquals("$style $d", GlassPalette.layerColor(style, d), GlassPalette.layerColor(style, d + 1))
        }
    }

    @Test
    fun systemFollowsNightMode() {
        assertEquals(Style.LIGHT, GlassPalette.resolve(Style.SYSTEM, night = false))
        assertEquals(Style.DARK, GlassPalette.resolve(Style.SYSTEM, night = true))
        for (s in listOf(Style.GLASS, Style.LIGHT, Style.DARK, Style.OLED)) {
            assertEquals(s, GlassPalette.resolve(s, true))
            assertEquals(s, GlassPalette.resolve(s, false))
        }
    }

    @Test
    fun treeRowTakesTheColourOfItsDepth() {
        for (style in Style.values()) for (night in listOf(true, false)) for (d in 0..10) {
            val t = TreeRowTint.of(style, night, d)
            val want = GlassPalette.layerColor(GlassPalette.resolve(style, night), d)
            assertEquals(want, t.icon)
            assertEquals(want, t.name)
        }
        val glass = TreeRowTint.of(Style.GLASS, true, 0, NetStates.State.CONNECTED)
        assertEquals(GlassPalette.layerColor(Style.GLASS, 0), glass.icon)
        // An unreachable / host-key place: danger icon AND a dimmed name (the red alone is too close).
        for (s in listOf(NetStates.State.UNREACHABLE, NetStates.State.HOST_KEY_CHANGED)) {
            val t = TreeRowTint.of(Style.GLASS, true, 0, s)
            assertEquals(GlassPalette.DANGER, t.icon)
            assertEquals(TreeRowTint.CONNECTING_ALPHA, GlassPalette.alpha(t.name))
            assertEquals(GlassPalette.layerColor(Style.GLASS, 0) and 0xFFFFFF, t.name and 0xFFFFFF)
        }
        val connecting = TreeRowTint.of(Style.GLASS, true, 0, NetStates.State.CONNECTING)
        assertEquals(TreeRowTint.CONNECTING_ALPHA, GlassPalette.alpha(connecting.icon))
        assertEquals(GlassPalette.layerColor(Style.GLASS, 0) and 0xFFFFFF, connecting.icon and 0xFFFFFF)
    }

    @Test
    fun writeTheTableForThePreview() {
        val out = StringBuilder("# style depth argb panel-backgrounds (written by LayerColourTest)\n")
        for (style in listOf(Style.GLASS, Style.LIGHT, Style.DARK, Style.OLED)) {
            val bgs = GlassPalette.rowBackgrounds(style).joinToString(",") { hex(it) }
            for (d in 0..10) out.append("${style.name} $d ${hex(GlassPalette.layerColor(style, d))} $bgs\n")
        }
        val dir = File("build").apply { mkdirs() }
        File(dir, "layer-colours.txt").writeText(out.toString())
        println(out)
    }
}
