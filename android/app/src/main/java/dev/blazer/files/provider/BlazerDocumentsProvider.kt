package dev.blazer.files.provider

import android.content.res.AssetFileDescriptor
import android.database.Cursor
import android.database.MatrixCursor
import android.graphics.Point
import android.os.CancellationSignal
import android.os.ParcelFileDescriptor
import android.provider.DocumentsContract.Document
import android.provider.DocumentsContract.Root
import android.provider.DocumentsProvider
import android.webkit.MimeTypeMap
import dev.blazer.files.logic.ImmichRules
import dev.blazer.files.logic.NetworkGate
import dev.blazer.files.logic.OpenRules
import dev.blazer.files.logic.OwnDataGuard
import dev.blazer.files.logic.PathRules
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.PlaceStore
import dev.blazer.files.logic.ThumbRules
import dev.blazer.files.Thumbnails
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import java.nio.file.Files
import java.nio.file.LinkOption


/**
 * Our own DocumentsProvider (plan `2026-11-29-documents-provider`, phases 1-3;
 * network roots in plan `2026-11-30-network-places`, task 3).
 *
 * The six fixed roots are published first: `sd` and `dl` are read with
 * `java.io.File` exactly as in phase 1; `termux`, `apps`, `root` and `tmp` are
 * served by the Rust core through `blazer-rootd` (uid 0) on the provider's own
 * native session ([ProviderIo]).  Then one row per network place: `net<id>`,
 * read from the place store on every `queryRoots`, with the place's label and
 * its own root (`/` for SFTP, `/<share>` for SMB).
 *
 * Read and write (phase 3b): files advertise `Document.FLAG_SUPPORTS_WRITE`
 * where a write can actually be served, and `openDocument` accepts all six
 * Android modes.  Local roots keep a real kernel fd with the matching mode;
 * root kinds get a seekable proxy fd whose callback serves both directions.
 *
 * Create / delete / rename / move (phase 3c): one directory can take new
 * children where create is implemented (`FLAG_DIR_SUPPORTS_CREATE`), every
 * writable root advertises `Root.FLAG_SUPPORTS_CREATE`, and a document is
 * deleted, renamed or moved only when that operation can actually be served.
 * Removal is single-node (a non-empty folder is refused, never walked) and a
 * move never crosses roots (that is a copy, a job-engine task).
 *
 * Network places (task 6 + final review): a place is **published** only when
 * its own transport has passed a live provider **read** round-trip, and
 * **writable** only when it has also passed the **write** round-trip
 * (`NetworkGate`).  An unread place has no root row here and no root id at
 * all, so a picker never offers it; a read place's write answer
 * decides its root flag, its documents' flags and the provider's own refusal of
 * a write/create/delete/rename/move, so a caller holding an older grant hears
 * the same rule as the flags.  The store is re-read before every place
 * document operation, so an edit is served from the next call on.
 *
 * A docId is decoded by [DocIds] and anything outside the published roots fails
 * with `FileNotFoundException`, so the default `DocumentsProvider` behaviour
 * cannot leak a root we did not intend to publish.  A place document's path is
 * relative to the place root and is only ever turned into a network location
 * (tag 3), never into a local path.
 */
class BlazerDocumentsProvider : DocumentsProvider() {

    /**
     * The places this provider has read from the store, by root id (`net<id>`),
     * and only those whose transport has passed a **read** round-trip
     * ([NetworkGate.publishes]): an unread place is not published at all, so its
     * root is not in `queryRoots` and its docIds do not decode here.
     *
     * Replaced by every [reloadPlaces], which [ensurePlaces] runs before **every**
     * place document operation: see there for why there is no once-per-process
     * cache.
     */
    @Volatile
    private var netPlaces: Map<String, Place> = emptyMap()

    override fun onCreate(): Boolean {
        // Cheap: the native session and the daemon extraction happen on the
        // first root operation, not in a provider create that may only serve a
        // `queryRoots`.
        context?.let { ProviderIo.attach(it) }
        return true
    }

    // ------------------------------------------------------------------ roots

    override fun queryRoots(projection: Array<out String>?): Cursor {
        // A picker refresh is also the moment a newly installed package may
        // appear (rebuild the label sweep) and a place may have been added or
        // removed in the pane (re-read the store).
        invalidateLabels()
        reloadPlaces()
        val cursor = MatrixCursor(projectedColumns(projection, ROOT_COLUMNS))
        for (root in DocIds.publishedRoots()) {
            val docId = rootDocId(root)
            // Local files only, and create inside the root only where it is
            // implemented (the `apps:` root lists packages).  A network place
            // answers from its own transport through [rootFlagsOf].
            val values = listOf(docId, docId, root.title, rootFlagsOf(root)) // ROOT_COLUMNS order
            cursor.addRow(projectRow(cursor.columnNames, ROOT_COLUMNS, values))
        }
        return cursor
    }

    /**
     * The flags of one published root row: the six fixed roots by kind, and a
     * place from **its own** transport gate (`NetworkGate.allows(place)`), so
     * two places of different protocols get two different answers.
     *
     * A place this provider has not read from the store fails closed rather than
     * claiming create for something it cannot serve.
     */
    private fun rootFlagsOf(root: DocIds.Root): Int {
        if (root.kind != DocIds.Kind.NETWORK) return DocumentOps.rootFlags(root.kind)
        val place = netPlaces[root.id] ?: return DocumentOps.rootFlags(root.kind, netWrites = false)
        // Immich: smart search on top of the place's own create answer.
        if (place.isImmich) return ImmichRules.rootFlags(NetworkGate.allows(place))
        return DocumentOps.rootFlags(root.kind, netWrites = NetworkGate.allows(place))
    }

    /**
     * Re-read the place store: publish `net<id>` roots to [DocIds] (which every
     * place docId decodes through) and remember this provider's own view of
     * each place.
     *
     * The place table is read here and nowhere else, so a place added or
     * removed in the pane appears on the next picker refresh and a docId of a
     * place that is gone stops decoding.
     */
    private fun reloadPlaces() {
        val app = context ?: return
        val places = PlaceStore.places(app)
        val byRoot = LinkedHashMap<String, Place>(places.size * 2)
        val roots = ArrayList<DocIds.Root>(places.size)
        for (place in places) {
            // Publication is the transport's read gate: a place no provider read
            // has faced is not offered anywhere (neither here nor in the picker,
            // which builds its rows from the same `DocUri.netRootRow`).
            if (!NetworkGate.publishes(place)) continue
            val rootId = DocIds.netRootId(place.id)
            // A store line cannot repeat an id, but a duplicate must not become
            // two roots for one place either.
            if (byRoot.containsKey(rootId)) continue
            byRoot[rootId] = place
            roots.add(DocIds.Root(rootId, place.label, DocIds.Kind.NETWORK, place.providerRootPath()))
        }
        netPlaces = byRoot
        DocIds.setNetworkRoots(roots)
    }

    private fun rootDocId(root: DocIds.Root): String = when (root.kind) {
        DocIds.Kind.SYNTHETIC -> DocIds.encodeApps(null, null)
        DocIds.Kind.NETWORK -> DocIds.encodeNet(
            DocIds.placeIdOf(root.id)
                ?: throw FileNotFoundException("not a network root: ${root.id}"),
            ByteArray(0),
        )
        DocIds.Kind.LOCAL, DocIds.Kind.SYSTEM_ROOT -> DocIds.encodePath(root.id, ByteArray(0))
    }

    // -------------------------------------------------------------- documents

