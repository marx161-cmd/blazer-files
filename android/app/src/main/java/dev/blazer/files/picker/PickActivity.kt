package dev.blazer.files.picker

import android.app.Activity
import android.content.ClipData
import android.content.ClipDescription
import android.content.Intent
import android.net.Uri
import android.os.Bundle
import android.provider.DocumentsContract
import android.widget.EditText
import androidx.appcompat.app.AlertDialog
import dev.blazer.files.Core
import dev.blazer.files.R
import dev.blazer.files.host.HostRegistry
import dev.blazer.files.host.HostSource
import dev.blazer.files.logic.PickSelectRules
import dev.blazer.files.logic.NetworkGate
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.PhotoPickRules
import dev.blazer.files.logic.PathRules
import dev.blazer.files.logic.Place
import dev.blazer.files.provider.DocIds
import dev.blazer.files.provider.DocUri
import dev.blazer.files.ui.NetSession
import dev.blazer.files.ui.PaneActivity
import dev.blazer.files.ui.PaneFragment
import dev.blazer.files.ui.Row

/**
 * The picker face of the `system` flavor.
 *
 * Contract from study 04 §2: the four actions with their extras, the result
 * shapes and the grants.  The primary shared volume keeps returning stock
 * `externalstorage` URIs (grants other apps already persisted stay valid);
 * every other published root — Termux home, `/`, `/data/local/tmp` — is handed
 * out as our own provider (`${applicationId}.doc`, see [DocUri]) since phase
 * 2b.  A host tree keeps its own provider's URI and a directory is never a
 * document result.
 */
open class PickActivity : PaneActivity() {

    private var mode = MODE_OPEN
    private var allowMultiple = false
    private var mimeFilters: Array<String> = arrayOf("*/*")
    private var requestedTitle: String? = null
    private var parsed = false
    private var startPathComputed: String? = null

    /**
     * The Core location kind of the initial folder when the caller named it
     * through one of our docIds (`termux:`, `tmp:`, `root:` are uid-0 paths the
     * app itself cannot read), else -1 (no opinion).
     */
    private var initialKind: Int = -1

    /**
     * The network place the initial folder belongs to (`net<id>:`), so the pane
     * reads it through the place even when the folder is above the place's own
     * start folder.
     */
    private var initialPlace: Place? = null

    /**
     * Publish the place roots before anything decodes a `net<id>` docId.
     *
     * This picker is the provider's own process but not its caller: no
     * `queryRoots` has necessarily run, and `EXTRA_INITIAL_URI` is decoded while
     * the panes are built.  The rows are exactly the ones `queryRoots` publishes
     * (same store, same codec, same publication gate), so an id handed out here
     * decodes back there — and a place whose transport has not passed a read
     * round-trip is in neither, whatever the allowlists happen to contain.
     */
    override fun onCreate(savedInstanceState: Bundle?) {
        NetSession.load(this)
        publishPlaceRoots()
        super.onCreate(savedInstanceState)
    }

    /**
     * `OPEN_DOCUMENT` (or a `GET_CONTENT` that came straight here) for images
     * or videos only: the photo grid answers it (owner decision 2026-12-04).
     * The grid's own "Files…" button comes back with [PhotoPickRules.EXTRA_NO_GRID].
     */
    override fun redirectBeforeUi(): Boolean {
        val i = intent ?: return false
        if (i.action != Intent.ACTION_OPEN_DOCUMENT && i.action != Intent.ACTION_GET_CONTENT) return false
        if (!PhotoPickRules.wantsGrid(
                i.action, i.type, i.getStringArrayExtra(Intent.EXTRA_MIME_TYPES),
                i.getBooleanExtra(PhotoPickRules.EXTRA_NO_GRID, false),
            )
        ) return false
        val forwarded = Intent(i)
        forwarded.setClass(applicationContext, photoGridClass())
        forwarded.addFlags(Intent.FLAG_ACTIVITY_FORWARD_RESULT)
        startActivity(forwarded)
        finish()
        return true
    }

