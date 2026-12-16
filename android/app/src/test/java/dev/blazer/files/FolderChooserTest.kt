package dev.blazer.files

import dev.blazer.files.ui.FolderChooser
import org.junit.Assert.assertEquals
import org.junit.Test
import java.nio.file.Files

/** The chooser's listing (run on the sorter's background thread): what rows a folder gives. */
class FolderChooserTest {

    @Test
    fun foldersFirstDotEntriesHiddenFilesOnlyInFileMode() {
        val dir = Files.createTempDirectory("chooser").toFile()
        listOf("b", "A", ".hidden").forEach { java.io.File(dir, it).mkdirs() }
        listOf("rules.json", "x.JSON", "notes.txt", ".dot.json").forEach { java.io.File(dir, it).writeText("") }
        val folders = FolderChooser.listRows(dir, null, "unreadable")
        assertEquals(listOf("⬑  ..", "▸  A", "▸  b"), folders.map { it.label })
        assertEquals(listOf(true, true, true), folders.map { it.enter })
        val files = FolderChooser.listRows(dir, ".json", "unreadable")
        assertEquals(listOf("⬑  ..", "▸  A", "▸  b", "    rules.json", "    x.JSON"), files.map { it.label })
        assertEquals(java.io.File(dir, "rules.json").path, files[3].path)
        assertEquals(false, files[3].enter)
        // a folder that cannot be listed says so (and keeps its way up)
        val gone = java.io.File(dir, "missing")
        assertEquals(listOf("⬑  ..", "unreadable"), FolderChooser.listRows(gone, null, "unreadable").map { it.label })
        dir.deleteRecursively()
    }
}
