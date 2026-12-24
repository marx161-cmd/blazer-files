package dev.blazer.files.ui

import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.view.GestureDetector
import android.view.Gravity
import android.view.LayoutInflater
import android.view.MotionEvent
import android.view.View
import android.view.ViewGroup
import android.widget.EditText
import android.widget.HorizontalScrollView
import android.widget.LinearLayout
import android.widget.TextView
import android.widget.Toast
import androidx.appcompat.app.AlertDialog
import androidx.core.view.GestureDetectorCompat
import androidx.fragment.app.Fragment
import androidx.recyclerview.widget.GridLayoutManager
import androidx.recyclerview.widget.LinearLayoutManager
import androidx.recyclerview.widget.RecyclerView
import dev.blazer.files.Core
import dev.blazer.files.NativeBridge
import dev.blazer.files.R
import dev.blazer.files.host.HostRegistry
import dev.blazer.files.host.HostSource
import dev.blazer.files.logic.ArchiveFormats
import dev.blazer.files.logic.BackRules
import dev.blazer.files.logic.FolderSorts
import dev.blazer.files.logic.GridRules
import dev.blazer.files.logic.IconTable
import dev.blazer.files.logic.ImmichRules
import dev.blazer.files.logic.JobSources
import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.NamePattern
import dev.blazer.files.logic.NetStates
import dev.blazer.files.logic.NetworkGate
import dev.blazer.files.logic.OpenRules
import dev.blazer.files.logic.PaneLocation
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.NativeHandle
import dev.blazer.files.logic.PaneState
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.PathRules
import dev.blazer.files.logic.PathKey
import dev.blazer.files.logic.PickSelectRules
import dev.blazer.files.logic.RangeSelect
import dev.blazer.files.logic.RowSelection
import dev.blazer.files.logic.SavedLocation
import dev.blazer.files.logic.SavedLocations
import dev.blazer.files.logic.Selection
import dev.blazer.files.logic.SelectionEntry
import dev.blazer.files.logic.TreeBuilder
import dev.blazer.files.provider.DocUri
import dev.blazer.files.wire.BytesKey
import dev.blazer.files.wire.ListingModel
import dev.blazer.files.wire.PropertiesRecord
import dev.blazer.files.wire.WatchDiffBatch
import kotlin.math.abs

/**
 * One pane: a path bar and one tree list for every source.
 *
 * Directories expand in place; the tree is flattened by [TreeBuilder], where a
 * row's path is always parent + name.  Navigation, selection and every job work
 * on [PathBytes] (raw bytes), never on a display string.
 */
class PaneFragment : Fragment(), TreeAdapter.Callbacks, NetSession.Listener {

    interface Host {
        fun onPaneTouched(index: Int)
        fun onPaneSwiped()
        fun onCopyRequested(source: PaneFragment, move: Boolean)
        fun onNewFolderRequested(source: PaneFragment)
        fun onRenameRequested(source: PaneFragment)
        fun onDeleteRequested(source: PaneFragment)
        fun onPropertiesRequested(source: PaneFragment)
        fun onSortRequested(source: PaneFragment)
        fun onHiddenToggled(source: PaneFragment)
        fun onSearchRequested(source: PaneFragment)
        /** A place's own menu (edit / remove), asked by a long press on its row. */
        fun onPlaceLongPress(place: Place)
        /** Pack the selection (or [row] alone) into a new archive. */
        fun onCompressRequested(source: PaneFragment)
        /** Extract the archive [entry] into a folder next to it, or into the other pane. */
        fun onExtractRequested(source: PaneFragment, entry: SelectionEntry, toOtherPane: Boolean)
        /** Immich: copy the selection (or [row] alone) into an album the owner picks. */
        fun onAddToAlbumRequested(source: PaneFragment) {}
        /**
         * Open one file in another app through our own provider's URI
         * ([openTargetOf]); [chooser] = "Open with…" (always the chooser).
         */
        fun onOpenRequested(source: PaneFragment, row: Row, chooser: Boolean) {}
        /** Share [row] alone, or the ticked files when [row] is null (ACTION_SEND). */
        fun onShareRequested(source: PaneFragment, row: Row?) {}
        /** The favourites changed (stored in the prefs): both panes show them. */
        fun onFavouritesChanged() {}
        /**
         * Open [folder] in the other pane (two panes on screen); [reveal] = a
         * file name in it to scroll to and highlight.
         */
        fun onShowInOtherPane(source: PaneFragment, folder: SavedLocation, reveal: ByteArray?) {}
        /** A favourite's own menu: move up / down, remove ([available] = its place exists). */
        fun onFavouriteLongPress(source: PaneFragment, favourite: SavedLocation, available: Boolean) {}
        /**
         * True when pane [index] is on screen (dual layout, or the shown pane
         * of the single layout).  Only a visible pane records Recent.
         */
        fun isPaneShown(index: Int): Boolean = true
        /** Copy [entry] into its own folder [folder]: the engine names it `name (1).ext`. */
        fun onDuplicateRequested(source: PaneFragment, entry: SelectionEntry, folder: PaneLocation) {}
    }

    /** Picker face hook: return true from onFile to consume the click. */
    interface PickHandler {
        fun onFile(row: Row): Boolean
        /** [path] null: the grid's root tiles, there is no current folder. */
        fun onFolderChanged(path: PathBytes?)
        fun onSelectionChanged()
        /** True when the row may be picked (used to dim the others). */
        fun enabled(row: Row): Boolean

        /** True when All / pattern / invert may tick several rows (a multi-select picker). */
        fun allowsBulk(): Boolean
    }

    private class DirNode(val path: PathBytes, val hostTree: Int, val kind: Int) {
        var listingId = 0L
        var model: ListingModel? = null
        var visible: Set<BytesKey>? = null
        var error: String? = null
        var loading = false
        var reloadPending = false
        var reloadThen: (() -> Unit)? = null
        var watch: NativeHandle? = null
        var watchStarting = false
    }

    var pickHandler: PickHandler? = null

    /**
     * A browser pane (not a picker's).  Decided by the fragment argument set
     * before the pane is committed — `commitNow()` runs the pane's first
     * navigation before the picker attaches [pickHandler] — and by the handler
     * once it is there ([SavedLocations.browserPane]).
     */
    private val isBrowserPane: Boolean
        get() = SavedLocations.browserPane(arguments?.getBoolean(KEY_PICKER) == true, pickHandler != null)

    /** Picker mode hides files that cannot be picked; directories stay. */
    var pickFilter: ((Row) -> Boolean)? = null

    var paneIndex: Int = 0
    private val host: Host get() = activity as Host
    private val prefs: Prefs get() = (activity as BlazerActivity).prefs

    private lateinit var pathBar: View
    private lateinit var pathText: TextView
    private lateinit var pathIcon: android.widget.ImageView
    private lateinit var pathScroll: HorizontalScrollView
    private lateinit var pathSegments: LinearLayout
    private lateinit var selectionCount: TextView
    private lateinit var list: RecyclerView
    private lateinit var holo: dev.blazer.files.ui.holo.HoloLayer
    private lateinit var emptyView: TextView
    private lateinit var progressView: View
    private lateinit var adapter: TreeAdapter

    /** Round 5: the grid look of this pane ([GridAdapter]); [adapter] stays the tree's. */
    private lateinit var grid: GridAdapter

    /**
     * This pane shows one folder as tiles: ONE switch per pane (strip button),
     * persisted per pane index, never remembered per folder (owner decision).
     */
    private var gridMode = false

    /** The grid shows the root rows as tiles (above every root's own folder). */
    private var gridTop = false

    /** The folder the grid showed last (null = root tiles): a new one starts at its top. */
    private var gridShown: PathBytes? = null
    private var gridShownSet = false

    /** The adapter on screen: the switch point between list and grid. */
    private val shown: PaneRows get() = if (gridMode) grid else adapter

    /** The same, as the RecyclerView adapter (tints, text size, counts redrawn). */
    private val shownAdapter: RecyclerView.Adapter<*> get() = if (gridMode) grid else adapter

    /** This fragment came back from saved state (a recreate, a picker's rotation). */
    private var restoredState = false

    /**
     * The place whose tree this pane is currently inside.  Set when a network
     * root is opened and cleared by any other root, so navigation **above** the
     * start folder (`/home/comrade` -> `/home` -> `/`) stays on the desktop
     * instead of falling back to the phone's identical-looking paths.
     */
    private var netPlace: Place? = null

    /**
     * An archive opened as a folder: its pane path (the archive file's own
     * path), its bridge location and the kind of the folder it sits in (which
     * pool and which setup — root daemon, place session — a read needs).
     */
    private class ArchiveMount(val path: PathBytes, val outer: ByteArray, val outerKind: Int)

    /**
     * Open archives, by the archive file's path.  Every path at or below one is
     * [Core.KIND_ARCHIVE] and is read through location tag 4; the tree walks
     * into the archive row as if it were a folder.  Read-only.
     */
    private val archives = LinkedHashMap<PathBytes, ArchiveMount>()

    private val dirs = LinkedHashMap<PathBytes, DirNode>()
    private val expanded = LinkedHashSet<PathBytes>()

    /**
     * The root rows that are open, by [RootItem.id].  A root row's path is not
     * its identity: "Device root", "Root (uid 0)" and an Immich place all sit
     * at `/`, so keying the open state by `expanded` opened (and closed) them
     * together, and the first tap on one could only collapse (MISSING §4).
     */
    private val openRoots = LinkedHashSet<String>()

    /** The "Favourites" row is open (its own state: a tree reset keeps it). */
    private var favouritesOpen = false

    /**
     * Which root row a subtree belongs to: (root path -> kind).  "/" is both
     * "Device root" (local) and "Root (uid 0)", so the path alone cannot say
     * which backend a directory under it uses.
     */
    private val openedRootKind = HashMap<PathBytes, Int>()

    /** The kind restored with the folder (R15); applied once the roots exist. */
    private var pendingKindRestore: Int = -1

    /**
     * A folder asked for while this pane had no view yet (the picker's
     * `EXTRA_INITIAL_URI` arrives during the activity's `onCreate`, before any
     * `onViewCreated`).  [startAt] and the view-less [goTo] set it, and the
     * fragment's own first listing starts there.
     */
    private var pendingStart: PathBytes? = null

    /**
     * The location kind the start folder's subtree must be read with (2 = uid 0
     * through the root daemon), when the caller knows it — an initial URI into
     * `termux:`, `tmp:` or `root:` names a path the app itself cannot read.
     */
    private var pendingStartKind: Int = -1

    /**
     * The place an explicit initial folder belongs to, when the caller named it
     * (`EXTRA_INITIAL_URI` with a `net<id>:` docId).  Applied with
     * [pendingStartKind]; without it the pane could not read a path above the
     * place's start folder, because no root row contains it.
     */
    private var pendingStartPlace: Place? = null

    /**
     * The network places a picker offers, by place id; `null` on a normal pane.
     *
     * A place is offered when it has a provider root (`DocUri.supportedPlaceIds`):
     * comrade and every user place qualify, and only a place no document could be
     * built for is hidden.  The **set** is kept, not a bool, and filtered on
     * every rebuild of the roots list — `reloadSources`/`refresh` used to assign
     * `localSources()` directly, so "Add network place" from the picker brought
     * hidden rows back and a pick in one returned a local `root:` id for a remote
     * path (review F2).
     */
    private var netPlaceIds: Set<Int>? = null

    /**
     * A folder a navigation should scroll to once its row exists.  Its row
     * needs its parent's listing, which lands independently of its own, so the
     * scroll cannot be a `then` on one listing (review F3).
     */
    private var pendingScroll: PathBytes? = null

    /**
     * A file "Show in other pane" asked for: scrolled to once its row exists
     * and highlighted while its folder is the current one.
     */
    private var pendingReveal: PathBytes? = null
    private var revealed: PathBytes? = null

    val selection = Selection()

    /** The row ticked last: the anchor of a range tick ([RangeSelect]). */
    private var tickAnchor: PathKey? = null

    private var sources: List<RootItem> = emptyList()
    private var rows: List<Row> = emptyList()
    private lateinit var currentDir: PathBytes
    private var segmentsMode = false
    private var partialListing = false
    private var destroyed = false

    // search
    private var searchHandle: NativeHandle? = null
    private var searchGeneration = 0
    private var searchQuery = ""
    private var searchRoot: PathBytes? = null
    private var searchKind: Int = 0
    private var searchRows = ArrayList<SearchHitRow>()
    private var searching = false

    // watch debounce
    private val relistDue = LinkedHashMap<PathBytes, Long>()

    private val handler = Handler(Looper.getMainLooper())
    private val poller = object : Runnable {
        override fun run() {
            if (destroyed) return
            pollWatches()
            if (searchHandle != null || searching) pollSearch()
            for ((path, due) in relistDue.entries.toList()) {
                if (SystemClock.uptimeMillis() >= due) {
                    relistDue.remove(path)
                    dirs[path]?.let { ensureDir(it.path, force = true) }
                }
            }
            handler.postDelayed(this, POLL_MS)
        }
    }