    override fun queryDocument(documentId: String, projection: Array<out String>?): Cursor {
        val doc = published(documentId)
        val cursor = documentCursor(projection, 1)
        when (kindOf(doc)) {
            DocIds.Kind.LOCAL -> {
                val file = fileFor(doc)
                if (!file.exists()) throw FileNotFoundException("no document: $documentId")
                addDocumentRow(cursor, doc, file)
            }
            DocIds.Kind.SYNTHETIC -> {
                if (doc.pkg == null) {
                    // The synthetic root itself: a directory with no path.
                    addRow(cursor, doc, DocIds.displayName(doc), Document.MIME_TYPE_DIR, null, null)
                } else {
                    addStatRow(cursor, doc, rootLocation(doc))
                }
            }
            DocIds.Kind.SYSTEM_ROOT -> addStatRow(cursor, doc, rootLocation(doc))
            DocIds.Kind.NETWORK -> addStatRow(cursor, doc, netLocation(doc))
        }
        return cursor
    }

    /** One document of a core-served root: stat through the core, never `File`. */
    private fun addStatRow(cursor: MatrixCursor, doc: DocIds.Doc, location: ByteArray) {
        val result = ProviderIo.stat(location)
        val record = result.value
            ?: throw FileNotFoundException(
                "no document: ${DocIds.encode(doc)}${result.reason}${sessionNote(doc)}"
            )
        addRow(
            cursor,
            doc,
            displayNameOf(doc),
            if (record.isDir) Document.MIME_TYPE_DIR else mimeOfName(record.name),
            if (record.isDir) null else record.entry.size,
            record.entry.mtimeNs?.let { it / NANOS_PER_MILLI },
        )
    }

    override fun queryChildDocuments(
        parentDocumentId: String,
        projection: Array<out String>?,
        sortOrder: String?,
    ): Cursor {
        val parent = published(parentDocumentId)
        return when (kindOf(parent)) {
            DocIds.Kind.LOCAL -> childOfLocal(parent, projection)
            // `apps:` lists the packages; `apps:<pkg>` lists inside the package.
            DocIds.Kind.SYNTHETIC ->
                if (parent.pkg == null) {
                    appsChildren(projection)
                } else {
                    coreChildren(parent, rootLocation(parent), projection)
                }
            DocIds.Kind.SYSTEM_ROOT -> coreChildren(parent, rootLocation(parent), projection)
            DocIds.Kind.NETWORK -> coreChildren(parent, netLocation(parent), projection)
        }
    }

    /** Phase 1: `/storage/emulated/0` and `Download`, read with `java.io.File`. */
    private fun childOfLocal(parent: DocIds.Doc, projection: Array<out String>?): Cursor {
        val dir = fileFor(parent)
        if (!dir.isDirectory) {
            throw FileNotFoundException("not a directory: ${DocIds.encode(parent)}")
        }
        val rootPath = DocIds.root(parent.rootId)?.path
            ?: throw FileNotFoundException("not a path root: ${parent.rootId}")

        val children = try {
            dir.listFiles()
        } catch (e: SecurityException) {
            throw FileNotFoundException("cannot list: ${DocIds.encode(parent)}")
        } ?: throw FileNotFoundException("cannot list: ${DocIds.encode(parent)}")

        children.sortWith(CHILD_ORDER)

        val cursor = documentCursor(projection, children.size)
        for (child in children) {
            // The same containment rule openDocument applies: a symlink whose
            // target is outside the root is not listed, so its target's type,
            // size and mtime never leave the root either (review F3).
            if (canonicalInside(rootPath, child) == null) continue
            val name = child.name.toByteArray(Charsets.UTF_8)
            val rel = childRel(parent.rel, name)
            val encoded = try {
                DocIds.encodePath(parent.rootId, rel)
            } catch (e: IllegalArgumentException) {
                // A name the codec refuses cannot be published; skip it rather
                // than list a document id that would fail on open.
                continue
            }
            val doc = DocIds.decode(encoded).getOrNull() ?: continue
            addDocumentRow(cursor, doc, child)
        }
        return cursor
    }

    /**
     * Children of the `apps` root: the `/data/data` entries that look like a
     * package name, listed as uid 0 through [ProviderIo].
     *
     * Labels come from one [sweepLabels] call for the whole list (never a query
     * per child); the entry name is used for a package the sweep does not know.
     */
    private fun appsChildren(projection: Array<out String>?): Cursor {
        val listing = ProviderIo.list(DATA_DATA_LOCATION, SORT_NAME, false, true)
        val model = listing.value
            ?: throw FileNotFoundException(
                "cannot list: ${DocIds.encodeApps(null, null)}${listing.reason}${sessionNote()}"
            )
        val cursor = documentCursor(projection, model.positions)
        for (position in 0 until model.positions) {
            val index = model.entryIndexAt(position)
            if (index < 0 || !model.isDir(index)) continue
            val raw = model.nameBytes(index)
            // The package field of an apps docId is a UTF-8 string; a name that
            // does not round-trip cannot be addressed and is left out.
            val name = String(raw, Charsets.UTF_8)
            if (!name.toByteArray(Charsets.UTF_8).contentEquals(raw)) continue
            if (!PackageNames.looksLike(name)) continue
            val encoded = try {
                DocIds.encodeApps(name, null)
            } catch (e: IllegalArgumentException) {
                continue
            }
            val doc = DocIds.decode(encoded).getOrNull() ?: continue
            addRow(
                cursor,
                doc,
                displayNameOf(doc),
                Document.MIME_TYPE_DIR,
                null,
                model.mtimeNs(index)?.let { it / NANOS_PER_MILLI },
            )
        }
        return cursor
    }

    /** Children of a core-served directory, listed through the core. */
    private fun coreChildren(parent: DocIds.Doc, location: ByteArray, projection: Array<out String>?): Cursor {
        // An Immich folder keeps the server's order: newest first in the
        // timeline and albums, relevance in a search (the photo grid and any
        // other picker show it as served); everything else by name.
        val immich = netPlaceOrNull(parent)?.isImmich == true
        val listing = ProviderIo.list(location, if (immich) SORT_LISTED else SORT_NAME, false, true)
        val model = listing.value
            ?: throw FileNotFoundException(
                "cannot list: ${DocIds.encode(parent)}${listing.reason}${sessionNote(parent)}"
            )
        val cursor = documentCursor(projection, model.positions)
        for (position in 0 until model.positions) {
            val index = model.entryIndexAt(position)
            if (index < 0) continue
            val name = model.nameBytes(index)
            // A listing never contains a separator or a NUL, but a document id
            // must not be built from one if it ever did.
            if (name.isEmpty() || name.contains(SLASH) || name.contains(NUL)) continue
            val encoded = childDocId(parent, name) ?: continue
            val doc = DocIds.decode(encoded).getOrNull() ?: continue
            val isDir = model.isDir(index)
            addRow(
                cursor,
                doc,
                displayNameOf(doc),
                if (isDir) Document.MIME_TYPE_DIR else mimeOfName(model.name(index)),
                if (isDir) null else model.size(index),
                model.mtimeNs(index)?.let { it / NANOS_PER_MILLI },
            )
        }
        return cursor
    }

    override fun openDocument(
        documentId: String,
        mode: String,
        cancellationSignal: CancellationSignal?,
    ): ParcelFileDescriptor {
        val doc = published(documentId)
        // The six modes Android defines; anything else is a refusal, never the
        // nearest mode.  "w"/"wt" truncate, "rw" keeps the content, "wa"
        // appends, "rwt" truncates and reads.
        val open = OpenMode.parse(mode)
            ?: throw FileNotFoundException("unsupported mode: $mode")
        val kind = kindOf(doc)
        // Append lands at the end for local storage, the root daemon and SFTP
        // places.  SMB and Immich are refused before the fd (and before any
        // connection), like the core's own refusal.
        if (open.append) {
            DocumentOps.appendProblem(kind, netPlaceOrNull(doc)?.proto)
                ?.let { throw UnsupportedOperationException(it) }
        }
        return when (kind) {
            DocIds.Kind.LOCAL -> openLocal(doc, documentId, open)
            DocIds.Kind.SYNTHETIC -> {
                if (doc.pkg == null) throw FileNotFoundException("not a file: $documentId")
                requireNotOwnData(doc)
                openCore(doc, rootLocation(doc), open)
            }
            DocIds.Kind.SYSTEM_ROOT -> {
                requireNotOwnData(doc)
                openCore(doc, rootLocation(doc), open)
            }
            DocIds.Kind.NETWORK -> openCore(doc, netLocation(doc, write = open.write), open)
        }
    }