    private fun publishPlaceRoots() {
        DocIds.setNetworkRoots(DocUri.netRootRows(NetSession.places))
    }

    override fun isPicker(): Boolean = true

    override fun pickerAllowsNewFolder(): Boolean = mode == MODE_TREE

    override fun initialPath(): String {
        parseIntentOnce(intent)
        startPathComputed?.let { return it }
        val path = computeInitialPath()
        startPathComputed = path
        return path
    }

    private fun parseIntentOnce(intent: Intent?) {
        if (parsed) return
        parsed = true
        if (intent == null) return
        mode = when (intent.action) {
            Intent.ACTION_OPEN_DOCUMENT -> MODE_OPEN
            Intent.ACTION_CREATE_DOCUMENT -> MODE_CREATE
            Intent.ACTION_GET_CONTENT -> MODE_GET
            Intent.ACTION_OPEN_DOCUMENT_TREE -> MODE_TREE
            else -> MODE_OPEN
        }
        allowMultiple = intent.getBooleanExtra(Intent.EXTRA_ALLOW_MULTIPLE, false) &&
            (mode == MODE_OPEN || mode == MODE_GET)
        val extraTypes = intent.getStringArrayExtra(Intent.EXTRA_MIME_TYPES)
        mimeFilters = when {
            extraTypes != null && extraTypes.isNotEmpty() -> extraTypes
            intent.type != null -> arrayOf(intent.type!!)
            else -> arrayOf("*/*")
        }
        requestedTitle = intent.getStringExtra(Intent.EXTRA_TITLE)
    }

    private fun computeInitialPath(): String {
        val intent = intent ?: return PaneFragment.DEFAULT_DIR
        val default = when (mode) {
            MODE_CREATE -> "/storage/emulated/0/Download"
            MODE_TREE -> "/storage/emulated/0"
            else -> PaneFragment.DEFAULT_DIR
        }
        val initial = intent.getParcelableExtra<Uri>(DocumentsContract.EXTRA_INITIAL_URI)
            ?: return default
        val authority = initial.authority ?: return default
        val docId = runCatching {
            when {
                DocumentsContract.isTreeUri(initial) -> DocumentsContract.getTreeDocumentId(initial)
                initial.pathSegments.firstOrNull() == "document" -> DocumentsContract.getDocumentId(initial)
                else -> null
            }
        }.getOrNull() ?: return default
        if (authority == LocalDoc.EXTERNAL_STORAGE_AUTHORITY) {
            // pathFromDocumentId canonicalises and rejects `.`/`..` (review S2).
            val path = LocalDoc.pathFromDocumentId(docId) ?: return default
            if (LocalDoc.isRestrictedInitialPath(path)) return default
            if (LocalDoc.isPrivateAppPath(this, path)) return default
            return path
        }
        if (authority == DocUri.authority(packageName)) {
            // A network place's own document id: the folder is a *remote* path
            // inside the place (`providerRootPath() + rel`), never a local one.
            // [DocUri.pathOf] deliberately answers null for a place, so this
            // branch runs before it.
            val place = placeOfDocumentId(docId)
            if (place != null) {
                val doc = DocIds.decode(docId).getOrNull() ?: return default
                val bytes = DocUri.netPathOf(place, doc.rel) ?: return default
                // As for a path root: a name that is not valid UTF-8 cannot be
                // navigated to (`startAt` takes a PathBytes built from text).
                val text = String(bytes, Charsets.UTF_8)
                if (!text.toByteArray(Charsets.UTF_8).contentEquals(bytes)) return default
                initialKind = Core.KIND_NET
                initialPlace = place
                return text
            }
            // Our own provider: the codec behind pathOf fails closed on an
            // unknown root, bad base64 and `.`/`..` (review S2).
            val (kind, path) = pathOfOurDocumentId(docId) ?: return default
            if (LocalDoc.isPrivateAppPath(this, path)) return default
            initialKind = kind
            return path
        }
        // A provider tree: navigate to the matching host root without querying
        // providers on the main thread (review N3).
        for (ref in HostRegistry.cachedRoots()) {
            if (ref.subtitle == authority) return ref.path
        }
        return default
    }

