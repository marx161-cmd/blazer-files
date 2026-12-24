package dev.blazer.files.ui.viewer

/*
 * The picture viewer.  Its core is twig's (https://github.com/dev2ex/twig,
 * GPL-3.0) `ImageViewerActivity`: one zoomable view, a swipe pages, the
 * current picture stays while the next one loads, a byte-bounded bitmap
 * cache, the next picture decoded ahead, a hi-res region when zoomed in.
 * Rewritten for Blazer 2026-12-24 without twig's slideshow, shuffle, delete,
 * selection sync and auto-rotate; files come from the pane (ViewerItem) and
 * are read through ViewerSource.  See NOTICE.
 */

import android.content.ClipData
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.RectF
import android.graphics.drawable.Animatable
import android.os.Bundle
import android.util.LruCache
import android.view.Gravity
import android.view.Menu
import android.view.MenuItem
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.widget.Toolbar
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import dev.blazer.files.Core
import dev.blazer.files.R
import dev.blazer.files.logic.ViewerRules
import dev.blazer.files.ui.BlazerActivity
import java.io.File
import java.util.concurrent.Executors

class ImageViewerActivity : BlazerActivity() {

    private lateinit var image: ZoomableImageView
    private lateinit var toolbar: Toolbar
    private lateinit var spinner: ProgressBar
    private lateinit var message: TextView

    private var items: List<ViewerItem> = emptyList()
    @Volatile
    private var pos = 0

    @Volatile
    private var destroyed = false

    /** Decoded pictures by index, bounded by bytes (twig: a quarter of the heap). */
    private val cache = object : LruCache<Int, Decoded>(
        ((Runtime.getRuntime().maxMemory() / 4) / 1024).toInt().coerceAtLeast(16 * 1024),
    ) {
        override fun sizeOf(key: Int, value: Decoded) = value.bmp.byteCount / 1024
    }

    /** Local files (own path or cache copy) by index. */
    private val files = HashMap<Int, File>()

    /** The live animation of the picture on screen (never cached). */
    private var animation: Pair<Int, AnimatedImage>? = null

    /** Why a picture could not be shown, by index. */
    private val failed = HashMap<Int, String>()

    /** The one load in flight (index), or -1: loads run one after the other. */
    private var loading = -1
    private var shownIndex = -1
    private var shownDecoded: Decoded? = null
    private var hiResToken = 0

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val pending = pendingItems
        pendingItems = null
        if (pending == null || pending.first.isEmpty()) {
            // Process restarted under the viewer: the list lived in memory only.
            finish()
            return
        }
        items = pending.first
        pos = pending.second.coerceIn(0, items.lastIndex)
        if (savedInstanceState == null) ViewerSource.clearCache(this)