    /**
     * Phase 1: a real kernel fd for local storage, with the matching mode.
     *
     * `MODE_CREATE` is deliberately absent: the document must already exist, and
     * creating one is `createDocument` (phase 3c), never a side effect of an
     * fd that raced a deletion.
     */
    private fun openLocal(
        doc: DocIds.Doc,
        documentId: String,
        mode: OpenMode,
    ): ParcelFileDescriptor {
        val file = fileFor(doc)
        if (!file.exists()) throw FileNotFoundException("no document: $documentId")
        if (file.isDirectory) throw FileNotFoundException("not a file: $documentId")
        var flags = when {
            mode.read && mode.write -> ParcelFileDescriptor.MODE_READ_WRITE
            mode.write -> ParcelFileDescriptor.MODE_WRITE_ONLY
            else -> ParcelFileDescriptor.MODE_READ_ONLY
        }
        if (mode.truncate) flags = flags or ParcelFileDescriptor.MODE_TRUNCATE
        if (mode.append) flags = flags or ParcelFileDescriptor.MODE_APPEND
        return try {
            ParcelFileDescriptor.open(file, flags)
        } catch (e: FileNotFoundException) {
            throw e
        } catch (e: SecurityException) {
            throw FileNotFoundException("cannot open: $documentId")
        } catch (e: IOException) {
            throw FileNotFoundException("cannot open: $documentId")
        }
    }

    /**
     * A core-served file: one stat (a directory has no bytes to serve, and the
     * caller should hear that as `FileNotFoundException`, not as a failing fd),
     * then a seekable proxy fd over the core's document handle.
     */
    private fun openCore(doc: DocIds.Doc, location: ByteArray, mode: OpenMode): ParcelFileDescriptor {
        val stat = ProviderIo.stat(location)
        val record = stat.value
            ?: throw FileNotFoundException(
                "no document: ${DocIds.encode(doc)}${stat.reason}${sessionNote(doc)}"
            )
        if (record.isDir) throw FileNotFoundException("not a file: ${DocIds.encode(doc)}")
        return ProviderIo.open(location, mode)
    }

    /**
     * A thumbnail of a local image, video, audio file (its cover) or PDF (first
     * page), from the app's shared thumbnail cache ([Thumbnails]); rows that
     * have one advertise `Document.FLAG_SUPPORTS_THUMBNAIL`.  Root-daemon,
     * network and synthetic documents have none.
     */
    override fun openDocumentThumbnail(
        documentId: String,
        sizeHint: Point?,
        signal: CancellationSignal?,
    ): AssetFileDescriptor {
        val doc = published(documentId)
        netPlaceOrNull(doc)?.takeIf { it.isImmich }?.let { place ->
            return immichThumbnail(doc, place, sizeHint, signal)
        }
        if (kindOf(doc) != DocIds.Kind.LOCAL) throw FileNotFoundException("no thumbnail: $documentId")
        val file = fileFor(doc)
        if (!file.isFile) throw FileNotFoundException("no thumbnail: $documentId")
        val px = sizeHint?.let { maxOf(it.x, it.y) } ?: ThumbRules.SMALL
        val context = context ?: throw FileNotFoundException("provider not attached")
        val thumb = try {
            Thumbnails.diskThumb(context, file, mimeOf(file), px, signal)
        } catch (e: android.os.OperationCanceledException) {
            null
        } ?: throw FileNotFoundException("no thumbnail: $documentId")
        val fd = ParcelFileDescriptor.open(thumb, ParcelFileDescriptor.MODE_READ_ONLY)
        return AssetFileDescriptor(fd, 0, AssetFileDescriptor.UNKNOWN_LENGTH)
    }

    /**
     * An Immich asset's thumbnail: the server's own (small WebP, or the large
     * preview for a big [sizeHint]), kept in the shared thumbnail cache.
     */
    private fun immichThumbnail(
        doc: DocIds.Doc,
        place: Place,
        sizeHint: Point?,
        signal: CancellationSignal?,
    ): AssetFileDescriptor {
        val context = context ?: throw FileNotFoundException("provider not attached")
        val px = sizeHint?.let { maxOf(it.x, it.y) } ?: ThumbRules.SMALL
        val location = netLocation(doc)
        val stat = ProviderIo.stat(location).value
            ?: throw FileNotFoundException("no thumbnail: ${DocIds.encode(doc)}")
        val key = place.spec(0) + String(DocumentOps.netPathOf(place, doc.rel).bytes, Charsets.UTF_8)
        val file = Thumbnails.remoteDisk(
            context,
            key,
            stat.entry.size,
            (stat.entry.mtimeNs ?: 0L) / NANOS_PER_MILLI,
            px,
            signal,
        ) { large -> ProviderIo.immichThumb(location, large) }
            ?: throw FileNotFoundException("no thumbnail: ${DocIds.encode(doc)}")
        val fd = ParcelFileDescriptor.open(file, ParcelFileDescriptor.MODE_READ_ONLY)
        return AssetFileDescriptor(fd, 0, AssetFileDescriptor.UNKNOWN_LENGTH)
    }

    /**
     * Search in an Immich root: the place's `/Search/<query>` folder, which
     * the server fills with its smart (CLIP) search results.  Other roots do
     * not advertise search.
     */
    override fun querySearchDocuments(rootId: String, query: String, projection: Array<out String>?): Cursor {
        ensurePlaces()
        // Root ids are published as the root document's id (`net101:`).
        val key = DocIds.decode(rootId).getOrNull()?.rootId ?: rootId
        val place = netPlaces[key]?.takeIf { it.isImmich }
            ?: throw UnsupportedOperationException("search is not supported in $rootId")
        val path = ImmichRules.searchPath(query) ?: return documentCursor(projection, 0)
        val encoded = DocUri.netDocumentIdAt(place, path.toByteArray(Charsets.UTF_8))
            ?: throw FileNotFoundException("cannot address the search for '$query'")
        val folder = published(encoded)
        return coreChildren(folder, netLocation(folder), projection)
    }

    /**
     * The framework uses this when it hands out tree grants; it asks whether a
     * document is a descendant of the granted tree.  Delegate to the codec so
     * the answer is segment-aware (`x` is not the parent of `xy`) and fails
     * closed on anything we do not publish.
     */
    override fun isChildDocument(parentDocumentId: String, documentId: String): Boolean {
        // A tree grant can be asked before this process served `queryRoots`.
        ensurePlaces()
        val parent = DocIds.decode(parentDocumentId).getOrNull() ?: return false
        val child = DocIds.decode(documentId).getOrNull() ?: return false
        if (!isPublished(parent.rootId) || !isPublished(child.rootId)) return false
        return DocIds.isChild(parent, child)
    }

    // ------------------------------------------------- create / delete / rename