    /**
     * The network place a document id names, or null for any other id: the
     * `net<id>` root must decode and the store must still hold that place.
     */
    private fun placeOfDocumentId(docId: String): Place? {
        val doc = DocIds.decode(docId).getOrNull() ?: return null
        if (DocIds.root(doc.rootId)?.kind != DocIds.Kind.NETWORK) return null
        return DocIds.placeIdOf(doc.rootId)?.let { NetSession.place(it) }
    }

    /**
     * The absolute path one of our docIds names and the kind to read it with,
     * or null.
     *
     * A path whose bytes are not valid UTF-8 is refused here rather than
     * navigated to: [PaneFragment.goTo] takes a String and re-encodes it as
     * UTF-8, so the pane would land on the U+FFFD look-alike instead of the
     * file the caller meant.
     */
    private fun pathOfOurDocumentId(docId: String): Pair<Int, String>? {
        val decoded = DocUri.pathOf(docId) ?: return null
        val bytes = decoded.second
        val text = String(bytes, Charsets.UTF_8)
        if (!text.toByteArray(Charsets.UTF_8).contentEquals(bytes)) return null
        val path = PathRules.canonicalize(text) ?: return null
        return decoded.first to path
    }

    override fun setupPicker() {
        val title = intent?.getStringExtra(DocumentsContract.EXTRA_PROMPT)
        supportActionBar?.title = if (!title.isNullOrEmpty()) {
            title
        } else {
            getString(
                when (mode) {
                    MODE_CREATE -> R.string.picker_title_save
                    else -> R.string.picker_title_open
                }
            )
        }
        setPickerConfirmLabel(
            when (mode) {
                MODE_CREATE -> getString(R.string.action_save)
                MODE_TREE -> getString(R.string.action_use_folder)
                else -> getString(R.string.action_open)
            }
        )
        val pickHandler = object : PaneFragment.PickHandler {
            override fun onFile(row: Row): Boolean {
                if (!enabled(row)) {
                    toast("This type cannot be picked here")
                    return true
                }
                if (!allowMultiple && mode != MODE_TREE) {
                    finishDocuments(listOf(row))
                    return true
                }
                return false
            }

            override fun onFolderChanged(path: PathBytes?) {
                updateSummary()
            }

            override fun onSelectionChanged() {
                updateSummary()
            }

            override fun enabled(row: Row): Boolean {
                // A root row is a folder (a place), never a document: it stays
                // enabled and legible so the picker can be navigated through it.
                if (row.isRootRow || row.isDir()) return true
                val mime = mimeOf(row)
                return MimeMatch.matchesAny(mimeFilters, mime)
            }

            override fun allowsBulk(): Boolean = allowMultiple
        }
        panes().forEach { it.pickHandler = pickHandler }
        // Root rows stay: phase 2b exists so a picker can reach Termux home,
        // `/` and `/data/local/tmp` (full parity, user decision), and each of
        // those is returned through our own provider.
        //
        // Network places are offered too, as far as their provider root goes: a
        // place is a `net<id>` root of our own provider now (plan
        // 2026-11-30-network-places).  The roots were published before the
        // initial folder was decoded (onCreate); publish again in case the store
        // changed since, then offer exactly the places that have a root **and**
        // have passed a read round-trip: an SMB place today is hidden, because no
        // SMB read has faced a server (final review, Important 2).
        publishPlaceRoots()
        panes().forEach { it.hideNetRowsExcept(DocUri.supportedPlaceIds(NetSession.places)) }
        // Stock hides documents that do not match the requested types (N5);
        // directories stay so the user can navigate.
        val filter: ((Row) -> Boolean)? = if (mode == MODE_TREE) {
            null
        } else {
            { row -> row.isDir() || MimeMatch.matchesAny(mimeFilters, mimeOf(row)) }
        }
        panes().forEach { it.applyPickFilter(filter) }

        val start = initialPath()
        if (start != PaneFragment.DEFAULT_DIR) {
            // The pane views may not exist yet (this runs during onCreate):
            // startAt takes the folder now, or as the first listing's folder,
            // and the kind with it (`termux:`/`tmp:`/`root:` need uid 0, a
            // `net<id>:` folder needs its place).
            val target = PathBytes.of(start)
            val place = initialPlace
            panes().forEach { it.startAt(target, initialKind, place) }
        }
        if (mode == MODE_OPEN || mode == MODE_GET) {
            val query = intent?.getCharSequenceExtra(Intent.EXTRA_CONTENT_QUERY)?.toString()
            if (!query.isNullOrBlank()) activeFragment().startSearch(query)
        }
        updateSummary()
    }

