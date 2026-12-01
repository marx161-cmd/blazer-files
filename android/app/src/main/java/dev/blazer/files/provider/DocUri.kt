package dev.blazer.files.provider

import dev.blazer.files.host.HostRegistry
import dev.blazer.files.logic.GateAnswers
import dev.blazer.files.logic.NetworkGate
import dev.blazer.files.logic.PathRules
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.Proto

/**
 * The picker side of our own DocumentsProvider (plan
 * `2026-11-29-documents-provider`, phase 2b).
 *
 * `PickActivity` used to hand out `com.android.externalstorage.documents` URIs
 * only, so nothing outside `/storage/emulated/0` could be returned to a caller.
 * This maps a picker path to a document id of [DocIds] (the provider's own
 * codec) and back, so the picker can build
 * `content://<applicationId>.doc/document/<docId>` for every published root.
 *
 * Pure Kotlin on purpose: no Android type is touched, so the host test pins the
 * mapping without Robolectric.  The provider's trust boundary stays in
 * [DocIds]; this file only decides *which* root a path belongs to.
 *
 * The primary shared volume is deliberately **not** mapped here: the picker
 * keeps returning `externalstorage` URIs for it ([isPrimary]), because grants
 * taken with those URIs are already persisted by other apps.
 *
 * Network places (plan `2026-11-30-network-places`, task 4): a place is a
 * `net<id>` root of the same provider.  A picker path *on the server* is turned
 * into a document id relative to the place's root ([netDocumentIdAt]), refused
 * above it, and back into a path for `EXTRA_INITIAL_URI` ([netPathOf]).  Nothing
 * here guesses a place from path text: the pane names it.
 */
object DocUri {

    // Core's location kinds, duplicated as `const` so this file has no Android
    // imports (Core owns a Looper and cannot be initialised on the host).
    // `DocUriTest` pins both numbers against `Core.KIND_LOCAL`/`Core.KIND_ROOT`.
    const val KIND_LOCAL = 0
    const val KIND_ROOT = 2

    private const val SLASH: Byte = '/'.code.toByte()

    private val PRIMARY = "/storage/emulated/0".toByteArray(Charsets.UTF_8)

    /**
     * The picker's pseudo-tree for SAF/`content://` sources (`/__host/<id>/…`).
     * It is not a filesystem path, so a mapping to `root:` would name a file
     * that cannot exist.  The picker resolves those through their own provider
     * before asking this file; this is the second belt.
     */
    private val HOST = HostRegistry.PREFIX.trimEnd('/').toByteArray(Charsets.UTF_8)

    /** The authority of our DocumentsProvider, as the manifest declares it. */
    fun authority(applicationId: String): String = "$applicationId.doc"

    /**
     * The document id a document URI of ours carries for [path], or `null`
     * when the path is not ours (a host tree, a network place, a relative or
     * escaping path, or one outside every published root).
     *
     * [kind] is a `Core` location kind: only [KIND_LOCAL] and [KIND_ROOT]
     * carry paths that the provider serves.
     */
    fun documentIdFor(kind: Int, path: ByteArray): String? {
        if (kind != KIND_LOCAL && kind != KIND_ROOT) return null
        // Same canonicalisation the pane and the provider use: rejects a
        // relative path, a `.`/`..` segment and a NUL, and collapses `//`.
        val canonical = PathRules.canonicalizeBytes(path) ?: return null
        if (isHostPath(canonical)) return null
        val root = longestRoot(canonical) ?: return null
        val rootPath = root.path ?: return null
        val rel = relativeTo(rootPath.toByteArray(Charsets.UTF_8), canonical) ?: return null
        return try {
            DocIds.encodePath(root.id, rel)
        } catch (e: IllegalArgumentException) {
            // A relative path the codec refuses cannot be published.
            null
        }
    }

    /**
     * The document id for a tree grant of [path].  The provider publishes the
     * same id form for a directory as for a file, so this is [documentIdFor]
     * — kept separate because the two answers may diverge (a tree may later
     * need its own grant shape).
     */
    fun treeDocumentIdFor(kind: Int, path: ByteArray): String? = documentIdFor(kind, path)