    /**
     * Create one document under [parentDocumentId] and return its id.
     *
     * `mimeType == MIME_TYPE_DIR` is the framework's "new folder" request and
     * becomes one `mkdir`; anything else is one empty file created
     * **exclusively**, so an existing name is refused instead of truncated.
     * Both are durable before this returns (the core's `finish`), because the
     * caller queries and opens the new id in a separate call.
     *
     * The name is one path segment (see [DocumentOps.nameProblem]); a name with
     * a separator, a NUL or a `.`/`..` step is refused rather than sanitised.
     * Nothing is chmod-ed or chown-ed here: for a root kind the daemon's
     * owner-inherit (a new file takes its folder's owner and label) is what
     * makes the file usable by whoever owns that folder.
     */
    override fun createDocument(
        parentDocumentId: String,
        mimeType: String,
        displayName: String,
    ): String {
        val parent = published(parentDocumentId)
        DocumentOps.nameProblem(displayName)?.let {
            throw FileNotFoundException("cannot create '$displayName': $it")
        }
        val directory = mimeType == Document.MIME_TYPE_DIR
        return when (kindOf(parent)) {
            // A place answers from its own transport gate: an SFTP place whose
            // round-trip passed takes a create, an SMB place that has not is
            // refused here (`netLocation(..., write = true)`), before the core.
            DocIds.Kind.NETWORK -> createThrough(parent, displayName, directory) {
                netLocation(it, write = true)
            }
            // `apps:` itself lists packages; it is not a folder to create in,
            // even though its children (packages) are.
            DocIds.Kind.SYNTHETIC -> {
                requireFolder(parent)
                requireNotOwnData(parent)
                createThrough(parent, displayName, directory) { rootLocation(it) }
            }
            DocIds.Kind.LOCAL -> createLocal(parent, displayName, directory)
            DocIds.Kind.SYSTEM_ROOT -> {
                requireNotOwnData(parent)
                createThrough(parent, displayName, directory) { rootLocation(it) }
            }
        }
    }

    /** Refuses the synthetic `apps:` node, which names a listing, not a folder. */
    private fun requireFolder(doc: DocIds.Doc) {
        if (doc.pkg == null && kindOf(doc) == DocIds.Kind.SYNTHETIC) {
            throw FileNotFoundException("not a folder: ${DocIds.encode(doc)}")
        }
    }

    /** Phase 1 storage: a real directory entry, `mkdir`/`O_EXCL` and nothing else. */
    private fun createLocal(parent: DocIds.Doc, name: String, directory: Boolean): String {
        val dir = fileFor(parent)
        if (!dir.isDirectory) {
            throw FileNotFoundException("not a directory: ${DocIds.encode(parent)}")
        }
        // `name` has no separator (checked by the caller); the canonical parent
        // is inside the root, so the child is too.
        val child = File(dir, name)
        if (present(child)) throw FileNotFoundException("already exists: $name")
        val created = try {
            if (directory) child.mkdir() else child.createNewFile()
        } catch (e: SecurityException) {
            false
        } catch (e: IOException) {
            // `createNewFile()` returns false only for EEXIST and throws for
            // every other errno: EACCES (a picker in `sd:` → `Android/data`,
            // which all-files access does not cover), ENAMETOOLONG (a name over
            // NAME_MAX; `nameProblem` has no length cap), ENOSPC.  This method's
            // contract is FileNotFoundException — a checked IOException would
            // cross the content-provider boundary undeclared (review 3c F1).
            false
        }
        if (!created) throw FileNotFoundException("cannot create '$name'")
        return childDocId(parent, name.toByteArray(Charsets.UTF_8))
            ?: throw FileNotFoundException("cannot address the new document '$name'")
    }

    /**
     * A core-served folder: one `mkdir`/exclusive create through the core.
     * [locationOf] is where the new child is served from — a root location, or
     * a network location for a place (which also registers the place).
     */
    private fun createThrough(
        parent: DocIds.Doc,
        name: String,
        directory: Boolean,
        locationOf: (DocIds.Doc) -> ByteArray,
    ): String {
        val encoded = childDocId(parent, name.toByteArray(Charsets.UTF_8))
            ?: throw FileNotFoundException("cannot address '$name' in ${DocIds.encode(parent)}")
        val child = DocIds.decode(encoded).getOrElse {
            throw FileNotFoundException("cannot address '$name' in ${DocIds.encode(parent)}")
        }
        val result = ProviderIo.create(locationOf(child), directory)
        if (!result.ok) {
            if (result.code == DocumentOps.CORE_EXISTS) {
                throw FileNotFoundException("already exists: $name")
            }
            throwRefused(result, "cannot create '$name' in ${DocIds.encode(parent)}", parent)
        }
        return encoded
    }

    /**
     * Delete one file, symlink or **empty** directory.
     *
     * A non-empty directory is `UnsupportedOperationException("folder is not
     * empty")` — never a recursive delete: a document provider has no conflict
     * question to ask, so a tree delete here would be unrecoverable.  A root
     * document (`termux:`, `apps:<pkg>`, `net1:`) is refused outright.
     */
    override fun deleteDocument(documentId: String) {
        val doc = published(documentId)
        DocumentOps.rootProblem(doc, "deleted")?.let { throw UnsupportedOperationException(it) }
        when (kindOf(doc)) {
            DocIds.Kind.NETWORK -> deleteThrough(doc, netLocation(doc, write = true))
            DocIds.Kind.LOCAL -> deleteLocal(doc)
            DocIds.Kind.SYSTEM_ROOT, DocIds.Kind.SYNTHETIC -> {
                requireNotOwnData(doc)
                deleteThrough(doc, rootLocation(doc))
            }
        }
    }

    private fun deleteLocal(doc: DocIds.Doc) {
        // The entry, not what a final symlink points at: the row is the link,
        // so deleting it must unlink the link and leave its target alone.
        val file = fileFor(doc, followFinalLink = false)
        if (!present(file)) throw FileNotFoundException("no document: ${DocIds.encode(doc)}")
        if (isDirectoryEntry(file)) {
            val children = try {
                file.listFiles()
            } catch (e: SecurityException) {
                null
            } ?: throw FileNotFoundException("cannot list: ${DocIds.encode(doc)}")
            if (children.isNotEmpty()) throw UnsupportedOperationException("folder is not empty")
        }
        val deleted = try {
            file.delete()
        } catch (e: SecurityException) {
            false
        }
        if (!deleted) throw FileNotFoundException("cannot delete: ${DocIds.encode(doc)}")
    }

    private fun deleteThrough(doc: DocIds.Doc, location: ByteArray) {
        val result = ProviderIo.remove(location)
        if (result.ok) return
        // The daemon's rmdir answer for a folder with entries: the only error
        // that must reach the caller as "not empty" rather than as a failure.
        if (result.code == DocumentOps.CORE_NOT_EMPTY) {
            throw UnsupportedOperationException("folder is not empty")
        }
        throwRefused(result, "cannot delete ${DocIds.encode(doc)}", doc)
    }

    /**
     * Rename one document inside its own folder and return the new id.
     *
     * The parent is preserved byte for byte, so this can never move the
     * document: a name with a separator is refused, not interpreted.  An
     * existing name is refused in both directions (the core's rename is
     * `no_replace`, the local path checks first), so a rename never replaces
     * another document.
     */
    override fun renameDocument(documentId: String, displayName: String): String {
        val source = published(documentId)
        DocumentOps.rootProblem(source, "renamed")?.let { throw UnsupportedOperationException(it) }
        DocumentOps.nameProblem(displayName)?.let {
            throw FileNotFoundException("cannot rename to '$displayName': $it")
        }
        // Renaming to the name it already has is not a rename.  DocumentsUI's
        // dialog sends exactly this when OK is pressed without editing the name,
        // and both branches would otherwise fail: the local one on `present(to)`
        // (that is the source itself) and the daemon one on `RENAME_NOREPLACE`.
        if (DocumentOps.isSameName(source, displayName)) return DocIds.encode(source)
        val target = DocumentOps.withName(source, displayName)
            ?: throw FileNotFoundException("cannot address '$displayName'")
        return when (kindOf(source)) {
            // A rename inside a place is a change on the server, so the
            // transport gate is asked here too (a target of a place is always
            // in the same place: `withName` keeps the `net<id>` root).
            DocIds.Kind.NETWORK -> moveThrough(source, target) { netLocation(it, write = true) }
            DocIds.Kind.LOCAL -> moveLocal(source, target)
            DocIds.Kind.SYSTEM_ROOT, DocIds.Kind.SYNTHETIC -> {
                requireNotOwnData(source)
                requireNotOwnData(target)
                moveThrough(source, target) { rootLocation(it) }
            }
        }
    }

