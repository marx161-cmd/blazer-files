package dev.blazer.files.host

import android.content.Context
import android.net.Uri
import android.provider.DocumentsContract
import dev.blazer.files.Core
import dev.blazer.files.wire.ListingModel
import dev.blazer.files.wire.MimeGuess
import java.nio.ByteBuffer
import java.nio.ByteOrder

/**
 * Lists a SAF tree into the same BLS1 buffer the Rust core produces, so the
 * pane, the adapter and the picker do not care where a row came from.
 *
 * Limits of this first cut, all deliberate:
 * - only the fields the cursor reports are filled (no mode/uid/gid);
 * - sorting is a simple folders-first case-insensitive name order performed
 *   here, because the Rust sorter only sees native listings;
 * - the parent must be resolvable by walking names from the root document;
 * - two children with the same display name both appear, but only the first is
 *   resolvable by name (the path model is name-based).
 */
object HostSource {

    private class Doc(
        val docId: String,
        val uri: Uri,
        val mime: String,
        val isDir: Boolean,
        val name: String,
        val size: Long,
        val lastModified: Long,
        val flags: Int,
    )

    private class Children(val list: List<Doc>) {
        val byName: Map<String, Doc> = list.associateBy { it.name }
    }

    /** (tree, parentDocId) -> children. */
    private val childCache = HashMap<String, Children>()

    /** (tree, path) -> doc, filled while listing so the picker can return URIs. */
    private val pathCache = HashMap<String, Doc>()

    fun invalidate() {
        synchronized(childCache) { childCache.clear() }
        synchronized(pathCache) { pathCache.clear() }
    }

    fun uriFor(tree: Int, path: String): Uri? = synchronized(pathCache) { pathCache[key(tree, path)]?.uri }

    fun mimeFor(tree: Int, path: String): String? = synchronized(pathCache) { pathCache[key(tree, path)]?.mime }

    fun isDir(tree: Int, path: String): Boolean =
        synchronized(pathCache) { pathCache[key(tree, path)]?.isDir } ?: false

    private fun key(tree: Int, path: String) = "$tree|$path"

    private fun children(context: Context, ref: HostRegistry.Ref, parentDocId: String): Children? {
        val cacheKey = "${ref.id}|$parentDocId"
        synchronized(childCache) { childCache[cacheKey] }?.let { return it }

        val collection = if (ref.treeUri != null) {
            DocumentsContract.buildChildDocumentsUriUsingTree(ref.treeUri, parentDocId)
        } else {
            DocumentsContract.buildChildDocumentsUri(ref.authority, parentDocId)
        }
        val out = ArrayList<Doc>()
        val projection = arrayOf(
            DocumentsContract.Document.COLUMN_DOCUMENT_ID,
            DocumentsContract.Document.COLUMN_DISPLAY_NAME,
            DocumentsContract.Document.COLUMN_MIME_TYPE,
            DocumentsContract.Document.COLUMN_SIZE,
            DocumentsContract.Document.COLUMN_LAST_MODIFIED,
            DocumentsContract.Document.COLUMN_FLAGS,
        )
        context.contentResolver.query(collection, projection, null, null, null)?.use { c ->
            while (c.moveToNext() && out.size < 20_000) {
                val id = c.getString(0) ?: continue
                val name = c.getString(1) ?: continue
                val mime = c.getString(2) ?: "application/octet-stream"
                val isDir = mime == DocumentsContract.Document.MIME_TYPE_DIR
                val size = if (c.isNull(3)) 0L else c.getLong(3)
                val modified = if (c.isNull(4)) 0L else c.getLong(4)
                val flags = if (c.isNull(5)) 0 else c.getInt(5)
                val uri = if (ref.treeUri != null) {
                    DocumentsContract.buildDocumentUriUsingTree(ref.treeUri, id)
                } else {
                    DocumentsContract.buildDocumentUri(ref.authority, id)
                }
                out.add(Doc(id, uri, mime, isDir, name, size, modified, flags))
            }
        }
        val names = dev.blazer.files.logic.HostNames.sanitise(out.map { it.name })
        val children = Children(out.mapIndexed { i, doc ->
            Doc(doc.docId, doc.uri, doc.mime, doc.isDir, names[i], doc.size, doc.lastModified, doc.flags)
        })
        synchronized(childCache) { childCache[cacheKey] = children }
        return children
    }

    private fun documentUri(ref: HostRegistry.Ref, docId: String): Uri =
        if (ref.treeUri != null) DocumentsContract.buildDocumentUriUsingTree(ref.treeUri, docId)
        else DocumentsContract.buildDocumentUri(ref.authority, docId)