    /**
     * The document id of [rel] inside the network place [place], or `null` when
     * the place's root is not published or [rel] is not addressable.
     *
     * [rel] is **relative to the place root** (`providerRootPath()`), never to
     * the place's start folder and never an absolute path: a place document's
     * id is decoded inside the place, so this is the only form the provider
     * accepts back.  The root document itself is the empty [rel].
     *
     * Deliberately separate from [documentIdFor]: that one maps a *local* path
     * to a root by longest prefix, and a remote path may look exactly like a
     * local one.  The caller names the place, so nothing is guessed from text.
     */
    fun netDocumentIdFor(place: Place, rel: ByteArray): String? = try {
        DocIds.encodeNet(place.id, rel)
    } catch (e: IllegalArgumentException) {
        // A place the provider has not published (the store was not read yet)
        // or a relative path the codec refuses: both must not be handed out.
        null
    }

    /**
     * The provider root of [place] as path bytes, or `null` when the place has
     * none a pick can be built against.
     *
     * SFTP reaches the whole server (`/`).  SMB cannot list a server root, so its
     * root is the named share; a place whose share did not parse has no root and
     * is neither offered in the picker nor mapped to an id.
     */
    fun netRootPathOf(place: Place): ByteArray? {
        val root = place.providerRootPath()
        if (!root.startsWith("/")) return null
        if (place.proto == Proto.SMB && root.trim('/').isEmpty()) return null
        return PathRules.canonicalizeBytes(root.toByteArray(Charsets.UTF_8))
    }

    /**
     * The document id of the network location [path] inside [place], or `null`
     * when [path] is above the place's provider root.
     *
     * [path] is the pane's path **on the server**, so a pick above the root (the
     * server root of an SMB place, a sibling share) is refused rather than
     * clamped.  Deliberately not [documentIdFor]: that maps a local path to a
     * root by longest prefix, and a remote path may look exactly like a local
     * one — the phase-2b F2 bug in network form.
     */
    fun netDocumentIdAt(place: Place, path: ByteArray): String? {
        val root = netRootPathOf(place) ?: return null
        val canonical = PathRules.canonicalizeBytes(path) ?: return null
        val rel = relativeTo(root, canonical) ?: return null
        return netDocumentIdFor(place, rel)
    }

    /**
     * The tree id of a picker folder inside [place].  One id form serves a
     * document and a tree (as for the local roots, [treeDocumentIdFor]);
     * `PickActivity.treeBlockedFor` asks this, so a tree above the place root is
     * refused by the same rule that refuses a document there.
     */
    fun netTreeDocumentIdAt(place: Place, path: ByteArray): String? = netDocumentIdAt(place, path)

    /**
     * The place that owns [path] among [places], or `null` when none contains
     * it — the pane's "which place is this folder in?".
     *
     * The longest provider root wins: an SMB share (`/ddrxt4`) beats an SFTP
     * place rooted at `/`.  On an equal root every SFTP place is rooted at `/`,
     * so the place whose [Place.panePath] is a prefix of [path] wins (a second
     * place added for `/srv/media` owns its own folders), and a deeper start
     * folder beats a shallower one.  Otherwise the first place in [places] stays,
     * so adding a place can never take a folder another one already owned.
     *
     * Deliberately returns `null` rather than "some place": attaching a folder
     * to the wrong place hands out a valid id for another server's file.
     */
    fun netPlaceContaining(places: List<Place>, path: ByteArray): Place? {
        val canonical = PathRules.canonicalizeBytes(path) ?: return null
        var best: Place? = null
        var bestRoot = -1
        var bestStart = -1
        for (place in places) {
            val root = netRootPathOf(place) ?: continue
            if (!isPrefix(root, canonical)) continue
            val startPath = PathRules.canonicalizeBytes(
                place.panePath().toByteArray(Charsets.UTF_8)
            )
            val start = if (startPath != null && isPrefix(startPath, canonical)) {
                startPath.size
            } else {
                -1
            }
            if (root.size > bestRoot || (root.size == bestRoot && start > bestStart)) {
                best = place
                bestRoot = root.size
                bestStart = start
            }
        }
        return best
    }

    /**
     * True when [path] is inside [place]'s provider root, segment-aware
     * (`/ddrxt4` does not contain `/ddrxt42`, and an SMB place's share is not
     * the server root).
     *
     * This is the rule the pane asks before it names a place for a path: a
     * place's *start folder* is not a prefix (SMB's is share-relative), and
     * attaching a folder to the wrong place hands out a valid id for another
     * server's file.
     */
    fun netContains(place: Place, path: ByteArray): Boolean {
        val root = netRootPathOf(place) ?: return false
        val canonical = PathRules.canonicalizeBytes(path) ?: return false
        return isPrefix(root, canonical)
    }