    /**
     * Move one document to another folder of the **same** root.
     *
     * Only a same-root move is implemented: the core's rename refuses to cross
     * two backends (a network place, another root), and a cross-root move needs
     * a copy plus a delete — a job-engine task with progress and conflicts, not
     * something a provider call may do behind the caller's back.  A cross-root
     * request is therefore `UnsupportedOperationException`, never an implicit
     * copy.  [sourceParentDocumentId] has to name the folder the document is
     * really in, so a caller cannot move something it never listed.
     */
    override fun moveDocument(
        sourceDocumentId: String,
        sourceParentDocumentId: String,
        targetParentDocumentId: String,
    ): String {
        val source = published(sourceDocumentId)
        val fromParent = published(sourceParentDocumentId)
        val toParent = published(targetParentDocumentId)
        DocumentOps.rootProblem(source, "moved")?.let { throw UnsupportedOperationException(it) }
        if (!isInParent(source, fromParent)) {
            throw FileNotFoundException("no document in that folder: $sourceDocumentId")
        }
        if (source.rootId != toParent.rootId) {
            throw UnsupportedOperationException(
                "moving a document between two roots needs a copy and is not supported yet"
            )
        }
        requireFolder(toParent)
        val target = docUnder(toParent, DocumentOps.lastSegmentOf(source.rel))
            ?: throw FileNotFoundException(
                "cannot address '${DocIds.displayName(source)}' in ${DocIds.encode(toParent)}"
            )
        if (target.rel.contentEquals(source.rel)) return sourceDocumentId
        return when (kindOf(source)) {
            // A move inside a place changes the server, so the transport gate is
            // asked here too.  Both documents are in the same place: a
            // cross-root move was refused above.
            DocIds.Kind.NETWORK -> moveThrough(source, target) { netLocation(it, write = true) }
            DocIds.Kind.LOCAL -> moveLocal(source, target)
            DocIds.Kind.SYSTEM_ROOT, DocIds.Kind.SYNTHETIC -> {
                requireNotOwnData(source)
                requireNotOwnData(target)
                moveThrough(source, target) { rootLocation(it) }
            }
        }
    }

    /**
     * One local rename: `File.renameTo`, which is a rename and never a copy.
     *
     * `renameTo` is deliberate.  `Files.move` without `ATOMIC_MOVE` falls back
     * to copy + delete on `EXDEV`, which is exactly the implicit cross-filesystem
     * copy this provider must not do; a failed `renameTo` is reported instead.
     *
     * An existing destination is refused **unless it is the source itself**: a
     * case-only rename (`a.txt` → `A.txt`) on a case-insensitive volume resolves
     * both names to one entry, and refusing it would make the case change
     * impossible.  This mirrors `fs-local`'s own same-`(dev,ino)` escape for
     * `RENAME_NOREPLACE` (`local.rs`, W4).  On a case-sensitive volume the two
     * names are simply different files, so nothing changes there.
     */
    private fun moveLocal(source: DocIds.Doc, target: DocIds.Doc): String {
        val from = fileFor(source, followFinalLink = false)
        val to = fileFor(target, followFinalLink = false)
        if (!present(from)) throw FileNotFoundException("no document: ${DocIds.encode(source)}")
        val dir = to.parentFile
            ?: throw FileNotFoundException("cannot move to the root of a place")
        if (!dir.isDirectory) {
            throw FileNotFoundException("not a directory: ${DocIds.encode(target)}")
        }
        if (present(to) && !sameEntry(from, to)) {
            throw FileNotFoundException("already exists: ${DocIds.displayName(target)}")
        }
        val moved = try {
            from.renameTo(to)
        } catch (e: SecurityException) {
            false
        }
        if (!moved) {
            throw FileNotFoundException(
                "cannot move ${DocIds.encode(source)} to '${DocIds.displayName(target)}'"
            )
        }
        return DocIds.encode(target)
    }

    /**
     * One core-served rename through the core; a cross-backend move is typed.
     * [locationOf] resolves both documents — a root location, or a network
     * location for a place.
     */
    private fun moveThrough(
        source: DocIds.Doc,
        target: DocIds.Doc,
        locationOf: (DocIds.Doc) -> ByteArray,
    ): String {
        val result = ProviderIo.rename(locationOf(source), locationOf(target))
        if (result.ok) return DocIds.encode(target)
        if (result.code == DocumentOps.CORE_EXISTS) {
            throw FileNotFoundException("already exists: ${DocIds.displayName(target)}")
        }
        if (result.code == DocumentOps.CORE_CROSS_DEVICE) {
            throw UnsupportedOperationException(
                "moving a document between two filesystems needs a copy and is not supported yet"
            )
        }
        throwRefused(
            result,
            "cannot move ${DocIds.encode(source)} to '${DocIds.displayName(target)}'",
            source,
        )
    }

    /** True when [child] really sits directly inside [parent] of the same root. */
    private fun isInParent(child: DocIds.Doc, parent: DocIds.Doc): Boolean {
        if (child.rootId != parent.rootId || child.pkg != parent.pkg) return false
        val expected = DocumentOps.parentRelOf(child.rel) ?: return false
        return expected.contentEquals(parent.rel)
    }

    /** The canonical id of a child of [parent] named [name], or null. */
    private fun docUnder(parent: DocIds.Doc, name: ByteArray): DocIds.Doc? {
        val encoded = childDocId(parent, name) ?: return null
        return DocIds.decode(encoded).getOrNull()
    }

    /** True when both names are the same filesystem entry (a case-only rename). */
    private fun sameEntry(a: File, b: File): Boolean = try {
        Files.isSameFile(a.toPath(), b.toPath())
    } catch (e: Exception) {
        false
    }

    /** True when the entry exists, without following a final symlink. */
    private fun present(file: File): Boolean = try {
        Files.exists(file.toPath(), LinkOption.NOFOLLOW_LINKS)
    } catch (e: Exception) {
        file.exists()
    }

    /** True when the entry is a real directory (a symlink to one is not). */
    private fun isDirectoryEntry(file: File): Boolean = try {
        Files.isDirectory(file.toPath(), LinkOption.NOFOLLOW_LINKS)
    } catch (e: Exception) {
        file.isDirectory
    }

    // ------------------------------------------------------------------ names

    /** An application label for an apps package document, when one resolves. */
    private fun displayNameOf(doc: DocIds.Doc): String {
        val pkg = doc.pkg
        if (pkg != null && doc.rel.isEmpty()) appLabel(pkg)?.let { return it }
        return DocIds.displayName(doc)
    }

    /**
     * The label of an installed package, from one sweep of the package list.
     *
     * A cold `apps:` listing used to ask `PackageManager` once per package
     * (~400 binder calls).  Now the first listing after a `queryRoots` costs one
     * `getInstalledApplications(0)` call and the rest are map lookups; the map
     * is dropped on every `queryRoots`, so a package installed later shows its
     * label on the next picker refresh.  A package the sweep does not know falls
     * back to the entry name (see [displayNameOf]).
     */
    private fun appLabel(pkg: String): String? = labels()[pkg]

    /** The sweep, built once per invalidation.  Safe for concurrent binder calls. */
    private fun labels(): Map<String, String> {
        labelCache.cache?.let { return it }
        synchronized(labelCache) {
            labelCache.cache?.let { return it }
            val built = sweepLabels()
            labelCache.cache = built
            return built
        }
    }

    /** One binder call for the whole package list.  Empty on any refusal. */
    private fun sweepLabels(): Map<String, String> {
        val app = context ?: return emptyMap()
        val manager = app.packageManager
        return try {
            val infos = manager.getInstalledApplications(0)
            val out = HashMap<String, String>(infos.size * 2)
            for (info in infos) {
                out[info.packageName] = manager.getApplicationLabel(info).toString()
            }
            out
        } catch (e: Exception) {
            // A refused or wedged PackageManager must not break the listing:
            // every package then shows its entry name, as before.
            emptyMap()
        }
    }