    /** [mimeOf] for a ticked entry that has no row any more. */
    private fun filterMimeOf(path: PathBytes, nameBytes: ByteArray): String {
        val name = String(nameBytes, Charsets.UTF_8)
        val display = path.display
        if (display.startsWith(HostRegistry.PREFIX)) {
            return HostSource.mimeFor(HostRegistry.treeOf(display), display)
                ?: dev.blazer.files.wire.MimeGuess.of(name)
        }
        return dev.blazer.files.wire.MimeGuess.of(name)
    }

    private fun mimeOf(row: Row): String? {
        if (row.isRootRow) return null
        val path = row.pathBytes.display
        if (path.startsWith(HostRegistry.PREFIX)) {
            return HostSource.mimeFor(HostRegistry.treeOf(path), path)
                ?: dev.blazer.files.wire.MimeGuess.of(row.name())
        }
        return dev.blazer.files.wire.MimeGuess.of(row.name())
    }

    private fun updateSummary() {
        val pane = activeFragment()
        val selected = pane.selectedItems()
        // The grid's root tiles: no folder, nothing to grant or save into.
        val noFolder = pane.currentDirOrNull() == null
        val summary = when {
            noFolder && (mode == MODE_TREE || mode == MODE_CREATE) -> getString(R.string.grid_no_folder)
            mode == MODE_TREE -> {
                val blocked = treeBlockedFor(pane.currentPath())
                if (blocked != null) blocked else Core.displayPath(pane.currentPath().display)
            }
            selected.isEmpty() -> pane.describeSelection()
            else -> getString(R.string.picker_many, selected.size)
        }
        setPickerSummary(summary)
        val blockedForTree = mode == MODE_TREE && (noFolder || treeBlockedFor(pane.currentPath()) != null)
        setPickerConfirmEnabled(!blockedForTree && !(noFolder && mode == MODE_CREATE))
    }

    /** Null when the folder may be granted, else the reason. */
    private fun treeBlockedFor(path: PathBytes): String? {
        val display = path.display
        if (display.startsWith(HostRegistry.PREFIX)) return getString(R.string.picker_blocked)
        // A network place is a `net<id>` root of our own provider: the folder is
        // grantable while it is inside the place's provider root, and refused
        // above it (SFTP: the root is `/`; SMB: above the share).  The pane's own
        // backend decides which place the path is in, never the path text.
        if (activeFragment().currentKind() == Core.KIND_NET) {
            val place = activeFragment().placeAt(path)
            if (place == null) return getString(R.string.picker_blocked)
            if (DocUri.netTreeDocumentIdAt(place, path.bytes) == null) {
                return getString(R.string.picker_blocked)
            }
            return if (activeFragment().currentError() != null) getString(R.string.picker_blocked) else null
        }
        // The app's own data dir, under every spelling (review F1): a tree grant
        // there hands out our prefs and the extracted root daemon.
        if (LocalDoc.isPrivateAppPath(this, display)) return getString(R.string.picker_blocked)
        if (DocUri.isPrimary(path.bytes)) {
            // The shared volume keeps stock's rules: the volume root, Download
            // itself, Android itself, Android/data|obb|sandbox, and the stock
            // provider's own FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE (review W6).
            if (LocalDoc.treeBlocked(this, display)) return getString(R.string.picker_blocked)
        } else if (DocUri.treeDocumentIdFor(Core.KIND_LOCAL, path.bytes) == null) {
            // Outside the shared volume a grant goes through our own provider
            // (phase 2b): Termux home, `/` and `/data/local/tmp` are intended
            // (full parity, user decision).  Whatever the codec does not cover
            // is still refused.
            return getString(R.string.picker_blocked)
        }
        if (activeFragment().currentError() != null) return getString(R.string.picker_blocked)
        return null
    }

