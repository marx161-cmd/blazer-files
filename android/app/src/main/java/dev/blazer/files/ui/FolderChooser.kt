package dev.blazer.files.ui

import android.app.Activity
import android.view.View
import android.view.ViewGroup
import android.widget.BaseAdapter
import android.widget.ListView
import android.widget.TextView
import androidx.appcompat.app.AlertDialog
import dev.blazer.files.Core
import dev.blazer.files.R
import java.io.File
import java.nio.file.Files
import java.nio.file.attribute.BasicFileAttributes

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
    /** One row; [enter] = a folder to open, else a file to pick; [loading] rows do nothing. */
    internal data class Row(val label: String, val path: String, val enter: Boolean, val loading: Boolean = false)

    private var current = File(START)
    private val rows = ArrayList<Row>()
    private lateinit var dialog: AlertDialog
    private lateinit var header: TextView

    /** Bumped per listing (main thread); an answer for an older one is dropped. */
    private var generation = 0

    private val adapter = object : BaseAdapter() {
        override fun getCount() = rows.size
        override fun getItem(position: Int) = rows[position]
        override fun getItemId(position: Int) = position.toLong()
        override fun getView(position: Int, convertView: View?, parent: ViewGroup): View {
            val v = (convertView as? TextView) ?: dev.blazer.files.ui.TextFonts.body(TextView(activity), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
                val pad = (12 * resources.displayMetrics.density).toInt()
                setPadding(pad * 2, pad, pad * 2, pad)
                textSize = 16f
            }
            v.text = rows[position].label
            return v
        }
    }

    fun show(startAt: String?) {
        header = dev.blazer.files.ui.TextFonts.body(TextView(activity), dev.blazer.files.logic.TextRoles.Element.DIALOG_TEXT).apply {
            val pad = (12 * resources.displayMetrics.density).toInt()
            setPadding(pad * 2, pad, pad * 2, pad / 2)
        }
        val list = ListView(activity).apply {
            adapter = this@FolderChooser.adapter
            setOnItemClickListener { _, _, position, _ ->
                val row = rows.getOrNull(position) ?: return@setOnItemClickListener
                when {
                    row.loading -> {}
                    row.enter -> open(File(row.path), fallback = false)
                    else -> {
                        dialog.dismiss()
                        onPick(row.path)
                    }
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
        dialog.show()
        // the start folder is checked off the main thread too (START if it is no folder)
        open(startAt?.let { File(it) } ?: File(START), fallback = true)
    }

    /**
     * Shows [dir]: a "loading" row at once, the listing from the sorter's
     * background thread (one stat per entry), dropped if another folder was
     * opened meanwhile.  With [fallback], a [dir] that is no folder opens START.
     */
    private fun open(dir: File, fallback: Boolean) {
        val gen = ++generation
        current = dir
        header.text = dir.path
        rows.clear()
        rows.add(Row(activity.getString(R.string.loading), dir.path, enter = false, loading = true))
        adapter.notifyDataSetChanged()
        val unreadable = activity.getString(R.string.chooser_unreadable)
        Core.background {
            val shown = if (fallback && !dir.isDirectory) File(START) else dir
            val listed = listRows(shown, fileSuffix, unreadable)
            Core.main {
                if (gen != generation || !dialog.isShowing || activity.isFinishing) return@main
                current = shown
                header.text = shown.path
                rows.clear()
                rows.addAll(listed)
                adapter.notifyDataSetChanged()
            }
        }
    }

    companion object {
        const val START = "/storage/emulated/0"

        private fun parentOf(f: File): File? = when (f.path) {
            START, "/sdcard" -> File("/storage")
            "/storage", "/" -> null
            else -> f.parentFile
        }

        /**
         * The rows of [dir] (background thread): `..`, the folders and (file
         * mode) the files with [suffix], dot entries left out before any stat,
         * one stat per remaining entry (symlinks followed, as `File` did).
         */
        internal fun listRows(dir: File, suffix: String?, unreadable: String): List<Row> {
            val out = ArrayList<Row>()
            parentOf(dir)?.let { out.add(Row("⬑  ..", it.path, enter = true)) }
            if (dir.path == "/storage") out.add(Row("▸  Internal storage", START, enter = true))
            val children = ArrayList<Pair<String, Boolean>>()
            val readable = try {
                Files.newDirectoryStream(dir.toPath()).use { stream ->
                    for (p in stream) {
                        val name = p.fileName?.toString() ?: continue
                        if (name.startsWith(".")) continue
                        // the emulated / self aliases of /storage are reached as /storage/emulated/0
                        if (dir.path == "/storage" && (name == "emulated" || name == "self")) continue
                        val attrs = try {
                            Files.readAttributes(p, BasicFileAttributes::class.java)
                        } catch (_: Exception) {
                            continue
                        }
                        when {
                            attrs.isDirectory -> children.add(name to true)
                            suffix != null && attrs.isRegularFile && name.endsWith(suffix, ignoreCase = true) ->
                                children.add(name to false)
                        }
                    }
                }
                true
            } catch (_: Exception) {
                false
            }
            children.sortWith(compareBy<Pair<String, Boolean>>({ !it.second }, { it.first.lowercase() }))
            for ((name, isDir) in children) {
                out.add(Row((if (isDir) "▸  " else "    ") + name, File(dir, name).path, enter = isDir))
            }
            if (children.isEmpty() && !readable) out.add(Row(unreadable, dir.path, enter = true))
            return out
        }
    }
}