    /** Drop the sweep so the next `apps:` query rebuilds it. */
    private fun invalidateLabels() {
        synchronized(labelCache) { labelCache.cache = null }
    }

    // ------------------------------------------------------------------ paths

    /**
     * Refuses a uid-0 document (`root:`, `termux:`, `tmp:`, `apps:`) that is,
     * or is inside, one of the app's own data dirs — whoever asks: Open,
     * Share, a picker result or a direct `content://` call.  First the path
     * text with every known alias folded ([PathRules.isPrivateAppPath]), then
     * the identity of every ancestor through the daemon ([OwnDataGuard]),
     * which also catches bind mounts no spelling list covers.  Listing is not
     * guarded; reading, writing, creating, renaming, moving and deleting are.
     */
    private fun requireNotOwnData(doc: DocIds.Doc) {
        val app = context ?: throw FileNotFoundException("the provider was not initialised")
        val path = absPathBytes(doc)
        val text = String(path, Charsets.UTF_8)
        val dirs = ownDataDirs(app)
        if (dirs.any { PathRules.isPrivateAppPath(text, it) }) {
            throw FileNotFoundException("not a document: ${DocIds.encode(doc)}")
        }
        val own = ownDataKeys(app)
        val verdict = OwnDataGuard.check(path, own) { prefix ->
            val record = ProviderIo.stat(PathBytes.rootLocationOf(PathBytes.of(prefix))).value
                ?: return@check null
            val e = record.entry
            if (e.keyA == 0L && e.keyB == 0L) null else OwnDataGuard.Key(e.keyA, e.keyB)
        }
        if (verdict != OwnDataGuard.Verdict.OUTSIDE) {
            throw FileNotFoundException("not a document: ${DocIds.encode(doc)}")
        }
    }

    /** Credential- and device-protected data dirs of this app. */
    private fun ownDataDirs(app: android.content.Context): List<String> {
        val out = ArrayList<String>(2)
        app.applicationInfo.dataDir?.let { out.add(it) }
        runCatching { app.createDeviceProtectedStorageContext().dataDir?.absolutePath }
            .getOrNull()?.let { out.add(it) }
        app.applicationInfo.deviceProtectedDataDir?.let { out.add(it) }
        return out.distinct()
    }

    /**
     * The (device, inode) keys of [ownDataDirs], stat-ed by the app itself
     * (following the `/data/user/0` link).  Kept once found: a data dir's
     * identity does not change while the process lives.
     */
    private fun ownDataKeys(app: android.content.Context): Set<OwnDataGuard.Key> {
        ownKeys?.let { return it }
        val keys = HashSet<OwnDataGuard.Key>()
        for (dir in ownDataDirs(app)) {
            // Every dir must be known, or the guard would pass the one it lacks.
            val st = try {
                android.system.Os.stat(dir)
            } catch (e: android.system.ErrnoException) {
                throw FileNotFoundException("the app's data dirs cannot be checked")
            }
            keys.addAll(OwnDataGuard.ownKeys(st.st_dev, st.st_ino))
        }
        if (keys.isEmpty()) throw FileNotFoundException("the app's data dirs cannot be checked")
        ownKeys = keys
        return keys
    }

    @Volatile
    private var ownKeys: Set<OwnDataGuard.Key>? = null

    /** Decode a docId and refuse anything outside the published roots. */
    private fun published(documentId: String): DocIds.Doc {
        // The network roots are only known once the store has been read, and a
        // provider process can be asked for a place document before any
        // `queryRoots` (a restored URI, a tree grant, a child query).
        ensurePlaces()
        val doc = DocIds.decode(documentId).getOrElse { error ->
            throw FileNotFoundException("bad document id: ${error.message}")
        }
        if (!isPublished(doc.rootId)) {
            throw FileNotFoundException("root not published: ${doc.rootId}")
        }
        return doc
    }

    /**
     * Re-read the place store before **every** place use.
     *
     * Not once per provider process: a place keeps its `net<id>` root when it is
     * edited, so a table read at the first call would go on serving the old
     * authority — the registration cache matches on `(spec, hasSecret)`, so the
     * bridge would keep the old session — and an id that was removed and later
     * reused would pair the **old** authority with the **new** place's secret.
     * A store read is one cached `SharedPreferences` lookup and a handful of
     * lines, and it is what makes "the provider serves what the store says now"
     * true without restarting a process.
     */
    private fun ensurePlaces() {
        reloadPlaces()
    }

    /** True for the six fixed roots and for a place the store currently lists. */
    private fun isPublished(rootId: String): Boolean =
        rootId in FIXED_ROOTS || netPlaces.containsKey(rootId)

    /**
     * The bridge location of a network document, with its place registered on
     * this provider's own session first.
     *
     * The provider serves the place's **first** host.  The pane's fallback (the
     * numeric address) is its own session, and the bridge looks credentials up
     * by root spec, so a location and its registration must name the same host:
     * a place that only answers on the second address lists here as failing
     * rather than silently listing something else.
     *
     * [write] is true for every call that will change the document (a write
     * mode, create, delete, rename, move): the transport gate is checked first,
     * so a caller that kept a grant from before the gate closed — or that
     * ignores the flags — is refused here instead of being allowed to write
     * through a transport whose round-trip has not passed.
     */
    private fun netLocation(doc: DocIds.Doc, write: Boolean = false): ByteArray {
        val place = netPlace(doc)
        if (write) requireNetWrites(place)
        val app = context ?: throw FileNotFoundException("the provider was not initialised")
        val ensured = ProviderIo.ensureNetPlace(place, place.spec(0), PlaceStore.secret(app, place.id))
        if (ensured.value == null) {
            throw FileNotFoundException("the place is not available: ${place.label}${ensured.reason}")
        }
        val location = DocumentOps.netLocationOf(place, doc.rel)
        // A change must not be the call that discovers a dead session: `fs-net`
        // retries an idempotent stat and not a write, so revive the session here
        // (ProviderIo.warm's doc comment has the device finding).
        if (write) ProviderIo.warm(location)
        return location
    }

    /** The place a network document belongs to, or "not published". */
    private fun netPlace(doc: DocIds.Doc): Place =
        netPlaces[doc.rootId] ?: throw FileNotFoundException("root not published: ${doc.rootId}")

    /** The place a document belongs to, or `null` when it is not a network one. */
    private fun netPlaceOrNull(doc: DocIds.Doc): Place? =
        if (DocIds.root(doc.rootId)?.kind == DocIds.Kind.NETWORK) netPlaces[doc.rootId] else null

    /**
     * Refuse a change on a place whose transport has not passed its provider
     * round-trip (task 6).
     *
     * The published flags already say so, but a document provider's flags are
     * advice: a caller may hold a persisted grant from before the gate closed,
     * or simply ignore them.  The refusal is the same class the core used to
     * raise for every place, so a caller's handling does not change.
     */
    private fun requireNetWrites(place: Place) {
        if (!NetworkGate.allows(place)) {
            throw UnsupportedOperationException(
                "this network place is read-only: its ${place.proto} write path has not passed a provider round-trip"
            )
        }
    }

    /**
     * Throw for one refused core operation.  `NotSupported` is the core's "this
     * backend cannot serve that operation" — a place never answers it any more
     * (the transport gate refuses first, in [requireNetWrites]), so it reaches
     * the caller as "not supported" with the same class it always had;
     * everything else is "not found" for them.  [doc] picks the session note, so
     * a place never blames the root daemon.
     */
    private fun throwRefused(
        result: ProviderIo.OpResult,
        message: String,
        doc: DocIds.Doc,
    ): Nothing {
        if (result.code == DocumentOps.CORE_NOT_SUPPORTED) {
            throw UnsupportedOperationException("this operation is not supported for that document")
        }
        throw FileNotFoundException("$message${result.reason}${sessionNote(doc)}")
    }

