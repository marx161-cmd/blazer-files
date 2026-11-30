package dev.blazer.files

import dev.blazer.files.ui.holo.HoloMode
import dev.blazer.files.ui.holo.HoloShader
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * The flicker's numbers: light must stay lighter than strong, off must cost
 * nothing, and the AGSL source must stay inside the ES2-like subset (no loops,
 * no const arrays) that the platform compiler accepts.
 */
class HoloModeTest {

    @Test
    fun offCostsNothing() {
        assertFalse(HoloMode.OFF.isOn)
        assertEquals(0L, HoloMode.OFF.params.tickMs)
        assertEquals(0f, HoloMode.OFF.params.scanDepth)
        assertEquals(0f, HoloMode.OFF.params.selectionPulse)
    }

    @Test
    fun lightIsTheDefaultAndStrongIsHeavier() {
        assertEquals(HoloMode.LIGHT, HoloMode.DEFAULT)
        assertEquals(HoloMode.OFF, HoloMode.ofPref(0))
        assertEquals(HoloMode.LIGHT, HoloMode.ofPref(1))
        assertEquals(HoloMode.STRONG, HoloMode.ofPref(2))
        assertEquals(HoloMode.LIGHT, HoloMode.ofPref(99))

        for (mode in HoloMode.values()) {
            assertEquals(mode, HoloMode.ofPref(HoloMode.prefOf(mode)))
        }

        val light = HoloMode.LIGHT.params
        val strong = HoloMode.STRONG.params
        assertTrue("light must be lighter than strong", light.scanDepth < strong.scanDepth)
        assertTrue(light.shimmer < strong.shimmer)
        assertTrue(light.sweep < strong.sweep)
        assertTrue(light.selectionPulse < strong.selectionPulse)
        // A slow timer, not a frame loop; and not so slow that it stutters.
        assertTrue("tick is a slow timer", light.tickMs in 60..250)
        assertTrue("strong should not be faster than 10 fps", strong.tickMs >= 80)
        // The light scan is a fifth of the dock's at-rest depth.
        assertTrue(light.scanDepth <= 0.06f)
    }

    @Test
    fun theShaderStaysInsideTheAgsSubset() {
        val src = HoloShader.SOURCE
        for (u in HoloShader.uniforms) {
            assertTrue("uniform $u missing from the AGSL source", src.contains("uniform") && src.contains(u))
        }
        // AGSL rejects const arrays and loops; a rejected shader must not be a
        // surprise at runtime, so it must not be in the source at all.
        assertFalse("const arrays are rejected by AGSL", src.contains("const ") && src.contains("["))
        assertFalse("loops are rejected by AGSL", Regex("\\bfor\\s*\\(").containsMatchIn(src))
        assertTrue("the pass must sample nothing but its own uniforms", !src.contains("uniform shader"))
    }
}
