package dev.blazer.files.picker

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import dev.blazer.files.logic.PathRules

/**
 * Local files as document URIs, without our own DocumentsProvider.
 *
 * Only the primary shared volume is handed out, expressed with the stock
 * ExternalStorageProvider (single documents **and** tree grants, which is what
 * the stock picker returns too).  Anything else is browsable but cannot be
 * returned as a document in this step — that is deliberate: a FileProvider
 * scoped to `/` could hand out any file the app can read, including its own
 * data directory (review S4).
 */
object LocalDoc {

    const val EXTERNAL_STORAGE_AUTHORITY = "com.android.externalstorage.documents"
    private const val PRIMARY = "/storage/emulated/0"
    private const val PRIMARY_PREFIX = "primary:"

    fun canonical(path: String): String? = PathRules.canonicalize(path)

    fun isPrimaryPath(path: String): Boolean {
        val c = PathRules.canonicalize(path) ?: return false
        return c == PRIMARY || c.startsWith("$PRIMARY/")
    }

    fun documentId(path: String): String? {
        val rel = PathRules.primaryRelative(path) ?: return null
        return PRIMARY_PREFIX + rel
    }

    fun documentUri(path: String): Uri? {
        val id = documentId(path) ?: return null
        return DocumentsContract.buildDocumentUri(EXTERNAL_STORAGE_AUTHORITY, id)
    }

    fun treeUri(path: String): Uri? {
        val id = documentId(path) ?: return null
        return DocumentsContract.buildTreeDocumentUri(EXTERNAL_STORAGE_AUTHORITY, id)
    }

    /**
     * Path back from an externalstorage doc id, or null.
     *
     * Rejects `.`/`..` inside the id: `EXTRA_INITIAL_URI` is untrusted, and a
     * lexically collapsed `Music/..` would otherwise grant the volume root
     * (review S2).
     */
    fun pathFromDocumentId(docId: String): String? {
        val id = Uri.decode(docId)
        if (!id.startsWith(PRIMARY_PREFIX)) return null
        val rel = id.removePrefix(PRIMARY_PREFIX).trimStart('/')
        if (!PathRules.docIdRelativeOk(rel)) return null
        if (rel.isEmpty()) return PRIMARY
        return PathRules.canonicalize("$PRIMARY/$rel")
    }

    /**
     * The provider's own `FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE`, which stock
     * obeys (study 04 §0.3b).  Unknown/failed query = blocked.
     */
    fun providerBlocksTree(context: Context, path: String): Boolean {
        val id = documentId(path) ?: return true
        val uri = DocumentsContract.buildDocumentUri(EXTERNAL_STORAGE_AUTHORITY, id)
        return runCatching {
            context.contentResolver.query(
                uri,
                arrayOf(DocumentsContract.Document.COLUMN_FLAGS),
                null,
                null,
                null,
            )?.use { c ->
                if (!c.moveToFirst()) return@use true
                (c.getInt(0) and DocumentsContract.Document.FLAG_DIR_BLOCKS_OPEN_DOCUMENT_TREE) != 0
            } ?: true
        }.getOrDefault(true)
    }

    /**
     * Whether the current folder may be granted for OPEN_DOCUMENT_TREE.
     *
     * Path rules first (root, Download itself, Android itself, Android/data,
     * obb, sandbox — review W6), then the provider flag.
     */
    fun treeBlocked(context: Context, path: String): Boolean {
        val canonical = PathRules.canonicalize(path) ?: return true
        val rel = PathRules.primaryRelative(canonical) ?: return true
        if (PathRules.blockedTreeRelative(rel)) return true
        return providerBlocksTree(context, canonical)
    }

    /** Whether the initial-URI restriction (Android/data|obb|sandbox) applies. */
    fun isRestrictedInitialPath(path: String): Boolean {
        val rel = PathRules.primaryRelative(path) ?: return false
        return PathRules.restrictedInitialRelative(rel)
    }

    /** The app's own data dir must never be reachable through the picker. */
    fun isPrivateAppPath(context: Context, path: String): Boolean =
        PathRules.isPrivateAppPath(path, context.applicationInfo.dataDir)
}