    /**
     * A note for a root-kind failure when this provider's own session never came
     * up.  [ProviderIo.isConfigured] answers for *this* provider context, not
     * for the pane's ([dev.blazer.files.ui.RootSupport.isConfigured]).
     */
    private fun sessionNote(): String =
        if (ProviderIo.isConfigured()) "" else " (the provider's root session is not configured)"

    /**
     * The session note for a failure on [doc]: a place is served without the
     * root daemon ([ProviderIo]), so its failures never blame that session —
     * otherwise every unreachable place would read as a rootd problem.
     */
    private fun sessionNote(doc: DocIds.Doc): String =
        if (DocIds.root(doc.rootId)?.kind == DocIds.Kind.NETWORK) "" else sessionNote()

    private fun kindOf(doc: DocIds.Doc): DocIds.Kind =
        DocIds.root(doc.rootId)?.kind
            ?: throw FileNotFoundException("unknown root: ${doc.rootId}")

    /**
     * The absolute path bytes a document names, without touching the filesystem.
     * `apps:<pkg>[:<rel>]` maps to `/data/data/<pkg>[/<rel>]`.
     */
    private fun absPathBytes(doc: DocIds.Doc): ByteArray {
        val root = DocIds.root(doc.rootId)
            ?: throw FileNotFoundException("unknown root: ${doc.rootId}")
        return when (root.kind) {
            DocIds.Kind.SYNTHETIC -> {
                val pkg = doc.pkg ?: throw FileNotFoundException("the apps root has no path")
                val base = DATA_DATA_PREFIX + pkg.toByteArray(Charsets.UTF_8)
                if (doc.rel.isEmpty()) base else joinPath(base, doc.rel)
            }
            DocIds.Kind.NETWORK -> throw FileNotFoundException("not a path root: ${doc.rootId}")
            DocIds.Kind.LOCAL, DocIds.Kind.SYSTEM_ROOT -> {
                val path = root.path
                    ?: throw FileNotFoundException("not a path root: ${doc.rootId}")
                val base = path.toByteArray(Charsets.UTF_8)
                if (doc.rel.isEmpty()) base else joinPath(base, doc.rel)
            }
        }
    }

    /** The bridge location of a fixed-root document: tag 2 plus the path bytes. */
    private fun rootLocation(doc: DocIds.Doc): ByteArray =
        PathBytes.rootLocationOf(PathBytes.of(absPathBytes(doc)))

    /** The canonical id of a child named [name], or null when the codec refuses. */
    private fun childDocId(parent: DocIds.Doc, name: ByteArray): String? = try {
        val pkg = parent.pkg
        when {
            pkg != null -> DocIds.encodeApps(pkg, childRel(parent.rel, name))
            kindOf(parent) == DocIds.Kind.SYNTHETIC ->
                DocIds.encodeApps(String(name, Charsets.UTF_8), null)
            kindOf(parent) == DocIds.Kind.NETWORK -> {
                val placeId = DocIds.placeIdOf(parent.rootId)
                if (placeId == null) null else DocIds.encodeNet(placeId, childRel(parent.rel, name))
            }
            else -> DocIds.encodePath(parent.rootId, childRel(parent.rel, name))
        }
    } catch (e: IllegalArgumentException) {
        null
    }

    /**
     * Root path + relative bytes as a [File].
     *
     * Phase 1 limitation: `java.io.File` takes a String and Android encodes it
     * back to bytes as (modified) UTF-8, so a name with invalid UTF-8 bytes
     * cannot be addressed and ISO-8859-1 is *not* reversible there.  Such a
     * name fails closed instead of silently resolving to a different file.
     *
     * The result is checked to stay inside the root, so a symlink cannot be
     * used to read outside it.  [followFinalLink] decides what the returned
     * [File] is for: `true` (reading, creating inside) resolves the final
     * symlink, so a link inside the root is served like `ls -L`; `false`
     * (deleting, renaming) keeps the entry, so the link itself is what is
     * deleted or renamed and its target is never touched.
     */
    private fun fileFor(doc: DocIds.Doc, followFinalLink: Boolean = true): File {
        val root = DocIds.root(doc.rootId)
        // A place's root is a path *on the server*: it must never become a
        // `File` on this device.
        if (root == null || root.kind == DocIds.Kind.NETWORK || root.path == null) {
            throw FileNotFoundException("not a path root: ${doc.rootId}")
        }
        val base = root.path
        val baseBytes = base.toByteArray(Charsets.UTF_8)
        val pathBytes = if (doc.rel.isEmpty()) baseBytes else joinPath(baseBytes, doc.rel)
        val name = String(pathBytes, Charsets.UTF_8)
        if (!name.toByteArray(Charsets.UTF_8).contentEquals(pathBytes)) {
            throw FileNotFoundException("name is not valid UTF-8 (phase 1 cannot address it)")
        }
        val entry = File(name)
        val inside = canonicalInside(base, entry)
            ?: throw FileNotFoundException("outside the root: $doc")
        return if (followFinalLink) inside else entry
    }

    /**
     * Canonical form of [file] when it is [rootPath] itself or below it, or
     * `null` when it escapes the root (or cannot be canonicalised).
     *
     * The single containment rule, shared by opening a document and listing a
     * directory: a symlink may not take a caller outside its root, and the
     * listing must not report the type/size/mtime of an out-of-root target it
     * would then refuse to open.  A symlink whose target is *inside* the root
     * is served like `ls -L`: the target's metadata, under the link's name.
     */
    private fun canonicalInside(rootPath: String, file: File): File? {
        val base = try {
            File(rootPath).canonicalFile
        } catch (e: IOException) {
            return null
        }
        val canonical = try {
            file.canonicalFile
        } catch (e: IOException) {
            return null
        }
        val inside = base.path == "/" ||
            canonical.path == base.path ||
            canonical.path.startsWith(base.path + File.separator)
        return if (inside) canonical else null
    }

    /** `<base>` or `<base>/<rel>`; `base` is `/` at most once. */
    private fun joinPath(base: ByteArray, rel: ByteArray): ByteArray {
        val needsSlash = base.isNotEmpty() && base[base.size - 1] != SLASH
        val out = ByteArray(base.size + (if (needsSlash) 1 else 0) + rel.size)
        System.arraycopy(base, 0, out, 0, base.size)
        var at = base.size
        if (needsSlash) out[at++] = SLASH
        System.arraycopy(rel, 0, out, at, rel.size)
        return out
    }

    /** `parentRel` + `/` + `name`, or just `name` below the root. */
    private fun childRel(parentRel: ByteArray, name: ByteArray): ByteArray {
        if (parentRel.isEmpty()) return name
        val out = ByteArray(parentRel.size + 1 + name.size)
        System.arraycopy(parentRel, 0, out, 0, parentRel.size)
        out[parentRel.size] = SLASH
        System.arraycopy(name, 0, out, parentRel.size + 1, name.size)
        return out
    }

    // ----------------------------------------------------------------- column

    private fun addDocumentRow(cursor: MatrixCursor, doc: DocIds.Doc, file: File) {
        // Named arguments: `mtimeMs` and `size` are both `Long?`, and a
        // positional swap would compile and silently mis-fill two columns.
        addRow(
            cursor = cursor,
            doc = doc,
            displayName = DocIds.displayName(doc),
            mime = mimeOf(file),
            mtimeMs = file.lastModified(),
            size = if (file.isDirectory) null else file.length(),
        )
    }

