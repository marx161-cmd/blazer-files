package dev.blazer.files.files

import android.app.Activity
import android.content.Intent
import android.net.Uri
import android.provider.DocumentsContract
import dev.blazer.files.picker.LocalDoc
import dev.blazer.files.ui.PaneActivity
import dev.blazer.files.ui.PaneFragment

/**
 * The `system` flavor's VIEW face: "browse this root / this folder", and the
 * launcher entry point.
 *
 * Stock FilesActivity also resolves `content://.../root/<id>` and the crDroid
 * `DOCUMENT_URI` shortcut extra.  Root URIs and document URIs of the primary
 * volume map to plain paths here; anything else opens at the default folder
 * instead of failing.
 */
open class FilesActivity : PaneActivity() {

    override fun initialPath(): String {
        val intent = intent ?: return PaneFragment.DEFAULT_DIR
        if (intent.action == Intent.ACTION_VIEW) {
            val data = intent.data
            if (data != null) {
                pathOf(data)?.let { return it }
            }
        }
        // crDroid pinned shortcuts carry DOCUMENT_URI + DOCUMENT_MIME extras.
        val extra = intent.getStringExtra("DOCUMENT_URI")
        if (extra != null) {
            pathOf(Uri.parse(extra))?.let { return it }
        }
        return PaneFragment.DEFAULT_DIR
    }

    private fun pathOf(uri: Uri): String? {
        val authority = uri.authority ?: return null
        if (authority != LocalDoc.EXTERNAL_STORAGE_AUTHORITY) return null
        val docId = runCatching {
            if (DocumentsContract.isTreeUri(uri)) DocumentsContract.getTreeDocumentId(uri)
            else if (uri.pathSegments.firstOrNull() == "document") DocumentsContract.getDocumentId(uri)
            else null
        }.getOrNull() ?: return null
        return LocalDoc.pathFromDocumentId(docId)
    }
}