        val root = FrameLayout(this).apply { setBackgroundColor(Color.BLACK) }
        image = ZoomableImageView(this)
        root.addView(image, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        message = dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.VIEWER_CHROME).apply {
            setTextColor(0xFFDDDDDD.toInt())
            textSize = 15f
            gravity = Gravity.CENTER
            visibility = View.GONE
            setPadding(dp(24), dp(24), dp(24), dp(24))
        }
        root.addView(message, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.CENTER))

        val bar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setBackgroundColor(0x99000000.toInt())
            gravity = Gravity.CENTER_VERTICAL
        }
        toolbar = Toolbar(this).apply {
            setTitleTextColor(Color.WHITE)
            setSubtitleTextColor(0xFFCCCCCC.toInt())
        }
        bar.addView(toolbar, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        spinner = ProgressBar(this).apply {
            isIndeterminate = true
            visibility = View.GONE
        }
        bar.addView(spinner, LinearLayout.LayoutParams(dp(28), dp(28)).apply { marginEnd = dp(12) })
        root.addView(bar, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.TOP))
        setContentView(root)

        WindowCompat.setDecorFitsSystemWindows(window, false)
        WindowInsetsControllerCompat(window, root).apply {
            isAppearanceLightStatusBars = false
            isAppearanceLightNavigationBars = false
        }
        ViewCompat.setOnApplyWindowInsetsListener(root) { _, insets ->
            val bars = insets.getInsets(WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout())
            bar.setPadding(bars.left, bars.top, bars.right, 0)
            insets
        }
        setSupportActionBar(toolbar)
        supportActionBar?.setDisplayHomeAsUpEnabled(true)
        toolbar.navigationIcon?.setTint(Color.WHITE)
        toolbar.overflowIcon?.setTint(Color.WHITE)

        image.onTap = { toggleBars(bar) }
        image.onPage = { dir -> go(dir) }
        image.onNeedHiRes = { rect, scale -> loadHiRes(rect, scale) }

        showCurrent()
    }

    override fun onCreateOptionsMenu(menu: Menu): Boolean {
        menu.add(0, MENU_OPEN_WITH, 0, R.string.action_open_with)
        menu.add(0, MENU_SHARE, 1, R.string.action_share)
        return true
    }

    override fun onOptionsItemSelected(item: MenuItem): Boolean {
        val cur = items.getOrNull(pos) ?: return true
        when (item.itemId) {
            android.R.id.home -> finish()
            MENU_OPEN_WITH -> ViewerIntents.openWith(this, cur)
            MENU_SHARE -> ViewerIntents.share(this, cur)
            else -> return super.onOptionsItemSelected(item)
        }
        return true
    }

    private fun toggleBars(bar: View) {
        val show = bar.visibility != View.VISIBLE
        bar.visibility = if (show) View.VISIBLE else View.GONE
        val c = WindowCompat.getInsetsController(window, window.decorView)
        c.systemBarsBehavior = WindowInsetsControllerCompat.BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE
        if (show) c.show(WindowInsetsCompat.Type.systemBars()) else c.hide(WindowInsetsCompat.Type.systemBars())
    }

    private fun go(delta: Int) {
        val next = pos + delta
        if (next !in items.indices) {
            Toast.makeText(this, if (delta > 0) R.string.viewer_last_picture else R.string.viewer_first_picture, Toast.LENGTH_SHORT).show()
            return
        }
        pos = next
        showCurrent()
    }

    /** Puts the current picture on screen if it is ready, else keeps the old one under the spinner. */
    private fun showCurrent() {
        val cur = items[pos]
        toolbar.title = cur.name
        toolbar.subtitle = ViewerRules.positionLabel(pos, items.size)
        setTaskDescription(android.app.ActivityManager.TaskDescription.Builder().setLabel(cur.name).build())
        stopAnimation(keep = pos)
        val anim = animation?.takeIf { it.first == pos }?.second
        val decoded = cache.get(pos)
        val error = failed[pos]
        when {
            anim != null -> {
                message.visibility = View.GONE
                image.setImageDrawable(null)
                image.setAnimatedImage(anim.drawable, anim.actual)
                (anim.drawable as? Animatable)?.start()
                shownIndex = pos
                shownDecoded = null
            }
            decoded != null -> {
                message.visibility = View.GONE
                showDecoded(pos, decoded)
            }
            error != null -> {
                image.setImageDrawable(null)
                shownIndex = -1
                shownDecoded = null
                message.text = getString(R.string.viewer_picture_failed, error)
                message.visibility = View.VISIBLE
            }
            else -> {
                // Not ready yet: never the old picture under the new name.
                message.visibility = View.GONE
                image.setImageDrawable(null)
                shownIndex = -1
                shownDecoded = null
            }
        }
        prune()
        pump()
        updateSpinner()
    }

    private fun showDecoded(index: Int, d: Decoded) {
        ++hiResToken
        image.setImage(d.bmp, d.actual)
        shownIndex = index
        shownDecoded = d
    }

    /** Indices whose GIF / WebP file was already checked for animation. */
    private val animChecked = HashSet<Int>()

    /** Starts the next needed load: current, next, previous (ViewerRules.loadOrder). */
    private fun pump() {
        if (loading >= 0 || destroyed) return
        for (i in ViewerRules.loadOrder(pos, items.size)) {
            if (failed.containsKey(i)) continue
            val needAnim = i == pos && ViewerRules.mayAnimate(items[i].name) && !animChecked.contains(i)
            if (cache.get(i) != null && !needAnim) continue
            if (animation?.first == i) continue
            load(i, needAnim)
            return
        }
    }

    private fun load(index: Int, tryAnimation: Boolean) {
        loading = index
        updateSpinner()
        val item = items[index]
        val app = applicationContext
        val existing = files[index]
        ViewerSource.run(item) {
            var file: File? = null
            var decoded: Decoded? = null
            var anim: AnimatedImage? = null
            var error: String? = null
            try {
                file = existing ?: ViewerSource.materialize(app, item) {
                    destroyed || !ViewerRules.keep(index, pos)
                }
                if (tryAnimation) anim = runCatching { decodeAnimation(app, file) }.getOrNull()
                if (anim == null && cache.get(index) == null) {
                    decoded = decodeImage(app, file)
                    if (decoded == null) error = getString(R.string.viewer_not_a_picture)
                }
            } catch (e: OutOfMemoryError) {
                error = getString(R.string.viewer_too_big)
            } catch (e: Exception) {
                error = e.message ?: e.javaClass.simpleName
            }
            Core.main {
                loading = -1
                if (destroyed) return@main
                if (file != null) files[index] = file
                if (tryAnimation) animChecked.add(index)
                if (decoded != null) cache.put(index, decoded)
                if (anim != null) {
                    stopAnimation(keep = -1)
                    animation = index to anim
                }
                if (error != null && cache.get(index) == null && anim == null) {
                    // A cancelled copy (swiped away) is not a failure.
                    if (ViewerRules.keep(index, pos)) failed[index] = error
                }
                if (index == pos) showCurrent() else {
                    prune()
                    pump()
                    updateSpinner()
                }
            }
        }
    }

    /** Drops what is far from the current picture: bitmaps, cache copies, animations. */
    private fun prune() {
        val far = files.keys.filter { !ViewerRules.keep(it, pos) && it != loading }
        for (i in far) {
            val f = files.remove(i) ?: continue
            if (ViewerSource.isCacheCopy(this, f)) f.delete()
            animChecked.remove(i)
        }
        for (i in cache.snapshot().keys) if (!ViewerRules.keep(i, pos)) cache.remove(i)
        for (i in failed.keys.toList()) if (!ViewerRules.keep(i, pos)) failed.remove(i)
    }

    private fun stopAnimation(keep: Int) {
        val a = animation ?: return
        if (a.first == keep) return
        (a.second.drawable as? Animatable)?.stop()
        animation = null
        animChecked.remove(a.first)
    }

    private fun updateSpinner() {
        val waiting = loading >= 0 || (cache.get(pos) == null && animation?.first != pos && !failed.containsKey(pos))
        spinner.visibility = if (waiting) View.VISIBLE else View.GONE
    }

    /** A sharper piece of the visible area when zoomed in past the decoded size (twig). */
    private fun loadHiRes(rect: RectF, scale: Float) {
        val d = shownDecoded ?: return
        if (d.actual <= 1f) return
        val index = shownIndex
        val vw = image.width.coerceAtLeast(1)
        val vh = image.height.coerceAtLeast(1)
        val token = ++hiResToken
        regionPool.execute {
            val bmp = try {
                decodeRegion(d, d.exifRot, rect, scale, vw, vh)
            } catch (_: Throwable) {
                null
            }
            Core.main {
                if (destroyed || token != hiResToken || bmp == null) return@main
                if (shownDecoded === d && shownIndex == index) image.setHiRes(bmp, rect)
            }
        }
    }

    override fun onResume() {
        super.onResume()
        (animation?.second?.drawable as? Animatable)?.start()
    }

    override fun onPause() {
        (animation?.second?.drawable as? Animatable)?.stop()
        super.onPause()
    }

    override fun onDestroy() {
        destroyed = true
        (animation?.second?.drawable as? Animatable)?.stop()
        animation = null
        if (isFinishing) {
            for (f in files.values) if (ViewerSource.isCacheCopy(this, f)) f.delete()
            files.clear()
        }
        super.onDestroy()
    }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()

    companion object {
        private const val MENU_OPEN_WITH = 1
        private const val MENU_SHARE = 2

        /** Region decodes: CPU on a local file, one at a time, off every IO pool. */
        private val regionPool = Executors.newSingleThreadExecutor { r ->
            Thread(r, "blazer-viewer-region").apply { isDaemon = true }
        }

        /**
         * In-process hand-over (twig): a folder's pictures never travel in the
         * intent (thousands of entries would pass binder's 1 MB limit).
         */
        @Volatile
        private var pendingItems: Pair<List<ViewerItem>, Int>? = null

        fun start(context: Context, items: List<ViewerItem>, index: Int) {
            if (items.isEmpty()) return
            pendingItems = items to index
            context.startActivity(Intent(context, ImageViewerActivity::class.java))
        }
    }
}

