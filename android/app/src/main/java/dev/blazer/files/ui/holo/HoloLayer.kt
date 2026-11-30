package dev.blazer.files.ui.holo

import android.content.Context
import android.graphics.Canvas
import android.graphics.Color
import android.graphics.LinearGradient
import android.graphics.Paint
import android.graphics.RuntimeShader
import android.graphics.Shader
import android.os.Build
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.util.AttributeSet
import android.view.View
import androidx.recyclerview.widget.RecyclerView
import dev.blazer.files.logic.GlassPalette

/**
 * The flicker layer: a transparent, non-interactive view drawn over one pane.
 *
 * Cost, by design:
 * - no tick at all when [HoloMode.OFF] or when the window is not visible
 *   (`isShown` is false behind another app, during a dialog transition, etc.);
 * - otherwise one `invalidate()` of THIS view every 90-100 ms (10 fps), not of
 *   the list: the overlay is a handful of rectangles, and the RecyclerView is
 *   not redrawn unless something else changes;
 * - API 33+: one `RuntimeShader` (a full-pane rect, GPU).  API < 33 or a
 *   refused shader: a vertical [`LinearGradient`] sweep plus scene-graph-free
 *   line rectangles (bounded: one per `scanSpacingDp`).
 */
class HoloLayer @JvmOverloads constructor(
    context: Context,
    attrs: AttributeSet? = null,
) : View(context, attrs) {

    private val handler = Handler(Looper.getMainLooper())
    private var mode: HoloMode = HoloMode.OFF
    private var target: RecyclerView? = null
    private var startedAt = 0L
    private var running = false

    private val density = resources.displayMetrics.density

    private val shaderPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { isDither = true }
    private var runtime: RuntimeShader? = null
    private var shaderFailed = false

    private val linePaint = Paint().apply { style = Paint.Style.FILL }
    private val sweepPaint = Paint().apply { style = Paint.Style.FILL }
    private var sweepGradient: Shader? = null
    private var gradientHeight = 0

    private val rimPaint = Paint(Paint.ANTI_ALIAS_FLAG).apply { style = Paint.Style.STROKE }

    private val ticker = object : Runnable {
        override fun run() {
            if (!running) return
            // Stop while nothing can be seen: no redraw, no timer churn.
            if (!isShown || mode == HoloMode.OFF) {
                running = false
                return
            }
            invalidate()
            handler.postDelayed(this, mode.params.tickMs)
        }
    }

    init {
        setWillNotDraw(false)
        isClickable = false
        isFocusable = false
        importantForAccessibility = IMPORTANT_FOR_ACCESSIBILITY_NO
        if (Build.VERSION.SDK_INT >= 33 && !shaderFailed) {
            runtime = try {
                RuntimeShader(HoloShader.SOURCE)
            } catch (t: Throwable) {
                shaderFailed = true
                null
            }
        }
    }

    /** Called by the pane; the list is only used to find the selected row. */
    fun attach(mode: HoloMode, list: RecyclerView) {
        this.mode = mode
        this.target = list
        startedAt = SystemClock.uptimeMillis()
        if (mode.isOn) start() else stop()
        invalidate()
    }

    fun setMode(mode: HoloMode) {
        this.mode = mode
        if (mode.isOn) start() else stop()
        invalidate()
    }

    private fun start() {
        if (running) return
        running = true
        startedAt = SystemClock.uptimeMillis()
        handler.postDelayed(ticker, mode.params.tickMs)
    }

    private fun stop() {
        running = false
        handler.removeCallbacks(ticker)
    }

    override fun onAttachedToWindow() {
        super.onAttachedToWindow()
        if (mode.isOn) start()
    }

    override fun onDetachedFromWindow() {
        stop()
        super.onDetachedFromWindow()
    }

    override fun onVisibilityChanged(changedView: View, visibility: Int) {
        super.onVisibilityChanged(changedView, visibility)
        if (visibility != VISIBLE) stop() else if (mode.isOn) start()
    }

    override fun onWindowVisibilityChanged(visibility: Int) {
        super.onWindowVisibilityChanged(visibility)
        if (visibility != VISIBLE) stop() else if (mode.isOn) start()
    }

    private fun seconds(): Float = (SystemClock.uptimeMillis() - startedAt) / 1000f

    override fun onDraw(canvas: Canvas) {
        if (!mode.isOn || width == 0 || height == 0) return
        val p = mode.params
        val t = seconds()
        val strength = if (mode == HoloMode.LIGHT) 0.55f else 1f

        if (runtime != null && Build.VERSION.SDK_INT >= 33) {
            val r = runtime!!
            r.setFloatUniform("iResolution", width.toFloat(), height.toFloat())
            r.setFloatUniform("iTime", t)
            r.setFloatUniform("iStrength", strength)
            r.setColorUniform("iTint", GlassPalette.TEAL)
            shaderPaint.shader = r
            canvas.drawRect(0f, 0f, width.toFloat(), height.toFloat(), shaderPaint)
        } else {
            drawFallback(canvas, t, p, strength)
        }
        drawSelectionPulse(canvas, t, p)
    }

    /** The pre-33 path: dark scan lines and one moving teal band. */
    private fun drawFallback(canvas: Canvas, t: Float, p: HoloMode.Params, strength: Float) {
        val spacing = (p.scanSpacingDp * density).coerceAtLeast(2f)
        val alpha = (p.scanDepth * strength * 255 * 1.4f).toInt().coerceIn(0, 60)
        linePaint.color = Color.argb(alpha, 0, 0, 0)
        var y = (t * 30f) % spacing
        while (y < height) {
            canvas.drawRect(0f, y, width.toFloat(), y + 1f, linePaint)
            y += spacing
        }
        if (gradientHeight != height) {
            gradientHeight = height
            sweepGradient = LinearGradient(
                0f, 0f, 0f, height.toFloat(),
                intArrayOf(
                    Color.TRANSPARENT,
                    Color.argb((p.sweep * strength * 160).toInt().coerceIn(0, 60), 0x66, 0xFF, 0xE8),
                    Color.TRANSPARENT,
                ),
                floatArrayOf(0f, 0.5f, 1f),
                Shader.TileMode.CLAMP,
            )
            sweepPaint.shader = sweepGradient
        }
        val ph = (t / 3.2f) % 1f
        val bandCentre = height * (1.15f - ph * 1.4f)
        val band = height * 0.16f
        canvas.save()
        canvas.translate(0f, bandCentre - height * 0.5f)
        canvas.drawRect(0f, 0f, width.toFloat(), band, sweepPaint)
        canvas.restore()
    }

    /** Faint pulsing rim on the current/selected row (the "flicker" on selection). */
    private fun drawSelectionPulse(canvas: Canvas, t: Float, p: HoloMode.Params) {
        val list = target ?: return
        if (p.selectionPulse <= 0f || list.childCount == 0) return
        val pulse = 0.5f + 0.5f * kotlin.math.sin(t * 2.4f)
        val alpha = (p.selectionPulse * 255 * (0.35f + 0.65f * pulse)).toInt().coerceIn(0, 90)
        rimPaint.color = Color.argb(alpha, 0x66, 0xFF, 0xE8)
        rimPaint.strokeWidth = 1f * density
        for (i in 0 until list.childCount) {
            val child = list.getChildAt(i) ?: continue
            if (!child.isActivated && !child.isSelected) continue
            val top = child.top.toFloat()
            val bottom = child.bottom.toFloat()
            if (bottom < 0 || top > height) continue
            canvas.drawLine(0f, top, width.toFloat(), top, rimPaint)
            canvas.drawLine(0f, bottom, width.toFloat(), bottom, rimPaint)
            // Local shimmer over the highlight, same phase as the scan lines.
            val local = 0.5f + 0.5f * kotlin.math.sin((child.top + t * 30f) * 0.06f)
            linePaint.color = Color.argb((p.selectionPulse * 40 * local).toInt(), 0x66, 0xFF, 0xE8)
            canvas.drawRect(0f, top, width.toFloat(), top + (bottom - top) * 0.18f, linePaint)
        }
    }
}