    // ------------------------------------------------------------------

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        paneIndex = arguments?.getInt(KEY_INDEX) ?: paneIndex
        val restored = PaneState.restoreCurrent(savedInstanceState?.getByteArray(KEY_CURRENT_BYTES))
        val arg = arguments?.getString(KEY_CURRENT)
        if (restored != null) {
            currentDir = restored.second
            pendingKindRestore = restored.first
        } else {
            currentDir = arg?.let { PathBytes.of(it) } ?: PathBytes.of(DEFAULT_DIR)
        }
        // A folder asked for before this fragment existed wins over the
        // argument (see startAt).
        pendingStart?.let {
            currentDir = it
            pendingStart = null
        }
        gridTop = savedInstanceState?.getBoolean(KEY_GRID_TOP) ?: false
        restoredState = savedInstanceState != null
        // Known before the view exists, so the strip's Grid/List label reads
        // the pane itself (PaneActivity.renderViewButton).
        gridMode = prefs.isGrid(gridKey())
    }

    override fun onCreateView(
        inflater: LayoutInflater,
        container: ViewGroup?,
        savedInstanceState: Bundle?,
    ): View = inflater.inflate(R.layout.fragment_pane, container, false)

    override fun onViewCreated(view: View, savedInstanceState: Bundle?) {
        pathBar = view.findViewById(R.id.path_bar)
        pathText = view.findViewById(R.id.tv_path)
        TextFonts.apply(pathText, dev.blazer.files.logic.TextRoles.Element.PATH_LINE)
        pathIcon = view.findViewById(R.id.iv_path_icon)
        pathScroll = view.findViewById(R.id.path_scroll)
        pathSegments = view.findViewById(R.id.path_segments)
        selectionCount = view.findViewById(R.id.tv_selection_count)
        list = view.findViewById(R.id.list)
        holo = view.findViewById(R.id.holo)
        emptyView = view.findViewById(R.id.tv_empty)
        progressView = view.findViewById(R.id.progress_center)

        adapter = TreeAdapter(prefs, this)
        adapter.rowEnabled = { row -> pickHandler?.enabled(row) ?: true }
        adapter.rootSubtitle = { root -> rootSubtitle(root) }
        // "12 items" under folder rows: bound rows only, counted off the main
        // thread, a row that scrolls away cancels its count (FolderCounts).
        adapter.folderCount = { row -> folderCountOf(row) }
        adapter.folderCountCancel = { path -> folderCounts.cancel(path) }
        // Thumbnails for files this app reads itself (not places, archives or
        // root-daemon folders); a name that is not UTF-8 has no java.io path.
        adapter.thumbFile = { row ->
            if (row.isSearchRow || kindOfSelection(row) != Core.KIND_LOCAL) null
            else row.pathBytes.display.takeIf { it.toByteArray(Charsets.UTF_8).contentEquals(row.pathBytes.bytes) }
                ?.let { java.io.File(it) }
        }
        // Immich rows: the server makes the thumbnail.
        adapter.remoteThumb = remote@{ row ->
            if (kindOfSelection(row) != Core.KIND_NET) return@remote null
            val place = placeFor(row.parentPath)?.takeIf { it.isImmich } ?: return@remote null
            val spec = NetSession.specFor(place)
            val location = PathBytes.netLocationOf(spec, row.pathBytes)
            TreeAdapter.RemoteThumb(spec + row.pathBytes.display) { large ->
                NativeBridge.nativeImmichThumb(Core.ctx, location, large)?.takeIf { it.isNotEmpty() }
            }
        }
        grid = GridAdapter(prefs, this)
        grid.rowEnabled = adapter.rowEnabled
        grid.thumbFile = adapter.thumbFile
        grid.remoteThumb = adapter.remoteThumb
        // Folder tiles: the list's counts (same cache, same laziness).
        grid.folderCount = adapter.folderCount
        grid.folderCountCancel = adapter.folderCountCancel
        gridMode = prefs.isGrid(gridKey())
        applyLayout()
        list.setHasFixedSize(false)
        // Columns follow the pane width (rotation, single <-> dual pane).
        list.addOnLayoutChangeListener { _, l, _, r, _, ol, _, or, _ ->
            if (r - l != or - ol) list.post { fitGrid() }
        }
        holo.attach(dev.blazer.files.ui.holo.HoloMode.ofPref(prefs.holoMode), list)
        view.findViewById<FastScrollBar>(R.id.fast_scroll).attach(list)
        NetSession.addListener(this)

        pathBar.setOnClickListener { toggleSegments() }
        // The "N ✓" count: review (and trim) what is ticked.
        selectionCount.setOnClickListener { showSelectionReview() }
        pathBar.setOnLongClickListener { promptPath(); true }
        view.setOnTouchListener { _, _ -> host.onPaneTouched(paneIndex); false }

        val gestures = GestureDetectorCompat(
            requireContext(),
            object : GestureDetector.SimpleOnGestureListener() {
                override fun onDown(e: MotionEvent): Boolean = false
                override fun onFling(
                    e1: MotionEvent?,
                    e2: MotionEvent,
                    velocityX: Float,
                    velocityY: Float,
                ): Boolean {
                    if (e1 == null) return false
                    val dx = e2.x - e1.x
                    val dy = e2.y - e1.y
                    if (abs(dx) > SWIPE_DP * resources.displayMetrics.density && abs(dx) > abs(dy) * 1.5f) {
                        host.onPaneSwiped()
                        return true
                    }
                    return false
                }
            },
        )
        list.addOnItemTouchListener(object : RecyclerView.SimpleOnItemTouchListener() {
            override fun onInterceptTouchEvent(rv: RecyclerView, e: MotionEvent): Boolean {
                host.onPaneTouched(paneIndex)
                gestures.onTouchEvent(e)
                return false
            }
        })

        // Consume a start folder that arrived before this view existed (see
        // startAt); the first listing below starts there.
        pendingStart?.let {
            currentDir = it
            pendingStart = null
        }
        sources = offered(localSources())
        // A pane restored inside a root folder must stay a root pane (R15).
        if (pendingKindRestore >= 0) {
            // A restored NET folder is attached to the place whose **provider
            // root** contains it (longest root wins), and to none other: a place's
            // start folder is not a prefix (SMB's is share-relative), and the old
            // `?: places.firstOrNull()` handed an SMB folder to comrade — a valid
            // id for the wrong server's file.
            val restoredPlace = if (pendingKindRestore == Core.KIND_NET) {
                placeContaining(currentDir)
            } else {
                null
            }
            val offered = netPlaceIds
            val kind = when {
                pendingKindRestore != Core.KIND_NET -> pendingKindRestore
                // No place claims the folder: read it as LOCAL so it fails
                // visibly instead of naming another place's document.
                restoredPlace == null -> 0
                offered != null && restoredPlace.id !in offered -> 0
                else -> pendingKindRestore
            }
            openedRootKind[currentRootFor(currentDir)] = kind
            // A restored network path may be above its start folder (`/home`),
            // so the place is carried as the net context, not re-derived.
            if (kind == Core.KIND_NET) netPlace = restoredPlace
            pendingKindRestore = -1
        }
        // The kind the caller named for the start folder (`termux:`, `tmp:`,
        // `root:` are only readable as uid 0).  It is newer than a restored
        // kind, so it is applied **after** it and wins for the same key
        // (review F5: the two used to be applied in the other order, so a
        // restore silently overrode an explicit initial URI).
        val startKind = pendingStartKind
        pendingStartKind = -1
        if (startKind >= 0) openedRootKind[currentRootFor(currentDir)] = startKind
        // The place an explicit initial folder names, so a `net<id>:` start is
        // read through its place even when the path is above the place's own
        // start folder (the caller picked the root, not `/home/comrade`).
        pendingStartPlace?.let { place ->
            if (startKind == Core.KIND_NET) netPlace = place
        }
        pendingStartPlace = null
        val appContext = requireContext().applicationContext
        Core.io {
            val hostRoots = runCatching { HostRegistry.roots(appContext) }.getOrDefault(emptyList())
            if (hostRoots.isNotEmpty()) {
                Core.main {
                    if (!isAdded || destroyed) return@main
                    sources = sources + hostRoots
                    // A start folder inside a SAF tree opens its row now that it exists.
                    if (hostTreeOf(currentDir) >= 0) markRootOpenFor(currentDir)
                    rebuildRows()
                }
            }
        }
        // Reveal the current directory: expand it and every ancestor source.
        var p: PathBytes? = currentDir
        while (p != null) {
            if (sources.any { it.pathBytes == p }) expanded.add(p)
            p = p.parent
        }
        expanded.add(currentDir)
        markRootOpenFor(currentDir)
        // A start/restored folder can be deep: every directory between it and
        // its root row must be listed, or the tree walk stops before it.
        listChainTo(currentDir)
        rebuildRows()
        // Scroll as well as list: the target is the point of the navigation, and
        // the rows that contain it may arrive after its own listing (the chain
        // lands independently), so the scroll waits in `pendingScroll`.
        pendingScroll = currentDir
        ensureDir(currentDir, force = true)
        syncWatches()
        renderPath()
        handler.post(poller)
    }

    override fun onResume() {
        super.onResume()
        applySettings()
        if (isAdded) ensureDir(currentDir, force = true)
    }

    override fun onDestroyView() {
        destroyed = true
        folderCounts.clear()
        NetSession.removeListener(this)
        handler.removeCallbacksAndMessages(null)
        cancelSearch()
        for (node in dirs.values) {
            val handle = node.watch
            node.watch = null
            if (handle != null) Core.io { handle.close() }
            val id = node.listingId
            node.listingId = 0L
            if (id > 0) Core.io { NativeBridge.nativeListFree(Core.ctx, id) }
        }
        dirs.clear()
        forgetArchives()
        super.onDestroyView()
    }

    override fun onSaveInstanceState(outState: Bundle) {
        // Bytes, not the lossy display string (review F5): a pane inside `d\xff`
        // must come back inside `d\xff`, not in the U+FFFD look-alike.
        outState.putByteArray(KEY_CURRENT_BYTES, PaneState.saveCurrent(currentKind(), currentDir))
        outState.putBoolean(KEY_GRID_TOP, gridTop)
        super.onSaveInstanceState(outState)
    }

    // ------------------------------------------------------------------
    // sources and tree

    /**
     * Which place a network root opens (the net context, else the longest root).
     *
     * The net context is only this pane's place while the path is inside its
     * **provider root**: above it (the server root of an SMB place) the place is
     * not named, or a pick would address another folder of that server.
     */
    private fun placeFor(path: PathBytes): Place? {
        netPlace?.let { place -> return if (netRootContains(place, path)) place else null }
        // Only a path the pane already reads as a network location may be
        // resolved to a place by text: a local path can have the same bytes as a
        // remote one (review F2), so the kind decides, never the spelling.
        if (kindOf(path) != Core.KIND_NET) return null
        return placeContaining(path)
    }

    /**
     * The place whose provider root contains [path], longest root first — an SMB
     * share (`/ddrxt4`) beats an SFTP place rooted at `/`.  On an equal root
     * (every SFTP place is rooted at `/`) the place whose start folder is a
     * prefix wins, so two SFTP places are told apart by where they open.
     * `null` when no offered place contains it, so a caller can never silently
     * get "some place": the fallback used to be `places.firstOrNull()`, which
     * attached an SMB folder to comrade.
     */
    private fun placeContaining(path: PathBytes): Place? =
        DocUri.netPlaceContaining(offeredPlaces(), path.bytes)

    /** The places whose root row this pane offers (a picker offers fewer). */
    private fun offeredPlaces(): List<Place> = sources
        .filter { it.kind == Core.KIND_NET && it.placeId != null }
        .mapNotNull { NetSession.place(it.placeId!!) }

    /** True when [path] is inside [place]'s provider root (segment-aware). */
    private fun netRootContains(place: Place, path: PathBytes): Boolean =
        DocUri.netContains(place, path.bytes)

    /**
     * The bridge bytes for one location.  A network place carries its SFTP spec
     * (tag 3); everything else is unchanged.
     */
    fun locationFor(kind: Int, path: PathBytes): ByteArray {
        if (kind == Core.KIND_ARCHIVE) {
            val mount = mountOf(path) ?: error("${path.display} is not inside an open archive")
            return PathBytes.archiveLocationOf(mount.outer, PathBytes.innerPath(mount.path, path)!!)
        }
        if (kind == Core.KIND_NET) {
            val place = placeFor(path) ?: error("no network place contains ${path.display}")
            return Core.netLocation(NetSession.specFor(place), path)
        }
        return Core.at(kind, path)
    }

    /** The status line a roots row shows (network places: connected / unreachable). */
    private fun rootSubtitle(root: RootItem): String? {
        if (root.kind != Core.KIND_NET) return root.subtitle
        val place = NetSession.place(root.placeId) ?: return root.subtitle
        return NetSession.status(place.id).label()
    }

    override fun onNetChanged(placeId: Int) {
        if (!isAdded || destroyed) return
        if (rows.any { it.isRootRow && it.root?.placeId == placeId }) {
            shownAdapter.notifyDataSetChanged()
        }
        // A place that just became reachable may have a pending folder to list.
        if (NetSession.isConnected(NetSession.place(placeId) ?: return)) {
            // The grid lists only the folder it shows (GridRules.relistTargets).
            for (path in GridRules.relistTargets(gridMode, currentDirOrNull(), expanded)) {
                if (placeFor(path)?.id == placeId) ensureDir(path, force = true)
            }
        }
    }

    override fun onHostKey(place: Place, offer: NetStates.Offer) {
        // The activity owns the dialog (one at a time, across both panes).
        (activity as? NetSession.Listener)?.onHostKey(place, offer)
    }

    private fun localSources(): List<RootItem> {
        val out = ArrayList<RootItem>()
        out.add(RootItem(getString(R.string.internal_storage), "/storage/emulated/0"))
        // Termux home goes through the root daemon (kind 2): under the system
        // UID the app cannot read it, and the row now reports the daemon's
        // error instead of a bare EACCES (review N2, plan phase 2).
        out.add(
            RootItem(
                getString(R.string.termux_home),
                "/data/data/com.termux/files/home",
                -1,
                "uid 0 via blazer-rootd",
                Core.KIND_ROOT,
            )
        )
        out.add(RootItem(getString(R.string.browse_root), "/"))
        // The same filesystem as uid 0, through our own daemon.  Listed lazily:
        // the first tap starts su (and APatch may prompt).
        out.add(RootItem(getString(R.string.root_storage), "/", -1, "uid 0 via blazer-rootd", 2))
        // Installed apps: `/data/data` as uid 0.  The provider's `apps` root
        // names the packages; the pane row browses the same directory (labels
        // and icons for it are a later task).
        out.add(
            RootItem(
                getString(R.string.browse_apps),
                "/data/data",
                -1,
                "uid 0 via blazer-rootd",
                Core.KIND_ROOT,
            )
        )
        // Network places (the desktop first).  The row is always present so the
        // state (connecting / connected / unreachable) is visible before a tap.
        for (place in NetSession.places) {
            out.add(
                RootItem(
                    place.label,
                    // The pane's path, not the stored folder: an SMB place's
                    // start folder is share-relative and could not be listed.
                    place.panePath(),
                    -1,
                    place.subtitle,
                    Core.KIND_NET,
                    place.id,
                )
            )
        }
        return out
    }

    private fun hostTreeOf(path: PathBytes): Int = HostRegistry.treeOf(path.display)

    /** The kind of a path, from the root row its subtree was opened under. */
    /**
     * A root row is expanded only when its own kind is the one opened for that
     * path: "Device root" and "Root (uid 0)" share `/` (review: the note).
     */
    private fun rootOpen(root: RootItem): Boolean =
        if (root.isFavourites) root.favourite == null && favouritesOpen else openRoots.contains(root.id)

    /** The chevron of a root row follows its own open state ([openRoots]). */
    override fun isRootOpen(root: RootItem): Boolean = rootOpen(root)

    /**
     * The root row that shows [path] when it is read with [kind] (and, for a
     * network place, [place]): the SAF host row of its tree, the place's row,
     * else the longest root row of the same kind containing it.
     */
    private fun rootRowFor(kind: Int, place: Place?, path: PathBytes): RootItem? {
        val tree = hostTreeOf(path)
        if (tree >= 0) return sources.firstOrNull { it.hostTree == tree }
        if (kind == Core.KIND_NET && place == null) return null
        return SavedLocations.rootFor(sources, kind, place?.id, path)
    }

    /** Marks the root row that shows [path] in this pane's current context as open. */
    private fun markRootOpenFor(path: PathBytes) {
        val mount = mountOf(path)
        val kind = if (mount != null) mount.outerKind else kindOf(path)
        val place = if (kind == Core.KIND_NET) placeFor(mount?.path?.parent ?: path) ?: netPlace else null
        rootRowFor(kind, place, mount?.path ?: path)?.let { openRoots.add(it.id) }
    }

    /** The root item a path belongs to (longest prefix), for kind bookkeeping. */
    private fun currentRootFor(path: PathBytes): PathBytes {
        var best: PathBytes = PathBytes.ROOT
        for (root in sources) {
            if (path.startsWith(root.pathBytes) && root.pathBytes.bytes.size > best.bytes.size) {
                best = root.pathBytes
            }
        }
        return best
    }

    /**
     * Expands and lists every directory from the nearest root row down to
     * [target] ([TreeBuilder.chain]), so the tree walk can reach it.
     *
     * `TreeBuilder` descends only into a row that is in `expanded`, and stops at
     * a directory whose listing is not loaded.  Navigating straight to a deep
     * path — a picker's `EXTRA_INITIAL_URI`, a restored folder, a typed path —
     * used to list only the target (and expand only the root rows above it): the
     * rows were those root rows with nothing inside them (device test:
     * `document/termux:enByb2Jl`).  Non-forced: an already-listed ancestor is
     * reused.  The target itself is listed by the caller.
     */
    private fun listChainTo(target: PathBytes) {
        if (sources.isEmpty()) return
        // A host tree is not a local path: its root is appended to `sources`
        // later, off the main thread, so the chain would fall back to `/` here
        // and list `/` and `/__host` as this app's own UID (review F6).
        if (HostRegistry.treeOf(target.display) >= 0) return
        for (dir in TreeBuilder.chain(currentRootFor(target), target)) {
            expanded.add(dir)
            if (dir == target) continue
            ensureDir(dir, force = false)
        }
    }

    /** The open archive [path] is in (the innermost; nesting is refused), or null. */
    private fun mountOf(path: PathBytes): ArchiveMount? {
        if (archives.isEmpty()) return null
        var best: ArchiveMount? = null
        for (m in archives.values) {
            if (!path.startsWith(m.path)) continue
            if (best == null || m.path.bytes.size > best.path.bytes.size) best = m
        }
        return best
    }

    private fun kindOf(path: PathBytes): Int =
        PaneLocation.kindAt(path, mountOf(path) != null, netPlace != null, openedRootKind)

    /**
     * Opens one of the synthetic root rows.  Switching between the local "/"
     * and the root "/" (or any root of another kind) rebuilds the tree, because
     * the same paths would otherwise keep a listing from the other backend.
     */
    private fun openRoot(root: RootItem) {
        val key = root.pathBytes
        val previous = openedRootKind[key]
        // Two places can share paths (an Immich place and an SFTP server both
        // have `/`): another place means other listings, like another kind.
        val otherPlace = root.kind == Core.KIND_NET && netPlace != null && netPlace?.id != root.placeId
        if (previous != null && previous != root.kind || dirs[key]?.kind != null && dirs[key]?.kind != root.kind || otherPlace) {
            resetTree()
        }
        openedRootKind.clear()
        openedRootKind[key] = root.kind
        netPlace = if (root.kind == Core.KIND_NET) {
            root.placeId?.let { NetSession.place(it) }
        } else {
            null
        }
        if (root.kind == Core.KIND_NET) {
            // Opening the entry connects in the background if it is not up yet.
            root.placeId?.let { id ->
                NetSession.place(id)?.let { place ->
                    if (!NetSession.isConnected(place)) NetSession.warmPlace(place)
                }
            }
        }
        expanded.add(key)
        openRoots.add(root.id)
        currentDir = key
        gridTop = false
        pruneGridOpen()
        selection.clear()
        ensureDir(key, force = true)
        syncWatch(key)
        rebuildRows()
        folderChanged()
        noteVisit()
    }

    /** Drops every listing/watch of this pane and starts from the root rows. */
    private fun resetTree() {
        for (node in dirs.values) {
            val watch = node.watch
            node.watch = null
            if (watch != null) Core.io { watch.close() }
            val id = node.listingId
            node.listingId = 0
            if (id > 0) Core.io { NativeBridge.nativeListFree(Core.ctx, id) }
        }
        dirs.clear()
        expanded.clear()
        openRoots.clear()
        relistDue.clear()
        selection.clear()
        forgetArchives()
        folderCounts.clear()
    }

    private fun forgetArchives() {
        val locs = archives.values.map { PathBytes.archiveLocationOf(it.outer, PathBytes.ROOT) }
        archives.clear()
        if (locs.isNotEmpty()) Core.io { for (l in locs) NativeBridge.nativeArchiveForget(Core.ctx, l) }
    }

    private fun rebuildRows() {
        // Nothing to rebuild into before this pane's view exists: a caller may
        // list early (the picker's initial folder did), and the first listing
        // after onViewCreated rebuilds.  `adapter` is `lateinit`.
        if (!::adapter.isInitialized) return
        val out = ArrayList<Row>()
        var truncated = false
        val searchActive = searching || searchRows.isNotEmpty()
        if (searchActive) {
            val root = searchRoot ?: currentDir
            out.add(Row.ofRoot(RootItem(getString(R.string.search_results, searchRows.size), root.display)))
            for (hit in searchRows) out.add(Row.ofHit(hit, 1))
        } else if (gridMode) {
            // Grid: ONE folder as tiles (or the root rows as tiles on top).
            if (gridTop) {
                val favourites = favouriteList()
                out.add(Row.ofRoot(favouritesHeader(favourites.size)))
                if (favouritesOpen) for (fav in favourites) out.add(Row.ofRoot(favouriteRow(fav), 1))
                for (root in sources) out.add(Row.ofRoot(root))
            } else {
                val res = TreeBuilder.build(
                    currentDir,
                    emptySet(),
                    TreeBuilder.MAX_ROWS,
                    modelOf = { dirs[it]?.model },
                    filter = pickFilter,
                    containers = null,
                )
                out.addAll(res.rows)
                truncated = res.truncated
            }
        } else {
            // Favourites first, above Internal storage (both panes, the prefs).
            val favourites = favouriteList()
            val header = favouritesHeader(favourites.size)
            // The browser shows the owner's root-row order (Settings); the
            // picker keeps every row it offers, in the default order.
            val shownRoots = RootRowSettings.shownRoots(isBrowserPane, prefs.rootRowOrder, listOf(header) + sources) {
                rootOpen(it)
            }
            for (root in shownRoots) {
                out.add(Row.ofRoot(root))
                if (root === header) {
                    if (favouritesOpen) for (fav in favourites) out.add(Row.ofRoot(favouriteRow(fav), 1))
                    continue
                }
                if (!rootOpen(root)) continue
                val res = TreeBuilder.build(
                    root.pathBytes,
                    expanded,
                    TreeBuilder.MAX_ROWS,
                    modelOf = { dirs[it]?.model },
                    filter = pickFilter,
                    containers = if (archives.isEmpty()) null else { p -> archives.containsKey(p) },
                )
                out.addAll(res.rows)
                truncated = truncated || res.truncated
            }
        }
        rows = out
        // The selection may only contain rows that are on screen right now
        // (review F4): parents must be visible and the name must be in their
        // current visible order.  Lookups are hashed, O(selected) (F12).
        if (selection.size > 0) {
            val visible = HashMap<PathBytes, Set<BytesKey>>(dirs.size * 2)
            val gridOnly = gridMode && !searchActive
            // The grid shows only the current folder (nothing on the root tiles).
            val tickDir = if (gridOnly) currentDirOrNull() else currentDir
            for (node in dirs.values) {
                if (!GridRules.ticksShownIn(node.path, gridOnly, tickDir, expanded)) continue
                node.visible?.let { visible[node.path] = it }
            }
            selection.retainVisible(visible)
        }
        partialListing = truncated || (dirs[currentDir]?.model?.isPartial == true)
        shown.highlight = revealed?.takeIf { it.parent == currentDir }
        grid.searchMode = searchActive
        shown.submit(
            out,
            selection,
            currentDir,
            dirs.values.filter { it.loading }.map { it.path }.toSet(),
            if (searchActive) searchQuery else "",
            partialListing,
        )
        val current = dirs[currentDir]
        emptyView.visibility = if (current?.error != null) View.VISIBLE else View.GONE
        emptyView.text = current?.error.orEmpty()
        progressView.visibility = if (current?.loading == true) View.VISIBLE else View.GONE
        if (::pathText.isInitialized) renderPath()
        renderSelectionCount()
        if (gridMode && !searchActive) {
            // Another folder in the grid starts at its top (the first build
            // after a restore keeps the restored scroll position).  Before the
            // reveal / pending scroll below, which then win.
            val key = if (gridTop) null else currentDir
            if (gridShownSet && key != gridShown) list.scrollToPosition(0)
            gridShown = key
            gridShownSet = true
        }
        // A revealed file: scroll to it once its folder's rows exist.
        pendingReveal?.let { target ->
            val idx = rows.indexOfFirst { !it.isRootRow && !it.isSearchRow && it.pathBytes == target }
            if (idx >= 0) {
                pendingReveal = null
                pendingScroll = null
                (list.layoutManager as? LinearLayoutManager)?.scrollToPositionWithOffset(idx, list.height / 3)
            } else if (dirs[target.parent ?: PathBytes.ROOT]?.error != null) {
                pendingReveal = null
            }
        }
        // Scroll once the target's row exists (see `pendingScroll`).
        pendingScroll?.let { target ->
            if (gridMode && !searchActive) {
                // Grid: the target is a tile of the shown folder (the folder
                // just left on the way up); the folder itself is not a tile.
                val node = dirs[currentDir]
                val idx = if (target == currentDir || gridTop) -1 else Row.indexOfPath(rows, target, dirOnly = false)
                when {
                    target == currentDir || gridTop -> pendingScroll = null
                    idx >= 0 -> {
                        pendingScroll = null
                        (list.layoutManager as? LinearLayoutManager)?.scrollToPositionWithOffset(idx, list.height / 3)
                    }
                    node?.error != null || (node?.model != null && !node.loading) -> pendingScroll = null
                }
            } else if (Row.indexOfPath(rows, target, dirOnly = true) >= 0) {
                pendingScroll = null
                scrollToPath(target)
            } else if (dirs[target]?.error != null) {
                // Its own listing failed: the row will not appear.
                pendingScroll = null
            }
        }
        pruneDirs()
    }

    /**
     * Drops the listings of folders that are neither expanded nor the current
     * one, so browsing many large folders does not accumulate models (review
     * F15).  Listings and watches are released, not just forgotten.
     */
    private fun pruneDirs() {
        if (dirs.size <= MAX_DIRS) return
        val iterator = dirs.entries.iterator()
        while (iterator.hasNext() && dirs.size > MAX_DIRS) {
            val (path, node) = iterator.next()
            if (expanded.contains(path) || path == currentDir) continue
            if (sources.any { it.pathBytes == path }) continue
            if (node.loading) continue
            val handle = node.watch
            node.watch = null
            if (handle != null) Core.io { handle.close() }
            val id = node.listingId
            node.listingId = 0
            if (id > 0) Core.io { NativeBridge.nativeListFree(Core.ctx, id) }
            iterator.remove()
        }
    }

    /** Lists one directory through the core (or the SAF bridge). */
    fun ensureDir(path: PathBytes, force: Boolean, then: (() -> Unit)? = null) {
        val node = dirs.getOrPut(path) { DirNode(path, hostTreeOf(path), kindOf(path)) }
        if (node.loading) {
            // A forced re-list while one is running must not be lost (F22).
            if (force) node.reloadPending = true
            if (then != null) node.reloadThen = then
            return
        }
        if (node.model != null && !force) {
            then?.invoke()
            return
        }
        node.loading = true
        // A caller may list before the pane's view exists (the picker's
        // initial folder used to crash exactly here); there is nothing to
        // rebuild then, and the state above is already recorded.
        if (path == currentDir && ::adapter.isInitialized) rebuildRows()
        val tree = node.hostTree
        val kind = node.kind
        val appContext = requireContext().applicationContext
        // The folder's own order when it has one, else the pane default.
        val folderOrder = orderFor(path, kind)
        val sortKey = folderOrder.key
        val reverse = folderOrder.reverse
        val hidden = prefs.showHidden
        // An archive is read through the backend of the folder it sits in, so
        // it uses that folder's pool and setup (root daemon, place session).
        val baseKind = if (kind == Core.KIND_ARCHIVE) mountOf(path)?.outerKind ?: 0 else kind
        // Root listings run on their own thread: a stuck daemon must not take
        // a thread that serves local listings (review R5).
        Core.at(baseKind) {
            if (baseKind == 2 && RootSupport.configure(appContext) == null) {
                Core.main {
                    node.loading = false
                    node.error = RootSupport.error ?: getStringSafe(R.string.root_unavailable)
                    finishLoad(node, then)
                }
                return@at
            }
            if (tree >= 0) {
                val bytes = runCatching { HostSource.list(appContext, tree, path.display) }.getOrNull()
                val model = bytes?.let { ListingModel(it) }
                val visible = model?.visibleNameSet()
                Core.main {
                    node.loading = false
                    if (model != null) {
                        node.model = model
                        node.visible = visible
                        node.error = null
                    } else {
                        node.error = getStringSafe(R.string.not_readable)
                    }
                    finishLoad(node, then)
                }
            } else {
                if (baseKind == Core.KIND_NET) {
                    // A place must be in the bridge's table before a listing of
                    // it: the backend looks the credentials up by root, and the
                    // warm-up probe may not have run yet (pane B opens on
                    // comrade).  Idempotent and cheap for a registered place.
                    NetSession.configure()
                }
                val location = runCatching { locationFor(kind, path) }.getOrNull()
                if (location == null) {
                    Core.main {
                        node.loading = false
                        node.error = "This folder is not inside a configured place"
                        finishLoad(node, then)
                    }
                    return@at
                }
                val id = NativeBridge.nativeList(Core.ctx, location, sortKey, reverse, hidden)
                val bytes = if (id > 0) NativeBridge.nativeListBytes(Core.ctx, id) else null
                val model = bytes?.let { ListingModel(it) }
                // Build the visible-name set on the IO thread (F12).
                val visible = model?.visibleNameSet()
                val errorCode = if (model == null) Core.lastErrorCode() else 0
                val error = if (model == null) {
                    if (kind == Core.KIND_ARCHIVE && errorCode == ERR_PASSWORD_REQUIRED) {
                        getStringSafe(R.string.archive_password_needed)
                    } else {
                        Core.lastError()
                    }
                } else null
                Core.main {
                    node.loading = false
                    if (kind == Core.KIND_NET) {
                        // The roots row is state, and a failed list is how the
                        // desktop "off" or a changed key first becomes visible.
                        val place = placeFor(path)
                        if (place != null) {
                            if (id > 0 && model != null) {
                                NetSession.reportConnected(place)
                            } else if (NetStates.isConnectivity(errorCode)) {
                                NetSession.reportFailure(
                                    place,
                                    errorCode,
                                    error ?: getStringSafe(R.string.not_readable),
                                )
                            }
                        }
                    }
                    if (id > 0 && model != null) {
                        // Capture the old id BEFORE assigning (review W1: the
                        // lambda used to read the field after the assignment and
                        // freed the new listing).
                        val old = node.listingId
                        node.listingId = id
                        node.model = model
                        node.visible = visible
                        node.error = null
                        if (old > 0 && old != id) {
                            Core.io { NativeBridge.nativeListFree(Core.ctx, old) }
                        }
                    } else {
                        node.error = error ?: getStringSafe(R.string.not_readable)
                        // An archive whose names are encrypted (7z) cannot even
                        // be listed: ask once, then list again.
                        if (kind == Core.KIND_ARCHIVE && errorCode == ERR_PASSWORD_REQUIRED) {
                            mountOf(path)?.let { promptArchivePassword(it) }
                        }
                    }
                    finishLoad(node, then)
                }
            }
        }
    }

    /** Common tail of a load: rebuild, run the caller's callback, honour a pending reload. */
    private fun finishLoad(node: DirNode, then: (() -> Unit)?) {
        if (destroyed) return
        // A new listing of this folder: its own count is known now.  Its
        // children's counts stay with it until a refresh (a watch event in a
        // busy folder must not recount every visible subfolder).
        node.model?.let { folderCounts.put(node.path, it.positions) } ?: folderCounts.forget(node.path)
        rebuildRows()
        then?.invoke()
        if (node.reloadPending) {
            node.reloadPending = false
            val chained = node.reloadThen
            node.reloadThen = null
            ensureDir(node.path, force = true, then = chained)
        }
    }

    private fun getStringSafe(id: Int): String = if (isAdded) getString(id) else ""

    fun expandPath(path: PathBytes) {
        expanded.add(path)
        ensureDir(path, force = false) { if (!destroyed) rebuildRows() }
        syncWatch(path)
    }

    /** True once this pane can navigate: its view, adapter and host are up. */
    private fun ready(): Boolean = ::adapter.isInitialized && isAdded && view != null && !destroyed

    /**
     * Start this pane in [path].
     *
     * The picker asks for its `EXTRA_INITIAL_URI` folder during the activity's
     * `onCreate`, which can be before this fragment's view exists — [goTo] needs
     * the adapter and the path bar then.  Before the view is ready the folder
     * is remembered as the starting folder, and `onViewCreated`'s first listing
     * uses it; once the view is up this is a normal [goTo].
     */
    fun startAt(path: PathBytes, kind: Int = -1, place: Place? = null) {
        // Canonicalise the bytes, not the display string (non-UTF-8 names).
        val clean = PathRules.canonicalizeBytes(path.bytes)?.let { PathBytes.of(it) } ?: return
        if (ready()) {
            if (kind >= 0) {
                // Same bookkeeping as tapping the matching root row: the subtree
                // under this key is listed with this kind from now on.  Other
                // keys are left alone — their backends describe other root rows
                // and clearing them would silently turn, say, Termux home back
                // into a kind-0 folder (review F5).
                val key = currentRootFor(clean)
                if ((openedRootKind[key] ?: 0) != kind) {
                    resetTree()
                    openedRootKind[key] = kind
                }
            }
            if (place != null) netPlace = place
            goTo(clean)
            return
        }
        pendingStart = clean
        // A pane restored on the root tiles comes back to them (rotation of a
        // picker, which asks for its start folder on every create).
        gridTop = GridRules.topAfterEarlyStart(restoredState, gridTop)
        if (kind >= 0) pendingStartKind = kind
        if (place != null) pendingStartPlace = place
        if (this::currentDir.isInitialized) currentDir = clean
    }

    /** [focus]: a tile the grid scrolls to once it is listed (the folder just left). */
    fun goTo(target: PathBytes, focus: PathBytes? = null) {
        // Canonicalise the bytes, not the display string: a non-UTF-8 name must
        // survive navigation unchanged.
        val clean = PathRules.canonicalizeBytes(target.bytes)?.let { PathBytes.of(it) } ?: return
        if (!ready()) {
            // Nothing to list into yet: this becomes the starting folder.
            pendingStart = clean
            if (this::currentDir.isInitialized) currentDir = clean
            return
        }
        cancelSearch()
        selection.clear()
        currentDir = clean
        gridTop = false
        var p: PathBytes? = clean
        var guard = 0
        while (p != null && guard++ < 64) {
            expanded.add(p)
            p = p.parent
        }
        // The tree walk needs every directory from the nearest root row down to
        // this one (see TreeBuilder.chain); a jump to a deep path used to list
        // only the target and render the root rows empty.
        listChainTo(clean)
        markRootOpenFor(clean)
        // Grid: the folders entered and left on the way are closed (Up, a
        // sibling, a search hit), or every one stayed listed and watched.
        pruneGridOpen()
        pendingScroll = focus ?: clean
        ensureDir(clean, force = true)
        folderChanged()
        host.onPaneTouched(paneIndex)
    }

    fun goTo(path: String) {
        goTo(PathBytes.of(path))
    }

    private fun scrollToPath(path: PathBytes) {
        val idx = Row.indexOfPath(rows, path, dirOnly = true)
        if (idx >= 0) (list.layoutManager as? LinearLayoutManager)?.scrollToPositionWithOffset(idx, 0)
    }

    // ------------------------------------------------------------------
    // rows

    override fun onClick(row: Row) {
        if (isSearching() && row.isRootRow) {
            cancelSearch()
            return
        }
        if (row.isRootRow && row.root!!.isFavourites) {
            onFavouriteClick(row.root)
            return
        }
        if (gridMode && gridTap(row)) return
        if (row.isRootRow) {
            val root = row.root!!
            val key = root.pathBytes
            if (rootOpen(root)) {
                openRoots.remove(root.id)
                // Another open root row at the same path (Device root and Root
                // share `/`) keeps its own subtree expanded.
                if (sources.none { it !== root && it.pathBytes == key && rootOpen(it) }) expanded.remove(key)
                stopWatch(key)
                selection.clear()
                // The current folder leaves the closed tree with it, or the
                // next Back would walk up inside it and open it again.
                val moved = BackRules.currentAfterRootCollapse(currentDir, key, currentRootFor(currentDir))
                if (moved != currentDir) currentDir = moved
                rebuildRows()
                folderChanged()
            } else {
                openRoot(root)
            }
            return
        }
        if (row.isDir()) {
            val key = row.pathBytes
            selection.clear()
            currentDir = key
            if (expanded.contains(key)) {
                expanded.remove(key)
                stopWatch(key)
            } else {
                expanded.add(key)
                ensureDir(key, force = false)
                syncWatch(key)
            }
            rebuildRows()
            folderChanged()
            noteVisit()
        } else if (isContainer(row)) {
            toggleArchive(row)
        } else if (pickHandler != null) {
            if (pickHandler?.onFile(row) != true) {
                toggleSelection(row)
            }
        } else {
            fileTap(row, onIcon = false)
        }
    }

    /**
     * Round 5: a tile tap that navigates — a root tile, a folder or an open
     * archive is entered (never collapsed); false = the list's own handling.
     */
    private fun gridTap(row: Row): Boolean {
        if (row.isRootRow) {
            openRoot(row.root!!)
            return true
        }
        if (row.isSearchRow) {
            if (!row.isDir()) return false
            goTo(row.pathBytes)
            noteVisit()
            return true
        }
        if (row.isDir()) {
            gridEnter(row.pathBytes)
            return true
        }
        if (isContainer(row)) {
            if (archives.containsKey(row.pathBytes)) gridEnter(row.pathBytes) else toggleArchive(row)
            return true
        }
        return false
    }

    /** The grid enters [key]: it becomes the current folder (the list's expand, without the toggle). */
    private fun gridEnter(key: PathBytes) {
        selection.clear()
        currentDir = key
        gridTop = false
        expanded.add(key)
        pruneGridOpen()
        ensureDir(key, force = false)
        syncWatch(key)
        rebuildRows()
        folderChanged()
        noteVisit()
    }

    /**
     * Grid mode keeps open (listed, watched) only the folder it shows and its
     * ancestors, nothing on the root tiles ([GridRules.expandedInGrid]): the
     * rest close like Back's collapse (watch stopped, an archive left behind
     * closed).  So Refresh, a place coming back and Grid -> List see just the
     * path to the current folder.  Nothing in the list.
     */
    private fun pruneGridOpen() {
        if (!gridMode) return
        val shownDir = currentDirOrNull()
        val keep = GridRules.expandedInGrid(expanded, shownDir)
        for (p in expanded.filter { it !in keep }) stopWatch(p)
        expanded.retainAll(keep)
        if (shownDir == null) stopWatch(currentDir)
        for (a in archives.keys.filter { it !in keep }) closeArchive(a)
    }

    override fun onIconClick(row: Row) {
        // The picker, root rows, folders and archives: the icon is the row.
        if (pickHandler != null || row.isRootRow || row.isDir() || isContainer(row)) {
            onClick(row)
            return
        }
        fileTap(row, onIcon = true)
    }

    /** A browser tap on a file row ([OpenRules.tap]): tick it or open it. */
    private fun fileTap(row: Row, onIcon: Boolean) {
        val action = OpenRules.tap(
            isDir = false,
            isContainer = false,
            onIcon = onIcon,
            selectionActive = !selection.isEmpty,
            canOpen = OpenRules.canOpenKind(kindOfSelection(row)),
            tapTicks = prefs.fileTapTicks,
        )
        if (action == OpenRules.Tap.OPEN) host.onOpenRequested(this, row, false) else toggleSelection(row)
    }

    /** What a tap on a picture / text / Markdown file opens in the built-in viewer. */
    class ViewerLaunch(
        val kind: dev.blazer.files.logic.ViewerRules.Kind,
        val items: List<dev.blazer.files.ui.viewer.ViewerItem>,
        val index: Int,
    )

    /**
     * The built-in viewer for [row], or null when it has none (other types,
     * files inside an archive, a file no reading path reaches): the caller
     * then opens it in another app as before.  A picture brings the other
     * pictures of its folder in the order this pane shows them
     * ([dev.blazer.files.logic.ViewerRules.imageGroup]: the pane's sort, filter
     * and hidden-files state are already in [rows]).  Nothing is read here;
     * each item only says where its bytes are.
     */
    fun viewerLaunchFor(row: Row): ViewerLaunch? {
        if (row.isRootRow || row.isDir()) return null
        val kind = dev.blazer.files.logic.ViewerRules.kindOf(row.name(), row.mimeString())
        if (kind == dev.blazer.files.logic.ViewerRules.Kind.NONE) return null
        if (kindOfSelection(row) == Core.KIND_ARCHIVE) return null
        if (kind != dev.blazer.files.logic.ViewerRules.Kind.IMAGE) {
            val item = viewerItemOf(row) ?: return null
            return ViewerLaunch(kind, listOf(item), 0)
        }
        val candidates = rows.map { r ->
            dev.blazer.files.logic.ViewerRules.Candidate(
                parent = if (r.isRootRow) null else r.parentPath,
                path = if (r.isRootRow) PathBytes.ROOT else r.pathBytes,
                isDir = r.isDir(),
                name = if (r.isRootRow) "" else r.name(),
                mime = if (r.isRootRow || r.isDir()) null else r.mimeString(),
            )
        }
        val group = dev.blazer.files.logic.ViewerRules.imageGroup(candidates, row.pathBytes)
            ?: return viewerItemOf(row)?.let { ViewerLaunch(kind, listOf(it), 0) }
        val items = ArrayList<dev.blazer.files.ui.viewer.ViewerItem>(group.indices.size)
        var index = -1
        for ((n, i) in group.indices.withIndex()) {
            val item = viewerItemOf(rows[i]) ?: continue
            if (n == group.position) index = items.size
            items.add(item)
        }
        if (index < 0) return null
        return ViewerLaunch(kind, items, index)
    }

    /** Where the viewer reads [row]'s bytes, or null when no path reaches them. */
    private fun viewerItemOf(row: Row): dev.blazer.files.ui.viewer.ViewerItem? {
        val path = row.pathBytes
        val kind = kindOfSelection(row)
        val name = row.name()
        val hostTree = path.parent?.let { hostTreeOf(it) } ?: -1
        val target = openTargetOf(path, kind, name, onError = {})
        val isHost = hostTree >= 0 || kind == Core.KIND_HOST
        val mime = target?.mime ?: dev.blazer.files.provider.providerMimeOf(name)
        if (isHost) {
            val uri = target?.uri ?: return null
            return dev.blazer.files.ui.viewer.ViewerItem(name, kind, null, null, uri, uri, mime, row.size())
        }
        // Our own data dir is never shown either (same rule as Open).
        if (PathRules.isPrivateAppPath(path.display, requireContext().applicationInfo.dataDir)) return null
        val lossless = path.display.toByteArray(Charsets.UTF_8).contentEquals(path.bytes)
        val local = if (kind == Core.KIND_LOCAL && lossless) path.display else null
        val location = if (local != null) null else runCatching { locationFor(kind, path) }.getOrNull()
        if (local == null && location == null) return null
        return dev.blazer.files.ui.viewer.ViewerItem(name, kind, location, local, null, target?.uri, mime, row.size())
    }

    /** What an Open / Share hands to another app: our provider's document. */
    class OpenTarget(val uri: android.net.Uri, val mime: String, val writable: Boolean)

    /** [openTargetOf] for a row (its own kind, search hits included). */
    fun openTargetOf(row: Row): OpenTarget? =
        openTargetOf(row.pathBytes, kindOfSelection(row), row.name())

    /**
     * The `content://` document another app may open for the file at [path]
     * (read through [kind]'s backend), or null after a toast saying why.
     *
     * Every kind goes through **our** provider (`<applicationId>.doc`), whose
     * document ids the codec checks (`DocUri`): local storage and the root
     * daemon by path root, a network place by its `net<id>` root — only while
     * the place is published (`NetworkGate.publishes`), else there is no root
     * to decode the id and an open would fail in the other app.  A SAF host
     * tree hands out its own provider's URI.  Files inside an archive are not
     * offered (the provider has no archive root).
     */
    fun openTargetOf(
        path: PathBytes,
        kind: Int,
        name: String,
        onError: (String) -> Unit = { toast(it) },
    ): OpenTarget? {
        val authority = DocUri.authority(requireContext().packageName)
        val mime = dev.blazer.files.provider.providerMimeOf(name)
        val hostTree = path.parent?.let { hostTreeOf(it) } ?: -1
        if (hostTree >= 0 || kind == Core.KIND_HOST) {
            val uri = HostSource.uriFor(HostRegistry.treeOf(path.display), path.display)
            if (uri == null) {
                onError(getString(R.string.open_not_possible))
                return null
            }
            val hostMime = HostSource.mimeFor(HostRegistry.treeOf(path.display), path.display) ?: mime
            return OpenTarget(uri, hostMime, false)
        }
        when (kind) {
            Core.KIND_ARCHIVE -> {
                onError(getString(R.string.open_in_archive))
                return null
            }
            Core.KIND_NET -> {
                val place = placeFor(path)
                if (place == null) {
                    onError(getString(R.string.open_not_possible))
                    return null
                }
                if (!NetworkGate.publishes(place)) {
                    onError(getString(R.string.open_place_unpublished, place.label))
                    return null
                }
                // The codec only addresses published roots (the picker does the same).
                dev.blazer.files.provider.DocIds.setNetworkRoots(DocUri.netRootRows(NetSession.places))
                val docId = DocUri.netDocumentIdAt(place, path.bytes)
                if (docId == null) {
                    onError(getString(R.string.open_place_outside, place.label))
                    return null
                }
                val uri = android.provider.DocumentsContract.buildDocumentUri(authority, docId)
                return OpenTarget(
                    uri,
                    mime,
                    OpenRules.grantsWrite(
                        kind,
                        onPrimaryStorage = false,
                        netWrites = NetworkGate.allows(place),
                        immich = place.isImmich,
                        mime = mime,
                    ),
                )
            }
            else -> {
                // Our own data dir (prefs, the extracted root daemon) is never handed out.
                if (PathRules.isPrivateAppPath(path.display, requireContext().applicationInfo.dataDir)) {
                    onError(getString(R.string.open_not_possible))
                    return null
                }
                val docId = DocUri.documentIdFor(kind, path.bytes)
                if (docId == null) {
                    onError(getString(R.string.open_not_possible))
                    return null
                }
                val uri = android.provider.DocumentsContract.buildDocumentUri(authority, docId)
                val write = OpenRules.grantsWrite(
                    kind,
                    onPrimaryStorage = DocUri.isPrimary(path.bytes),
                    netWrites = false,
                    immich = false,
                    mime = mime,
                )
                return OpenTarget(uri, mime, write)
            }
        }
    }

    /**
     * True when a tap opens [row] as a folder: an archive file outside the
     * picker, not itself inside an archive and not a provider row.
     */
    override fun isContainer(row: Row): Boolean {
        if (pickHandler != null || row.isRootRow || row.isSearchRow || row.isDir()) return false
        // An APK/JAR the owner opened as an archive stays a folder until closed.
        if (archives.containsKey(row.pathBytes)) return true
        if (!ArchiveFormats.isArchive(row.name())) return false
        val kind = kindOfSelection(row)
        if (kind == Core.KIND_ARCHIVE || kind == Core.KIND_HOST) return false
        return hostTreeOf(row.parentPath) < 0
    }

    /** An APK / APKS / XAPK / JAR that "Open as archive" can browse (same places as [isContainer]). */
    private fun canOpenAsZip(row: Row): Boolean {
        if (pickHandler != null || row.isRootRow || row.isSearchRow || row.isDir()) return false
        if (!ArchiveFormats.opensAsZip(row.name())) return false
        val kind = kindOfSelection(row)
        if (kind == Core.KIND_ARCHIVE || kind == Core.KIND_HOST) return false
        return hostTreeOf(row.parentPath) < 0
    }

    /** Opens the archive [row] as a folder, or closes it when it is open. */
    private fun toggleArchive(row: Row) {
        val path = row.pathBytes
        selection.clear()
        if (archives.containsKey(path) && expanded.contains(path)) {
            closeArchive(path)
            currentDir = row.parentPath
        } else {
            val parentKind = kindOfSelection(row)
            val outer = runCatching { locationFor(parentKind, path) }.getOrNull()
            if (outer == null) {
                toast(getString(R.string.archive_cannot_open))
                return
            }
            archives[path] = ArchiveMount(path, outer, parentKind)
            expanded.add(path)
            currentDir = path
            ensureDir(path, force = true)
        }
        rebuildRows()
        folderChanged()
    }

    /** Forgets an open archive: its listings here and its index in the core. */
    private fun closeArchive(path: PathBytes) {
        val mount = archives.remove(path) ?: return
        expanded.removeAll { it.startsWith(path) }
        val gone = dirs.keys.filter { it.startsWith(path) }
        for (key in gone) {
            val node = dirs.remove(key) ?: continue
            val id = node.listingId
            node.listingId = 0
            if (id > 0) Core.io { NativeBridge.nativeListFree(Core.ctx, id) }
        }
        val loc = PathBytes.archiveLocationOf(mount.outer, PathBytes.ROOT)
        Core.io { NativeBridge.nativeArchiveForget(Core.ctx, loc) }
    }

    /**
     * Asks for an archive's password and lists it again.  The password goes to
     * the core's open archive only (never stored, never logged).
     */
    private fun promptArchivePassword(mount: ArchiveMount) {
        if (!isAdded || destroyed) return
        val input = EditText(requireContext()).apply {
            inputType = android.text.InputType.TYPE_CLASS_TEXT or
                android.text.InputType.TYPE_TEXT_VARIATION_PASSWORD
            hint = getString(R.string.archive_password)
        }
        AlertDialog.Builder(requireContext())
            .setTitle(mount.path.name)
            .setMessage(R.string.archive_password_needed)
            .setView(input)
            .setPositiveButton(R.string.action_ok) { _, _ ->
                val pw = input.text.toString().toByteArray(Charsets.UTF_8)
                val loc = PathBytes.archiveLocationOf(mount.outer, PathBytes.ROOT)
                Core.at(mount.outerKind) {
                    val rc = NativeBridge.nativeArchivePassword(Core.ctx, loc, pw)
                    Core.main {
                        if (rc != 0) toast(Core.lastError())
                        if (!destroyed) {
                            for (key in dirs.keys.filter { it.startsWith(mount.path) }) {
                                ensureDir(key, force = true)
                            }
                        }
                    }
                }
            }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    /** The bridge location of a path inside an open archive, or null. */
    fun archiveLocationOf(path: PathBytes): ByteArray? =
        mountOf(path)?.let { PathBytes.archiveLocationOf(it.outer, PathBytes.innerPath(it.path, path)!!) }

    override fun onCheck(row: Row) {
        if (row.isRootRow) return
        toggleSelection(row)
    }

    override fun onLongClick(row: Row, anchor: View): Boolean {
        if (row.isRootRow && row.root!!.isFavourites) {
            // A picker only navigates through favourites: no menu there.
            val fav = row.root.favourite ?: return false
            if (!isBrowserPane) return false
            host.onFavouriteLongPress(this, fav, !row.root.dimmed)
            return true
        }
        if (row.isRootRow) {
            // A place the owner added has its own menu (edit / remove).  The
            // built-in comrade place is the app's own root, not the owner's, so
            // its row keeps the plain expand/collapse tap.
            val place = row.root?.placeId?.let { NetSession.place(it) } ?: return false
            if (place.id < NetPlaces.FIRST_ADDED_ID) return false
            host.onPlaceLongPress(place)
            return true
        }
        showRowMenu(row)
        return true
    }

    override fun isExpanded(path: PathBytes): Boolean = expanded.contains(path)

    /**
     * A long press on a row's icon: with something ticked it ticks the range
     * from the last ticked row to this one (same folder, visible rows only);
     * otherwise it is the row's long press (its menu).
     */
    override fun onIconLongClick(row: Row, anchor: View): Boolean {
        if (selection.isEmpty || row.isRootRow) return onLongClick(row, anchor)
        tickRangeTo(row)
        return true
    }

    private fun tickRangeTo(row: Row) {
        val ph = pickHandler
        // A picker that asked for one document has no range (PickSelectRules).
        if (!PickSelectRules.bulkAllowed(!isBrowserPane, ph?.allowsBulk() == true)) {
            toast("Pick one file")
            return
        }
        val target = rows.indexOf(row)
        val anchor = tickAnchor?.takeIf { selection.contains(it.parent, it.name) }
            ?: selection.all.lastOrNull()?.key
        val allowed = bulkRowAllowed()
        val result = RangeSelect.between(rows, anchor, target) { i ->
            val r = rows[i]
            !r.isRootRow && !r.isSearchRow && allowed(r)
        }
        when (result) {
            is RangeSelect.Result.Tick -> {
                for (i in result.indices) {
                    val r = rows[i]
                    selection.add(SelectionEntry(r.parentPath, r.rawName, r.isDir(), r.model, r.entryIndex, kindOfSelection(r)))
                }
                tickAnchor = PathKey(row.parentPath, row.rawName)
                renderSelectionCount()
                shown.setChecked(selection)
                pickHandler?.onSelectionChanged()
            }
            RangeSelect.Result.OtherFolder -> toast(getString(R.string.range_other_folder))
            RangeSelect.Result.NoAnchor -> toast(getString(R.string.range_no_anchor))
        }
    }

    /**
     * The selection review (tap on the count): every ticked item with its
     * folder, each one removable, and "Clear all".
     */
    private fun showSelectionReview() {
        if (selection.isEmpty || !ready()) return
        val ctx = requireContext()
        val items = ArrayList(selection.all)
        val density = resources.displayMetrics.density
        fun dp(v: Int) = (v * density).toInt()
        lateinit var dialog: AlertDialog
        val adapterView = object : android.widget.BaseAdapter() {
            override fun getCount(): Int = items.size
            override fun getItem(position: Int): Any = items[position]
            override fun getItemId(position: Int): Long = position.toLong()
            override fun getView(position: Int, convertView: View?, parent: ViewGroup?): View {
                val entry = items[position]
                val row = LinearLayout(ctx).apply {
                    orientation = LinearLayout.HORIZONTAL
                    gravity = Gravity.CENTER_VERTICAL
                    setPadding(dp(20), dp(6), dp(8), dp(6))
                }
                val texts = LinearLayout(ctx).apply { orientation = LinearLayout.VERTICAL }
                texts.addView(dev.blazer.files.ui.TextFonts.body(TextView(ctx), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
                    text = entry.name + if (entry.isDir) "/" else ""
                    textSize = 14f
                    setTextColor((activity as? BlazerActivity)?.themeColor(R.attr.blazerText) ?: 0xFFFFFFFF.toInt())
                })
                texts.addView(dev.blazer.files.ui.TextFonts.body(TextView(ctx), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
                    text = if (entry.kind == Core.KIND_ROOT) "root:${entry.parent.display}" else Core.displayPath(entry.parent.display)
                    textSize = 11f
                    setTextColor((activity as? BlazerActivity)?.themeColor(R.attr.blazerTextSecondary) ?: 0xFFD6F0F5.toInt())
                })
                row.addView(texts, LinearLayout.LayoutParams(0, ViewGroup.LayoutParams.WRAP_CONTENT, 1f))
                row.addView(android.widget.ImageView(ctx).apply {
                    setImageResource(R.drawable.ic_close)
                    setColorFilter(IconTable.TEAL)
                    contentDescription = getString(R.string.selection_review_remove)
                    setPadding(dp(10), dp(10), dp(10), dp(10))
                    setOnClickListener {
                        val gone = items.removeAt(position)
                        if (selection.contains(gone)) selection.toggle(gone)
                        renderSelectionCount()
                        shown.setChecked(selection)
                        pickHandler?.onSelectionChanged()
                        if (items.isEmpty()) dialog.dismiss() else {
                            notifyDataSetChanged()
                            dialog.setTitle(getString(R.string.selection_review_title, items.size))
                        }
                    }
                }, LinearLayout.LayoutParams(dp(44), dp(44)))
                return row
            }
        }
        val listView = android.widget.ListView(ctx).apply { adapter = adapterView }
        dialog = AlertDialog.Builder(ctx)
            .setTitle(getString(R.string.selection_review_title, items.size))
            .setView(listView)
            .setPositiveButton(R.string.action_ok, null)
            .setNeutralButton(R.string.selection_review_clear) { _, _ -> clearSelection() }
            .create()
        dialog.show()
    }

    private fun toggleSelection(row: Row) {
        if (!row.isDir() && pickHandler?.enabled(row) == false) {
            toast("This type cannot be picked here")
            return
        }
        selection.toggle(
            SelectionEntry(
                row.parentPath,
                row.rawName,
                row.isDir(),
                row.model,
                row.entryIndex,
                kindOfSelection(row),
            )
        )
        if (selection.contains(row.parentPath, row.rawName)) tickAnchor = PathKey(row.parentPath, row.rawName)
        renderSelectionCount()
        shown.setChecked(selection)
        pickHandler?.onSelectionChanged()
    }

    private fun renderSelectionCount() {
        selectionCount.visibility = if (selection.isEmpty) View.GONE else View.VISIBLE
        selectionCount.text = if (partialListing) "${selection.size} · partial" else selection.size.toString()
    }

    private fun showRowMenu(row: Row) {
        // A picker offers no destructive actions, not even here (review F10).
        if (pickHandler != null) {
            AlertDialog.Builder(requireContext())
                .setTitle(row.name())
                .setItems(arrayOf(getString(R.string.action_properties))) { _, _ ->
                    selectOnly(row)
                    host.onPropertiesRequested(this)
                }
                .show()
            return
        }
        // Immich: reading actions, plus "add to album" (a copy into one).
        // Nothing on the server is deleted, renamed or moved from here.
        if (kindOfSelection(row) == Core.KIND_NET && placeFor(row.parentPath)?.isImmich == true) {
            val actions = ArrayList<Pair<String, () -> Unit>>()
            if (!row.isDir()) {
                actions.add(getString(R.string.action_open) to { host.onOpenRequested(this, row, false) })
                actions.add(getString(R.string.action_open_with) to { host.onOpenRequested(this, row, true) })
                actions.add(getString(R.string.action_share) to { host.onShareRequested(this, row) })
            }
            actions.add(getString(R.string.action_properties) to { selectOnly(row); host.onPropertiesRequested(this) })
            addFavouriteAction(row, actions)
            addOtherPaneAction(row, actions)
            actions.add(getString(R.string.action_copy) to { selectOnly(row); host.onCopyRequested(this, false) })
            if (!row.isDir()) {
                actions.add(getString(R.string.action_add_to_album) to {
                    if (!selection.contains(row.parentPath, row.rawName)) selectOnly(row)
                    host.onAddToAlbumRequested(this)
                })
            }
            AlertDialog.Builder(requireContext())
                .setTitle(row.name())
                .setItems(actions.map { it.first }.toTypedArray()) { _, which -> actions[which].second() }
                .show()
            return
        }
        // Inside an archive only reading actions exist: Copy is how entries
        // are taken out (the archive itself is never changed).
        val inArchive = kindOfSelection(row) == Core.KIND_ARCHIVE
        val actions = ArrayList<Pair<String, () -> Unit>>()
        if (!row.isDir() && !inArchive) {
            actions.add(getString(R.string.action_open) to { host.onOpenRequested(this, row, false) })
            actions.add(getString(R.string.action_open_with) to { host.onOpenRequested(this, row, true) })
            actions.add(getString(R.string.action_share) to { host.onShareRequested(this, row) })
        }
        actions.add(getString(R.string.action_properties) to { selectOnly(row); host.onPropertiesRequested(this) })
        addFavouriteAction(row, actions)
        addOtherPaneAction(row, actions)
        if (!inArchive) {
            actions.add(getString(R.string.action_rename) to { selectOnly(row); host.onRenameRequested(this) })
        }
        actions.add(getString(R.string.action_copy) to { selectOnly(row); host.onCopyRequested(this, false) })
        // Duplicate: a copy next to itself under the engine's keep-both name
        // (`name (1).ext`).  Not for a search hit (its folder is not a listed
        // pane folder) and never inside an archive.  Not on network places
        // either until keep-both works there (MISSING.md, "Duplicate on SFTP/SMB").
        if (!inArchive && !row.isSearchRow && !locationAt(row.parentPath).isNet) {
            actions.add(getString(R.string.action_duplicate) to {
                host.onDuplicateRequested(this, entryOf(row), locationAt(row.parentPath))
            })
        }
        if (!inArchive) {
            actions.add(getString(R.string.action_move) to { selectOnly(row); host.onCopyRequested(this, true) })
            actions.add(getString(R.string.action_delete) to { selectOnly(row); host.onDeleteRequested(this) })
            if (!isContainer(row) && canOpenAsZip(row)) {
                actions.add(getString(R.string.archive_open_as) to { toggleArchive(row) })
            }
            if (isContainer(row)) {
                actions.add(getString(R.string.archive_extract_here) to {
                    host.onExtractRequested(this, entryOf(row), false)
                })
                actions.add(getString(R.string.archive_extract_other) to {
                    host.onExtractRequested(this, entryOf(row), true)
                })
            }
            // Compress what is ticked when this row is one of them, else the row.
            actions.add(getString(R.string.archive_compress) to {
                if (!selection.contains(row.parentPath, row.rawName)) selectOnly(row)
                host.onCompressRequested(this)
            })
        }
        AlertDialog.Builder(requireContext())
            .setTitle(row.name())
            .setItems(actions.map { it.first }.toTypedArray()) { _, which -> actions[which].second() }
            .show()
    }

    /** The location kind of the folder a row lives in (search hits: the root). */
    private fun kindOfSelection(row: Row): Int =
        dirs[row.parentPath]?.kind ?: if (isSearching() && searchKind != 0) searchKind else kindOf(row.parentPath)

    /** The backend a row's folder was listed with (0 local, 2 uid 0, 3 network). */
    fun rowKind(row: Row): Int = kindOfSelection(row)

    private fun entryOf(row: Row): SelectionEntry = SelectionEntry(
        row.parentPath,
        row.rawName,
        row.isDir(),
        row.model,
        row.entryIndex,
        kindOfSelection(row),
    )

    private fun selectOnly(row: Row) {
        selection.clear()
        selection.add(
            SelectionEntry(
                row.parentPath,
                row.rawName,
                row.isDir(),
                row.model,
                row.entryIndex,
                kindOfSelection(row),
            )
        )
        renderSelectionCount()
        shown.setChecked(selection)
        pickHandler?.onSelectionChanged()
    }

    // ------------------------------------------------------------------
    // favourites

    /** The stored favourites (both panes share them through the prefs). */
    private fun favouriteList(): List<SavedLocation> = SavedLocations.decodeList(prefs.favourites)

    private fun favouritesHeader(count: Int): RootItem = RootItem(
        getString(R.string.favourites),
        FAVOURITES_PATH,
        -1,
        if (count == 0) getString(R.string.favourites_empty) else resources.getQuantityString(R.plurals.favourites_count, count, count),
        RootItem.KIND_FAVOURITES,
    )

    private fun favouriteRow(fav: SavedLocation): RootItem {
        val gone = !SavedLocations.placeExists(fav, NetSession.places.map { it.id }.toSet())
        return RootItem(
            titleOfSaved(fav),
            fav.path.display,
            -1,
            describeSaved(fav),
            RootItem.KIND_FAVOURITES,
            null,
            fav,
            gone,
        )
    }

    private fun onFavouriteClick(root: RootItem) {
        val fav = root.favourite
        if (fav == null) {
            favouritesOpen = !favouritesOpen
            rebuildRows()
            return
        }
        if (root.dimmed) {
            toast(getString(R.string.favourite_place_gone))
            return
        }
        if (!openSaved(fav)) toast(getString(R.string.favourite_not_here))
    }

    /** This folder row as a [SavedLocation], or null when the pane could not come back to it. */
    fun savedLocationOf(row: Row): SavedLocation? {
        if (row.isRootRow) return null
        val kind = kindOfSelection(row)
        val place = if (kind == Core.KIND_NET) placeFor(row.parentPath) else null
        if (!SavedLocations.canSave(kind, place?.id, row.isSearchRow, hostTreeOf(row.parentPath) >= 0)) return null
        return SavedLocation.of(kind, place?.id, row.pathBytes)
    }

    /** "Add to favourites" / "Remove from favourites" for a folder row (never in a picker). */
    private fun addFavouriteAction(row: Row, actions: MutableList<Pair<String, () -> Unit>>) {
        if (!isBrowserPane || !row.isDir() || row.isSearchRow) return
        val loc = savedLocationOf(row) ?: return
        val list = favouriteList()
        if (loc in list) {
            actions.add(getString(R.string.favourite_remove) to { saveFavourites(SavedLocations.remove(favouriteList(), loc)) })
        } else {
            actions.add(getString(R.string.favourite_add) to {
                val now = favouriteList()
                if (now.size >= SavedLocations.MAX_FAVOURITES) toast(getString(R.string.favourites_full))
                else {
                    saveFavourites(SavedLocations.addFavourite(now, loc))
                    toast(getString(R.string.favourite_added, titleOfSaved(loc)))
                }
            })
        }
    }

    /**
     * "Show in other pane": a folder opens there, a file's folder opens there
     * with the file highlighted.  Search hits too; not inside an archive or a
     * SAF tree (the other pane could not read them), never in a picker.
     */
    private fun addOtherPaneAction(row: Row, actions: MutableList<Pair<String, () -> Unit>>) {
        if (!isBrowserPane || row.isRootRow) return
        val kind = kindOfSelection(row)
        val folder = if (row.isDir()) row.pathBytes else row.parentPath
        val place = if (kind == Core.KIND_NET) placeFor(row.parentPath) else null
        if (!SavedLocations.canSave(kind, place?.id, false, hostTreeOf(row.parentPath) >= 0)) return
        val loc = SavedLocation.of(kind, place?.id, folder)
        val reveal = if (row.isDir()) null else row.rawName
        actions.add(getString(R.string.show_in_other_pane) to { host.onShowInOtherPane(this, loc, reveal) })
    }

    private fun saveFavourites(list: List<SavedLocation>) {
        prefs.favourites = SavedLocations.encodeList(list)
        host.onFavouritesChanged()
    }

    // ------------------------------------------------------------------
    // recent locations

    /** The folder waiting out [SavedLocations.RECENT_DWELL_MS] before it counts as visited. */
    private var recentDue: SavedLocation? = null

    private val recentCheck = Runnable {
        val due = recentDue ?: return@Runnable
        recentDue = null
        // Re-checked here: the gate may have become known after scheduling,
        // and a pane swiped out of view meanwhile does not record.
        if (!isBrowserPane || !host.isPaneShown(paneIndex)) return@Runnable
        if (!ready() || isSearching() || dirs[currentDir]?.error != null) return@Runnable
        if (currentSaved() != due) return@Runnable
        if (!prefs.recentOn) return@Runnable
        val live = NetSession.places.map { it.id }.toSet()
        val now = SavedLocations.dropRemovedPlaces(SavedLocations.decodeList(prefs.recentLocations), live)
        prefs.recentLocations = SavedLocations.encodeList(SavedLocations.pushRecent(now, due))
    }

    /**
     * The USER navigated this pane to a folder: it becomes a recent location
     * once it stayed the current one for a moment (folders only passed through
     * on the way down do not).  Called only from the user's own navigation —
     * a row tap, a root row, the path bar, Up / Back, a saved
     * location.  Never from a redraw: it used to run in `renderPath`, so every
     * listing, refresh, job end or restore re-recorded the (possibly hidden)
     * pane's folder at the top of the list (round 4).  The browser only, and
     * only a pane that is on screen.
     */
    private fun noteVisit() {
        if (!isBrowserPane || !ready() || !host.isPaneShown(paneIndex)) return
        val loc = currentSaved() ?: return
        recentDue = loc
        handler.removeCallbacks(recentCheck)
        handler.postDelayed(recentCheck, SavedLocations.RECENT_DWELL_MS)
    }

    /** The current folder as a [SavedLocation], or null where the pane could not come back. */
    fun currentSaved(): SavedLocation? {
        // The root tiles: no folder to record, favourite or give an order.
        if (currentDirOrNull() == null) return null
        val kind = currentKind()
        val place = if (kind == Core.KIND_NET) placeFor(currentDir) else null
        if (!SavedLocations.canSave(kind, place?.id, false, hostTreeOf(currentDir) >= 0)) return null
        return SavedLocation.of(kind, place?.id, currentDir)
    }

    /** The favourites changed elsewhere (the other pane, the menu): show them again. */
    fun reloadFavourites() {
        if (ready()) rebuildRows()
    }

    /** The root row a saved folder belongs to in this pane, or null. */
    private fun rootOfSaved(loc: SavedLocation): RootItem? = SavedLocations.rootFor(sources, loc)

    /** First line of a saved folder ([SavedLocations.title]: a root row's own folder by the row's name). */
    fun titleOfSaved(loc: SavedLocation): String {
        val root = rootOfSaved(loc)
        if (root == null && loc.isNet) {
            // A picker that does not offer the place still names its top folder.
            val place = NetSession.place(loc.placeId)
            if (place != null && PathBytes.of(place.panePath()) == loc.path) return place.label
        }
        return SavedLocations.title(loc, root)
    }

    /** Second line of a saved folder: where it is ([SavedLocations.where]). */
    fun describeSaved(loc: SavedLocation): String = SavedLocations.where(
        loc,
        rootOfSaved(loc),
        if (loc.isNet) NetSession.place(loc.placeId)?.label else null,
        { Core.displayPath(it) },
        { getString(R.string.favourite_place_removed, it) },
    )

    /** The current folder's name for a dialog title (a root row's own folder: the row's name). */
    fun currentFolderTitle(): String {
        val saved = currentSaved()
        if (saved != null) return titleOfSaved(saved)
        return NamePattern.folderLabel(currentDir)
    }

    /**
     * Opens a saved folder in this pane like a root row: the root row that
     * shows it (same kind, same place) becomes the context, every folder from
     * it down to [loc] is listed, and [loc] becomes the current folder.
     * False when this pane has no row for it (a removed place, or a picker
     * that does not offer the place) — nothing changes then.
     */
    fun openSaved(loc: SavedLocation, reveal: ByteArray? = null): Boolean {
        if (!ready()) return false
        val place = if (loc.isNet) NetSession.place(loc.placeId) ?: return false else null
        val clean = PathRules.canonicalizeBytes(loc.path.bytes)?.let { PathBytes.of(it) } ?: return false
        val root = rootRowFor(loc.kind, place, clean) ?: return false
        val kind = loc.kind
        val key = root.pathBytes
        cancelSearch()
        // Same reset rule as tapping the root row (openRoot): another kind or
        // another place at these paths means other listings.
        val chain = TreeBuilder.chain(key, clean)
        val otherPlace = place != null && netPlace != null && netPlace?.id != place.id
        val previous = openedRootKind[key]
        val staleKind = chain.any { d -> dirs[d]?.kind?.let { it != kind } == true } ||
            dirs[clean]?.kind?.let { it != kind } == true
        if ((previous != null && previous != kind) || otherPlace || staleKind) resetTree()
        openedRootKind.clear()
        openedRootKind[key] = kind
        netPlace = place
        if (place != null && !NetSession.isConnected(place)) NetSession.warmPlace(place)
        openRoots.add(root.id)
        expanded.add(key)
        selection.clear()
        currentDir = clean
        gridTop = false
        for (dir in chain) {
            expanded.add(dir)
            if (dir != clean) ensureDir(dir, force = false)
        }
        expanded.add(clean)
        pruneGridOpen()
        // A root row's own folder: scroll to THAT row.  "Device root" and
        // "Root (uid 0)" (and an Immich place) all sit at `/`, so a path
        // lookup would land on whichever comes first.
        val atRootRow = clean == key
        pendingScroll = if (atRootRow) null else clean
        revealed = reveal?.let { clean.child(it) }
        pendingReveal = revealed
        ensureDir(clean, force = true)
        syncWatch(clean)
        rebuildRows()
        folderChanged()
        if (atRootRow && reveal == null) {
            val idx = rows.indexOfFirst { it.root === root }
            if (idx >= 0) (list.layoutManager as? LinearLayoutManager)?.scrollToPositionWithOffset(idx, 0)
        }
        host.onPaneTouched(paneIndex)
        noteVisit()
        return true
    }

    // ------------------------------------------------------------------
    // path bar

    /**
     * Every navigation that changes the current folder ends here, list and
     * grid alike (tile / row tap, Up, Back, path-bar segment, typed path,
     * favourites, Recent, Show in other pane, root rows, archives): the path
     * bar and the picker's summary and "Use this folder" follow it.
     */
    private fun folderChanged() {
        renderPath()
        pickHandler?.onFolderChanged(currentDirOrNull())
    }

    /**
     * The current folder, or null on the grid's root tiles: the folder shown
     * last is hidden there, so every action that creates, pastes, ticks or
     * remembers something in "the current folder" reads this, never
     * [currentDir] directly ([GridRules.currentFolder]).
     */
    fun currentDirOrNull(): PathBytes? =
        if (!this::currentDir.isInitialized) null else GridRules.currentFolder(gridMode, gridTop, currentDir)

    /** [currentLocation], or null on the grid's root tiles. */
    fun currentLocationOrNull(): PaneLocation? = currentDirOrNull()?.let { currentLocation() }

    /** True (and told) when there is no current folder to act on (the root tiles). */
    fun refuseNoFolder(): Boolean {
        if (currentDirOrNull() != null) return false
        toast(getString(R.string.grid_no_folder))
        return true
    }

    private fun renderPath() {
        if (currentDirOrNull() == null) {
            // The root tiles: no folder, a neutral title.
            pathText.text = getString(R.string.grid_places)
            val color = (activity as? BlazerActivity)?.themeColor(R.attr.blazerText) ?: 0xFFFFFFFF.toInt()
            pathText.setTextColor(color)
            pathIcon.setImageResource(IconTable.drawableOf("ic_daemon_storage_phone"))
            pathIcon.setColorFilter(color)
            if (segmentsMode) renderSegments()
            renderSelectionCount()
            return
        }
        val kind = currentKind()
        val place = if (kind == Core.KIND_NET) placeFor(currentDir) else null
        val mount = if (kind == Core.KIND_ARCHIVE) mountOf(currentDir) else null
        val base = when {
            mount != null -> {
                val inner = PathBytes.innerPath(mount.path, currentDir)?.display ?: "/"
                "${Core.displayPath(mount.path.display)} ▸ ${inner.removePrefix("/")}".trimEnd(' ', '▸')
            }
            kind == 2 -> "root:${currentDir.display}"
            kind == Core.KIND_NET && place != null -> {
                val status = NetSession.status(place.id)
                val suffix = if (status.state == NetStates.State.CONNECTED) "" else "  ·  ${status.label()}"
                "${place.label}:${currentDir.display}$suffix"
            }
            else -> Core.displayPath(currentDir.display)
        }
        val text = if (partialListing) "$base  (partial)" else base
        pathText.text = text
        val activity = activity as? BlazerActivity
        val color = when {
            kind == 2 -> activity?.themeColor(R.attr.blazerDanger) ?: IconTable.RED
            kind == Core.KIND_NET -> activity?.themeColor(R.attr.blazerIcon) ?: IconTable.TEAL
            else -> activity?.themeColor(R.attr.blazerText) ?: 0xFFFFFFFF.toInt()
        }
        pathText.setTextColor(color)
        pathIcon.setImageResource(
            if (kind == Core.KIND_ARCHIVE) IconTable.drawableForFile(null, "zip")
            else if (kind == Core.KIND_NET) IconTable.drawableOf("ic_daemon_network")
            else if (kind == 2) IconTable.drawableOf("ic_daemon_root")
            else IconTable.drawableOf("ic_daemon_storage_phone")
        )
        pathIcon.setColorFilter(color)
        if (segmentsMode) renderSegments()
        renderSelectionCount()
    }

    private fun toggleSegments() {
        segmentsMode = !segmentsMode
        pathText.visibility = if (segmentsMode) View.GONE else View.VISIBLE
        pathScroll.visibility = if (segmentsMode) View.VISIBLE else View.GONE
        if (segmentsMode) renderSegments() else renderPath()
    }

    private fun renderSegments() {
        pathSegments.removeAllViews()
        val parts = ArrayList<PathBytes>()
        if (currentDirOrNull() == null) {
            pathSegments.addView(dev.blazer.files.ui.TextFonts.body(TextView(requireContext()), dev.blazer.files.logic.TextRoles.Element.PATH_LINE).apply {
                text = getString(R.string.grid_places)
                textSize = 12f
                setTextColor(requireContext().getColor(R.color.white))
                setPadding(10, 0, 10, 0)
                gravity = Gravity.CENTER_VERTICAL
            })
            return
        }
        var p: PathBytes? = currentDir
        while (p != null && parts.size < 64) {
            parts.add(p)
            p = p.parent
        }
        parts.reverse()
        for ((index, path) in parts.withIndex()) {
            val tv = dev.blazer.files.ui.TextFonts.body(TextView(requireContext()), dev.blazer.files.logic.TextRoles.Element.PATH_LINE)
            val label = if (index == 0) "/" else path.name
            tv.text = label
            tv.textSize = 12f
            tv.setTextColor(requireContext().getColor(R.color.white))
            tv.setPadding(10, 0, 10, 0)
            tv.gravity = Gravity.CENTER_VERTICAL
            val density = resources.displayMetrics.density
            tv.layoutParams = LinearLayout.LayoutParams(
                LinearLayout.LayoutParams.WRAP_CONTENT,
                (30 * density).toInt(),
            )
            if (path == currentDir) tv.setBackgroundColor(
                (activity as? BlazerActivity)?.themeColor(R.attr.blazerSelection) ?: 0x4066FFE8
            )
            tv.setOnClickListener { goTo(path); noteVisit() }
            pathSegments.addView(tv)
        }
    }

    private fun promptPath() {
        val input = EditText(requireContext())
        input.setText(currentDir.display)
        input.setSingleLine(true)
        AlertDialog.Builder(requireContext())
            .setTitle(R.string.edit_path)
            .setView(input)
            .setPositiveButton(R.string.action_ok) { _, _ ->
                val text = input.text.toString().trim()
                val canonical = PathRules.canonicalize(text)
                if (canonical == null) {
                    toast("Not a valid path")
                } else {
                    goTo(PathBytes.of(canonical))
                    noteVisit()
                }
            }
            .setNegativeButton(R.string.action_cancel, null)
            .show()
    }

    // ------------------------------------------------------------------
    // live refresh through the core watcher

    private fun newWatchHandle(path: PathBytes): NativeHandle =
        NativeHandle(
            create = { NativeBridge.nativeWatchStart(Core.ctx, Core.local(path)) },
            release = { h -> NativeBridge.nativeWatchStop(h) },
        )

    private fun syncWatch(path: PathBytes) {
        val node = dirs[path] ?: return
        if (node.hostTree >= 0) return
        // No watch stream over SFTP: a network folder refreshes on resume, on
        // Refresh and after its own jobs, like the root daemon's folders.
        if (node.kind == Core.KIND_NET || node.kind == Core.KIND_ARCHIVE) return
        if (node.watch != null || node.watchStarting) return
        node.watchStarting = true
        Core.io {
            // One owner object per watch; every poll goes through use(), which
            // excludes close() for the duration of the call (review F1/F2).
            if (node.kind == 2) {
                // The pipe protocol has no event stream; root folders refresh on
                // resume and on demand.
                Core.main { node.watchStarting = false }
                return@io
            }
            val handle = newWatchHandle(node.path)
            if (!handle.isOpen) {
                handle.close()
                Core.main { node.watchStarting = false }
                return@io
            }
            Core.main {
                node.watchStarting = false
                val wanted = !destroyed && (expanded.contains(node.path) || node.path == currentDirOrNull())
                if (!wanted || node.watch != null) {
                    Core.io { handle.close() }
                } else {
                    node.watch = handle
                }
            }
        }
    }

    private fun stopWatch(path: PathBytes) {
        val node = dirs[path] ?: return
        val handle = node.watch ?: return
        node.watch = null
        // close() takes the handle's lock, so an in-flight poll finishes first.
        Core.io { handle.close() }
    }

    private fun syncWatches() {
        for (path in expanded) {
            val node = dirs[path] ?: continue
            if (node.hostTree < 0) syncWatch(path)
        }
    }

    private fun pollWatches() {
        if (dirs.isEmpty()) return
        val nodes = dirs.values.toList().mapNotNull { node -> node.watch?.let { node to it } }
        if (nodes.isEmpty()) return
        Core.io {
            val changed = ArrayList<PathBytes>()
            val ended = ArrayList<Pair<DirNode, NativeHandle>>()
            for ((node, handle) in nodes) {
                val bytes = handle.use { NativeBridge.nativeWatchPoll(it) }
                if (bytes != null && bytes.isNotEmpty()) {
                    val batch = WatchDiffBatch.decode(bytes)
                    if (batch != null && batch.diffs.isNotEmpty()) changed.add(node.path)
                }
                val finished = handle.use { NativeBridge.nativeWatchEnded(it) } ?: true
                if (finished) ended.add(node to handle)
            }
            if (changed.isNotEmpty() || ended.isNotEmpty()) {
                Core.main {
                    if (destroyed) return@main
                    val now = SystemClock.uptimeMillis()
                    // One re-list per burst, not one per event (review P2).
                    for (path in changed) relistDue[path] = now + DEBOUNCE_MS
                    for ((node, handle) in ended) {
                        if (node.watch === handle) node.watch = null
                        Core.io { handle.close() }
                        if (expanded.contains(node.path) || node.path == currentDirOrNull()) {
                            syncWatch(node.path)
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // sort / hidden

    fun setSort(key: Int, reverse: Boolean) {
        prefs.sortKey = key
        prefs.sortReverse = reverse
        restartSort()
    }

    fun setShowHidden(show: Boolean) {
        prefs.showHidden = show
        folderCounts.clear()
        restartSort()
    }

    private fun restartSort() {
        val snapshot = dirs.values.toList()
        // Each folder's order is read here, on the main thread (prefs), and
        // carried to the IO thread with it.
        val orders = snapshot.associateWith { orderFor(it.path, it.kind) }
        val hidden = prefs.showHidden
        Core.io {
            val stale = ArrayList<DirNode>()
            for (node in snapshot) {
                if (node.hostTree >= 0) continue
                val id = node.listingId
                if (id <= 0) continue
                val wanted = orders[node] ?: continue
                val order = NativeBridge.nativeResort(
                    Core.ctx,
                    id,
                    wanted.key,
                    wanted.reverse,
                    hidden,
                )
                if (order == null) {
                    // The native listing cache evicted this one; re-list it
                    // instead of silently keeping the old order (review F14).
                    stale.add(node)
                    continue
                }
                // Build the visible-name set for the new order on the IO
                // thread (review R17/F12), then apply both together.
                val visible = node.model?.visibleNameSetFor(order)
                Core.main {
                    // Only apply when the node still holds the listing that was
                    // re-sorted (review C4).
                    if (node.listingId == id) {
                        node.model?.reOrder(order)
                        if (visible != null) node.visible = visible
                    }
                }
            }
            Core.main {
                if (destroyed) return@main
                for (node in snapshot.filter { it.hostTree >= 0 }) {
                    ensureDir(node.path, force = true)
                }
                for (node in stale) ensureDir(node.path, force = true)
                rebuildRows()
            }
        }
    }

    /**
     * Sort per folder: the stored per-folder orders, decoded once per change
     * of the stored text ([FolderSorts], validated line by line).
     */
    private fun folderSortList(): List<FolderSorts.Entry> {
        val text = prefs.folderSorts
        if (text != folderSortsText) {
            folderSortsCache = runCatching { FolderSorts.decode(text) }.getOrDefault(emptyList())
            folderSortsText = text
        }
        return folderSortsCache
    }

    private var folderSortsText: String? = null
    private var folderSortsCache: List<FolderSorts.Entry> = emptyList()

    /** [path] read with [kind] as a stored folder key, or null (archive, SAF tree, no place). */
    private fun savedAt(path: PathBytes, kind: Int): SavedLocation? {
        val place = if (kind == Core.KIND_NET) placeFor(path) else null
        if (!SavedLocations.canSave(kind, place?.id, false, hostTreeOf(path) >= 0)) return null
        return SavedLocation.of(kind, place?.id, path)
    }

    private fun defaultOrder(): FolderSorts.Order = FolderSorts.Order(prefs.sortKey, prefs.sortReverse)

    /** The order [path] is listed in: its own when it has one, else the pane default. */
    private fun orderFor(path: PathBytes, kind: Int): FolderSorts.Order =
        FolderSorts.effective(folderSortList(), savedAt(path, kind), defaultOrder())

    /** The current folder's own order, or null when it follows the default. */
    fun currentFolderOrder(): FolderSorts.Order? =
        currentSaved()?.let { FolderSorts.find(folderSortList(), it) }

    /** True when the current folder can keep an order of its own. */
    fun currentFolderCanRemember(): Boolean = currentSaved() != null

    /**
     * Stores [order] as the current folder's own order (null = clear it, the
     * folder follows the default again).  The caller re-sorts both panes.
     */
    fun setCurrentFolderOrder(order: FolderSorts.Order?) {
        val loc = currentSaved() ?: return
        val now = folderSortList()
        val next = if (order == null) FolderSorts.clear(now, loc) else FolderSorts.set(now, loc, order)
        prefs.folderSorts = FolderSorts.encode(next)
    }

    // ------------------------------------------------------------------
    // folder item counts (row extra)

    private val folderCounts = FolderCounts { path -> onFolderCounted(path) }

    /**
     * The "N items" of a folder row, or null (off, not countable here, or not
     * counted yet — then it is asked for).  Phone storage and the root daemon
     * only: never one network round trip per row; not in archives, SAF trees
     * or search hits.
     */
    private fun folderCountOf(row: Row): Int? {
        if (!prefs.folderCounts || row.isRootRow || row.isSearchRow || !row.isDir()) return null
        val path = row.pathBytes
        folderCounts.get(path)?.let { return it }
        if (folderCounts.known(path)) return null
        // Its own listing is loaded (it is expanded): no extra work.
        dirs[path]?.model?.let {
            folderCounts.put(path, it.positions)
            return it.positions
        }
        val kind = kindOfSelection(row)
        if (kind != Core.KIND_LOCAL && kind != Core.KIND_ROOT) return null
        if (hostTreeOf(row.parentPath) >= 0) return null
        // The daemon is only used when it is already up (never a su prompt for a count).
        if (kind == Core.KIND_ROOT && !RootSupport.isConfigured()) return null
        folderCounts.request(path, Core.at(kind, path), prefs.showHidden)
        return null
    }

    private fun onFolderCounted(path: PathBytes) {
        if (destroyed || !ready()) return
        // GridLayoutManager is a LinearLayoutManager: one path for list and grid.
        val lm = list.layoutManager as? LinearLayoutManager ?: return
        val first = lm.findFirstVisibleItemPosition()
        val last = lm.findLastVisibleItemPosition()
        if (first < 0 || last < first) return
        for (i in first..minOf(last, rows.size - 1)) {
            val r = rows[i]
            if (!r.isRootRow && !r.isSearchRow && r.isDir() && r.pathBytes == path) {
                shownAdapter.notifyItemChanged(i, TreeAdapter.PAYLOAD_COUNT)
            }
        }
    }

    /** The Display dialog switched folder counts on or off. */
    fun folderCountsChanged() {
        folderCounts.clear()
        if (ready()) shownAdapter.notifyDataSetChanged()
    }

    /** Re-sort every listed folder (a per-folder order changed). */
    fun resortAll() {
        if (ready()) restartSort()
    }

    // ------------------------------------------------------------------
    // selection API for the activity

    fun selectedItems(): List<SelectionEntry> = selection.all

    fun currentPath(): PathBytes = currentDir

    /** The loaded listing of [dir] (main thread), or null. */
    fun listingModelOf(dir: PathBytes): ListingModel? = dirs[dir]?.model

    fun currentKind(): Int = dirs[currentDir]?.kind ?: kindOf(currentDir)

    /**
     * The network place the current folder lives in, or `null` outside one.
     *
     * This is the pane's own backend answer (its net context, else the root row
     * the path falls under), so the picker never guesses a place from path text:
     * a remote path may look exactly like a local one.
     */
    fun currentPlace(): Place? =
        if (this::currentDir.isInitialized) placeFor(currentDir) else netPlace

    /** The place that owns [path] in this pane's context, or `null`. */
    fun placeAt(path: PathBytes): Place? = placeFor(path)

    /**
     * True when the folder [dir]'s current listing has an entry named [name]
     * (exact bytes, hidden entries included).  False when the folder is not
     * listed here: the job's own answer is then the check.
     */
    fun nameExists(dir: PathBytes, name: ByteArray): Boolean =
        dirs[dir]?.model?.nameIndex()?.containsKey(BytesKey(name)) == true

    /** The listing error of the current folder, if its last listing failed. */
    fun currentError(): String? = dirs[currentDir]?.error

    /** Checked items, else the current directory (twig's selectionOrCurrent). */
    fun actionTargets(): List<SelectionEntry> {
        if (!selection.isEmpty) return selection.all
        if (currentDirOrNull() == null) return emptyList()
        return listOf(
            SelectionEntry(
                currentDir.parent ?: PathBytes.ROOT,
                currentDir.nameBytes,
                true,
                null,
                -1,
                currentKind(),
            )
        )
    }

    /**
     * Builds the job sources for these entries, or null (with a toast) when the
     * hard guard rejects them: a source must be exactly a selected row, with the
     * same parent and raw name as its listing entry (review D1).
     */
    fun jobSources(entries: List<SelectionEntry>): List<ByteArray>? {
        return try {
            // Independent check against the listing that is current now, not
            // against the model the row was built from (review F17).
            JobSources.build(
                entries,
                currentModelOf = { dirs[it]?.model },
                netSpecOf = { path -> placeFor(path)?.let { NetSession.specFor(it) } },
                archiveLocationOf = { archiveLocationOf(it) },
            )
        } catch (e: JobSources.Rejected) {
            toast(e.reason)
            null
        }
    }

    /**
     * Builds the job sources off the main thread (review R16).  The models are
     * snapshotted on the caller's thread, then the check runs on the background
     * pool and the callback comes back on main.
     */
    fun jobSourcesAsync(entries: List<SelectionEntry>, onReady: (List<ByteArray>?) -> Unit) {
        val models = HashMap<PathBytes, dev.blazer.files.wire.ListingModel>(dirs.size * 2)
        for ((path, node) in dirs) node.model?.let { models[path] = it }
        // Snapshot the place specs on the caller's thread; `sources` is main only.
        val netSpecs = HashMap<PathBytes, String>()
        for (root in sources) {
            if (root.kind != Core.KIND_NET || root.placeId == null) continue
            NetSession.place(root.placeId)?.let { netSpecs[root.pathBytes] = NetSession.specFor(it) }
        }
        // Archive locations are resolved now, on main (the mount table is main-only).
        val archiveLocs = HashMap<PathBytes, ByteArray>()
        for (e in entries) {
            if (e.kind == Core.KIND_ARCHIVE) archiveLocationOf(e.pathBytes)?.let { archiveLocs[e.pathBytes] = it }
        }
        Core.background {
            val result = runCatching {
                JobSources.build(
                    entries,
                    currentModelOf = { models[it] },
                    netSpecOf = { path ->
                        var best: PathBytes? = null
                        for (root in netSpecs.keys) {
                            if (!path.startsWith(root)) continue
                            if (best == null || root.bytes.size > best!!.bytes.size) best = root
                        }
                        best?.let { netSpecs[it] }
                    },
                    archiveLocationOf = { archiveLocs[it] },
                )
            }
            Core.main {
                if (destroyed) return@main
                result.fold(
                    onSuccess = { onReady(it) },
                    onFailure = { e ->
                        if (e is JobSources.Rejected) toast(e.reason) else toast("Could not prepare the job")
                        onReady(null)
                    },
                )
            }
        }
    }

    /** The current folder as one value (review R3). */
    fun currentLocation(): PaneLocation = locationAt(currentDir)

    /** [dir] as one location value, with this pane's kind for it. */
    fun locationAt(dir: PathBytes): PaneLocation {
        if (dir != currentDir) {
            val kind = dirs[dir]?.kind ?: kindOf(dir)
            if (kind == Core.KIND_ARCHIVE) {
                val m = mountOf(dir) ?: return PaneLocation(0, dir)
                return PaneLocation.archive(m.outer, m.path, dir)
            }
            val spec = if (kind == Core.KIND_NET) placeFor(dir)?.let { NetSession.specFor(it) } else null
            return PaneLocation(kind, dir, spec)
        }
        val kind = currentKind()
        if (kind == Core.KIND_ARCHIVE) {
            val m = mountOf(currentDir)
            if (m != null) return PaneLocation.archive(m.outer, m.path, currentDir)
        }
        val spec = if (kind == Core.KIND_NET) placeFor(currentDir)?.let { NetSession.specFor(it) } else null
        return PaneLocation(kind, currentDir, spec)
    }

    /**
     * Null when the bulk actions may run here, else the refusal: a picker
     * that asked for one document has none ([PickSelectRules.bulkAllowed]).
     */
    private fun bulkProblem(): String? {
        val ph = pickHandler
        if (!PickSelectRules.bulkAllowed(ph != null, ph?.allowsBulk() == true)) return "Pick one file"
        if (partialListing) return "No: only part of this folder is listed"
        return null
    }

    /** The row filter of every bulk action: in a picker, only types the caller accepts. */
    private fun bulkRowAllowed(): (RowSelection) -> Boolean {
        val ph = pickHandler ?: return { true }
        return { r ->
            val row = r as? Row
            row != null && PickSelectRules.rowAllowed(row.isDir(), ph.enabled(row))
        }
    }

    fun selectAllVisible() {
        if (refuseNoFolder()) return
        bulkProblem()?.let {
            toast(it)
            return
        }
        selection.selectAllIn(currentDir, rows, dirs[currentDir]?.visible, currentKind(), bulkRowAllowed())
        renderSelectionCount()
        shown.setChecked(selection)
        pickHandler?.onSelectionChanged()
    }

    /**
     * Tick the rows of the current folder whose names match [pattern]
     * ([NamePattern]); returns the count, or -1 when the folder is only partly
     * listed (refused like Select all).
     */
    fun selectByPattern(pattern: String): Int {
        if (refuseNoFolder()) return -1
        bulkProblem()?.let {
            toast(it)
            return -1
        }
        val n = selection.selectMatchingIn(
            currentDir, rows, dirs[currentDir]?.visible, currentKind(), NamePattern.matcher(pattern),
            bulkRowAllowed(),
        )
        renderSelectionCount()
        shown.setChecked(selection)
        pickHandler?.onSelectionChanged()
        return n
    }

    /** Invert the ticks among the current folder's rows. */
    fun invertSelection() {
        if (refuseNoFolder()) return
        bulkProblem()?.let {
            toast(it)
            return
        }
        selection.invertIn(currentDir, rows, dirs[currentDir]?.visible, currentKind(), bulkRowAllowed())
        renderSelectionCount()
        shown.setChecked(selection)
        pickHandler?.onSelectionChanged()
    }

    fun clearSelection() {
        selection.clear()
        renderSelectionCount()
        shown.setChecked(selection)
        pickHandler?.onSelectionChanged()
    }

    fun up(): Boolean {
        // Nothing is above the grid's root tiles.
        if (gridMode && gridTop) return false
        val atRoot = sources.any { it.pathBytes == currentDir }
        if (atRoot && currentKind() != Core.KIND_NET) {
            openRootRowAt(currentDir)?.let { openRoots.remove(it.id) }
            expanded.remove(currentDir)
            stopWatch(currentDir)
            selection.clear()
            if (gridMode) gridTop = true
            pruneGridOpen()
            rebuildRows()
            folderChanged()
            return true
        }
        // On a network place "Up" keeps going above the start folder; the
        // desktop's `/` is not the phone's `/`.
        // Above a place's `/` the grid has only its root tiles (the list keeps
        // the tree on screen; the grid would be stuck there).
        val parent = currentDir.parent ?: return if (gridMode) gridToTop() else false
        // The grid keeps the folder just left in view.
        goTo(parent, focus = if (gridMode) currentDir else null)
        noteVisit()
        return true
    }

    /**
     * One system Back inside this pane ([BackRules]): close the search, else
     * clear the ticks, else collapse the current folder and make its parent
     * current (twig's Up), else collapse an open root row.  False when there
     * is nothing left, so the activity leaves.
     */
    fun handleBack(): Boolean {
        if (!ready()) return false
        if (gridMode && GridRules.backLeavesAtTop(gridTop, isSearching(), !selection.isEmpty)) return false
        val atRoot = sources.any { it.pathBytes == currentDir } && !archives.containsKey(currentDir)
        val step = BackRules.next(
            destinationOpen = false,
            searchOpen = isSearching(),
            hasSelection = !selection.isEmpty,
            atRootRow = atRoot,
            rootExpanded = atRoot && openRootRowAt(currentDir) != null,
            hasParent = currentDir.parent != null,
        )
        when (step) {
            BackRules.Step.CLOSE_SEARCH -> cancelSearch()
            BackRules.Step.CLEAR_SELECTION -> clearSelection()
            BackRules.Step.COLLAPSE_ROOT -> {
                openRootRowAt(currentDir)?.let { openRoots.remove(it.id) }
                expanded.removeAll { it.startsWith(currentDir) }
                stopWatch(currentDir)
                if (gridMode) gridTop = true
                pruneGridOpen()
                rebuildRows()
                folderChanged()
                scrollToPath(currentDir)
            }
            BackRules.Step.UP -> collapseUp()
            // Nothing left to go up to (a place's `/`): the grid goes to its
            // root tiles before Back leaves the app.
            else -> return if (gridMode && !gridTop) gridToTop() else false
        }
        return true
    }

    /** Grid: from the topmost folder of a place to the root tiles. Always true. */
    private fun gridToTop(): Boolean {
        openRoots.clear()
        selection.clear()
        gridTop = true
        pruneGridOpen()
        rebuildRows()
        folderChanged()
        return true
    }

    /** The open root row whose own folder is [path] in this pane's context, or null. */
    private fun openRootRowAt(path: PathBytes): RootItem? =
        sources.firstOrNull { it.pathBytes == path && rootOpen(it) }

    /** Collapse the current folder (and everything open below it); its parent becomes current. */
    private fun collapseUp() {
        val leaving = currentDir
        val parent = leaving.parent ?: return
        if (archives.containsKey(leaving)) {
            closeArchive(leaving)
        } else {
            val keep = BackRules.expandedAfterUp(expanded, leaving)
            for (p in expanded.filter { it !in keep }) stopWatch(p)
            expanded.retainAll(keep)
        }
        // Back never opens anything: the parent is not added to `expanded`.
        currentDir = parent
        ensureDir(parent, force = false)
        rebuildRows()
        folderChanged()
        // Keep the folder just left in view: it is where the eye is.
        val idx = Row.indexOfPath(rows, leaving, dirOnly = false)
        if (idx >= 0) list.scrollToPosition(idx) else scrollToPath(parent)
        noteVisit()
    }

    fun refresh() {
        if (HostRegistry.invalidate()) {
            // Provider roots may have changed; rediscover off the main thread.
            val appContext = requireContext().applicationContext
            Core.io {
                val roots = runCatching { HostRegistry.roots(appContext) }.getOrDefault(emptyList())
                Core.main {
                    if (!destroyed) {
                        sources = offered(localSources() + roots)
                        rebuildRows()
                    }
                }
            }
        }
        // Refresh re-takes the folder counts of what it lists again.  The
        // grid lists only the folder it shows (GridRules.relistTargets).
        val targets = GridRules.relistTargets(gridMode, currentDirOrNull(), expanded)
        for (path in targets) folderCounts.forgetChildrenOf(path)
        for (path in targets) {
            if (path == currentDir || dirs.containsKey(path)) ensureDir(path, force = true)
        }
    }

    fun activeWatchCount(): Int = dirs.values.count { it.watch != null }

    // ------------------------------------------------------------------
    // search

    fun startSearch(query: String) {
        if (refuseNoFolder()) return
        // Immich: the server searches (smart search); its results are the
        // place's `/Search/<query>` folder.
        if (currentKind() == Core.KIND_NET && placeFor(currentDir)?.isImmich == true) {
            val path = PathBytes.of(ImmichRules.searchPath(query) ?: return)
            val place = placeFor(currentDir) ?: return
            val location = PathBytes.netLocationOf(NetSession.specFor(place), path)
            // Run the search first: the server's answer is then in the core's
            // cache, and `/Search` lists the new query when the tree walks to it.
            Core.at(Core.KIND_NET) {
                val id = NativeBridge.nativeList(Core.ctx, location, 0, false, false)
                val error = if (id > 0) null else Core.lastError()
                if (id > 0) NativeBridge.nativeListFree(Core.ctx, id)
                Core.main {
                    if (destroyed) return@main
                    if (error != null) toast(error)
                    goTo(path)
                }
            }
            return
        }
        cancelSearch()
        // The list switches to hits only; ticked rows would no longer be shown
        // (review F4).
        selection.clear()
        searchQuery = query
        searchRows.clear()
        searching = true
        searchRoot = currentDir
        searchKind = currentKind()
        rebuildRows()
        val generation = ++searchGeneration
        val root = currentDir
        Core.io {
            // One owner object per search: use() and close() are serialised, so
            // a poll in flight can never run against a freed handle, and close
            // is idempotent (review F1).
            val handle = NativeHandle(
                create = {
                    NativeBridge.nativeSearchStart(
                        Core.ctx,
                        locationFor(searchKind, root),
                        query.toByteArray(Charsets.UTF_8),
                        SEARCH_LIMIT,
                    )
                },
                release = { h -> NativeBridge.nativeSearchFree(h) },
            )
            Core.main {
                if (!handle.isOpen) {
                    handle.close()
                    searching = false
                    rebuildRows()
                    return@main
                }
                if (destroyed || generation != searchGeneration) {
                    handle.close()
                    return@main
                }
                searchHandle = handle
            }
        }
    }

    private fun pollSearch() {
        val handle = searchHandle ?: return
        val generation = searchGeneration
        val root = searchRoot ?: return
        Core.at(searchKind) {
            fun drain(): ArrayList<SearchHitRow> {
                val out = ArrayList<SearchHitRow>()
                val batch = handle.use { NativeBridge.nativeSearchPoll(Core.ctx, it) }
                    ?: return out
                if (batch.isEmpty() || !ListingModel.isListing(batch)) return out
                val model = ListingModel(batch)
                for (pos in 0 until model.positions) {
                    val entry = model.entryIndexAt(pos)
                    if (entry < 0) continue
                    // SearchHitRow splits the relative path into (parent, name)
                    // once; the row and its selection use the same split (F7).
                    out.add(
                        SearchHitRow(
                            relativeNameBytes = model.nameBytes(entry),
                            rootPath = root,
                            isDir = model.isDir(entry),
                            size = if (model.isDir(entry)) 0 else model.size(entry),
                            mtimeNs = model.mtimeNs(entry),
                            entryView = null,
                        )
                    )
                }
                return out
            }

            val added = drain()
            val done = handle.use { NativeBridge.nativeSearchDone(it) } ?: true
            val error = if (done) handle.use { NativeBridge.nativeSearchError(it) } else null
            // The walker pushes its last hits before it sets `done`; a drain
            // after seeing `done` is what makes the result set complete.
            if (done) added.addAll(drain())
            Core.main {
                if (destroyed || generation != searchGeneration) {
                    if (done) {
                        if (searchHandle === handle) searchHandle = null
                        handle.close()
                    }
                    return@main
                }
                if (added.isNotEmpty()) {
                    searchRows.addAll(added)
                    rebuildRows()
                }
                if (done) {
                    if (searchHandle === handle) searchHandle = null
                    handle.close()
                    searching = false
                    if (error != null && error.isNotEmpty()) toast(String(error))
                    rebuildRows()
                }
            }
        }
    }

    fun cancelSearch() {
        val handle = searchHandle
        searchHandle = null
        searchGeneration++
        searching = false
        searchRows.clear()
        searchRoot = null
        // close() is idempotent and waits for an in-flight poll (review F1).
        if (handle != null) Core.io { handle.close() }
        if (isAdded && !destroyed && ::adapter.isInitialized) rebuildRows()
    }

    fun isSearching(): Boolean = searching || searchRows.isNotEmpty()

    /**
     * A picker offers every network place that has a provider root
     * ([supportedIds]) and no other (plan 2026-11-30-network-places, task 4).
     *
     * Root rows are **not** hidden any more (phase 2b): a picker may reach
     * Termux home, `/`, `/data/local/tmp` and the app list, because `resolveUri`
     * hands those out as our own provider's URIs.  This is called before the view
     * exists (see `PickActivity.setupPicker`), so the decision is kept as
     * [netPlaceIds] and applied when the roots list is built.
     */
    fun hideNetRowsExcept(supportedIds: Set<Int>) {
        netPlaceIds = supportedIds.toSet()
        val open = netPlace
        val offered = netPlaceIds
        if (open != null && offered != null && open.id !in offered) {
            // The pane stands in a place the picker does not offer: leave it,
            // every pick there would be refused anyway.
            netPlace = null
            if (::currentDir.isInitialized && currentKind() == Core.KIND_NET) goTo(DEFAULT_DIR)
        }
        sources = offered(sources)
        if (isAdded && !destroyed && ::adapter.isInitialized) rebuildRows()
    }

    /**
     * The roots this pane offers.  A picker keeps only the network places whose
     * provider root exists ([netPlaceIds]) or the place it is standing in; every
     * other root row stays.
     */
    private fun offered(list: List<RootItem>): List<RootItem> {
        val allowed = netPlaceIds ?: return list
        return list.filter { root ->
            root.kind != Core.KIND_NET ||
                (root.placeId != null && (root.placeId in allowed || root.placeId == netPlace?.id))
        }
    }

    /** Picker mode: hide files that cannot be picked (stock filters too, N5). */
    fun applyPickFilter(filter: ((Row) -> Boolean)?) {
        pickFilter = filter
        if (isAdded && !destroyed && ::adapter.isInitialized) rebuildRows()
    }

    // ------------------------------------------------------------------
    // properties

    /**
     * The bridge location a checksum reads [target] from (its own backend),
     * or null where the bridge cannot read it (a SAF host tree).
     */
    fun checksumLocation(target: SelectionEntry): ByteArray? {
        if (target.isDir || hostTreeOf(target.pathBytes) >= 0 || target.kind == Core.KIND_HOST) return null
        return runCatching { locationFor(target.kind, target.pathBytes) }.getOrNull()
    }

    fun loadProperties(target: SelectionEntry, recursive: Boolean, done: (PropertiesRecord?) -> Unit) {
        if (hostTreeOf(target.pathBytes) >= 0) {
            done(null)
            return
        }
        if (target.kind == 2 && !RootSupport.isConfigured()) {
            done(null)
            return
        }
        Core.at(target.kind) {
            val bytes = NativeBridge.nativeProperties(
                Core.ctx,
                locationFor(target.kind, target.pathBytes),
                recursive,
            )
            val record = if (bytes != null) PropertiesRecord.decode(bytes) else null
            Core.main { if (!destroyed) done(record) }
        }
    }

    // ------------------------------------------------------------------
    // host-side navigation from the picker

    fun setSelection(paths: List<SelectionEntry>) {
        selection.clear()
        for (p in paths) selection.add(p)
        renderSelectionCount()
        shown.setChecked(selection)
    }

    fun describeSelection(): String {
        val n = selection.size
        if (!isAdded) return n.toString()
        return when (n) {
            0 -> getString(R.string.picker_none)
            1 -> getString(R.string.picker_one)
            else -> getString(R.string.picker_many, n)
        }
    }

    fun resizeRows() {
        if (::adapter.isInitialized) shownAdapter.notifyDataSetChanged()
    }

    /** Rebuild the roots list (a place was added or removed, or providers changed). */
    fun reloadSources() {
        if (!isAdded || destroyed) return
        // A place the store no longer has must stop being this pane's context:
        // otherwise every folder under it keeps being listed through a place
        // whose native registration is gone.
        val current = netPlace
        if (current != null && NetSession.place(current.id) == null) {
            netPlace = null
            resetTree()
        }
        sources = offered(localSources())
        rebuildRows()
    }

    // ------------------------------------------------------------------
    // round 5: grid view

    private fun gridKey(): String = GridRules.modeKey(!isBrowserPane, paneIndex)

    fun isGridMode(): Boolean = gridMode

    /**
     * The strip's Grid/List button.  List -> Grid shows the current folder as
     * tiles (the root tiles when no root row is open); Grid -> List shows the
     * tree with the current folder expanded and scrolled to.  Ticks in the
     * folder shown stay; List -> Grid drops the ticks in other folders (they
     * would act unseen) and says how many ([GridRules.ticksShownIn]); the root
     * tiles keep none.
     */
    fun setGridMode(on: Boolean) {
        if (!ready() || on == gridMode) return
        val ticksBefore = selection.size
        prefs.setGrid(gridKey(), on)
        gridMode = on
        if (on) {
            gridTop = !isSearching() && GridRules.startsAtTop(openRoots.size)
            pruneGridOpen()
        } else if (!gridTop && !isSearching()) {
            revealInTree()
        }
        gridShownSet = false
        applyLayout()
        rebuildRows()
        // The root tiles have no current folder (and leaving them has one again).
        folderChanged()
        val dropped = ticksBefore - selection.size
        if (dropped > 0) {
            toast(resources.getQuantityString(R.plurals.grid_ticks_dropped, dropped, dropped))
            pickHandler?.onSelectionChanged()
        }
    }

    /**
     * The tree path to the current folder, as [goTo] opens it (every ancestor
     * expanded, the chain listed, the row scrolled to) but keeping the ticks.
     */
    private fun revealInTree() {
        var p: PathBytes? = currentDir
        var guard = 0
        while (p != null && guard++ < 64) {
            expanded.add(p)
            p = p.parent
        }
        listChainTo(currentDir)
        markRootOpenFor(currentDir)
        syncWatch(currentDir)
        pendingScroll = currentDir
    }

    /** Puts the layout manager and adapter of the current mode on the list. */
    private fun applyLayout() {
        if (gridMode) {
            val width = list.width - list.paddingLeft - list.paddingRight
            val span = GridRules.spanCount(width, resources.displayMetrics.density, prefs.gridTileSize)
            grid.tilePx = GridRules.tilePx(width, span)
            val lm = GridLayoutManager(requireContext(), span)
            lm.spanSizeLookup = object : GridLayoutManager.SpanSizeLookup() {
                override fun getSpanSize(position: Int): Int = if (grid.isHeader(position)) lm.spanCount else 1
            }
            list.layoutManager = lm
            list.adapter = grid
        } else {
            list.layoutManager = LinearLayoutManager(requireContext())
            list.adapter = adapter
        }
    }

    /** Columns and tile edge for the list's current width and the tile size setting. */
    private fun fitGrid() {
        if (!ready() || !gridMode) return
        val lm = list.layoutManager as? GridLayoutManager ?: return
        val width = list.width - list.paddingLeft - list.paddingRight
        if (width <= 0) return
        val span = GridRules.spanCount(width, resources.displayMetrics.density, prefs.gridTileSize)
        val px = GridRules.tilePx(width, span)
        if (span == lm.spanCount && px == grid.tilePx) return
        lm.spanCount = span
        grid.tilePx = px
        grid.notifyDataSetChanged()
    }

    /** ⋮ -> Display changed the tile size (one global setting). */
    fun gridSizeChanged() {
        fitGrid()
    }

    /** [Prefs.settingsStamp] this pane applied last (Settings page, round 5). */
    private var settingsSeen = -1L

    /**
     * Applies what the Settings page changed (called on resume; cheap when
     * nothing changed): path bar position, holo, hidden files, default /
     * per-folder sorts, favourites, root-row order, date and size format.
     */
    fun applySettings() {
        if (!ready() || !::pathBar.isInitialized) return
        val first = settingsSeen < 0
        if (prefs.settingsStamp == settingsSeen && !first) {
            // "3 min ago" went stale while the pane was away: rebind the rows.
            if (dev.blazer.files.Format.dateStyle == dev.blazer.files.logic.DisplayFormats.DateStyle.RELATIVE &&
                ::adapter.isInitialized
            ) {
                (if (gridMode) grid else adapter).notifyDataSetChanged()
            }
            return
        }
        settingsSeen = prefs.settingsStamp
        val column = pathBar.parent as? ViewGroup ?: return
        // The path bar setting is the browser's; a picker keeps it on top.
        val atBottom = dev.blazer.files.logic.SettingsRules.pathBarAtBottom(prefs.pathBarBottom, isBrowserPane)
        val index = column.indexOfChild(pathBar)
        val wanted = if (atBottom) column.childCount - 1 else 0
        if (index != wanted) {
            column.removeView(pathBar)
            column.addView(pathBar, wanted)
        }
        pathBar.foreground = androidx.core.content.ContextCompat.getDrawable(
            requireContext(),
            if (atBottom) R.drawable.hairline_top else R.drawable.hairline_bottom,
        )
        if (first) return
        holo.setMode(dev.blazer.files.ui.holo.HoloMode.ofPref(prefs.holoMode))
        folderCounts.clear()
        restartSort()
        fitGrid()
        rebuildRows()
        (if (gridMode) grid else adapter).notifyDataSetChanged()
    }

    /**
     * Lawnchair's fonts changed: rows (also the ones cached off screen) and
     * the path segments are drawn again; views on screen were already redrawn
     * by [TextFonts.refreshTree].
     */
    fun fontsChanged() {
        if (!isAdded || destroyed || !::adapter.isInitialized) return
        adapter.notifyDataSetChanged()
        if (::grid.isInitialized) grid.notifyDataSetChanged()
        if (segmentsMode && ::pathSegments.isInitialized) renderSegments()
    }

    /** The holo setting changed: apply it without recreating the activity. */
    fun setHoloMode(mode: dev.blazer.files.ui.holo.HoloMode) {
        if (isAdded && !destroyed && ::holo.isInitialized) holo.setMode(mode)
    }

    private fun toast(text: String) {
        if (!isAdded || destroyed) return
        Toast.makeText(requireContext(), text, Toast.LENGTH_SHORT).show()
    }

    companion object {
        private const val KEY_CURRENT = "current"
        private const val KEY_CURRENT_BYTES = "current_bytes"
        private const val KEY_INDEX = "pane_index"
        private const val KEY_GRID_TOP = "grid_top"
        private const val KEY_PICKER = "pane_picker"
        private const val POLL_MS = 500L
        private const val DEBOUNCE_MS = 250L
        private const val SEARCH_LIMIT = 5000
        private const val SWIPE_DP = 48
        private const val MAX_DIRS = 48
        /** `FsErrorKind::PasswordRequired`'s stable code. */
        const val ERR_PASSWORD_REQUIRED = 13
        const val DEFAULT_DIR = "/storage/emulated/0"
        /** Not a real folder: the "Favourites" header row's path. */
        private const val FAVOURITES_PATH = "//favourites"

        fun newInstance(index: Int, start: String?, picker: Boolean): PaneFragment {
            val f = PaneFragment()
            f.paneIndex = index
            val args = Bundle()
            args.putInt(KEY_INDEX, index)
            args.putBoolean(KEY_PICKER, picker)
            if (start != null) args.putString(KEY_CURRENT, start)
            f.arguments = args
            return f
        }
    }
}
