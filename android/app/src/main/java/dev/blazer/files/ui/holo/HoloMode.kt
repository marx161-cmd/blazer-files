package dev.blazer.files.ui.holo

/**
 * The holo flicker, lighter than the launcher dock.
 *
 * Reference: `lawnchair/assets/edgedock/dock.agsl` (the owner's edge dock:
 * upward scan lines, a slight colour split, a gentle shimmer, an occasional
 * short dropout, a light bar sweeping up).  Here it is only an overlay on the
 * pane, tuned down so text stays readable:
 *
 * | parameter        | dock (rest) | light (default) | strong |
 * |------------------|-------------|-----------------|--------|
 * | scan depth       | 10 %        | 5 %             | 10 %   |
 * | shimmer          | 5 %         | 2 %             | 4 %    |
 * | colour split     | 1.6 px      | 0 px            | 0.8 px |
 * | sweep brightness | 67 %        | 8 %             | 20 %   |
 * | tick             | 60 fps      | 10 fps          | 10 fps |
 *
 * No continuous redraw when nothing moves: the layer only ticks while the
 * window is visible, and a tick invalidates one small overlay view.
 */
enum class HoloMode {
    OFF,
    LIGHT,
    STRONG;

    data class Params(
        /** Fraction of the background darkening at a scan line trough. */
        val scanDepth: Float,
        /** Distance between scan lines in dp. */
        val scanSpacingDp: Float,
        /** Shimmer amplitude, fraction of brightness. */
        val shimmer: Float,
        /** Horizontal colour split in px (0 = none). */
        val splitPx: Float,
        /** Brightness of the upward sweep, fraction. */
        val sweep: Float,
        /** Tick period in ms while visible. */
        val tickMs: Long,
        /** Alpha of the pulsing rim on the selected row. */
        val selectionPulse: Float,
    )

    val params: Params
        get() = when (this) {
            OFF -> Params(0f, 4f, 0f, 0f, 0f, 0L, 0f)
            LIGHT -> Params(0.05f, 3f, 0.02f, 0f, 0.08f, 100L, 0.10f)
            STRONG -> Params(0.10f, 3f, 0.04f, 0.8f, 0.20f, 90L, 0.22f)
        }

    val isOn: Boolean get() = this != OFF

    companion object {
        val DEFAULT = LIGHT

        /** Stored preference value. */
        fun ofPref(value: Int): HoloMode = when (value) {
            0 -> OFF
            2 -> STRONG
            else -> LIGHT
        }

        fun prefOf(mode: HoloMode): Int = when (mode) {
            OFF -> 0
            LIGHT -> 1
            STRONG -> 2
        }
    }
}