    /**
     * The absolute remote path of [rel] inside [place] — the inverse of
     * [netDocumentIdAt], used for `EXTRA_INITIAL_URI` (`net<id>:<rel>`).
     *
     * [rel] comes from an untrusted docId.  [DocIds.decode] has already refused
     * `.`/`..`, a leading `/` and a NUL; the leading-slash check here is the
     * second belt, so this can never name a path above the place root.
     */
    fun netPathOf(place: Place, rel: ByteArray): ByteArray? {
        val root = netRootPathOf(place) ?: return null
        if (rel.isEmpty()) return root
        if (rel[0] == SLASH) return null
        return join(root, rel)
    }

    /**
     * The root row a place has in the picker, built the same way `queryRoots`
     * builds it (root id, label, remote root), or `null` when the place has no
     * provider root to offer **or its transport has not passed a read
     * round-trip** (`NetworkGate.publishes`).
     *
     * This is the publication gate: the provider's root table, the picker's own
     * rows and the picker's create/tree URIs all come from here, so an unread
     * transport is offered nowhere and its docIds do not decode.
     */
    fun netRootRow(place: Place): DocIds.Root? = netRootRow(place, NetworkGate.liveAnswers(place))

    /**
     * [netRootRow] for an explicit gate answer (the seam of
     * `NetworkGate.answersFor`): the row exists **iff** [answers] publishes the
     * place, whatever the allowlists contain today.  A test asks this with both
     * answers, so the rule is exercised in both directions without hardcoding a
     * transport as unverified.
     */
    internal fun netRootRow(place: Place, answers: GateAnswers): DocIds.Root? {
        if (!answers.publishes) return null
        netRootPathOf(place) ?: return null
        return DocIds.Root(
            id = DocIds.netRootId(place.id),
            title = place.label,
            kind = DocIds.Kind.NETWORK,
            path = place.providerRootPath(),
        )
    }

    /** [netRootRow] for every place, one row per root id. */
    fun netRootRows(places: List<Place>): List<DocIds.Root> {
        val out = LinkedHashMap<String, DocIds.Root>(places.size * 2)
        for (place in places) {
            val row = netRootRow(place) ?: continue
            if (out.containsKey(row.id)) continue
            out[row.id] = row
        }
        return out.values.toList()
    }

    /** The ids of the places a picker may show (every place with a provider root). */
    fun supportedPlaceIds(places: List<Place>): Set<Int> =
        places.filter { netRootRow(it) != null }.mapTo(LinkedHashSet()) { it.id }

    /**
     * True when a create inside [place] will not fail on save: the place is
     * published (its root row exists) and its transport's **write** round-trip
     * passed (`NetworkGate.allows`), which is the same answer the published root
     * row's `Root.FLAG_SUPPORTS_CREATE` comes from.  Task 4 minor (f): this used
     * to be a per-kind rule, so a verified and an unverified place got one
     * answer.
     */
    fun netCreateAllowed(place: Place): Boolean =
        netCreateAllowed(place, NetworkGate.liveAnswers(place))

    /**
     * [netCreateAllowed] for an explicit gate answer (the seam of
     * `NetworkGate.answersFor`): published **and** writable, both from
     * [answers].  A test asks it with all four combinations, so publication and
     * the write answer are each seen to matter on their own.
     */
    internal fun netCreateAllowed(place: Place, answers: GateAnswers): Boolean {
        if (netRootRow(place, answers) == null) return false
        if (DocIds.root(DocIds.netRootId(place.id)) == null) return false
        return DocumentOps.netRootSupportsCreate(answers.allows)
    }

    /**
     * `(kind, absolute path bytes)` for one of our document ids, or `null` for
     * an id we do not publish (`apps` — it has no single path — a network
     * place, an unknown root, or a malformed id).
     *
     * Used for `EXTRA_INITIAL_URI`, which is untrusted: [DocIds.decode] is the
     * gate, and it fails closed on a `..`/`.` segment and on bad base64.
     */
    fun pathOf(documentId: String): Pair<Int, ByteArray>? {
        val doc = DocIds.decode(documentId).getOrNull() ?: return null
        if (doc.pkg != null) return null
        val root = DocIds.root(doc.rootId) ?: return null
        val kind = when (root.kind) {
            DocIds.Kind.LOCAL -> KIND_LOCAL
            DocIds.Kind.SYSTEM_ROOT -> KIND_ROOT
            // `apps` has no single filesystem path; a place's path is a remote
            // one, which must never be handed out as a local path.
            DocIds.Kind.SYNTHETIC, DocIds.Kind.NETWORK -> return null
        }
        val base = (root.path ?: return null).toByteArray(Charsets.UTF_8)
        return kind to join(base, doc.rel)
    }