/** "Open with…" and "Share" from inside a viewer: our provider's document, read only. */
internal object ViewerIntents {

    fun openWith(activity: BlazerActivity, item: ViewerItem) {
        val uri = item.openUri ?: item.hostUri
        if (uri == null) {
            Toast.makeText(activity, R.string.open_not_possible, Toast.LENGTH_SHORT).show()
            return
        }
        val view = Intent(Intent.ACTION_VIEW)
            .setDataAndType(uri, item.mime)
            .addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        try {
            activity.startActivity(Intent.createChooser(view, item.name))
        } catch (e: Exception) {
            Toast.makeText(activity, R.string.open_no_app, Toast.LENGTH_SHORT).show()
        }
    }

    fun share(activity: BlazerActivity, item: ViewerItem) {
        val uri = item.openUri ?: item.hostUri
        if (uri == null) {
            Toast.makeText(activity, R.string.open_not_possible, Toast.LENGTH_SHORT).show()
            return
        }
        val send = Intent(Intent.ACTION_SEND).putExtra(Intent.EXTRA_STREAM, uri)
        send.type = item.mime
        send.clipData = ClipData.newRawUri(item.name, uri)
        send.addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        try {
            activity.startActivity(Intent.createChooser(send, activity.getString(R.string.action_share)))
        } catch (e: Exception) {
            Toast.makeText(activity, R.string.open_no_app, Toast.LENGTH_SHORT).show()
        }
    }
}
