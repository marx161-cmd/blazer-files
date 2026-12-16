package dev.blazer.files.ui

import android.content.Context
import android.graphics.Canvas
import android.graphics.Paint
import android.graphics.RectF
import android.os.SystemClock
import android.util.AttributeSet
import android.util.TypedValue
import android.view.MotionEvent
import android.view.View
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import dev.blazer.files.R
import dev.blazer.files.logic.FastScrollMath
import dev.blazer.files.logic.IconTable

/**
 * A draggable scroll thumb over the pane's list, in the glass style: a thin
 * teal hairline track and a rounded teal thumb at the right edge.
 *
 * It appears while the list scrolls and fades 1.5 s after; while visible, a
 * touch that starts ON the drawn thumb ([FastScrollMath.hitsThumb]) drags the
 * list.  Every other touch — the rest of the edge band included — falls
 * through to the rows below, so the rows' check marks at the right edge keep
 * working whether the thumb is shown or not.
 * Numbers in [FastScrollMath].
 */
class FastScrollBar @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null,
) : View(context, attrs) {

    private val density = resources.displayMetrics.density
    private val minThumb = (48 * density).toInt()
    private val slop = 4 * density
    private val thumbWidth = 4 * density
    private val dragWidth = 7 * density

    private val accent: Int = run {
        val tv = TypedValue()
        if (context.theme.resolveAttribute(R.attr.blazerIcon, tv, true)) tv.data else IconTable.TEAL
    }
    private val thumbPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { color = accent }
    private val trackPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply {
        color = accent
        alpha = 60
        strokeWidth = density
    }
    private val rect = RectF()

    private var list: RecyclerView? = null
    private var dragging = false
    private var grabOffset = 0f
    private var shownUntil = 0L
    private var thumbTop = 0
    private var thumbHeight = 0

    private val hide = Runnable { invalidate() }

    init {
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
    }

    fun attach(rv: RecyclerView) {
        list = rv
        rv.addOnScrollListener(object : RecyclerView.OnScrollListener() {
            override fun onScrolled(recyclerView: RecyclerView, dx: Int, dy: Int) {
                if (dy != 0 || dragging) show()
            }
        })
    }

    private fun visibleNow(): Boolean = dragging || SystemClock.uptimeMillis() < shownUntil

    private fun show() {
        shownUntil = SystemClock.uptimeMillis() + SHOW_MS
        removeCallbacks(hide)
        postDelayed(hide, SHOW_MS + 16)
        invalidate()
    }

    private fun measureThumb(): Boolean {
        val rv = list ?: return false
        val range = rv.computeVerticalScrollRange()
        val extent = rv.computeVerticalScrollExtent()
        if (!FastScrollMath.scrollable(range, extent)) return false
        val track = height - paddingTop - paddingBottom
        thumbHeight = FastScrollMath.thumbHeight(track, range, extent, minThumb)
        thumbTop = paddingTop + FastScrollMath.thumbTop(
            track, thumbHeight, range, extent, rv.computeVerticalScrollOffset(),
        )
        return thumbHeight > 0
    }

    override fun onDraw(canvas: Canvas) {
        super.onDraw(canvas)
        if (!visibleNow() || !measureThumb()) return
        val right = width - paddingEnd.toFloat()
        val x = right - dragWidth / 2
        canvas.drawLine(x, paddingTop.toFloat(), x, (height - paddingBottom).toFloat(), trackPaint)
        val w = if (dragging) dragWidth else thumbWidth
        rect.set(right - (dragWidth + w) / 2, thumbTop.toFloat(), right - (dragWidth - w) / 2, (thumbTop + thumbHeight).toFloat())
        canvas.drawRoundRect(rect, w / 2, w / 2, thumbPaint)
    }

    override fun onTouchEvent(event: MotionEvent): Boolean {
        val rv = list ?: return false
        when (event.actionMasked) {
            MotionEvent.ACTION_DOWN -> {
                if (!visibleNow() || !measureThumb()) return false
                val right = width - paddingEnd.toFloat()
                if (!FastScrollMath.hitsThumb(event.x, event.y, right, dragWidth, slop, thumbTop, thumbHeight)) {
                    return false
                }
                dragging = true
                grabOffset = (event.y - thumbTop).coerceIn(0f, thumbHeight.toFloat())
                rv.stopScroll()
                parent?.requestDisallowInterceptTouchEvent(true)
                show()
                return true
            }
            MotionEvent.ACTION_MOVE -> {
                if (!dragging) return false
                val track = height - paddingTop - paddingBottom
                val top = event.y - paddingTop - grabOffset
                val count = rv.adapter?.itemCount ?: 0
                val pos = FastScrollMath.positionFor(top, track, thumbHeight, count)
                (rv.layoutManager as? LinearLayoutManager)?.scrollToPositionWithOffset(pos, 0)
                show()
                return true
            }
            MotionEvent.ACTION_UP, MotionEvent.ACTION_CANCEL -> {
                if (!dragging) return false
                dragging = false
                parent?.requestDisallowInterceptTouchEvent(false)
                if (event.actionMasked == MotionEvent.ACTION_UP) performClick()
                show()
                return true
            }
        }
        return dragging
    }

    /** A drag is not a click; nothing listens, but accessibility services may. */
    override fun performClick(): Boolean = super.performClick()

    override fun onDetachedFromWindow() {
        removeCallbacks(hide)
        super.onDetachedFromWindow()
    }

    companion object {
        private const val SHOW_MS = 1500L
    }
}
