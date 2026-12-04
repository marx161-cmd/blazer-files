package dev.blazer.files.picker

import android.app.Activity
import android.app.Dialog
import android.content.ClipData
import android.content.ClipDescription
import android.content.ContentUris
import android.content.Intent
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.Color
import android.graphics.Point
import android.graphics.Typeface
import android.graphics.drawable.GradientDrawable
import android.net.Uri
import android.os.Bundle
import android.os.CancellationSignal
import android.os.Handler
import android.os.Looper
import android.provider.DocumentsContract
import android.provider.DocumentsContract.Document
import android.provider.MediaStore
import android.text.Editable
import android.text.TextWatcher
import android.util.Log
import android.util.LruCache
import android.util.Size
import android.util.TypedValue
import android.view.Gravity
import android.view.KeyEvent
import android.view.View
import android.view.ViewGroup
import android.view.inputmethod.EditorInfo
import android.view.inputmethod.InputMethodManager
import android.widget.Button
import android.widget.EditText
import android.widget.FrameLayout
import android.widget.HorizontalScrollView
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.activity.OnBackPressedCallback
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.RecyclerView
import dev.blazer.files.R
import dev.blazer.files.logic.ImmichRules
import dev.blazer.files.logic.PhotoPickRules
import dev.blazer.files.logic.Place
import dev.blazer.files.provider.DocIds
import dev.blazer.files.provider.DocUri
import dev.blazer.files.ui.BlazerActivity
import dev.blazer.files.ui.NetSession
import java.util.Calendar
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors
import java.util.concurrent.Future
import java.util.concurrent.LinkedBlockingDeque
import java.util.concurrent.ThreadPoolExecutor
import java.util.concurrent.TimeUnit

/**
 * The photo grid: where image and video picks from other apps land
 * (owner decision 2026-12-04, instead of the system photo picker).
 *
 * Sources: **Phone** (MediaStore, newest added first), and for the Immich
 * place **Timeline** (month by month, loaded as you scroll), **Albums** and
 * **Search** (file names, then smart search).  Large thumbnails, single or
 * multi select (`EXTRA_ALLOW_MULTIPLE`, `PICK_IMAGES` max), long-press for a
 * big preview.  "Files…" hands the same request to the file picker.
 *
 * Every result is a document URI of **our own provider** with a read grant:
 * a phone file as its `sd:` document, an Immich asset as its `net<id>:`
 * document (streamed from the server when the caller opens it).  The Immich
 * archive is not offered here, on purpose (the grid is for giving apps
 * access, not for browsing everything).
 *
 * Everything Immich goes through our own provider (`DocumentsContract`
 * calls in this process): the same publication gate, ids, thumbnail cache
 * and read path another app's picker would get.
 */
open class PhotoPickActivity : BlazerActivity() {

    private enum class Source(val label: String) { PHONE("Phone"), TIMELINE("Timeline"), ALBUMS("Albums"), SEARCH("Search") }

    private class Photo(val result: Uri, val thumbUri: Uri, val fromMediaStore: Boolean, val mime: String, val name: String)
    private sealed class Item {
        class Header(val text: String) : Item()
        class Tile(val photo: Photo) : Item()
        class Folder(val name: String, val docId: String) : Item()
    }

    private var action: String? = null
    private var types: List<String> = emptyList()
    private var max = 1
    private val selected = LinkedHashMap<String, Photo>()

    private lateinit var grid: RecyclerView
    private lateinit var adapter: GridAdapter
    private lateinit var status: TextView
    private lateinit var queryBox: EditText
    private lateinit var bottomBar: LinearLayout
    private lateinit var summary: TextView
    private lateinit var doneButton: Button
    private val tabViews = HashMap<Source, TextView>()

    private var source = Source.PHONE
    /** The album open in the Albums tab, or null for the album list. */
    private var openAlbum: String? = null
    private var albumFolders: List<Item.Folder> = emptyList()
    private var albumsLoaded = false

    private val main = Handler(Looper.getMainLooper())
    private val io: ExecutorService = Executors.newSingleThreadExecutor { r -> Thread(r, "photo-grid-list").apply { isDaemon = true } }
    /** Bumped on every source change; a load from an older one is dropped. */
    @Volatile private var generation = 0

    private var immich: Place? = null
    private val authority by lazy { DocUri.authority(packageName) }

