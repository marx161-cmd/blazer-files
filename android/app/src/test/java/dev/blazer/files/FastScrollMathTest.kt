package dev.blazer.files

import dev.blazer.files.logic.FastScrollMath
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/** Round 1: the pane's drag-to-scroll thumb. */
class FastScrollMathTest {

    @Test
    fun noThumbWhenEverythingFits() {
        assertFalse(FastScrollMath.scrollable(1000, 1000))
        assertFalse(FastScrollMath.scrollable(500, 1000))
        assertFalse(FastScrollMath.scrollable(1000, 0))
        assertTrue(FastScrollMath.scrollable(1001, 1000))
        assertEquals(0, FastScrollMath.thumbHeight(1000, 800, 1000, 96))
    }

    @Test
    fun thumbIsProportionalWithAFloor() {
        assertEquals(500, FastScrollMath.thumbHeight(1000, 2000, 1000, 96))
        // 20,000 rows: proportional would be ~2 px; the floor wins.
        assertEquals(96, FastScrollMath.thumbHeight(1000, 2_000_000, 1000, 96))
        // Never taller than the track.
        assertEquals(50, FastScrollMath.thumbHeight(50, 2000, 1000, 96))
    }

    @Test
    fun thumbTopFollowsTheOffset() {
        assertEquals(0, FastScrollMath.thumbTop(1000, 100, 10_000, 1000, 0))
        assertEquals(900, FastScrollMath.thumbTop(1000, 100, 10_000, 1000, 9000))
        assertEquals(450, FastScrollMath.thumbTop(1000, 100, 10_000, 1000, 4500))
        assertEquals(900, FastScrollMath.thumbTop(1000, 100, 10_000, 1000, 99_999))
    }

    @Test
    fun dragMapsOntoPositions() {
        assertEquals(0, FastScrollMath.positionFor(-50f, 1000, 100, 501))
        assertEquals(0, FastScrollMath.positionFor(0f, 1000, 100, 501))
        assertEquals(250, FastScrollMath.positionFor(450f, 1000, 100, 501))
        assertEquals(500, FastScrollMath.positionFor(900f, 1000, 100, 501))
        assertEquals(500, FastScrollMath.positionFor(5000f, 1000, 100, 501))
        assertEquals(0, FastScrollMath.positionFor(100f, 1000, 100, 0))
    }

    /** Fix round 1: only a touch ON the thumb drags; the edge band alone does not. */
    @Test
    fun dragStartsOnlyOnTheThumb() {
        val right = 1000f
        fun hit(x: Float, y: Float) = FastScrollMath.hitsThumb(x, y, right, 14f, 8f, 400, 100)
        assertTrue(hit(995f, 450f))
        assertTrue(hit(979f, 400f)) // left grace: 14 + 8 px
        assertTrue(hit(999f, 500f))
        // In the old 28 dp band but beside the thumb: the row's check mark gets it.
        assertFalse(hit(960f, 450f))
        // At the edge, above or below the thumb: never a drag.
        assertFalse(hit(995f, 390f))
        assertFalse(hit(995f, 510f))
        assertFalse(hit(1001f, 450f))
        // No thumb, no drag.
        assertFalse(FastScrollMath.hitsThumb(995f, 0f, right, 14f, 8f, 0, 0))
    }
}
