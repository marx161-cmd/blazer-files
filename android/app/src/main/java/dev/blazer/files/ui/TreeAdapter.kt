package dev.blazer.files.ui

import android.view.LayoutInflater
import android.view.View
import android.view.ViewGroup
import android.widget.ImageView
import android.widget.LinearLayout
import android.widget.ProgressBar
import android.widget.TextView
import androidx.recyclerview.widget.RecyclerView
import dev.blazer.files.Format
import dev.blazer.files.R
import dev.blazer.files.Thumbnails
import dev.blazer.files.logic.GlassPalette
import dev.blazer.files.logic.IconTable
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.Selection
import dev.blazer.files.logic.TextRoles
import dev.blazer.files.logic.TreeRowTint

/**
 * Flattened-tree adapter.  Rows are tiny descriptors; everything displayed is
 * read from the listing buffer at bind time (no per-entry objects), and a bind
 * decodes each name at most once.
 */
class TreeAdapter(
    private val prefs: Prefs,
    private val callbacks: Callbacks,
) : RecyclerView.Adapter<TreeAdapter.VH>(), PaneRows {

    interface Callbacks {
        fun onClick(row: Row)
        fun onCheck(row: Row)
        fun onLongClick(row: Row, anchor: View): Boolean
        fun isExpanded(path: PathBytes): Boolean
        /** A root row's own open state (several root rows can share one path). */
        fun isRootOpen(root: RootItem): Boolean = isExpanded(root.pathBytes)

        /** A file row that opens like a folder (an archive). */
        fun isContainer(row: Row): Boolean = false

        /** A tap on the row's type icon (files: tick; everything else: a row tap). */
        fun onIconClick(row: Row) = onClick(row)

        /** A long press on the row's icon (default: the row's long press). */
        fun onIconLongClick(row: Row, anchor: View): Boolean = onLongClick(row, anchor)
    }

    /** Picker mode dims rows that cannot be picked; null = everything enabled. */
    var rowEnabled: ((Row) -> Boolean)? = null

    /** Roots rows ask this for their status line (network places: connected…). */
    var rootSubtitle: ((RootItem) -> String?)? = null

    /**
     * The local file behind a row that may show a thumbnail (an image, video,
     * audio file or PDF on storage this app reads itself), or null.
     */
    var thumbFile: ((Row) -> java.io.File?)? = null

    /** A file whose thumbnail a server makes (Immich): its cache key and fetch. */
    class RemoteThumb(val key: String, val fetch: (large: Boolean) -> ByteArray?)

    /** Rows of a server that makes thumbnails (an Immich place), or null. */
    var remoteThumb: ((Row) -> RemoteThumb?)? = null

    /**
     * The "N items" of a folder row (null = none to show; the callback asks
     * for it off the main thread when it is not known yet).
     */
    var folderCount: ((Row) -> Int?)? = null

    /** A folder row left the screen: its pending count is not needed. */
    var folderCountCancel: ((PathBytes) -> Unit)? = null

    /** One file row shown highlighted ("Show in other pane" on a file), or null. */
    override var highlight: PathBytes? = null

    private var rows: List<Row> = emptyList()
    private var checked: Selection = Selection()
    private var currentPath: PathBytes? = null
    private var loadingPaths: Set<PathBytes> = emptySet()
    private var query: String = ""
    private var partial: Boolean = false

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
        currentPath = current
        loadingPaths = loading
        query = searchQuery
        partial = partialListing
        notifyDataSetChanged()
    }

    /**
     * Repaint only the rows whose checked state changed.  Membership is a
     * hashed (parent, name) lookup, so no row path is built (review F12).
     */
    override fun setChecked(checkedRows: Selection) {
        // The fragment mutates ONE Selection object and hands the same one in
        // again, so "before" and "after" cannot be compared here: redraw the
        // tick of every bound row (a payload bind, only for views on screen).
        checked = checkedRows
        if (rows.isNotEmpty()) notifyItemRangeChanged(0, rows.size, TreeAdapter.PAYLOAD_SELECTION)
    }

    fun row(position: Int): Row? = rows.getOrNull(position)

    override fun getItemCount(): Int = rows.size

    override fun onCreateViewHolder(parent: ViewGroup, viewType: Int): VH {
        val view = LayoutInflater.from(parent.context).inflate(R.layout.item_file, parent, false)
        return VH(view)
    }

    override fun onBindViewHolder(holder: VH, position: Int) {
        rows.getOrNull(position)?.let { bind(holder, it) }
    }

    override fun onBindViewHolder(holder: VH, position: Int, payloads: MutableList<Any>) {
        val row = rows.getOrNull(position) ?: return
        if (payloads.isNotEmpty() && payloads[0] == PAYLOAD_SELECTION) {
            bindCheck(holder, row)
        } else if (payloads.isNotEmpty() && payloads[0] == PAYLOAD_COUNT) {
            holder.meta.text = metaText(row, row.isDir())
            holder.meta.visibility = if (holder.meta.text.isNullOrEmpty()) View.GONE else View.VISIBLE
        } else {
            bind(holder, row)
        }
    }

    private fun bind(holder: VH, row: Row) {
        val res = holder.itemView.resources
        val density = res.displayMetrics.density
        val iconPx = (prefs.iconDp * density).toInt()
        val rowPx = (prefs.rowHeightDp * density).toInt()
        holder.icon.layoutParams = holder.icon.layoutParams.apply {
            width = iconPx
            height = iconPx
        }
        holder.itemView.minimumHeight = rowPx
        holder.name.textSize = prefs.nameSp
        holder.meta.textSize = prefs.metaSp
        holder.sub.textSize = prefs.metaSp

        val indentPx = ((2 + row.depth * 14) * density).toInt()
        (holder.content.layoutParams as? ViewGroup.MarginLayoutParams)?.let {
            it.marginStart = indentPx
            holder.content.layoutParams = it
        }

        // Decode the name once and reuse it for the icon decision.
        val name = row.name()
        holder.name.text = name
        // Lawnchair's fonts by layer (logic/TextRoles): one cached face per role, nothing made here.
        TextFonts.apply(holder.name, TextRoles.treeName(row.depth))
        TextFonts.apply(holder.sub, TextRoles.Element.ROW_SECOND_LINE)
        TextFonts.apply(holder.meta, TextRoles.Element.ROW_SECOND_LINE)
        // One colour per tree layer (icon + name; GlassPalette.layerColor).
        val tint = tintOf(row, holder.itemView)
        holder.name.setTextColor(tint.name)
        val dir = row.isDir()
        val opens = dir || callbacks.isContainer(row)
        holder.indicator.visibility = if (opens) View.VISIBLE else View.INVISIBLE
        holder.indicator.setImageResource(
            if (opens && (if (row.isRootRow) callbacks.isRootOpen(row.root!!) else callbacks.isExpanded(row.pathBytes)))
                R.drawable.ic_chevron_down
            else R.drawable.ic_chevron_right
        )
        if (row.isRootRow && row.root!!.isFavourites) {
            val root = row.root
            holder.icon.setImageResource(
                IconTable.drawableOf(if (root.favourite == null) "ic_daemon_bookmark" else "ic_daemon_folder")
            )
            holder.icon.setColorFilter(tint.icon)
        } else if (row.isRootRow) {
            val root = row.root!!
            holder.icon.setImageResource(IconTable.drawableForPlace(root.kind, root.path))
            holder.icon.setColorFilter(tint.icon)
        } else {
            holder.icon.setImageResource(
                if (dir) IconTable.drawableForFolder(name)
                else IconTable.drawableForFile(row.mimeString(), row.extension())
            )
            holder.icon.setColorFilter(tint.icon)
        }
        bindThumb(holder, row, dir, iconPx)
        // A recycled holder that waited for another folder's count lets it go.
        val countFor = if (dir && !row.isRootRow && !row.isSearchRow) row.pathBytes else null
        holder.countPath?.let { if (it != countFor) folderCountCancel?.invoke(it) }
        holder.countPath = countFor

        val link = row.linkTarget()
        if (link != null) {
            holder.sub.visibility = View.VISIBLE
            holder.sub.text = "→ $link"
        } else {
            holder.sub.visibility = View.GONE
        }

        holder.meta.text = metaText(row, dir)
        holder.meta.visibility = if (holder.meta.text.isNullOrEmpty()) View.GONE else View.VISIBLE

        holder.itemView.isActivated = !row.isRootRow &&
            ((row.isDir() && row.pathBytes == currentPath) || (highlight != null && row.pathBytes == highlight))

        val loading = loadingPaths.contains(row.pathBytes)
        holder.progress.visibility = if (loading) View.VISIBLE else View.GONE

        holder.check.visibility = if (row.isRootRow) View.GONE else View.VISIBLE
        bindCheck(holder, row)

        val enabled = (rowEnabled?.invoke(row) ?: true) && row.root?.dimmed != true
        holder.itemView.alpha = if (enabled) 1f else 0.45f
        if (partial && row.isRootRow) {
            holder.meta.visibility = View.VISIBLE
            holder.meta.text = "partial listing"
        }
    }

    /**
     * The type icon stays until the thumbnail is ready; a rebind or recycle
     * cancels the row's pending request.
     */
    private fun bindThumb(holder: VH, row: Row, dir: Boolean, iconPx: Int) {
        Thumbnails.cancel(holder.icon)
        holder.icon.scaleType = ImageView.ScaleType.FIT_CENTER
        if (dir || row.isRootRow) return
        val mime = row.mimeString()
        if (!Thumbnails.canThumb(mime)) return
        val size = row.size()
        val mtimeMs = (row.mtimeNs() ?: 0L) / 1_000_000L
        val show = { bmp: android.graphics.Bitmap ->
            holder.icon.clearColorFilter()
            holder.icon.scaleType = ImageView.ScaleType.CENTER_CROP
            holder.icon.setImageBitmap(bmp)
        }
        val file = thumbFile?.invoke(row)
        if (file == null) {
            val remote = remoteThumb?.invoke(row) ?: return
            Thumbnails.cachedRemote(remote.key, size, mtimeMs, iconPx)?.let { show(it); return }
            Thumbnails.requestRemote(holder.icon, remote.key, size, mtimeMs, iconPx, remote.fetch, show)
            return
        }
        Thumbnails.cached(file, size, mtimeMs, iconPx)?.let { show(it); return }
        Thumbnails.request(holder.icon, file, size, mtimeMs, mime, iconPx, show)
    }

    override fun onViewRecycled(holder: VH) {
        Thumbnails.cancel(holder.icon)
        holder.countPath?.let { folderCountCancel?.invoke(it) }
        holder.countPath = null
        super.onViewRecycled(holder)
    }

    /**
     * The row's layer colours.  A network place row also carries its
     * connection state (unreachable / host key changed: danger icon;
     * connecting: dimmed).
     */
    private fun tintOf(row: Row, view: View): TreeRowTint.Tint {
        val night = (view.resources.configuration.uiMode and
            android.content.res.Configuration.UI_MODE_NIGHT_MASK) == android.content.res.Configuration.UI_MODE_NIGHT_YES
        val root = row.root
        val state = if (row.isRootRow && root != null && root.kind == 3) NetSession.status(root.placeId ?: -1).state else null
        return TreeRowTint.of(GlassPalette.styleOf(prefs.theme), night, row.depth, state)
    }

    private fun bindCheck(holder: VH, row: Row) {
        val on = !row.isRootRow && checked.contains(row.parentPath, row.rawName)
        holder.check.alpha = if (on) 1f else 0.45f
        holder.check.setColorFilter(
            if (on) IconTable.TEAL else holder.itemView.context.getColor(R.color.text_secondary)
        )
    }

    private fun metaText(row: Row, dir: Boolean): String {
        val parts = ArrayList<String>(2)
        if (!row.isRootRow) {
            if (!dir) parts.add(Format.size(row.size()))
            else folderCount?.invoke(row)?.let { n ->
                parts.add(itemsText(n))
            }
            val date = Format.date(row.mtimeNs())
            if (date.isNotEmpty()) parts.add(date)
        } else {
            val live = rootSubtitle?.invoke(row.root!!)
            val sub = live ?: row.root?.subtitle
            sub?.takeIf { it.isNotEmpty() }?.let { parts.add(it) }
        }
        if (row.isError()) parts.add("unreadable")
        return parts.joinToString("  ")
    }

    inner class VH(view: View) : RecyclerView.ViewHolder(view) {
        val content: LinearLayout = view.findViewById(R.id.row_content)
        val indicator: ImageView = view.findViewById(R.id.indicator)
        val icon: ImageView = view.findViewById(R.id.icon)
        val name: TextView = view.findViewById(R.id.name)
        val sub: TextView = view.findViewById(R.id.sub)
        val meta: TextView = view.findViewById(R.id.meta)
        val check: ImageView = view.findViewById(R.id.check)
        val progress: ProgressBar = view.findViewById(R.id.progress)

        /** The folder whose count this holder shows / waits for. */
        var countPath: PathBytes? = null

        init {
            // adapterPosition is NO_POSITION in the window between
            // notifyDataSetChanged and the next layout (review C5).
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
            // The icon is its own tap target (a file's icon ticks it); a long
            // press on it is still the row's menu.
            icon.setOnClickListener {
                rows.getOrNull(bindingAdapterPosition)?.let { callbacks.onIconClick(it) }
            }
            icon.setOnLongClickListener {
                val row = rows.getOrNull(bindingAdapterPosition) ?: return@setOnLongClickListener false
                callbacks.onIconLongClick(row, view)
            }
        }
    }

    companion object {
        const val PAYLOAD_SELECTION = "sel"
        const val PAYLOAD_COUNT = "count"

        /**
         * The grid's place-tile tint (the tree uses TreeRowTint): teal normally,
         * red when the place is unreachable or its host key changed, dimmed
         * while connecting.
         */
        fun rootTint(root: RootItem): Int = when (root.kind) {
            3 -> {
                val status = NetSession.status(root.placeId ?: -1)
                when (status.state) {
                    dev.blazer.files.logic.NetStates.State.UNREACHABLE -> IconTable.RED
                    dev.blazer.files.logic.NetStates.State.HOST_KEY_CHANGED -> IconTable.RED
                    dev.blazer.files.logic.NetStates.State.CONNECTING -> 0x9966FFE8.toInt()
                    else -> IconTable.TEAL
                }
            }
            else -> IconTable.TEAL
        }


        fun itemsText(n: Int): String = dev.blazer.files.logic.FolderCountRules.itemsText(n)
    }
}