    // Timeline paging: years not opened yet, months not loaded yet.
    private val pendingYears = ArrayDeque<String>()
    private val pendingMonths = ArrayDeque<Pair<String, String>>()
    @Volatile private var timelineLoading = false

    private var cellPx = 360

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        parseIntent(intent)
        NetSession.load(this)
        // The place roots must be published before a `net<id>` id is used.
        DocIds.setNetworkRoots(DocUri.netRootRows(NetSession.places))
        immich = NetSession.places.firstOrNull { it.isImmich && DocUri.netRootRow(it) != null }
        buildUi()
        val last = runCatching {
            getSharedPreferences(PREFS, MODE_PRIVATE).getString(KEY_SOURCE, null)?.let { Source.valueOf(it) }
        }.getOrNull()
        select(if (last != null && (last == Source.PHONE || immich != null)) last else Source.PHONE)
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                if (source == Source.ALBUMS && openAlbum != null) {
                    openAlbum = null
                    showAlbumList()
                } else {
                    cancel()
                }
            }
        })
    }

    override fun onDestroy() {
        generation++
        io.shutdownNow()
        thumbs.evictAll()
        super.onDestroy()
    }

    private fun parseIntent(intent: Intent?) {
        action = intent?.action
        var type = intent?.type
        if (type == null && action == PhotoPickRules.ACTION_PICK) {
            // `ACTION_PICK` with a MediaStore collection URI: its type is the
            // collection's (`vnd.android.cursor.dir/image`).
            type = runCatching { intent?.resolveType(contentResolver) }.getOrNull()
        }
        types = PhotoPickRules.requestedTypes(action, type, intent?.getStringArrayExtra(Intent.EXTRA_MIME_TYPES))
            .ifEmpty { listOf("image/*", "video/*") }
        val pickMax = intent?.takeIf { it.hasExtra(PhotoPickRules.EXTRA_PICK_IMAGES_MAX) }
            ?.getIntExtra(PhotoPickRules.EXTRA_PICK_IMAGES_MAX, 1)
        max = PhotoPickRules.maxSelection(action, intent?.getBooleanExtra(Intent.EXTRA_ALLOW_MULTIPLE, false) == true, pickMax)
    }

    // ------------------------------------------------------------------
    // UI

    private fun dp(v: Int): Int = (v * resources.displayMetrics.density).toInt()

    private fun buildUi() {
        val text = themeColor(R.attr.blazerText)
        val text2 = themeColor(R.attr.blazerTextSecondary)
        val bar = themeColor(R.attr.twigBar)
        val accent = themeColor(R.attr.blazerIcon)

        val root = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(themeColor(R.attr.twigBg))
        }

        val head = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(16), dp(8), dp(8), dp(4))
            setBackgroundColor(bar)
        }
        val title = TextView(this).apply {
            this.text = intent?.getStringExtra(DocumentsContract.EXTRA_PROMPT)?.takeIf { it.isNotBlank() }
                ?: if (max > 1) "Pick photos" else "Pick a photo"
            setTextColor(text)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 20f)
            typeface = Typeface.DEFAULT_BOLD
        }
        head.addView(title, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        head.addView(flatButton("Files…", accent) { openFiles() })
        head.addView(flatButton(getString(R.string.action_cancel), text2) { cancel() })
        root.addView(head)

        val tabRow = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            setPadding(dp(12), dp(4), dp(12), dp(8))
        }
        for (s in Source.values()) {
            if (s != Source.PHONE && immich == null) continue
            val tv = TextView(this).apply {
                this.text = s.label
                setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
                setPadding(dp(16), dp(8), dp(16), dp(8))
                setOnClickListener { select(s) }
            }
            tabViews[s] = tv
            tabRow.addView(tv, LinearLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply { marginEnd = dp(6) })
        }
        root.addView(HorizontalScrollView(this).apply {
            isHorizontalScrollBarEnabled = false
            setBackgroundColor(bar)
            addView(tabRow)
        })

        queryBox = EditText(this).apply {
            setSingleLine(true)
            imeOptions = EditorInfo.IME_ACTION_SEARCH
            setTextColor(text)
            setHintTextColor(text2)
            visibility = View.GONE
            setOnEditorActionListener { _, id, ev ->
                if (id == EditorInfo.IME_ACTION_SEARCH || ev?.keyCode == KeyEvent.KEYCODE_ENTER) {
                    onQuery(this.text.toString())
                    true
                } else {
                    false
                }
            }
            addTextChangedListener(object : TextWatcher {
                override fun beforeTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun onTextChanged(s: CharSequence?, a: Int, b: Int, c: Int) {}
                override fun afterTextChanged(s: Editable?) {
                    if (source == Source.ALBUMS && openAlbum == null) filterAlbums(s?.toString().orEmpty())
                }
            })
        }
        root.addView(queryBox, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT).apply {
            marginStart = dp(12); marginEnd = dp(12)
        })

        val body = FrameLayout(this)
        val columns = 3
        cellPx = resources.displayMetrics.widthPixels / columns
        adapter = GridAdapter()
        grid = RecyclerView(this).apply {
            val glm = GridLayoutManager(this@PhotoPickActivity, columns)
            glm.spanSizeLookup = object : GridLayoutManager.SpanSizeLookup() {
                override fun getSpanSize(position: Int): Int =
                    if (this@PhotoPickActivity.adapter.items.getOrNull(position) is Item.Tile) 1 else columns
            }
            layoutManager = glm
            adapter = this@PhotoPickActivity.adapter
            setItemViewCacheSize(30)
            addOnScrollListener(object : RecyclerView.OnScrollListener() {
                override fun onScrolled(rv: RecyclerView, dx: Int, dy: Int) {
                    if (source != Source.TIMELINE) return
                    val last = glm.findLastVisibleItemPosition()
                    if (last >= this@PhotoPickActivity.adapter.itemCount - 40) loadMoreTimeline()
                }
            })
        }
        body.addView(grid, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
        status = TextView(this).apply {
            setTextColor(text2)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
            gravity = Gravity.CENTER
            setPadding(dp(24), dp(24), dp(24), dp(24))
        }
        body.addView(status, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.TOP))
        root.addView(body, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))

        bottomBar = LinearLayout(this).apply {
            orientation = LinearLayout.HORIZONTAL
            gravity = Gravity.CENTER_VERTICAL
            setPadding(dp(16), dp(6), dp(8), dp(6))
            setBackgroundColor(bar)
            visibility = if (max > 1) View.VISIBLE else View.GONE
        }
        summary = TextView(this).apply {
            setTextColor(text)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
        }
        bottomBar.addView(summary, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
        doneButton = flatButton("Done", accent) { finishWith(selected.values.toList()) }
        bottomBar.addView(doneButton)
        root.addView(bottomBar)

        setContentView(root)
        applyEdgeToEdge(root)
        updateSummary()
    }

    private fun flatButton(label: String, color: Int, onClick: () -> Unit): Button =
        Button(this, null, android.R.attr.borderlessButtonStyle).apply {
            text = label
            isAllCaps = false
            setTextColor(color)
            setTextSize(TypedValue.COMPLEX_UNIT_SP, 15f)
            setOnClickListener { onClick() }
        }

    private fun styleTabs() {
        val text = themeColor(R.attr.blazerText)
        val text2 = themeColor(R.attr.blazerTextSecondary)
        val accent = themeColor(R.attr.blazerIcon)
        for ((s, tv) in tabViews) {
            val on = s == source
            tv.setTextColor(if (on) text else text2)
            tv.typeface = if (on) Typeface.DEFAULT_BOLD else Typeface.DEFAULT
            tv.background = if (on) GradientDrawable().apply {
                cornerRadius = dp(18).toFloat()
                setColor((accent and 0x00FFFFFF) or 0x40000000)
            } else null
        }
    }

    private fun updateSummary() {
        if (max <= 1) return
        summary.text = when (selected.size) {
            0 -> if (max >= PhotoPickRules.MAX_SELECTION) "Tap to select" else "Tap to select (up to $max)"
            else -> "${selected.size} selected"
        }
        doneButton.isEnabled = selected.isNotEmpty()
    }

    private fun showStatus(text: String?) {
        status.text = text.orEmpty()
        status.visibility = if (text.isNullOrEmpty()) View.GONE else View.VISIBLE
    }

    private fun hideKeyboard() {
        getSystemService(InputMethodManager::class.java)?.hideSoftInputFromWindow(queryBox.windowToken, 0)
    }

    // ------------------------------------------------------------------
    // sources

    private fun select(s: Source) {
        source = s
        generation++
        runCatching { getSharedPreferences(PREFS, MODE_PRIVATE).edit().putString(KEY_SOURCE, s.name).apply() }
        styleTabs()
        adapter.set(emptyList())
        showStatus(null)
        queryBox.visibility = View.GONE
        hideKeyboard()
        when (s) {
            Source.PHONE -> loadPhone()
            Source.TIMELINE -> startTimeline()
            Source.ALBUMS -> openAlbum?.let { openAlbum(it) } ?: run { queryBox.setText(""); showAlbumList() }
            Source.SEARCH -> {
                queryBox.hint = "Search Immich (names and meaning)"
                queryBox.setText("")
                queryBox.visibility = View.VISIBLE
                queryBox.requestFocus()
                getSystemService(InputMethodManager::class.java)?.showSoftInput(queryBox, 0)
                showStatus("Type what you look for: a file name, or words like \"dog on a beach\".")
            }
        }
    }

    /** Run [work] off the main thread; its result is shown only if the source did not change. */
    private fun <T> load(work: () -> T, show: (T) -> Unit) {
        val gen = generation
        showStatus("Loading…")
        runCatching {
            io.execute {
                val result = runCatching(work)
                main.post {
                    if (gen != generation || isDestroyed) return@post
                    result.onSuccess { show(it) }.onFailure {
                        Log.w(TAG, "load failed", it)
                        showStatus(it.message ?: "Could not load")
                    }
                }
            }
        }
    }

    private fun loadPhone() {
        load({ phoneItems() }) { items ->
            adapter.set(items)
            showStatus(if (items.isEmpty()) "No photos or videos on the phone" else null)
        }
    }

    /** Newest added first, with a header per month. */
    private fun phoneItems(): List<Item> {
        val wantImages = PhotoPickRules.wantsImages(types)
        val wantVideos = PhotoPickRules.wantsVideos(types)
        val kinds = buildList {
            if (wantImages) add(MediaStore.Files.FileColumns.MEDIA_TYPE_IMAGE)
            if (wantVideos) add(MediaStore.Files.FileColumns.MEDIA_TYPE_VIDEO)
        }
        if (kinds.isEmpty()) return emptyList()
        val collection = MediaStore.Files.getContentUri(MediaStore.VOLUME_EXTERNAL)
        val projection = arrayOf(
            MediaStore.Files.FileColumns._ID,
            MediaStore.Files.FileColumns.DATA,
            MediaStore.Files.FileColumns.MIME_TYPE,
            MediaStore.Files.FileColumns.DISPLAY_NAME,
            MediaStore.Files.FileColumns.DATE_ADDED,
            MediaStore.Files.FileColumns.MEDIA_TYPE,
        )
        val selection = "${MediaStore.Files.FileColumns.MEDIA_TYPE} IN (${kinds.joinToString(",")})"
        val args = Bundle().apply {
            putString(android.content.ContentResolver.QUERY_ARG_SQL_SELECTION, selection)
            putStringArray(android.content.ContentResolver.QUERY_ARG_SORT_COLUMNS, arrayOf(MediaStore.Files.FileColumns.DATE_ADDED))
            putInt(android.content.ContentResolver.QUERY_ARG_SORT_DIRECTION, android.content.ContentResolver.QUERY_SORT_DIRECTION_DESCENDING)
            putInt(android.content.ContentResolver.QUERY_ARG_LIMIT, PHONE_LIMIT)
        }
        val out = ArrayList<Item>()
        val cal = Calendar.getInstance()
        var lastMonth = -1
        contentResolver.query(collection, projection, args, null)?.use { c ->
            while (c.moveToNext()) {
                val id = c.getLong(0)
                val path = c.getString(1) ?: continue
                val mime = c.getString(2) ?: continue
                if (!PhotoPickRules.accepts(types, mime)) continue
                val docId = DocUri.documentIdFor(DocUri.KIND_LOCAL, path.toByteArray(Charsets.UTF_8)) ?: continue
                val mediaUri = ContentUris.withAppendedId(
                    if (c.getInt(5) == MediaStore.Files.FileColumns.MEDIA_TYPE_VIDEO) MediaStore.Video.Media.EXTERNAL_CONTENT_URI
                    else MediaStore.Images.Media.EXTERNAL_CONTENT_URI,
                    id,
                )
                cal.timeInMillis = c.getLong(4) * 1000
                val month = cal.get(Calendar.YEAR) * 12 + cal.get(Calendar.MONTH)
                if (month != lastMonth) {
                    lastMonth = month
                    PhotoPickRules.monthLabel(cal.get(Calendar.YEAR), cal.get(Calendar.MONTH) + 1)?.let { out.add(Item.Header(it)) }
                }
                val name = c.getString(3) ?: path.substringAfterLast('/')
                out.add(Item.Tile(Photo(DocumentsContract.buildDocumentUri(authority, docId), mediaUri, true, mime, name)))
            }
        }
        return out
    }

    // -- Immich, through our own provider --------------------------------

    private fun docIdAt(path: String): String {
        val place = immich ?: error("No Immich place")
        return DocUri.netDocumentIdAt(place, path.toByteArray(Charsets.UTF_8))
            ?: error("Immich is not published (check the place in Blazer Files)")
    }

    private class Child(val docId: String, val name: String, val mime: String)

    /** One folder's children from our provider; throws with a readable text when Immich did not answer. */
    private fun children(docId: String): List<Child> {
        val uri = DocumentsContract.buildChildDocumentsUri(authority, docId)
        val cols = arrayOf(Document.COLUMN_DOCUMENT_ID, Document.COLUMN_DISPLAY_NAME, Document.COLUMN_MIME_TYPE)
        val c = contentResolver.query(uri, cols, null, null, null)
            ?: error("Immich did not answer (away from the tailnet?)")
        return c.use {
            val out = ArrayList<Child>(it.count)
            while (it.moveToNext()) {
                out.add(Child(it.getString(0) ?: continue, it.getString(1) ?: "", it.getString(2) ?: ""))
            }
            out
        }
    }

    private fun tilesOf(children: List<Child>): List<Item> = children
        .filter { it.mime != Document.MIME_TYPE_DIR && PhotoPickRules.accepts(types, it.mime) }
        .map {
            val uri = DocumentsContract.buildDocumentUri(authority, it.docId)
            Item.Tile(Photo(uri, uri, false, it.mime, it.name))
        }

    /** The paging queues are only touched on the (single) list thread. */
    private fun startTimeline() {
        timelineLoading = false
        load({
            pendingYears.clear()
            pendingMonths.clear()
            val years = PhotoPickRules.newestFirst(children(docIdAt(ImmichRules.TIMELINE)).map { it.name })
            years.forEach { pendingYears.addLast(it) }
            years.size
        }) { n ->
            if (n == 0) showStatus("The Immich timeline is empty") else {
                showStatus(null)
                loadMoreTimeline()
            }
        }
    }

    /** Append the next month (opening the next year when needed). */
    private fun loadMoreTimeline() {
        if (timelineLoading || source != Source.TIMELINE) return
        timelineLoading = true
        val gen = generation
        val submitted = runCatching { io.execute {
            if (gen != generation) {
                main.post { if (gen == generation) timelineLoading = false }
                return@execute
            }
            val result = runCatching {
                while (pendingMonths.isEmpty() && pendingYears.isNotEmpty()) {
                    val year = pendingYears.removeFirst()
                    val months = PhotoPickRules.newestFirst(children(docIdAt("${ImmichRules.TIMELINE}/$year")).map { it.name })
                    months.forEach { m ->
                        val label = PhotoPickRules.monthLabel(year.toIntOrNull() ?: 0, m.toIntOrNull() ?: 0) ?: "$year/$m"
                        pendingMonths.addLast(label to "${ImmichRules.TIMELINE}/$year/$m")
                    }
                }
                val (label, path) = pendingMonths.removeFirstOrNull() ?: return@runCatching null
                listOf<Item>(Item.Header(label)) + tilesOf(children(docIdAt(path)))
            }
            main.post {
                timelineLoading = false
                if (gen != generation || isDestroyed) return@post
                result.onSuccess { items ->
                    if (items == null) return@onSuccess // all months shown
                    adapter.append(items)
                    // Keep going until the screen is full.
                    if (adapter.itemCount < 60) loadMoreTimeline()
                }.onFailure { showStatus(it.message ?: "Could not load") }
            }
        } }
        if (submitted.isFailure) timelineLoading = false
    }

    private fun loadAlbums() {
        load({
            children(docIdAt(ImmichRules.ALBUMS)).filter { it.mime == Document.MIME_TYPE_DIR }
                .map { Item.Folder(it.name, it.docId) }
        }) { folders ->
            albumFolders = folders
            albumsLoaded = true
            showAlbumList()
        }
    }

    /** The album list (loaded once per screen), filtered by the box. */
    private fun showAlbumList() {
        queryBox.hint = "Filter albums"
        queryBox.visibility = View.VISIBLE
        if (!albumsLoaded) {
            loadAlbums()
            return
        }
        filterAlbums(queryBox.text?.toString().orEmpty())
    }

    private fun filterAlbums(filter: String) {
        val f = filter.trim().lowercase()
        val shown = if (f.isEmpty()) albumFolders else albumFolders.filter { it.name.lowercase().contains(f) }
        adapter.set(shown)
        showStatus(if (shown.isEmpty()) (if (albumFolders.isEmpty()) "No albums" else "No album matches") else null)
    }

    private fun openAlbum(name: String) {
        openAlbum = name
        generation++
        queryBox.visibility = View.GONE
        hideKeyboard()
        adapter.set(emptyList())
        load({
            listOf<Item>(Item.Header("$name   (back: all albums)")) +
                tilesOf(children(docIdAt("${ImmichRules.ALBUMS}/$name")))
        }) { items ->
            adapter.set(items)
            showStatus(if (items.size <= 1) "No photos of the requested kind in this album" else null)
        }
    }

    private fun onQuery(text: String) {
        if (source != Source.SEARCH) return
        val path = ImmichRules.searchPath(text) ?: return
        hideKeyboard()
        generation++
        adapter.set(emptyList())
        load({ tilesOf(children(docIdAt(path))) }) { items ->
            adapter.set(items)
            showStatus(if (items.isEmpty()) "Nothing found for \"${text.trim()}\"" else null)
        }
    }

    // ------------------------------------------------------------------
    // picking

    private fun onTap(p: Photo) {
        if (max <= 1) {
            finishWith(listOf(p))
            return
        }
        val key = p.result.toString()
        if (selected.remove(key) == null) {
            if (selected.size >= max) {
                Toast.makeText(this, "Up to $max", Toast.LENGTH_SHORT).show()
                return
            }
            selected[key] = p
        }
        adapter.notifyItemRangeChanged(0, adapter.itemCount, PAYLOAD_SELECTION)
        updateSummary()
    }

    private fun finishWith(photos: List<Photo>) {
        if (photos.isEmpty()) return
        val uris = photos.map { it.result }
        val result = Intent()
        result.data = uris[0]
        val mimes = photos.map { it.mime }.distinct().toTypedArray()
        val clip = ClipData(ClipDescription("", mimes), ClipData.Item(uris[0]))
        for (i in 1 until uris.size) clip.addItem(ClipData.Item(uris[i]))
        result.clipData = clip
        var flags = Intent.FLAG_GRANT_READ_URI_PERMISSION
        if (action == PhotoPickRules.ACTION_OPEN_DOCUMENT) flags = flags or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
        result.addFlags(flags)
        setResult(Activity.RESULT_OK, result)
        finish()
    }

    private fun cancel() {
        setResult(Activity.RESULT_CANCELED)
        finish()
    }

    /** Hand the same request to the file picker (no grid this time). */
    private fun openFiles() {
        val forward = Intent(intent)
        forward.component = null
        forward.putExtra(PhotoPickRules.EXTRA_NO_GRID, true)
        if (action == PhotoPickRules.ACTION_PICK || action == PhotoPickRules.ACTION_PICK_IMAGES) {
            // The file picker speaks GET_CONTENT.
            forward.action = Intent.ACTION_GET_CONTENT
            forward.data = null
            forward.type = if (types.size == 1) types[0] else "*/*"
            forward.putExtra(Intent.EXTRA_MIME_TYPES, types.toTypedArray())
            forward.putExtra(Intent.EXTRA_ALLOW_MULTIPLE, max > 1)
            forward.addCategory(Intent.CATEGORY_OPENABLE)
        }
        val target = runCatching { Class.forName("com.android.documentsui.picker.PickActivity") }.getOrNull()
            ?: PickActivity::class.java
        forward.setClass(applicationContext, target)
        forward.addFlags(Intent.FLAG_ACTIVITY_FORWARD_RESULT)
        startActivity(forward)
        finish()
    }

    private fun preview(p: Photo) {
        val image = ImageView(this).apply {
            adjustViewBounds = true
            scaleType = ImageView.ScaleType.FIT_CENTER
            setBackgroundColor(Color.BLACK)
        }
        val dialog = Dialog(this, android.R.style.Theme_Black_NoTitleBar_Fullscreen)
        val box = LinearLayout(this).apply {
            orientation = LinearLayout.VERTICAL
            setBackgroundColor(Color.BLACK)
        }
        val caption = TextView(this).apply {
            text = p.name
            setTextColor(Color.WHITE)
            setPadding(dp(16), dp(12), dp(16), dp(4))
        }
        box.addView(caption)
        box.addView(image, LinearLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, 0, 1f))
        val buttons = LinearLayout(this).apply { gravity = Gravity.END }
        buttons.addView(flatButton("Close", Color.WHITE) { dialog.dismiss() })
        val pickLabel = if (max <= 1) "Pick" else if (selected.containsKey(p.result.toString())) "Unselect" else "Select"
        buttons.addView(flatButton(pickLabel, themeColor(R.attr.blazerIcon)) { dialog.dismiss(); onTap(p) })
        box.addView(buttons)
        dialog.setContentView(box)
        dialog.show()
        val signal = CancellationSignal()
        dialog.setOnDismissListener { signal.cancel() }
        thumbPool.execute {
            val bmp = runCatching { thumbnail(p, PREVIEW_PX, signal) }.getOrNull()
            main.post { if (dialog.isShowing && bmp != null) image.setImageBitmap(bmp) }
        }
    }

    // ------------------------------------------------------------------
    // thumbnails

    private val thumbs = object : LruCache<String, Bitmap>((Runtime.getRuntime().maxMemory() / 8).toInt()) {
        override fun sizeOf(key: String, value: Bitmap): Int = value.allocationByteCount
    }

    /** A deque used as a stack: the newest request (the rows on screen) first. */
    private class Lifo : LinkedBlockingDeque<Runnable>() {
        override fun offer(e: Runnable): Boolean = offerFirst(e)
    }

    private val thumbPool = ThreadPoolExecutor(4, 4, 30, TimeUnit.SECONDS, Lifo()) { r ->
        Thread(r, "photo-grid-thumb").apply { isDaemon = true }
    }.apply { allowCoreThreadTimeOut(true) }

    private class ThumbJob(val key: String, val signal: CancellationSignal) {
        @Volatile var future: Future<*>? = null
        fun cancel() { signal.cancel(); future?.cancel(true) }
    }

    /**
     * Blocking.  A phone file: MediaStore's own thumbnail (fast, cached by the
     * system).  An Immich asset: our provider's `openDocumentThumbnail` (the
     * server's small WebP for the grid, its large preview for [px] above the
     * small bucket), kept in the shared thumbnail cache.
     */
    private fun thumbnail(p: Photo, px: Int, signal: CancellationSignal): Bitmap? =
        if (p.fromMediaStore) {
            contentResolver.loadThumbnail(p.thumbUri, Size(px, px), signal)
        } else {
            DocumentsContract.getDocumentThumbnail(contentResolver, p.thumbUri, Point(px, px), signal)
        }

    private fun bindThumb(view: ImageView, p: Photo) {
        (view.tag as? ThumbJob)?.cancel()
        // Immich tiles use the server's small thumbnail: quick to scroll.
        val px = if (p.fromMediaStore) cellPx else dev.blazer.files.logic.ThumbRules.SMALL
        val key = "${p.thumbUri}|$px"
        thumbs.get(key)?.let {
            view.tag = null
            view.setImageBitmap(it)
            return
        }
        view.setImageDrawable(null)
        val job = ThumbJob(key, CancellationSignal())
        view.tag = job
        job.future = thumbPool.submit {
            if (job.signal.isCanceled) return@submit
            val bmp = try {
                thumbnail(p, px, job.signal)
            } catch (e: Exception) {
                null
            } ?: return@submit
            thumbs.put(key, bmp)
            main.post {
                if (view.tag === job && !job.signal.isCanceled) {
                    view.tag = null
                    view.setImageBitmap(bmp)
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // adapter

    private inner class GridAdapter : RecyclerView.Adapter<RecyclerView.ViewHolder>() {
        var items: List<Item> = emptyList()
            private set

        fun set(list: List<Item>) {
            items = list
            notifyDataSetChanged()
        }

        fun append(more: List<Item>) {
            if (more.isEmpty()) return
            val start = items.size
            items = items + more
            notifyItemRangeInserted(start, more.size)
        }

        override fun getItemCount(): Int = items.size

        override fun getItemViewType(position: Int): Int = when (items[position]) {
            is Item.Tile -> 0
            is Item.Header -> 1
            is Item.Folder -> 2
        }

        override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): RecyclerView.ViewHolder = when (viewType) {
            0 -> TileHolder(parent)
            else -> TextHolder(viewType == 2)
        }

        override fun onBindViewHolder(holder: RecyclerView.ViewHolder, position: Int, payloads: MutableList<Any>) {
            if (holder is TileHolder && payloads.contains(PAYLOAD_SELECTION)) {
                (items[position] as? Item.Tile)?.let { holder.mark(it.photo) }
                return
            }
            onBindViewHolder(holder, position)
        }

        override fun onBindViewHolder(holder: RecyclerView.ViewHolder, position: Int) {
            when (val item = items[position]) {
                is Item.Tile -> (holder as TileHolder).bind(item.photo)
                is Item.Header -> (holder as TextHolder).bind(item.text, null)
                is Item.Folder -> (holder as TextHolder).bind(item.name, item)
            }
        }

        override fun onViewRecycled(holder: RecyclerView.ViewHolder) {
            if (holder is TileHolder) {
                (holder.image.tag as? ThumbJob)?.cancel()
                holder.image.tag = null
                holder.image.setImageDrawable(null)
            }
        }
    }

    private inner class TileHolder(parent: ViewGroup) : RecyclerView.ViewHolder(FrameLayout(parent.context)) {
        val image = ImageView(parent.context).apply {
            scaleType = ImageView.ScaleType.CENTER_CROP
            setBackgroundColor(0x22FFFFFF)
        }
        val check = TextView(parent.context).apply {
            text = "✓"
            gravity = Gravity.CENTER
            setTextColor(Color.BLACK)
            typeface = Typeface.DEFAULT_BOLD
            background = GradientDrawable().apply {
                shape = GradientDrawable.OVAL
                setColor(themeColor(R.attr.blazerIcon))
            }
        }
        val video = TextView(parent.context).apply {
            text = "▶"
            setTextColor(Color.WHITE)
            setShadowLayer(4f, 0f, 0f, Color.BLACK)
        }
        var photo: Photo? = null

        init {
            val frame = itemView as FrameLayout
            frame.layoutParams = RecyclerView.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, cellPx)
            frame.setPadding(dp(1), dp(1), dp(1), dp(1))
            frame.addView(image, FrameLayout.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.MATCH_PARENT))
            frame.addView(video, FrameLayout.LayoutParams(ViewGroup.LayoutParams.WRAP_CONTENT, ViewGroup.LayoutParams.WRAP_CONTENT, Gravity.BOTTOM or Gravity.START).apply {
                setMargins(dp(6), 0, 0, dp(4))
            })
            frame.addView(check, FrameLayout.LayoutParams(dp(28), dp(28), Gravity.TOP or Gravity.END).apply { setMargins(0, dp(6), dp(6), 0) })
            frame.setOnClickListener { photo?.let { onTap(it) } }
            frame.setOnLongClickListener { photo?.let { preview(it) }; true }
        }

        fun bind(p: Photo) {
            photo = p
            itemView.contentDescription = p.name
            video.visibility = if (p.mime.startsWith("video/")) View.VISIBLE else View.GONE
            mark(p)
            bindThumb(image, p)
        }

        fun mark(p: Photo) {
            val on = selected.containsKey(p.result.toString())
            check.visibility = if (on) View.VISIBLE else View.GONE
            image.alpha = if (on) 0.6f else 1f
        }
    }

    private inner class TextHolder(private val folder: Boolean) : RecyclerView.ViewHolder(TextView(this@PhotoPickActivity)) {
        init {
            val tv = itemView as TextView
            tv.layoutParams = RecyclerView.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
            tv.setTextColor(themeColor(if (folder) R.attr.blazerText else R.attr.blazerTextSecondary))
            tv.setTextSize(TypedValue.COMPLEX_UNIT_SP, if (folder) 17f else 14f)
            tv.setPadding(dp(16), dp(if (folder) 14 else 12), dp(16), dp(if (folder) 14 else 6))
            if (!folder) tv.typeface = Typeface.DEFAULT_BOLD
        }

        fun bind(text: String, f: Item.Folder?) {
            val tv = itemView as TextView
            tv.text = text
            if (f != null) {
                tv.setOnClickListener { openAlbum(f.name) }
            } else {
                tv.setOnClickListener(null)
                tv.isClickable = false
            }
        }
    }

    companion object {
        private const val TAG = "blazer-photogrid"
        private const val PREFS = "blazer_prefs"
        private const val KEY_SOURCE = "photo_grid_source"
        private const val PHONE_LIMIT = 5000
        private const val PREVIEW_PX = 1440
        private const val PAYLOAD_SELECTION = "sel"
    }
}