    /**
     * True for `/storage/emulated/0` and below, segment-aware (`/storage/emulated/0x`
     * and `/storage/emulated/1/x` are not the primary volume).  Those paths keep
     * returning `externalstorage` URIs, exactly as before this phase.
     */
    fun isPrimary(path: ByteArray): Boolean {
        val canonical = PathRules.canonicalizeBytes(path) ?: return false
        return isPrefix(PRIMARY, canonical)
    }

    /**
     * Where a CREATE under one picker path has to be served.
     *
     * @property primaryVolume `true` = the stock ExternalStorageProvider (the
     *   shared volume keeps its URIs, so grants other apps already persisted
     *   stay valid); `false` = our own provider, whose parent document id is
     *   [documentId].
     */
    class CreatePlace(val primaryVolume: Boolean, val documentId: String)

    /**
     * The provider a create under [kind]/[path] goes through, or `null` when
     * none can serve it (a network place, a host tree, a path outside every
     * published root).
     *
     * [kind] is the pane's own backend kind, never guessed from the path text:
     * a network place's remote path may look exactly like a local one, and
     * creating a *local* file at a name the caller saw on the server would be
     * the phase-2b F2 mistake in write form.
     */
    fun createPlace(kind: Int, path: ByteArray): CreatePlace? {
        val documentId = documentIdFor(kind, path) ?: return null
        return CreatePlace(isPrimary(path), documentId)
    }

    // ------------------------------------------------------------------ internal

    /**
     * The longest published path root containing [canonical]: `tmp` beats
     * `root` for `/data/local/tmp/x`, and `dl` beats `sd` under Download.
     * Synthetic and network roots are not path roots and never match.
     */
    private fun longestRoot(canonical: ByteArray): DocIds.Root? {
        var best: DocIds.Root? = null
        var bestLength = -1
        for (root in DocIds.roots()) {
            if (root.kind == DocIds.Kind.SYNTHETIC || root.kind == DocIds.Kind.NETWORK) continue
            val base = root.path ?: continue
            val baseBytes = base.toByteArray(Charsets.UTF_8)
            if (!isPrefix(baseBytes, canonical)) continue
            if (baseBytes.size > bestLength) {
                best = root
                bestLength = baseBytes.size
            }
        }
        return best
    }

    /** [path] with `base` removed, or `null` when [path] is not below [base]. */
    private fun relativeTo(base: ByteArray, path: ByteArray): ByteArray? {
        if (!isPrefix(base, path)) return null
        if (path.size == base.size) return ByteArray(0)
        // `base` already ends in '/' (the device root): the remainder follows
        // directly.  Otherwise the separator at base.size is dropped.
        val start = if (base[base.size - 1] == SLASH) base.size else base.size + 1
        return path.copyOfRange(start, path.size)
    }

    /** `base` is a segment-aware prefix of `path` (`/a` does not contain `/ab`). */
    private fun isPrefix(base: ByteArray, path: ByteArray): Boolean {
        if (path.size < base.size) return false
        for (i in base.indices) if (base[i] != path[i]) return false
        if (path.size == base.size) return true
        if (base[base.size - 1] == SLASH) return true
        return path[base.size] == SLASH
    }

    private fun isHostPath(canonical: ByteArray): Boolean = isPrefix(HOST, canonical)

    /** `base` + `/` + [rel], or [base] for the root document itself. */
    private fun join(base: ByteArray, rel: ByteArray): ByteArray {
        if (rel.isEmpty()) return base
        val needsSlash = base[base.size - 1] != SLASH
        val out = ByteArray(base.size + (if (needsSlash) 1 else 0) + rel.size)
        System.arraycopy(base, 0, out, 0, base.size)
        var at = base.size
        if (needsSlash) out[at++] = SLASH
        System.arraycopy(rel, 0, out, at, rel.size)
        return out
    }
}