    override fun finishPick() {
        when (mode) {
            MODE_TREE -> pickTree()
            MODE_CREATE -> createDocument()
            else -> finishDocuments(null)
        }
    }

    // ------------------------------------------------------------------
    // document results

    private fun finishDocuments(explicit: List<Row>?) {
        val pane = activeFragment()
        val selected = pane.selectedItems()
        val uris = ArrayList<Uri>()
        val mimes = ArrayList<String?>()
        // The type each returned file has in the picker's own filter (the
        // same answer `enabled` gives its row).
        val accepted = ArrayList<Boolean>()
        // The single-document grant mirrors the tree grant: a place gets WRITE
        // only when its transport passed the write round-trip, so a read-only
        // place never hands out permission its provider would refuse.  A mixed
        // selection keeps WRITE only when every returned document is writable.
        var writable = true
        fun noteWrite(path: PathBytes, kind: Int) {
            if (kind != Core.KIND_NET) return
            val place = pane.placeAt(path)
            if (place == null || !NetworkGate.allows(place)) writable = false
        }
        if (explicit != null) {
            for (row in explicit) {
                if (row.isDir()) continue // a directory is never a document result
                val kind = pane.rowKind(row)
                resolveUri(row.pathBytes, kind)?.let {
                    uris.add(it)
                    mimes.add(mimeOf(row))
                    accepted.add(MimeMatch.matchesAny(mimeFilters, mimeOf(row)))
                    noteWrite(row.pathBytes, kind)
                }
            }
        } else {
            for (item in selected) {
                if (item.isDir) continue
                // A document id is UTF-8 text: a name that is not valid UTF-8
                // cannot be represented, so refuse instead of returning the
                // U+FFFD look-alike (review D2 residual).
                val model = item.model
                if (model != null && item.entry >= 0 && !model.nameIsUtf8(item.entry)) {
                    toast("${item.name}: the name is not valid UTF-8 and cannot be returned as a document")
                    return
                }
                resolveUri(item.pathBytes, item.kind)?.let {
                    uris.add(it)
                    mimes.add(mimeOfItem(item.nameBytes))
                    accepted.add(MimeMatch.matchesAny(mimeFilters, filterMimeOf(item.pathBytes, item.nameBytes)))
                    noteWrite(item.pathBytes, item.kind)
                }
            }
        }
        if (uris.isEmpty()) {
            toast(
                if (mode == MODE_TREE) getString(R.string.picker_blocked)
                else "This file cannot be returned as a document"
            )
            return
        }
        // Whatever ticked them: one file unless the caller allowed several,
        // and every file of a type the caller asked for.
        PickSelectRules.resultProblem(
            allowMultiple,
            accepted,
        )?.let {
            toast(it)
            return
        }
        val result = Intent()
        if (uris.size == 1) {
            result.data = uris[0]
        } else {
            val clip = ClipData(ClipDescription("", arrayOf(*mimeFilters)), ClipData.Item(uris[0]))
            for (i in 1 until uris.size) clip.addItem(ClipData.Item(uris[i]))
            result.clipData = clip
        }
        var flags = Intent.FLAG_GRANT_READ_URI_PERMISSION
        if (mode == MODE_OPEN) {
            // Stock grants WRITE even for read-only documents (study 04 §2.5),
            // and the grant stays persistable — but a place only gets WRITE when
            // its transport passed the write round-trip, the same answer the
            // tree grant and every provider refusal give.
            flags = flags or Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
            if (writable) flags = flags or Intent.FLAG_GRANT_WRITE_URI_PERMISSION
        }
        result.addFlags(flags)
        setResult(Activity.RESULT_OK, result)
        finish()
    }