    /** Walk the name path from the root document down to `path`. */
    private fun resolve(context: Context, ref: HostRegistry.Ref, path: String): Doc? {
        val docPath = HostRegistry.docPathOf(path)
        var cur = Doc(
            ref.rootDocId,
            documentUri(ref, ref.rootDocId),
            DocumentsContract.Document.MIME_TYPE_DIR,
            true,
            "",
            0,
            0,
            0,
        )
        synchronized(pathCache) { pathCache[key(ref.id, HostRegistry.pathFor(ref.id, ""))] = cur }
        if (docPath.isEmpty()) return cur
        var prefix = ""
        for (segment in docPath.split('/')) {
            if (segment.isEmpty()) continue
            val kids = children(context, ref, cur.docId) ?: return null
            cur = kids.byName[segment] ?: return null
            prefix = if (prefix.isEmpty()) segment else "$prefix/$segment"
            synchronized(pathCache) { pathCache[key(ref.id, HostRegistry.pathFor(ref.id, prefix))] = cur }
        }
        return cur
    }

    /** Build the listing buffer for one directory of a provider tree. */
    fun list(context: Context, tree: Int, path: String): ByteArray? {
        val ref = HostRegistry.ref(tree) ?: return null
        val dir = resolve(context, ref, path) ?: return null
        val kids = children(context, ref, dir.docId) ?: return null
        if (kids.list.isEmpty()) return emptyBuffer()

        // Duplicate display names are legal; keep both rows.
        // Cache each child by its full path so the picker can return a provider
        // file's own URI (review F9: only directories used to be cached).
        val base = path.trimEnd('/')
        synchronized(pathCache) {
            for (doc in kids.list) {
                pathCache[key(tree, if (base.isEmpty()) "/${doc.name}" else "$base/${doc.name}")] = doc
            }
        }
        val ordered = kids.list.sortedWith(
            compareBy<Doc> { if (it.isDir) 0 else 1 }.thenBy { it.name.lowercase() }
        )

        val arena = java.io.ByteArrayOutputStream()
        val entries = ArrayList<ByteArray>(ordered.size)
        val visible = ArrayList<Int>(ordered.size)
        for ((index, doc) in ordered.withIndex()) {
            val nameBytes = doc.name.toByteArray(Charsets.UTF_8)
            val kind = if (doc.isDir) ListingModel.KIND_DIR else ListingModel.KIND_FILE
            val record = ByteArray(ListingModel.ENTRY_STRIDE)
            val bb = ByteBuffer.wrap(record).order(ByteOrder.LITTLE_ENDIAN)
            bb.putInt(0, arena.size())
            bb.putInt(4, nameBytes.size)
            bb.putInt(8, -1)
            bb.putInt(12, 0)
            record[16] = kind.toByte()
            record[17] = 0
            var flags = 0
            if (nameBytes.firstOrNull() == '.'.code.toByte()) {
                flags = flags or ListingModel.ENTRY_HIDDEN
            }
            bb.putShort(18, flags.toShort())
            bb.putInt(20, -1)
            bb.putInt(24, -1)
            bb.putInt(28, -1)
            bb.putLong(32, if (doc.isDir) 0 else doc.size)
            bb.putLong(40, if (doc.lastModified > 0) doc.lastModified * 1_000_000 else Long.MIN_VALUE)
            bb.putLong(48, Long.MIN_VALUE)
            bb.putLong(56, Long.MIN_VALUE)
            bb.putLong(64, 0)
            bb.putLong(72, 0)
            bb.putInt(80, 0)
            bb.putInt(84, extOff(nameBytes))
            bb.putLong(88, -1)
            entries.add(record)
            arena.write(nameBytes)
            if (nameBytes.firstOrNull() != '.'.code.toByte()) visible.add(index)
        }
        val order = visible.toIntArray()
        return assemble(entries, arena.toByteArray(), order)
    }

    private fun emptyBuffer(): ByteArray = assemble(emptyList(), ByteArray(0), IntArray(0))

    private fun assemble(entries: List<ByteArray>, arena: ByteArray, order: IntArray): ByteArray {
        val header = 32
        val arenaOff = header + entries.size * ListingModel.ENTRY_STRIDE
        val orderOff = arenaOff + arena.size
        val total = orderOff + order.size * 4
        val out = ByteBuffer.allocate(total).order(ByteOrder.LITTLE_ENDIAN)
        out.putInt(0, ListingModel.MAGIC)
        out.putShort(4, 1)
        out.putShort(6, 0)
        out.putInt(8, entries.size)
        out.putInt(12, ListingModel.ENTRY_STRIDE)
        out.putInt(16, arenaOff)
        out.putInt(20, arena.size)
        out.putInt(24, orderOff)
        out.putInt(28, order.size)
        var p = header
        for (e in entries) {
            out.position(p)
            out.put(e)
            p += ListingModel.ENTRY_STRIDE
        }
        out.position(arenaOff)
        out.put(arena)
        out.position(orderOff)
        for (i in order) out.putInt(i)
        return out.array()
    }

    /** Extension offset **in bytes**, the unit the Rust encoder uses (review W5). */
    private fun extOff(name: ByteArray): Int {
        var idx = -1
        for (i in name.indices) if (name[i] == '.'.code.toByte()) idx = i
        return if (idx > 0) idx + 1 else name.size
    }
}
