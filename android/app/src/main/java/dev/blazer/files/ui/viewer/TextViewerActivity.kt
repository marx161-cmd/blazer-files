package dev.blazer.files.ui.viewer

/*
 * Read-only text and Markdown viewer.  The Markdown page is twig's
 * (https://github.com/dev2ex/twig, GPL-3.0) way: its own Markdown → HTML
 * (`logic/MarkdownHtml.kt`) in a WebView with JavaScript and network loads
 * off.  The text part is Blazer's own (2026-12-24): no editor, the text is
 * laid out in blocks in a list so a large log opens at once.  See NOTICE.
 */

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.graphics.Color
import android.graphics.Typeface
import android.os.Bundle
import android.view.Menu
import android.view.MenuItem
import android.view.View
import android.view.ViewGroup
import android.webkit.WebResourceRequest
import android.webkit.WebResourceResponse
import android.webkit.WebView
import android.webkit.WebViewClient
import android.widget.FrameLayout
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.widget.Toolbar
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import dev.blazer.files.Core
import dev.blazer.files.Format
import dev.blazer.files.R
import dev.blazer.files.logic.MarkdownHtml
import dev.blazer.files.logic.ViewerRules
import dev.blazer.files.ui.BlazerActivity

class TextViewerActivity : BlazerActivity() {

    private lateinit var item: ViewerItem
    private lateinit var toolbar: Toolbar
    private lateinit var body: FrameLayout
    private lateinit var list: RecyclerView
    private lateinit var progress: ProgressBar
    private lateinit var note: TextView
    private var web: WebView? = null

