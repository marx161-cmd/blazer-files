package dev.blazer.files.ui

import android.os.Build
import android.os.Bundle
import android.view.View
import android.view.WindowManager
import androidx.appcompat.app.AppCompatActivity
import androidx.appcompat.app.AppCompatDelegate
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import androidx.core.view.WindowInsetsControllerCompat
import dev.blazer.files.R
import dev.blazer.files.logic.GlassPalette

/**
 * Theme + edge-to-edge plumbing shared by every screen.
 *
 * targetSdk 36 forces edge-to-edge on Android 16, so the insets are applied by
 * us: each activity calls [applyEdgeToEdge] on its root and gets a padded
 * layout, never a covered one.
 *
 * Glass is the default: the window itself is translucent and shows the system
 * wallpaper (`windowShowWallpaper`, which works for the system uid too); the
 * panels are dark glass on top.  From API 31 the window also asks for
 * cross-window blur; where the window manager refuses it (or the device has
 * blur off) the look falls back to the tint alone, silently.
 */
open class BlazerActivity : AppCompatActivity() {

    val prefs: Prefs by lazy { Prefs.of(this) }

    /** True when the glass window actually got blur behind it. */
    @Volatile
    var blurActive: Boolean = false
        private set

    override fun onCreate(savedInstanceState: Bundle?) {
        setTheme(themeStyle())
        super.onCreate(savedInstanceState)
        WindowCompat.setDecorFitsSystemWindows(window, false)
        if (glass()) applyGlassWindow()
        // Lawnchair's fonts from the last read, before any layout is inflated.
        LawnchairTypefaces.warm(this)
    }

    /** [LawnchairTypefaces.generation] this screen's views were drawn with. */
    private var fontsSeen = -1

    private val fontsListener: () -> Unit = { applyFonts() }

    override fun onResume() {
        super.onResume()
        LawnchairTypefaces.addListener(fontsListener)
        if (fontsSeen != LawnchairTypefaces.generation) applyFonts()
        // A font changed in Lawnchair meanwhile shows when Blazer comes back.
        LawnchairTypefaces.refresh(this)
    }

    override fun onPause() {
        LawnchairTypefaces.removeListener(fontsListener)
        super.onPause()
    }

    /** Draws the screen in the current Lawnchair fonts (views on screen, toolbars, then the subclass). */
    private fun applyFonts() {
        fontsSeen = LawnchairTypefaces.generation
        val decor = window?.decorView ?: return
        runCatching {
            TextFonts.applyToolbars(decor)
            TextFonts.refreshTree(decor)
            onFontsChanged()
        }.onFailure { android.util.Log.w("blazer-fonts", "applying fonts failed: $it") }
    }

    /** Lists whose off-screen rows must rebind, pages built in code: redraw here. */
    protected open fun onFontsChanged() {}

    /** The style for the stored preference (0 glass, 1 light, 2 dark, 3 OLED, 4 system). */
    protected fun themeStyle(): Int = when (GlassPalette.styleOf(prefs.theme)) {
        GlassPalette.Style.GLASS -> R.style.Theme_Blazer_Glass
        GlassPalette.Style.OLED -> R.style.Theme_Blazer_Oled
        else -> R.style.Theme_Blazer
    }

    protected fun glass(): Boolean = GlassPalette.styleOf(prefs.theme) == GlassPalette.Style.GLASS

    /**
     * Ask for blur behind the window and keep the wallpaper visible.  A system
     * app is allowed to draw the wallpaper; no permission is involved, and a
     * refused blur is not an error.
     */
    private fun applyGlassWindow() {
        window.addFlags(WindowManager.LayoutParams.FLAG_SHOW_WALLPAPER)
        if (Build.VERSION.SDK_INT < 31) return
        val radiusDp = GlassPalette.tokensFor(GlassPalette.Style.GLASS).blurRadiusDp
        val radiusPx = (radiusDp * resources.displayMetrics.density).toInt()
        try {
            val wm = getSystemService(WindowManager::class.java)
            val supported = wm != null && wm.isCrossWindowBlurEnabled
            val radius = GlassPalette.blurRadiusFor(GlassPalette.Style.GLASS, Build.VERSION.SDK_INT, supported)
            if (radius <= 0) return
            window.addFlags(WindowManager.LayoutParams.FLAG_BLUR_BEHIND)
            val attrs = window.attributes
            attrs.blurBehindRadius = radiusPx
            window.attributes = attrs
            blurActive = true
        } catch (t: Throwable) {
            // No blur: the tint is the fallback, and that is the whole story.
            blurActive = false
        }
    }

    /** Resolve one theme attribute to an ARGB colour (rows, labels, dialogs). */
    fun themeColor(attr: Int): Int {
        val tv = android.util.TypedValue()
        if (!theme.resolveAttribute(attr, tv, true)) return dev.blazer.files.logic.IconTable.TEAL
        return if (tv.type >= android.util.TypedValue.TYPE_FIRST_COLOR_INT &&
            tv.type <= android.util.TypedValue.TYPE_LAST_COLOR_INT
        ) {
            tv.data
        } else {
            androidx.core.content.ContextCompat.getColor(this, tv.resourceId)
        }
    }

    protected fun applyEdgeToEdge(root: View) {        val light = !isNightMode()
        WindowInsetsControllerCompat(window, root).apply {
            isAppearanceLightStatusBars = light
            isAppearanceLightNavigationBars = light
        }
        ViewCompat.setOnApplyWindowInsetsListener(root) { view, insets ->
            val bars = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or
                    WindowInsetsCompat.Type.displayCutout() or
                    WindowInsetsCompat.Type.ime()
            )
            view.setPadding(bars.left, bars.top, bars.right, bars.bottom)
            insets
        }
        ViewCompat.requestApplyInsets(root)
    }

    private fun isNightMode(): Boolean {
        if (glass()) return true
        val mask = resources.configuration.uiMode and android.content.res.Configuration.UI_MODE_NIGHT_MASK
        return mask == android.content.res.Configuration.UI_MODE_NIGHT_YES
    }

    companion object {
        /** Applies the stored theme preference globally (call once, from the app). */
        fun applyNightMode(value: Int) {
            val mode = when (GlassPalette.styleOf(value)) {
                GlassPalette.Style.LIGHT -> AppCompatDelegate.MODE_NIGHT_NO
                // Glass sits on a wallpaper in either system mode; its own
                // colours are always the dark set, so keep the dark framework
                // theme for dialogs and text selection handles.
                GlassPalette.Style.GLASS -> AppCompatDelegate.MODE_NIGHT_YES
                GlassPalette.Style.DARK, GlassPalette.Style.OLED -> AppCompatDelegate.MODE_NIGHT_YES
                GlassPalette.Style.SYSTEM -> AppCompatDelegate.MODE_NIGHT_FOLLOW_SYSTEM
            }
            if (AppCompatDelegate.getDefaultNightMode() != mode) {
                AppCompatDelegate.setDefaultNightMode(mode)
            }
        }
    }
}
