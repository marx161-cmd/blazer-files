package dev.blazer.files.ui

import android.graphics.Bitmap
import android.graphics.text.LineBreaker
import android.text.Layout
import android.text.StaticLayout
import android.text.TextPaint
import android.util.TypedValue
import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.FrameLayout
import android.widget.ImageView
import android.widget.TextView
import androidx.recyclerview.widget.RecyclerView
import dev.blazer.files.R
import dev.blazer.files.Thumbnails
import dev.blazer.files.logic.GridRules
import dev.blazer.files.logic.IconTable
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.Selection

/**
 * What [PaneFragment] hands the adapter that is showing its rows: the tree
 * list ([TreeAdapter]) or the grid ([GridAdapter]).  The fragment keeps one
 * row list either way; only the look changes.
 */
interface PaneRows {
    var highlight: PathBytes?

    fun submit(
        newRows: List<Row>,
        checkedRows: Selection,
        current: PathBytes?,
        loading: Set<PathBytes>,
        searchQuery: String,
        partialListing: Boolean,
    )

    fun setChecked(checkedRows: Selection)
}

/**
 * Round 5: the pane's grid view.  One folder as square tiles (folders too),
 * thumbnails for photos and videos through the shared [Thumbnails] loader
 * (same disk + memory cache as the list rows, requests cancelled when a tile
 * is rebound or recycled), type icons for the rest, the name under the tile
 * shortened in the middle so the extension stays visible (measured as the
 * two wrapped lines the label really shows), and under a folder tile its
 * item count when folder counts are on (the list's [FolderCounts], same
 * laziness: bound tiles only, a recycled tile cancels its count).
 *
 * Every tap goes to the same [TreeAdapter.Callbacks] as the list: tile tap =
 * row tap, long press = row menu, the corner tick = the row's tick, a long
 * press on the tick = the list's icon long press (range tick while something
 * is ticked).  Stable ids, so a re-listing keeps the views of tiles that stay.
 */