    private var markdown = false
    private var rendered = false
    private var text: String? = null
    private var blocks: IntArray = intArrayOf(0)
    private var destroyed = false

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        val pending = pendingItem
        pendingItem = null
        if (pending == null) {
            finish()
            return
        }
        item = pending
        markdown = ViewerRules.kindOf(item.name, item.mime) == ViewerRules.Kind.MARKDOWN
        rendered = markdown

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(themeColor(R.attr.twigBg))
        }
        toolbar = Toolbar(this).apply { setBackgroundColor(themeColor(R.attr.twigToolbar)) }
        root.addView(toolbar, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
        note = dev.blazer.files.ui.TextFonts.body(TextView(this), dev.blazer.files.logic.TextRoles.Element.VIEWER_CHROME).apply {
            setTextColor(themeColor(R.attr.blazerTextSecondary))
            textSize = 12f
            setPadding(dp(12), dp(4), dp(12), dp(4))
            visibility = View.GONE
        }
        root.addView(note, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT))
        body = FrameLayout(this).apply { setBackgroundColor(themeColor(R.attr.twigSurface)) }
        list = RecyclerView(this).apply {
            layoutManager = LinearLayoutManager(this@TextViewerActivity)
            clipToPadding = false
            setPadding(dp(10), dp(6), dp(10), dp(24))
        }
        body.addView(list, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        progress = ProgressBar(this).apply { isIndeterminate = true }
        body.addView(progress, FrameLayout.LayoutParams(dp(40), dp(40), android.view.Gravity.CENTER))
        root.addView(body, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
        setContentView(root)
        applyEdgeToEdge(root)
        setSupportActionBar(toolbar)
        supportActionBar?.setDisplayHomeAsUpEnabled(true)
        supportActionBar?.title = item.name
        supportActionBar?.subtitle = if (item.size >= 0) Format.size(item.size) else null
        setTaskDescription(android.app.ActivityManager.TaskDescription.Builder().setLabel(item.name).build())
        load()
    }

    override fun onCreateOptionsMenu(menu: Menu): Boolean {
        menu.add(0, MENU_COPY, 0, R.string.viewer_copy_all).setShowAsAction(MenuItem.SHOW_AS_ACTION_ALWAYS)
        if (markdown && canRender()) {
            menu.add(0, MENU_SOURCE, 1, if (rendered) R.string.viewer_show_source else R.string.viewer_show_rendered)
                .setShowAsAction(MenuItem.SHOW_AS_ACTION_ALWAYS)
        }
        menu.add(0, MENU_OPEN_WITH, 2, R.string.action_open_with)
        return true
    }

    override fun onOptionsItemSelected(mi: MenuItem): Boolean {
        when (mi.itemId) {
            android.R.id.home -> finish()
            MENU_COPY -> copyAll()
            MENU_SOURCE -> {
                rendered = !rendered
                show()
                invalidateOptionsMenu()
            }
            MENU_OPEN_WITH -> ViewerIntents.openWith(this, item)
            else -> return super.onOptionsItemSelected(mi)
        }
        return true
    }

    private fun canRender(): Boolean = (text?.length ?: 0) <= ViewerRules.MARKDOWN_RENDER_MAX_CHARS

    /** Reads the head of the file off the main thread (the pool of its kind) and decodes it there. */
    private fun load() {
        val app = applicationContext
        val it = item
        ViewerSource.run(it) {
            var result: Pair<ViewerRules.Decoded, ViewerSource.Head>? = null
            var error: String? = null
            try {
                val head = ViewerSource.readHead(app, it, ViewerRules.TEXT_MAX_BYTES)
                val decoded = ViewerRules.decode(head.bytes, head.length, head.truncated)
                result = decoded to head
            } catch (e: Exception) {
                error = e.message ?: e.javaClass.simpleName
            }
            val cut = result?.let { r -> ViewerRules.blocks(r.first.text) }
            Core.main {
                if (destroyed) return@main
                progress.visibility = View.GONE
                if (result == null) {
                    note.text = getString(R.string.viewer_text_failed, error ?: "")
                    note.visibility = View.VISIBLE
                    return@main
                }
                val (decoded, head) = result
                text = decoded.text
                blocks = cut ?: intArrayOf(0)
                val notes = ArrayList<String>()
                if (head.truncated) {
                    notes.add(
                        if (item.size > 0) {
                            getString(R.string.viewer_text_cut_of, Format.size(ViewerRules.TEXT_MAX_BYTES.toLong()), Format.size(item.size))
                        } else {
                            getString(R.string.viewer_text_cut, Format.size(ViewerRules.TEXT_MAX_BYTES.toLong()))
                        },
                    )
                }
                if (decoded.charset != "UTF-8") notes.add(getString(R.string.viewer_text_charset, decoded.charset))
                if (markdown && !canRender()) notes.add(getString(R.string.viewer_md_too_long))
                note.text = notes.joinToString("  ·  ")
                note.visibility = if (notes.isEmpty()) View.GONE else View.VISIBLE
                if (markdown && !canRender()) rendered = false
                show()
                invalidateOptionsMenu()
            }
        }
    }

    private fun show() {
        val t = text ?: return
        if (rendered) {
            list.visibility = View.GONE
            val w = web ?: makeWebView().also { web = it }
            w.visibility = View.VISIBLE
            w.loadDataWithBaseURL(BASE_URL, MarkdownHtml.render(t, dark = darkTheme()), "text/html", "utf-8", null)
        } else {
            web?.visibility = View.GONE
            list.visibility = View.VISIBLE
            if (list.adapter == null) list.adapter = BlockAdapter()
            else list.adapter?.notifyDataSetChanged()
        }
    }

    private fun darkTheme(): Boolean {
        if (glass()) return true
        val mask = resources.configuration.uiMode and android.content.res.Configuration.UI_MODE_NIGHT_MASK
        return mask == android.content.res.Configuration.UI_MODE_NIGHT_YES
    }

    /** twig's preview WebView: no JavaScript, no network, links go to the browser. */
    private fun makeWebView(): WebView {
        val w = WebView(this)
        w.settings.javaScriptEnabled = false
        w.settings.blockNetworkLoads = true
        w.settings.allowFileAccess = false
        w.settings.allowContentAccess = false
        w.settings.setSupportZoom(true)
        w.settings.builtInZoomControls = true
        w.settings.displayZoomControls = false
        w.setBackgroundColor(if (darkTheme()) 0xFF0D1117.toInt() else Color.WHITE)
        w.webViewClient = object : WebViewClient() {
            override fun shouldInterceptRequest(view: WebView, request: WebResourceRequest): WebResourceResponse? =
                // Nothing is loaded from anywhere: no relative images, no remote ones.
                WebResourceResponse("text/plain", "utf-8", "".byteInputStream())

            override fun shouldOverrideUrlLoading(view: WebView, request: WebResourceRequest): Boolean {
                val url = request.url
                if (url.scheme == "http" || url.scheme == "https") {
                    runCatching { startActivity(Intent(Intent.ACTION_VIEW, url)) }
                }
                return true
            }
        }
        body.addView(w, 0, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        return w
    }

    /** The whole text read (the Markdown source for Markdown) on the clipboard, cut at the clipboard's limit. */
    private fun copyAll() {
        val t = text ?: return
        val (clip, cut) = ViewerRules.copyText(t)
        try {
            val cm = getSystemService(Context.CLIPBOARD_SERVICE) as ClipboardManager
            cm.setPrimaryClip(ClipData.newPlainText(item.name, clip))
            val msg = if (cut) {
                getString(R.string.viewer_copied_cut, ViewerRules.COPY_MAX_CHARS)
            } else {
                getString(R.string.viewer_copied, clip.length)
            }
            Toast.makeText(this, msg, Toast.LENGTH_SHORT).show()
        } catch (e: RuntimeException) {
            Toast.makeText(this, getString(R.string.viewer_copy_failed, e.message ?: ""), Toast.LENGTH_LONG).show()
        }
    }

    override fun onDestroy() {
        destroyed = true
        web?.destroy()
        web = null
        super.onDestroy()
    }

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()

    /** One block of text per row; each row selectable on its own. */
    private inner class BlockAdapter : RecyclerView.Adapter<RecyclerView.ViewHolder>() {
        private val size = prefs.nameSp

        override fun getItemCount(): Int = if (text == null) 0 else blocks.size

        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): RecyclerView.ViewHolder {
            val tv = TextView(parent.context).apply {
                typeface = Typeface.MONOSPACE
                textSize = size
                setTextColor(themeColor(R.attr.blazerText))
                setTextIsSelectable(true)
                layoutParams = RecyclerView.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
            }
            return object : RecyclerView.ViewHolder(tv) {}
        }

        override fun onBindViewHolder(holder: RecyclerView.ViewHolder, position: Int) {
            val t = text ?: return
            val start = blocks[position]
            val end = if (position + 1 < blocks.size) blocks[position + 1] else t.length
            // The last line break of a block is the gap to the next block, not an empty line.
            val stop = if (end > start && t[end - 1] == '\n' && position + 1 < blocks.size) end - 1 else end
            (holder.itemView as TextView).text = t.substring(start, stop)
        }
    }

    companion object {
        private const val MENU_COPY = 1
        private const val MENU_SOURCE = 2
        private const val MENU_OPEN_WITH = 3
        private const val BASE_URL = "https://blazer.invalid/"

        @Volatile
        private var pendingItem: ViewerItem? = null

        fun start(context: Context, item: ViewerItem) {
            pendingItem = item
            context.startActivity(Intent(context, TextViewerActivity::class.java))
        }
    }
}
