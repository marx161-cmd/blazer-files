package dev.blazer.files.host

import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.provider.DocumentsContract
import dev.blazer.files.logic.ProviderTrust
import dev.blazer.files.ui.RootItem

/**
 * Other apps' DocumentsProviders, as tree roots inside the pane.
 *
 * This is the Kotlin `HostBackend` path of design 01 §6: roots discovery,
 * children queries and picking all happen through the ContentResolver; the
 * pane draws the result from the same BLS1 buffer the Rust core produces
 * (built here by [HostSource]).  Copy between a provider and a local folder is
 * NOT implemented yet.
 */
object HostRegistry {

    const val PREFIX = "/__host/"

    /**
     * Our own DocumentsProvider is `${applicationId}.doc` (plan
     * 2026-11-29-documents-provider).  Listing our own roots as hosts would
     * show every root twice and recurse through our own provider.
     */
    private const val DOC_AUTHORITY_SUFFIX = ".doc"

    class Ref(
        val id: Int,
        val authority: String,
        val label: String,
        val treeUri: Uri?,
        val rootDocId: String,
        val writable: Boolean,
    )

    private val refs = LinkedHashMap<Int, Ref>()
    private var discovered = false

    /**
     * Stable id per provider root, keyed by what identifies it (authority and
     * root/document id, or the tree URI).  Ids survive [invalidate], so a
     * `/__host/N/...` path can never be renumbered onto another provider after
     * a refresh (review F13).
     */
    private val stableIds = dev.blazer.files.logic.StableIdMap()

    private fun idFor(key: String): Int = stableIds.idFor(key)

    /** Roots already discovered; never triggers provider queries (review N3). */
    @Synchronized
    fun cachedRoots(): List<RootItem> =
        refs.values.map { RootItem(it.label, pathFor(it.id, ""), it.id, it.authority, hostKey = stableKeyOf(it)) }

    /** The provider root's identity, as [stableIds] keys it (Settings root-row order). */
    private fun stableKeyOf(ref: Ref): String =
        if (ref.treeUri != null) "tree:${ref.treeUri}" else "root:${ref.authority}:${ref.rootDocId}"

    @Synchronized
    fun roots(context: Context): List<RootItem> {
        if (!discovered) {
            discovered = true
            discover(context)
        }
        return cachedRoots()
    }

    /** Drops the discovery and every child/mime cache; next use rediscovers. */
    @Synchronized
    fun invalidate(): Boolean {
        val had = discovered
        discovered = false
        refs.clear()
        HostSource.invalidate()
        return had
    }

    @Synchronized
    fun ref(id: Int): Ref? = refs[id]

    fun treeOf(path: String): Int {
        if (!path.startsWith(PREFIX)) return -1
        val rest = path.substring(PREFIX.length)
        return rest.substringBefore('/').toIntOrNull() ?: -1
    }

    fun docPathOf(path: String): String {
        if (!path.startsWith(PREFIX)) return ""
        val rest = path.substring(PREFIX.length)
        val idx = rest.indexOf('/')
        return if (idx < 0) "" else rest.substring(idx + 1)
    }

    fun pathFor(id: Int, docPath: String): String = PREFIX + id + if (docPath.isEmpty()) "" else "/$docPath"

    private fun discover(context: Context) {
        val resolver = context.contentResolver
        val ownAuthority = context.packageName + DOC_AUTHORITY_SUFFIX

        // 1. Persisted tree grants we already hold.
        for (perm in resolver.persistedUriPermissions) {
            val uri = perm.uri
            if (!perm.isReadPermission || !DocumentsContract.isTreeUri(uri)) continue
            val authority = uri.authority ?: continue
            if (authority == ownAuthority) continue
            val docId = runCatching { DocumentsContract.getTreeDocumentId(uri) }.getOrNull() ?: continue
            if (refs.values.any { it.treeUri == uri }) continue
            val label = titleOf(context, authority, docId) ?: authority
            val id = idFor("tree:$uri")
            refs[id] = Ref(id, authority, label, uri, docId, perm.isWritePermission)
        }

        // 2. Every provider stock would trust: exported, grant capable, and
        //    guarded read AND write by MANAGE_DOCUMENTS (review S3).
        val intent = Intent("android.content.action.DOCUMENTS_PROVIDER")
        val providers = runCatching {
            context.packageManager.queryIntentContentProviders(intent, PackageManager.GET_META_DATA)
        }.getOrDefault(emptyList())

        for (info in providers) {
            val provider = info.providerInfo ?: continue
            if (provider.packageName == context.packageName) continue
            val authority = provider.authority ?: continue
            if (authority == ownAuthority) continue
            if (!ProviderTrust.trusted(
                    exported = provider.exported,
                    grantUriPermissions = provider.grantUriPermissions,
                    readPermission = provider.readPermission,
                    writePermission = provider.writePermission,
                )
            ) {
                continue
            }
            val roots = runCatching { queryProviderRoots(context, authority) }.getOrDefault(emptyList())
            for (root in roots) {
                val already = refs.values.any { it.authority == authority && it.rootDocId == root.docId && it.treeUri == null }
                if (already) continue
                val id = idFor("root:$authority:${root.docId}")
                refs[id] = Ref(id, authority, root.title ?: authority, null, root.docId, false)
            }
        }
    }

    private class ProviderRoot(val title: String?, val docId: String)

    private fun queryProviderRoots(context: Context, authority: String): List<ProviderRoot> {
        val uri = DocumentsContract.buildRootsUri(authority)
        val out = ArrayList<ProviderRoot>()
        context.contentResolver.query(uri, null, null, null, null)?.use { c ->
            val idCol = c.getColumnIndex(DocumentsContract.Root.COLUMN_ROOT_ID)
            val titleCol = c.getColumnIndex(DocumentsContract.Root.COLUMN_TITLE)
            while (c.moveToNext() && out.size < 8) {
                val id = if (idCol >= 0) c.getString(idCol) else null
                val title = if (titleCol >= 0) c.getString(titleCol) else null
                if (id == null) continue
                out.add(ProviderRoot(title, id))
            }
        }
        return out
    }

    private fun titleOf(context: Context, authority: String, docId: String): String? {
        val uri = runCatching { DocumentsContract.buildDocumentUri(authority, docId) }.getOrNull() ?: return null
        return runCatching {
            context.contentResolver.query(uri, arrayOf(DocumentsContract.Document.COLUMN_DISPLAY_NAME), null, null, null)
                ?.use { c -> if (c.moveToFirst()) c.getString(0) else null }
        }.getOrNull()
    }
}
