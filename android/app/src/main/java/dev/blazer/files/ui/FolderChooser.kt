package dev.blazer.files.ui

import android.app.Activity
import android.view.View
import android.view.ViewGroup
import android.widget.BaseAdapter
import android.widget.ListView
import android.widget.TextView
import androidx.appcompat.app.AlertDialog
import dev.blazer.files.R
import java.io.File

/**
 * A small chooser for a folder (or a file) on local storage, for the sorter's
 * editor and its import/export.  It lists with plain `java.io.File` (the app
 * has all-files access), so what it returns is always a real POSIX path; it
 * never offers network places, archives or providers.
 *
 * - Folder mode: tap a folder to enter it, "Use this folder" returns the one
 *   shown.
 * - File mode ([fileSuffix] set): files with that suffix are listed too and a
 *   tap on one returns it.
 *
 * Above `/storage/emulated/0` it shows `/storage` (the SD cards); dot folders
 * are hidden.
 */
class FolderChooser(
    private val activity: Activity,
    private val title: String,
    private val fileSuffix: String? = null,
    private val onPick: (String) -> Unit,
) {
    private data class Row(val label: String, val path: String, val isDir: Boolean)

    private var current = File(START)
    private val rows = ArrayList<Row>()
    private lateinit var dialog: AlertDialog
    private lateinit var header: TextView

    private val adapter = object : BaseAdapter() {
        override fun getCount() = rows.size
        override fun getItem(position: Int) = rows[position]
        override fun getItemId(position: Int) = position.toLong()
        override fun getView(position: Int, convertView: View?, parent: ViewGroup): View {
            val v = (convertView as? TextView) ?: TextView(activity).apply {
                val pad = (12 * resources.displayMetrics.density).toInt()
                setPadding(pad * 2, pad, pad * 2, pad)
                textSize = 16f
            }
            v.text = rows[position].label
            return v
        }
    }

    fun show(startAt: String?) {
        current = startAt?.let { File(it) }?.takeIf { it.isDirectory } ?: File(START)
        header = TextView(activity).apply {
            val pad = (12 * resources.displayMetrics.density).toInt()
            setPadding(pad * 2, pad, pad * 2, pad / 2)
        }
        val list = ListView(activity).apply {
            adapter = this@FolderChooser.adapter
            setOnItemClickListener { _, _, position, _ ->
                val row = rows[position]
                if (row.isDir) {
                    current = File(row.path)
                    refresh()
                } else {
                    dialog.dismiss()
                    onPick(row.path)
                }
            }
        }
        val box = android.widget.LinearLayout(activity).apply {
            orientation = android.widget.LinearLayout.VERTICAL
            addView(header)
            addView(
                list,
                android.widget.LinearLayout.LayoutParams(
                    ViewGroup.LayoutParams.MATCH_PARENT,
                    (activity.resources.displayMetrics.heightPixels * 0.5).toInt(),
                ),
            )
        }
        val b = AlertDialog.Builder(activity).setTitle(title).setView(box)
            .setNegativeButton(R.string.action_cancel, null)
        if (fileSuffix == null) {
            b.setPositiveButton(R.string.chooser_use_folder) { _, _ -> onPick(current.path) }
        }
        dialog = b.create()
        refresh()
        dialog.show()
    }

    private fun refresh() {
        rows.clear()
        header.text = current.path
        val parent = parentOf(current)
        if (parent != null) rows.add(Row("⬑  ..", parent.path, true))
        val children = current.listFiles().orEmpty()
            .filter { !it.name.startsWith(".") }
            .filter { it.isDirectory || (fileSuffix != null && it.isFile && it.name.endsWith(fileSuffix, ignoreCase = true)) }
            // the emulated / self aliases of /storage are reached as /storage/emulated/0
            .filter { !(current.path == "/storage" && (it.name == "emulated" || it.name == "self")) }
            .sortedWith(compareBy<File>({ !it.isDirectory }, { it.name.lowercase() }))
        if (current.path == "/storage") rows.add(Row("▸  Internal storage", START, true))
        for (f in children) rows.add(Row((if (f.isDirectory) "▸  " else "    ") + f.name, f.path, f.isDirectory))
        if (children.isEmpty() && !current.canRead()) rows.add(Row(activity.getString(R.string.chooser_unreadable), current.path, true))
        adapter.notifyDataSetChanged()
    }

    private fun parentOf(f: File): File? = when (f.path) {
        START, "/sdcard" -> File("/storage")
        "/storage", "/" -> null
        else -> f.parentFile
    }

    companion object {
        const val START = "/storage/emulated/0"
    }
}
