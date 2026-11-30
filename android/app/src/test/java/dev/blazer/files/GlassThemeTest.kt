package dev.blazer.files

import dev.blazer.files.logic.GlassPalette
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The Glass theme's numbers, asserted instead of claimed.
 *
 * Worst case for a dark glass slab is a white wallpaper: the slab is 72 %
 * opaque, so a quarter of the wallpaper's brightness still comes through.  The
 * scrim on each text row adds another 20 % of black; the test states what the
 * resulting contrast is, and requires AA (4.5:1) for both text colours.
 */
class GlassThemeTest {

    private val glass = GlassPalette.tokensFor(GlassPalette.Style.GLASS)

    @Test
    fun glassIsTheDefaultAndTheOldValuesKeepTheirMeaning() {
        assertEquals(GlassPalette.Style.GLASS, GlassPalette.styleOf(0))
        assertEquals(GlassPalette.Style.LIGHT, GlassPalette.styleOf(1))
        assertEquals(GlassPalette.Style.DARK, GlassPalette.styleOf(2))
        assertEquals(GlassPalette.Style.OLED, GlassPalette.styleOf(3))
        assertEquals(GlassPalette.Style.SYSTEM, GlassPalette.styleOf(4))
        // Anything out of range falls back to the default, never to "light".
        assertEquals(GlassPalette.Style.GLASS, GlassPalette.styleOf(99))
        for (style in GlassPalette.Style.values()) {
            assertEquals(style, GlassPalette.styleOf(GlassPalette.prefOf(style)))
        }
        assertTrue("only glass draws the wallpaper", glass.translucent)
        for (style in listOf(GlassPalette.Style.LIGHT, GlassPalette.Style.DARK, GlassPalette.Style.OLED)) {
            assertTrue("$style must stay opaque", !GlassPalette.tokensFor(style).translucent)
        }
    }

    @Test
    fun primaryTextPassesAaOnAWhiteWallpaper() {
        val ratio = GlassPalette.textContrastOver(glass, GlassPalette.WHITE_WALLPAPER)
        println("glass primary text over white wallpaper: %.2f:1".format(ratio))
        assertTrue("primary text contrast $ratio < 4.5", ratio >= GlassPalette.MIN_TEXT_CONTRAST)
        // And it is not just AA: this is what the owner reads a file list with.
        assertTrue("primary text should be comfortably above AA", ratio >= 7.0)
    }

    @Test
    fun secondaryTextPassesAaToo() {
        val white = GlassPalette.secondaryContrastOver(glass, GlassPalette.WHITE_WALLPAPER)
        val black = GlassPalette.secondaryContrastOver(glass, GlassPalette.BLACK_WALLPAPER)
        println("glass secondary text: %.2f:1 on white, %.2f:1 on black".format(white, black))
        assertTrue("secondary text contrast $white < 4.5", white >= GlassPalette.MIN_TEXT_CONTRAST)
        assertTrue("secondary text contrast $black < 4.5", black >= GlassPalette.MIN_TEXT_CONTRAST)
    }

    @Test
    fun theHairlineIsVisibleOnAWhiteWallpaper() {
        val bg = GlassPalette.composite(glass.panel, GlassPalette.WHITE_WALLPAPER)
        val ratio = GlassPalette.contrast(GlassPalette.composite(glass.hairline, bg), bg)
        println("glass hairline over white wallpaper: %.2f:1".format(ratio))
        // WCAG 1.4.11 (non-text contrast) is 3:1; a luminous line at 55 % teal
        // just reaches it, which is why it is not lower.
        assertTrue("hairline contrast $ratio < 3.0", ratio >= 3.0)
    }

    @Test
    fun theSlabLayersAreOrdered() {
        // A dialog must be more opaque than a pane, and the pane more than the
        // row scrim adds.  These ordering rules are what "dark glass" means.
        assertTrue(
            "the dialog slab must be more opaque than the pane",
            GlassPalette.alpha(glass.panelStrong) > GlassPalette.alpha(glass.panel),
        )
        assertTrue(
            "the pane slab must not be fully opaque",
            GlassPalette.alpha(glass.panel) in 1..235,
        )
        assertTrue(
            "the selection must be visible but not solid",
            GlassPalette.alpha(glass.selection) in 1..200,
        )
        assertEquals(GlassPalette.DANGER, glass.danger)
        assertEquals(GlassPalette.TEAL, glass.accent)
    }

    @Test
    fun blurHasAFallbackInsteadOfACrash() {
        assertEquals(18, GlassPalette.blurRadiusFor(GlassPalette.Style.GLASS, 33, true))
        assertEquals(0, GlassPalette.blurRadiusFor(GlassPalette.Style.GLASS, 30, true))
        assertEquals(0, GlassPalette.blurRadiusFor(GlassPalette.Style.GLASS, 34, false))
        assertEquals(0, GlassPalette.blurRadiusFor(GlassPalette.Style.OLED, 34, true))
        assertEquals("tint only (API < 31)", GlassPalette.describeBackend(GlassPalette.Style.GLASS, 30, true))
        assertEquals("tint only (blur refused)", GlassPalette.describeBackend(GlassPalette.Style.GLASS, 34, false))
    }

    @Test
    fun contrastMathMatchesTheKnownReference() {
        // Black on white is 21:1 by definition; identical colours are 1:1.
        assertEquals(21.0, GlassPalette.contrast(0xFF000000.toInt(), 0xFFFFFFFF.toInt()), 0.01)
        assertEquals(1.0, GlassPalette.contrast(0xFF336699.toInt(), 0xFF336699.toInt()), 0.001)
        // A 50 % black over white lands on the sRGB midpoint (0x80), which is
        // *not* half the luminance: that is why contrast is computed properly.
        assertEquals(0xFF7F7F7F.toInt(), GlassPalette.composite(0x80000000.toInt(), 0xFFFFFFFF.toInt()))
        assertTrue(
            "50 % black over white is about 4x, not 21x",
            GlassPalette.contrast(0xFF7F7F7F.toInt(), 0xFFFFFFFF.toInt()) in 3.5..4.5,
        )
    }
}
