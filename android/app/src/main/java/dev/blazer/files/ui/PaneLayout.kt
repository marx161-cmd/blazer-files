package dev.blazer.files.ui

import android.content.Context
import android.util.AttributeSet
import android.view.View
import android.view.ViewGroup
import android.widget.Scroller
import kotlin.math.roundToInt

/**
 * Two resident panes with the action column between them, after twig's
 * `PaneLayout.kt` (GPL-3.0, see NOTICE).
 *
 * Children, in order: pane A, the strip, pane B.
 * - single: A | strip | B laid out horizontally; `showPane(1)` scrolls one pane
 *   width so B appears with the strip on its left.
 * - dual: A | strip | B side by side, no scrolling.
 */
class PaneLayout @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null,
) : ViewGroup(context, attrs) {

    private val scroller = Scroller(context)
    private var paneWidth = 0
    private var stripWidth = 0

    var dual: Boolean = false
        private set

    var shownPane: Int = 0
        private set

    private val paneA: View? get() = getChildAt(0)
    private val strip: View? get() = getChildAt(1)
    private val paneB: View? get() = getChildAt(2)

    fun setDual(dual: Boolean) {
        if (this.dual == dual) return
        this.dual = dual
        if (dual) {
            shownPane = 0
            scrollTo(0, 0)
        }
        requestLayout()
    }

    fun showPane(index: Int, animate: Boolean) {
        shownPane = index.coerceIn(0, 1)
        if (dual) {
            scrollTo(0, 0)
            return
        }
        val target = if (shownPane == 0) 0 else paneWidth
        if (!animate) {
            scrollTo(target, 0)
            return
        }
        scroller.startScroll(scrollX, 0, target - scrollX, 0, 160)
        invalidate()
    }

    override fun computeScroll() {
        if (scroller.computeScrollOffset()) {
            scrollTo(scroller.currX, 0)
            postInvalidateOnAnimation()
        }
    }

    override fun onMeasure(widthMeasureSpec: Int, heightMeasureSpec: Int) {
        val width = MeasureSpec.getSize(widthMeasureSpec)
        val height = MeasureSpec.getSize(heightMeasureSpec)
        val stripSpec = MeasureSpec.makeMeasureSpec(STRIP_DP.dp.toInt(), MeasureSpec.EXACTLY)
        strip?.measure(stripSpec, MeasureSpec.makeMeasureSpec(height, MeasureSpec.EXACTLY))
        stripWidth = strip?.measuredWidth ?: STRIP_DP.dp.toInt()

        paneWidth = if (dual) (width - stripWidth) / 2 else (width - stripWidth).coerceAtLeast(0)
        val paneSpec = MeasureSpec.makeMeasureSpec(paneWidth, MeasureSpec.EXACTLY)
        val paneHeight = MeasureSpec.makeMeasureSpec(height, MeasureSpec.EXACTLY)
        paneA?.measure(paneSpec, paneHeight)
        paneB?.measure(paneSpec, paneHeight)
        setMeasuredDimension(width, height)
    }

    override fun onLayout(changed: Boolean, l: Int, t: Int, r: Int, b: Int) {
        val h = b - t
        if (dual) {
            paneA?.layout(0, 0, paneWidth, h)
            strip?.layout(paneWidth, 0, paneWidth + stripWidth, h)
            paneB?.layout(paneWidth + stripWidth, 0, 2 * paneWidth + stripWidth, h)
            scrollTo(0, 0)
        } else {
            paneA?.layout(0, 0, paneWidth, h)
            strip?.layout(paneWidth, 0, paneWidth + stripWidth, h)
            val w = r - l
            paneB?.layout(w, 0, w + paneWidth, h)
            val target = if (shownPane == 0) 0 else paneWidth
            scrollTo(target, 0)
        }
    }

    private val Float.dp: Float get() = this * resources.displayMetrics.density

    companion object {
        private const val STRIP_DP = 52f
        fun stripDp(context: Context): Int = (STRIP_DP * context.resources.displayMetrics.density).roundToInt()
    }
}
