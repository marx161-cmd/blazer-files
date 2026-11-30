package dev.blazer.files.provider

import dev.blazer.files.host.HostRegistry
import dev.blazer.files.logic.PathRules
import dev.blazer.files.logic.Place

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