    private fun mimeOfItem(nameBytes: ByteArray): String =
        dev.blazer.files.wire.MimeGuess.of(String(nameBytes, Charsets.UTF_8))

    private fun resolveUri(path: PathBytes, kind: Int): Uri? {
        val display = path.display
        // A network place's paths are remote strings: mapping one with the local
        // rules would produce a local `root:` id naming a different (usually
        // missing) file, so the row's own backend decides, not the path text
        // (review F2).  The id is relative to the place's provider root and is
        // refused above it, so a pick above the root returns nothing.
        if (kind == Core.KIND_NET) {
            val place = activeFragment().placeAt(path) ?: return null
            val docId = DocUri.netDocumentIdAt(place, path.bytes) ?: return null
            return DocumentsContract.buildDocumentUri(DocUri.authority(packageName), docId)
        }
        // The app's own data dir under every spelling (review F1).
        if (LocalDoc.isPrivateAppPath(this, display)) return null
        if (display.startsWith(HostRegistry.PREFIX)) {
            return HostSource.uriFor(HostRegistry.treeOf(display), display)
        }
        // The shared volume keeps the stock ExternalStorageProvider's URIs, so
        // grants other apps already persisted stay valid.
        if (DocUri.isPrimary(path.bytes)) return LocalDoc.documentUri(display)
        // Everything else is ours: a null here means the path is outside every
        // published root, and the caller is told instead of getting a URI that
        // would fail on open.
        val docId = DocUri.documentIdFor(Core.KIND_LOCAL, path.bytes) ?: return null
        return DocumentsContract.buildDocumentUri(DocUri.authority(packageName), docId)
    }

    // ------------------------------------------------------------------
    // tree result

    private fun pickTree() {
        val pane = activeFragment()
        if (pane.refuseNoFolder()) return
        val path = pane.currentPath()
        val reason = treeBlockedFor(path)
        if (reason != null) {
            toast(reason)
            return
        }
        // A tree grant carries write only where a write can be served: a place
        // whose transport passed its write round-trip offers it, an unverified
        // one is granted read-only — the same answer its root flag gives
        // (task 4 minor (d), settled by the task 6 gate).
        var writable = true
        val uri = if (pane.currentKind() == Core.KIND_NET) {
            // A place folder: our own provider's tree id, built from the place
            // (never from the path text, which may look local).
            val place = pane.placeAt(path)
            if (place == null) {
                toast(getString(R.string.picker_blocked))
                return
            }
            writable = NetworkGate.allows(place)
            DocUri.netTreeDocumentIdAt(place, path.bytes)?.let {
                DocumentsContract.buildTreeDocumentUri(DocUri.authority(packageName), it)
            }
        } else if (DocUri.isPrimary(path.bytes)) {
            LocalDoc.treeUri(path.display)
        } else {
            DocUri.treeDocumentIdFor(Core.KIND_LOCAL, path.bytes)?.let {
                DocumentsContract.buildTreeDocumentUri(DocUri.authority(packageName), it)
            }
        }
        if (uri == null) {
            toast(getString(R.string.picker_blocked))
            return
        }
        val result = Intent().apply {
            data = uri
            addFlags(
                Intent.FLAG_GRANT_READ_URI_PERMISSION or
                    Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION or
                    Intent.FLAG_GRANT_PREFIX_URI_PERMISSION
            )
            if (writable) addFlags(Intent.FLAG_GRANT_WRITE_URI_PERMISSION)
        }
        setResult(Activity.RESULT_OK, result)
        finish()
    }

    // ------------------------------------------------------------------
    // create result