    /**
     * One document row.  [Document.COLUMN_SIZE] is set for files only, and
     * [Document.COLUMN_LAST_MODIFIED] only when the backend knows a time.
     * Flags come from [DocumentOps.documentFlags]: write, create, delete and
     * rename only where the operation can actually be served — for a network
     * place that is its **own** transport's gate answer
     * (`NetworkGate.allows(place)`), so an SFTP place that passed its
     * round-trip is writable while an SMB place that has not advertises nothing
     * — and no `FLAG_SUPPORTS_MOVE` while a cross-root move is refused.
     */
    private fun addRow(
        cursor: MatrixCursor,
        doc: DocIds.Doc,
        displayName: String,
        mime: String,
        size: Long?,
        mtimeMs: Long?,
    ) {
        // The six values come in DOCUMENT_COLUMNS order (see documentRowValues)
        // and are laid out for the cursor's own columns by [projectRow].
        // Named arguments on purpose: `mtimeMs` and `size` are both `Long?`, and
        // swapping them would compile and silently mis-fill two columns.
        val kind = kindOf(doc)
        val place = netPlaceOrNull(doc)
        val netWrites = place?.let { NetworkGate.allows(it) } == true
        if (place != null && place.isImmich) {
            // Immich: thumbnails on files, uploads/albums into folders; never a
            // change to what is on the server.
            val path = String(DocumentOps.netPathOf(place, doc.rel).bytes, Charsets.UTF_8)
            val values = documentRowValues(
                documentId = DocIds.encode(doc),
                displayName = displayName,
                mime = mime,
                mtimeMs = mtimeMs,
                size = size,
                flags = ImmichRules.documentFlags(mime == Document.MIME_TYPE_DIR, path, netWrites),
            )
            cursor.addRow(projectRow(cursor.columnNames, DOCUMENT_COLUMNS, values))
            return
        }
        val values = documentRowValues(
            documentId = DocIds.encode(doc),
            displayName = displayName,
            mime = mime,
            mtimeMs = mtimeMs,
            size = size,
            flags = DocumentOps.documentFlags(
                kind = kind,
                isDirectory = mime == Document.MIME_TYPE_DIR,
                isRoot = doc.rel.isEmpty(),
                canCreate = DocumentOps.canCreateIn(
                    kind,
                    hasPath = doc.pkg != null || kind != DocIds.Kind.SYNTHETIC,
                    netWrites = netWrites,
                ),
                netWrites = netWrites,
            ) or DocumentOps.thumbnailFlag(kind, mime),
        )
        cursor.addRow(projectRow(cursor.columnNames, DOCUMENT_COLUMNS, values))
    }

    /**
     * The cursor every document query (one document, children, search) answers
     * with: the caller's projection, or [DOCUMENT_COLUMNS] when it gave none.
     */
    private fun documentCursor(projection: Array<out String>?, rows: Int): MatrixCursor =
        MatrixCursor(projectedColumns(projection, DOCUMENT_COLUMNS), rows)

    private fun mimeOf(file: File): String =
        if (file.isDirectory) Document.MIME_TYPE_DIR else mimeOfName(file.name)

    /** One rule with the pane's Open / Share (`OpenRules.mimeOf`). */
    private fun mimeOfName(name: String): String = providerMimeOf(name)

    /**
     * The label sweep: `packageName -> label`, one binder call, rebuilt after
     * every `queryRoots`.  Guarded by its own monitor (binder threads).
     */
    private class LabelCache {
        var cache: Map<String, String>? = null
    }

    private val labelCache = LabelCache()

    private companion object {
        /** The six local roots, published first; network places follow them. */
        val FIXED_ROOTS = listOf("sd", "dl", "termux", "apps", "root", "tmp")

        val DATA_DATA_PREFIX = "/data/data/".toByteArray(Charsets.UTF_8)

        /** `apps` children are listed from here. */
        val DATA_DATA_LOCATION: ByteArray = PathBytes.rootLocationOf(PathBytes.of("/data/data"))

        val ROOT_COLUMNS = arrayOf(
            Root.COLUMN_ROOT_ID,
            Root.COLUMN_DOCUMENT_ID,
            Root.COLUMN_TITLE,
            Root.COLUMN_FLAGS,
        )

        val DOCUMENT_COLUMNS = arrayOf(
            Document.COLUMN_DOCUMENT_ID,
            Document.COLUMN_DISPLAY_NAME,
            Document.COLUMN_MIME_TYPE,
            Document.COLUMN_FLAGS,
            Document.COLUMN_LAST_MODIFIED,
            Document.COLUMN_SIZE,
        )

        const val OCTET_STREAM = OpenRules.OCTET_STREAM

        const val SORT_NAME = 0
        /** The backend's own order (`rust-jni` sort key 4). */
        const val SORT_LISTED = 4
        const val NANOS_PER_MILLI = 1_000_000L

        val SLASH: Byte = '/'.code.toByte()
        val NUL: Byte = 0

        /** Directories first, then byte-wise name order; hidden files included. */
        val CHILD_ORDER: Comparator<File> = Comparator { a, b ->
            val aDir = a.isDirectory
            val bDir = b.isDirectory
            if (aDir != bDir) {
                if (aDir) -1 else 1
            } else {
                compareBytes(
                    a.name.toByteArray(Charsets.UTF_8),
                    b.name.toByteArray(Charsets.UTF_8),
                )
            }
        }

        fun compareBytes(a: ByteArray, b: ByteArray): Int {
            val n = minOf(a.size, b.size)
            for (i in 0 until n) {
                val x = a[i].toInt() and 0xFF
                val y = b[i].toInt() and 0xFF
                if (x != y) return x - y
            }
            return a.size - b.size
        }
    }
}

/**
 * The six values of one document row, in [BlazerDocumentsProvider.DOCUMENT_COLUMNS]
 * order, with unknown values kept as `null` in their own slot.
 *
 * The provider lays these out for the caller's projection with [projectRow].
 * `MatrixCursor` rows are positional: `RowBuilder.add(Object)` appends to the
 * next slot, so a skipped value shifts every later one.  Building the row as a
 * fixed-length list makes that impossible — omitting `COLUMN_LAST_MODIFIED`
 * used to put the size in the date column (and leave the size 0).  Pure Kotlin
 * on purpose: no Android type is touched, so the host test can pin the layout.
 *
 * [flags] is the capability word: what the document can actually do through the
 * provider (`DocumentOps.documentFlags`), 0 where nothing is implemented.
 */
internal fun documentRowValues(
    documentId: String,
    displayName: String,
    mime: String,
    mtimeMs: Long?,
    size: Long?,
    flags: Int,
): List<Any?> = listOf(
    documentId, // COLUMN_DOCUMENT_ID
    displayName, // COLUMN_DISPLAY_NAME
    mime, // COLUMN_MIME_TYPE
    flags, // COLUMN_FLAGS: only what can actually be served
    mtimeMs, // COLUMN_LAST_MODIFIED (null = unknown)
    size, // COLUMN_SIZE (null for directories / unknown)
)

/**
 * The columns a query answers with: exactly the caller's [projection], in its
 * order, or [defaults] when it passed none.  The projection is honoured because
 * AndroidX `DocumentFile` asks for one column at a time and reads column 0.
 */
internal fun projectedColumns(projection: Array<out String>?, defaults: Array<String>): Array<String> =
    projection?.let { arrayOf(*it) } ?: defaults

/**
 * One row of [values] (given in [defaults] order) laid out for [columns]: each
 * column gets the value of the default column with its name, and a column the
 * provider does not fill gets `null`.
 */
internal fun projectRow(columns: Array<String>, defaults: Array<String>, values: List<Any?>): Array<Any?> {
    require(values.size == defaults.size) { "one value per default column" }
    return Array(columns.size) { i ->
        val slot = defaults.indexOf(columns[i])
        if (slot < 0) null else values[slot]
    }
}

/**
 * The MIME type our provider reports for a file name; the pane's Open and
 * Share put the same type on their intents.
 */
fun providerMimeOf(name: String): String =
    OpenRules.mimeOf(name) { MimeTypeMap.getSingleton().getMimeTypeFromExtension(it) }