class GridAdapter(
    private val prefs: Prefs,
    private val callbacks: TreeAdapter.Callbacks,
) : RecyclerView.Adapter<RecyclerView.ViewHolder>(), PaneRows {

    init {
        setHasStableIds(true)
    }

    /** Picker mode dims tiles that cannot be picked; null = everything enabled. */
    var rowEnabled: ((Row) -> Boolean)? = null

    /** The local file behind a tile that may show a thumbnail (as the list's). */
    var thumbFile: ((Row) -> java.io.File?)? = null

    /** Tiles of a server that makes thumbnails (an Immich place), or null. */
    var remoteThumb: ((Row) -> TreeAdapter.RemoteThumb?)? = null

    /** A folder tile's item count, or null (off, not countable, not counted yet: then asked for). */
    var folderCount: ((Row) -> Int?)? = null

    /** A tile that waited for a folder's count no longer shows it. */
    var folderCountCancel: ((PathBytes) -> Unit)? = null

    /** The search header is one full-width row above the hit tiles. */
    var searchMode: Boolean = false

    /** One column's width in pixels (set by the fragment from the list width). */
    var tilePx: Int = 0

    override var highlight: PathBytes? = null

    private var rows: List<Row> = emptyList()
    private var checked: Selection = Selection()

    override fun submit(
        newRows: List<Row>,
        checkedRows: Selection,
        current: PathBytes?,
        loading: Set<PathBytes>,
        searchQuery: String,
        partialListing: Boolean,
    ) {
        rows = newRows
        checked = checkedRows
        // Stable ids: tiles that stay keep their views (and thumbnails).
        notifyDataSetChanged()
    }

    override fun setChecked(checkedRows: Selection) {
        // The fragment mutates ONE Selection object and hands the same one in
        // again, so "before" and "after" cannot be compared here: redraw the
        // tick of every bound row (a payload bind, only for views on screen).
        checked = checkedRows
        if (rows.isNotEmpty()) notifyItemRangeChanged(0, rows.size, TreeAdapter.PAYLOAD_SELECTION)
    }

    fun row(position: Int): Row? = rows.getOrNull(position)

    /** True for the full-width search header (it spans every column). */
    fun isHeader(position: Int): Boolean = getItemViewType(position) == TYPE_HEADER

    override fun getItemCount(): Int = rows.size

    override fun getItemViewType(position: Int): Int {
        val row = rows.getOrNull(position) ?: return TYPE_TILE
        return if (searchMode && row.isRootRow) TYPE_HEADER else TYPE_TILE
    }

    override fun getItemId(position: Int): Long {
        val row = rows.getOrNull(position) ?: return RecyclerView.NO_ID
        val root = row.root
        return when {
            root != null -> GridRules.rootTileId(root.id, root.favourite?.toString(), root.label)
            else -> GridRules.stableId(row.parentPath.bytes, row.rawName)
        }
    }

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): RecyclerView.ViewHolder {
        if (viewType == TYPE_HEADER) {
            val ctx = parent.context
            val density = ctx.resources.displayMetrics.density
            val tv = dev.blazer.files.ui.TextFonts.body(TextView(ctx), dev.blazer.files.logic.TextRoles.Element.GRID_NAME).apply {
                layoutParams = RecyclerView.LayoutParams(ViewGroup.LayoutParams.MATCH_PARENT, ViewGroup.LayoutParams.WRAP_CONTENT)
                setBackgroundResource(R.drawable.row_bg)
                val pad = (10 * density).toInt()
                setPadding(pad, pad, pad, pad)
                setTextSize(TypedValue.COMPLEX_UNIT_SP, prefs.nameSp)
                (ctx as? BlazerActivity)?.themeColor(R.attr.blazerText)?.let { setTextColor(it) }
            }
            return HeaderVH(tv)
        }
        val view = LayoutInflater.from(parent.context).inflate(R.layout.item_tile, parent, false)
        return TileVH(view)
    }

    override fun onBindViewHolder(holder: RecyclerView.ViewHolder, position: Int) {
        val row = rows.getOrNull(position) ?: return
        when (holder) {
            is HeaderVH -> holder.text.text = row.name()
            is TileVH -> bind(holder, row)
        }
    }

    override fun onBindViewHolder(holder: RecyclerView.ViewHolder, position: Int, payloads: MutableList<Any>) {
        val row = rows.getOrNull(position) ?: return
        if (holder is TileVH && payloads.isNotEmpty() && payloads[0] == TreeAdapter.PAYLOAD_SELECTION) {
            bindCheck(holder, row)
        } else if (holder is TileVH && payloads.isNotEmpty() && payloads[0] == TreeAdapter.PAYLOAD_COUNT) {
            bindCount(holder, row)
        } else {
            onBindViewHolder(holder, position)
        }
    }

    private fun bind(holder: TileVH, row: Row) {
        val tile = tilePx.takeIf { it > 0 } ?: (96 * holder.itemView.resources.displayMetrics.density).toInt()
        val inner = (tile - holder.chrome).coerceAtLeast(1)
        holder.frame.layoutParams = holder.frame.layoutParams.apply { height = inner }
        holder.name.setTextSize(TypedValue.COMPLEX_UNIT_SP, prefs.metaSp + 1f)
        holder.count.setTextSize(TypedValue.COMPLEX_UNIT_SP, prefs.metaSp)
        // Before the fit below measures with the label's paint.
        TextFonts.apply(holder.name, dev.blazer.files.logic.TextRoles.Element.GRID_NAME)
        TextFonts.apply(holder.count, dev.blazer.files.logic.TextRoles.Element.ROW_SECOND_LINE)

        val name = row.name()
        // Shortened in the middle until the label really wraps into two lines
        // of the tile (a name with spaces breaks early, and the end cut of
        // the TextView would then take the extension).
        val labelWidth = (inner - holder.name.paddingLeft - holder.name.paddingRight).coerceAtLeast(1)
        val paint = holder.name.paint
        val pad = holder.name.includeFontPadding
        holder.name.text = GridRules.middleEllipsis(name) { fitsLines(it, paint, labelWidth, pad) }

        val dir = row.isDir()
        val iconPad = inner / 5
        holder.icon.setPadding(iconPad, iconPad, iconPad, iconPad)
        holder.icon.scaleType = ImageView.ScaleType.FIT_CENTER
        val root = row.root
        when {
            root != null && root.isFavourites -> {
                holder.icon.setImageResource(
                    IconTable.drawableOf(if (root.favourite == null) "ic_daemon_bookmark" else "ic_daemon_folder")
                )
                holder.icon.setColorFilter(IconTable.TEAL)
            }
            root != null -> {
                holder.icon.setImageResource(IconTable.drawableForPlace(root.kind, root.path))
                holder.icon.setColorFilter(TreeAdapter.rootTint(root))
            }
            dir -> {
                holder.icon.setImageResource(IconTable.drawableForFolder(name))
                holder.icon.setColorFilter(IconTable.TEAL)
            }
            else -> {
                holder.icon.setImageResource(IconTable.drawableForFile(row.mimeString(), row.extension()))
                holder.icon.setColorFilter(IconTable.TEAL)
            }
        }
        val video = !dir && root == null && row.mimeString()?.startsWith("video/") == true
        holder.badge.visibility = if (video) View.VISIBLE else View.GONE
        holder.badge.setColorFilter(IconTable.TEAL)
        bindThumb(holder, row, dir || root != null, GridRules.thumbPx(inner))

        holder.itemView.isActivated = highlight != null && root == null && row.pathBytes == highlight
        holder.check.visibility = if (root != null) View.GONE else View.VISIBLE
        bindCheck(holder, row)

        // A recycled tile that waited for another folder's count lets it go.
        val countFor = if (dir && root == null && !row.isSearchRow) row.pathBytes else null
        holder.countPath?.let { if (it != countFor) folderCountCancel?.invoke(it) }
        holder.countPath = countFor
        bindCount(holder, row)

        val enabled = (rowEnabled?.invoke(row) ?: true) && root?.dimmed != true
        holder.itemView.alpha = if (enabled) 1f else 0.45f
    }

    /** As the list: the type icon stays until the thumbnail is ready. */
    private fun bindThumb(holder: TileVH, row: Row, noThumb: Boolean, px: Int) {
        Thumbnails.cancel(holder.icon)
        if (noThumb) return
        val mime = row.mimeString()
        if (!Thumbnails.canThumb(mime)) return
        val size = row.size()
        val mtimeMs = (row.mtimeNs() ?: 0L) / 1_000_000L
        val show = { bmp: Bitmap ->
            holder.icon.clearColorFilter()
            holder.icon.setPadding(0, 0, 0, 0)
            holder.icon.scaleType = ImageView.ScaleType.CENTER_CROP
            holder.icon.setImageBitmap(bmp)
        }
        val file = thumbFile?.invoke(row)
        if (file == null) {
            val remote = remoteThumb?.invoke(row) ?: return
            Thumbnails.cachedRemote(remote.key, size, mtimeMs, px)?.let { show(it); return }
            Thumbnails.requestRemote(holder.icon, remote.key, size, mtimeMs, px, remote.fetch, show)
            return
        }
        Thumbnails.cached(file, size, mtimeMs, px)?.let { show(it); return }
        Thumbnails.request(holder.icon, file, size, mtimeMs, mime, px, show)
    }

    /** "12 items" under a folder tile once it is counted; nothing for files or while counting. */
    private fun bindCount(holder: TileVH, row: Row) {
        val n = if (holder.countPath != null) folderCount?.invoke(row) else null
        if (n == null) {
            holder.count.visibility = View.GONE
            return
        }
        holder.count.text = TreeAdapter.itemsText(n)
        holder.count.visibility = View.VISIBLE
    }

    private fun bindCheck(holder: TileVH, row: Row) {
        val on = row.root == null && checked.contains(row.parentPath, row.rawName)
        holder.check.alpha = if (on) 1f else 0.6f
        holder.check.setColorFilter(
            if (on) IconTable.TEAL else holder.itemView.context.getColor(R.color.text_secondary)
        )
        // A ticked tile also takes the selection role, so it reads at a glance.
        if (row.root == null) {
            holder.itemView.isActivated = on || (highlight != null && row.pathBytes == highlight)
        }
    }

    override fun onViewRecycled(holder: RecyclerView.ViewHolder) {
        if (holder is TileVH) {
            Thumbnails.cancel(holder.icon)
            holder.countPath?.let { folderCountCancel?.invoke(it) }
            holder.countPath = null
        }
        super.onViewRecycled(holder)
    }

    inner class HeaderVH(val text: TextView) : RecyclerView.ViewHolder(text) {
        init {
            text.setOnClickListener {
                rows.getOrNull(bindingAdapterPosition)?.let { callbacks.onClick(it) }
            }
        }
    }

    inner class TileVH(view: View) : RecyclerView.ViewHolder(view) {
        val frame: FrameLayout = view.findViewById(R.id.tile_frame)
        val icon: ImageView = view.findViewById(R.id.icon)
        val badge: ImageView = view.findViewById(R.id.tile_badge)
        val check: ImageView = view.findViewById(R.id.check)
        val name: TextView = view.findViewById(R.id.name)
        val count: TextView = view.findViewById(R.id.tile_count)

        /** The folder whose count this tile shows / waits for. */
        var countPath: PathBytes? = null

        /** Padding and margins around the image area (it is the column minus these). */
        val chrome: Int = view.paddingLeft + view.paddingRight +
            ((view.layoutParams as? ViewGroup.MarginLayoutParams)?.let { it.leftMargin + it.rightMargin } ?: 0)

        init {
            view.setOnClickListener {
                rows.getOrNull(bindingAdapterPosition)?.let { callbacks.onClick(it) }
            }
            view.setOnLongClickListener {
                val row = rows.getOrNull(bindingAdapterPosition) ?: return@setOnLongClickListener false
                callbacks.onLongClick(row, it)
            }
            check.setOnClickListener {
                rows.getOrNull(bindingAdapterPosition)?.let { callbacks.onCheck(it) }
            }
            // The list's icon long press: a range tick while something is
            // ticked, else the row menu.
            check.setOnLongClickListener {
                val row = rows.getOrNull(bindingAdapterPosition) ?: return@setOnLongClickListener false
                callbacks.onIconLongClick(row, view)
            }
        }
    }

    companion object {
        const val TYPE_TILE = 0
        const val TYPE_HEADER = 1

        /** The label's lines under a tile. */
        private const val LABEL_LINES = 2

        /** True when [text] wraps into at most two lines [width] px wide, as the label breaks them. */
        private fun fitsLines(text: String, paint: TextPaint, width: Int, includePad: Boolean): Boolean =
            StaticLayout.Builder.obtain(text, 0, text.length, paint, width)
                .setBreakStrategy(LineBreaker.BREAK_STRATEGY_SIMPLE)
                .setHyphenationFrequency(Layout.HYPHENATION_FREQUENCY_NONE)
                .setIncludePad(includePad)
                .build()
                .lineCount <= LABEL_LINES
    }
}
