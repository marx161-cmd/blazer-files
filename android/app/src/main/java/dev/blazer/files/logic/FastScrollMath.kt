package dev.blazer.files.logic

import kotlin.math.roundToInt

/**
 * The pane's drag-to-scroll thumb (round 1, 2026-12-16), as plain numbers.
 *
 * RecyclerView's own fast scroller sizes the thumb by `extent² / range` with no
 * floor, so a 20,000-row folder gets a thumb a few pixels tall that nobody can
 * grab.  Here the thumb has a minimum height and the drag maps the thumb's top
 * linearly onto the adapter positions.
 */
object FastScrollMath {

    /** True when the list is long enough to need a thumb at all. */
    fun scrollable(range: Int, extent: Int): Boolean = extent in 1 until range

    /** Thumb height in px for a track of [track] px: proportional, never below [minThumb]. */
    fun thumbHeight(track: Int, range: Int, extent: Int, minThumb: Int): Int {
        if (!scrollable(range, extent) || track <= 0) return 0
        val proportional = (track.toLong() * extent / range).toInt()
        return proportional.coerceAtLeast(minThumb).coerceAtMost(track)
    }

    /** Thumb top in px (0 at the top of the track) for scroll [offset]. */
    fun thumbTop(track: Int, thumb: Int, range: Int, extent: Int, offset: Int): Int {
        val travel = track - thumb
        val scroll = range - extent
        if (travel <= 0 || scroll <= 0) return 0
        val f = offset.coerceIn(0, scroll).toDouble() / scroll
        return (f * travel).roundToInt()
    }

    /**
     * The adapter position to show at the top when the thumb's top is dragged
     * to [top] px: 0 at the top of the track, the last row at the bottom.
     */
    fun positionFor(top: Float, track: Int, thumb: Int, itemCount: Int): Int {
        if (itemCount <= 0) return 0
        val travel = track - thumb
        if (travel <= 0) return 0
        val f = (top / travel).coerceIn(0f, 1f)
        return (f * (itemCount - 1)).roundToInt()
    }

    /**
     * True when a touch at ([x], [y]) starts a drag: only ON the drawn thumb —
     * the [thumbWidth] px wide strip at the [right] edge, from [thumbTop] for
     * [thumbHeight] px — with [slop] px of grace to its left only.  Being in
     * the edge band is not enough: a row's check mark at the right edge keeps
     * every tap that misses the thumb itself.
     */
    fun hitsThumb(
        x: Float,
        y: Float,
        right: Float,
        thumbWidth: Float,
        slop: Float,
        thumbTop: Int,
        thumbHeight: Int,
    ): Boolean {
        if (thumbHeight <= 0) return false
        if (x > right || x < right - thumbWidth - slop) return false
        return y >= thumbTop && y <= thumbTop + thumbHeight
    }
}