    private fun createDocument() {
        val pane = activeFragment()
        if (pane.refuseNoFolder()) return
        if (pane.currentKind() == Core.KIND_NET) {
            // A place is read-only until the write path has run against a server
            // (task 6): its provider root advertises no create, so a URI handed
            // out here would fail on save.  Refused before the name is asked for
            // — the same message the failed create would have produced.
            val place = pane.currentPlace()
            if (place == null || !DocUri.netCreateAllowed(place)) {
                toast(getString(R.string.error_generic))
                return
            }
        }
        val input = EditText(this)
        val mime = mimeFilters.firstOrNull() ?: "application/octet-stream"
        input.setText(requestedTitle ?: defaultName(mime))
        input.setSingleLine(true)
        val dialog = AlertDialog.Builder(this)
            .setTitle(R.string.picker_title_save)
            .setView(input)
            .setPositiveButton(R.string.action_save, null)
            .setNegativeButton(R.string.action_cancel, null)
            .create()
        dialog.setOnShowListener {
            dialog.getButton(AlertDialog.BUTTON_POSITIVE).setOnClickListener {
                val name = input.text.toString().trim()
                if (name.isEmpty() || name.contains('/') || name == "." || name == "..") {
                    input.error = getString(R.string.error_generic)
                    return@setOnClickListener
                }
                dialog.dismiss()
                createNamed(name, mime)
            }
        }
        dialog.show()
    }

    private fun defaultName(mime: String): String {
        val ext = when {
            mime == "text/plain" -> "txt"
            mime.startsWith("image/") -> mime.substringAfter('/')
            mime == "application/pdf" -> "pdf"
            else -> "bin"
        }
        return "document.$ext"
    }

    private fun createNamed(name: String, mime: String) {
        val pane = activeFragment()
        if (pane.refuseNoFolder()) return
        val dir = pane.currentPath()
        // createDocument wants the *document* URI of the parent directory, not
        // the tree URI.
        val parent = if (pane.currentKind() == Core.KIND_NET) {
            // A place: the parent document id is `net<id>:<rel>` of the folder,
            // and only where the place's provider root advertises create (it does
            // not until task 6).  Without that flag the provider refuses the call,
            // so it is refused here before the call is made.
            val place = pane.currentPlace()
            val docId = place?.let { DocUri.netDocumentIdAt(it, dir.bytes) }
            if (place == null || docId == null || !DocUri.netCreateAllowed(place)) {
                toast(getString(R.string.error_generic))
                return
            }
            DocumentsContract.buildDocumentUri(DocUri.authority(packageName), docId)
        } else {
            // The pane's own backend decides where a create goes, never the path
            // text: a network place's remote path can look exactly like a local
            // one.
            val place = DocUri.createPlace(pane.currentKind(), dir.bytes) ?: run {
                toast(getString(R.string.error_generic))
                return
            }
            if (place.primaryVolume) {
                // The shared volume keeps the stock ExternalStorageProvider's
                // URIs, exactly as the open and tree results do, so grants other
                // apps already persisted stay valid.
                LocalDoc.documentUri(dir.display) ?: run {
                    toast(getString(R.string.error_generic))
                    return
                }
            } else {
                // Outside it only our own provider can create: Termux home, `/`,
                // `/data/local/tmp` (phase 3c).
                DocumentsContract.buildDocumentUri(DocUri.authority(packageName), place.documentId)
            }
        }
        val created = runCatching {
            DocumentsContract.createDocument(contentResolver, parent, mime, name)
        }.getOrNull()
        if (created == null) {
            toast(getString(R.string.error_generic))
            return
        }
        val result = Intent().apply {
            data = created
            addFlags(
                Intent.FLAG_GRANT_READ_URI_PERMISSION or
                    Intent.FLAG_GRANT_WRITE_URI_PERMISSION or
                    Intent.FLAG_GRANT_PERSISTABLE_URI_PERMISSION
            )
        }
        setResult(Activity.RESULT_OK, result)
        finish()
    }

    override fun cancelPick() {
        setResult(Activity.RESULT_CANCELED)
        finish()
    }

    companion object {
        private const val MODE_OPEN = 0
        private const val MODE_GET = 1
        private const val MODE_CREATE = 2
        private const val MODE_TREE = 3
    }
}
