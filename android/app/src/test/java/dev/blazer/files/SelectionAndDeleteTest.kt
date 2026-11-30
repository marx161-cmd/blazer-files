package dev.blazer.files

import dev.blazer.files.logic.JobSources
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.Selection
import dev.blazer.files.logic.SelectionEntry
import dev.blazer.files.logic.TreeBuilder
import dev.blazer.files.ui.Row
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.ListingModel
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * Review D1 (jobs act on the selected file, not its folder), D2 (raw bytes) and
 * D3 (selection scope, identity, revalidation).
 */
class SelectionAndDeleteTest {

    private fun listing(ctx: Long, dir: File): ListingModel {
        val id = NativeBridge.nativeList(ctx, HostTestSupport.loc(dir.absolutePath), 0, false, false)
        assertTrue("list $dir: ${NativeBridge.nativeLastError()}", id > 0)
        return ListingModel(NativeBridge.nativeListBytes(ctx, id)!!)
    }

    private fun rows(parent: PathBytes, model: ListingModel): List<Row> =
        (0 until model.positions).map { Row.ofEntry(1, parent, model, model.entryIndexAt(it)) }

    private fun entry(row: Row): SelectionEntry =
        SelectionEntry(row.parentPath, row.rawName, row.isDir(), row.model, row.entryIndex)

    @Test
    fun deletingOneFileRemovesOnlyThatFile() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("delete_one")
        val docs = File(root, "Documents").apply { mkdirs() }
        File(docs, "photos").mkdirs()
        File(docs, "victim.txt").writeText("delete only me")
        File(docs, "important.doc").writeText("keep me")
        File(docs, "photos/holiday.jpg").writeText("keep me too")

        val parent = PathBytes.of(docs.absolutePath)
        val model = listing(ctx, docs)
        val victim = rows(parent, model).first { it.name() == "victim.txt" }

        // Exactly what the pane does: one checked row, then jobSources().
        val sources = JobSources.build(listOf(entry(victim)))
        assertEquals(1, sources.size)
        assertArrayEquals(
            "the job source is the file, not its folder",
            PathBytes.localLocationOf(parent.child("victim.txt")),
            sources[0],
        )
        val job = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_DELETE,
            sources[0],
            sources.toTypedArray(),
            null,
        )
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, job).state)

        assertFalse("the selected file is gone", File(docs, "victim.txt").exists())
        assertTrue("its folder survives", docs.isDirectory)
        assertTrue("its sibling survives", File(docs, "important.doc").exists())
        assertTrue("a nested file survives", File(docs, "photos/holiday.jpg").exists())
    }

    @Test
    fun selectAllOnlyTakesTheCurrentDirectory() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("select_all")
        val a = File(root, "a").apply { mkdirs() }
        val b = File(root, "b").apply { mkdirs() }
        File(a, "one.txt").writeText("1")
        File(a, "two.txt").writeText("2")
        File(b, "three.txt").writeText("3")

        val parentA = PathBytes.of(a.absolutePath)
        val selection = Selection()
        selection.selectAllIn(parentA, rows(parentA, listing(ctx, a)))
        assertEquals(2, selection.size)
        for (e in selection.all) assertEquals(parentA, e.parent)

        val parentB = PathBytes.of(b.absolutePath)
        selection.clear()
        selection.selectAllIn(parentB, rows(parentB, listing(ctx, b)))
        assertEquals(1, selection.size)
        assertEquals(parentB, selection.all[0].parent)
        // A flattened list containing other folders' rows adds nothing.
        val mixed = rows(parentA, listing(ctx, a))
        selection.selectAllIn(parentB, mixed)
        assertEquals(1, selection.size)
    }

    /**
     * Proof P5: rows from an expanded sub-folder act on themselves, not on the
     * folder, through delete, move and rename.
     */
    @Test
    fun expandedSubfolderRowsActOnThemselves() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("chain")
        val docs = File(root, "Documents").apply { mkdirs() }
        val photos = File(docs, "photos").apply { mkdirs() }
        val dest = File(root, "Dest").apply { mkdirs() }
        File(docs, "victim.txt").writeText("delete me")
        File(docs, "important.doc").writeText("keep")
        File(photos, "holiday.jpg").writeText("delete me too")
        File(photos, "other.jpg").writeText("move me")

        val docsP = PathBytes.of(docs.absolutePath)
        val photosP = PathBytes.of(photos.absolutePath)
        val models = mapOf(docsP to listing(ctx, docs), photosP to listing(ctx, photos))
        val rows = TreeBuilder.build(docsP, setOf(docsP, photosP), modelOf = { models[it] }).rows
        assertEquals(5, rows.size)

        // Delete one top-level file and one from the expanded sub-folder.
        val selection = Selection()
        selection.toggle(entry(rows.first { it.name() == "victim.txt" }))
        selection.toggle(entry(rows.first { it.name() == "holiday.jpg" }))
        val toDelete = JobSources.build(selection.all, currentModelOf = { models[it] })
        val job = NativeBridge.nativeJobSubmit(
            ctx, JobSnapshot.JOB_DELETE, toDelete[0], toDelete.toTypedArray(), null,
        )
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, job).state)
        assertFalse(File(docs, "victim.txt").exists())
        assertFalse(File(photos, "holiday.jpg").exists())
        assertTrue(File(docs, "important.doc").exists())
        assertTrue(File(photos, "other.jpg").exists())
        assertTrue(photos.isDirectory)

        // Move only other.jpg out of the sub-folder.
        val move = Selection()
        move.toggle(entry(rows.first { it.name() == "other.jpg" }))
        val toMove = JobSources.build(move.all, currentModelOf = { models[it] })
        val moveJob = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_MOVE,
            PathBytes.localLocationOf(PathBytes.of(dest.absolutePath)),
            toMove.toTypedArray(),
            null,
        )
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, moveJob).state)
        assertTrue(File(dest, "other.jpg").exists())
        assertFalse(File(photos, "other.jpg").exists())
        assertTrue(photos.isDirectory)

        // Rename the remaining top-level file.
        val renameRows = TreeBuilder.build(docsP, setOf(docsP, photosP), modelOf = { models[it] }).rows
        val important = entry(renameRows.first { it.name() == "important.doc" })
        val toRename = JobSources.build(listOf(important), currentModelOf = { models[it] })
        val renameJob = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_RENAME,
            toRename[0],
            emptyArray(),
            "renamed.doc".toByteArray(),
        )
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, renameJob).state)
        assertTrue(File(docs, "renamed.doc").exists())
        assertTrue(docs.isDirectory)
    }

    /**
     * Proof P9 / F4: with hidden files shown, tick `.secret` and `a.txt`, then
     * hide them.  The hidden row is no longer on screen, so it must leave the
     * selection (and therefore must not be deleted).
     */
    @Test
    fun hiddenRowsLeaveTheSelectionWhenHiddenGoesOff() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("invisible")
        val dir = File(root, "dir").apply { mkdirs() }
        File(dir, "a.txt").writeText("a")
        File(dir, "b.txt").writeText("b")
        File(dir, ".secret").writeText("keys")
        val parent = PathBytes.of(dir.absolutePath)

        // Hidden shown.
        val shown = NativeBridge.nativeList(ctx, HostTestSupport.loc(dir.absolutePath), 0, false, true)
        val model = ListingModel(NativeBridge.nativeListBytes(ctx, shown)!!)
        val models = mapOf(parent to model)
        val rows = TreeBuilder.build(parent, setOf(parent), modelOf = { models[it] }).rows
        assertEquals(3, rows.size)
        val selection = Selection()
        for (row in rows) {
            if (row.name() == ".secret" || row.name() == "a.txt") selection.toggle(entry(row))
        }
        assertEquals(2, selection.size)

        // Hidden off: the model's order no longer contains `.secret`.
        val order = NativeBridge.nativeResort(ctx, shown, 0, false, false)
        assertTrue(order != null)
        model.reOrder(order!!)
        val visibleRows = TreeBuilder.build(parent, setOf(parent), modelOf = { models[it] }).rows
        assertEquals(2, visibleRows.size)
        val dropped = JobSources.revalidate(selection, modelOf = { models[it] })
        assertEquals("the hidden row leaves the selection", 1, dropped)
        assertEquals(1, selection.size)
        assertEquals("a.txt", selection.all[0].name)

        // And an entry that is still in the listing but not visible is refused.
        val hiddenEntry = SelectionEntry(parent, ".secret".toByteArray(), false, model)
        val refused = runCatching { JobSources.build(listOf(hiddenEntry), currentModelOf = { models[it] }) }
        assertFalse("a hidden entry must be refused at submit time", refused.isSuccess)
        assertTrue(File(dir, ".secret").exists())
    }

    /**
     * F17: the guard used to compare a value with itself.  A row with a wrong
     * parent (the D1 bug class) must be refused by the independent check.
     */
    @Test
    fun aWrongParentIsRefusedByTheIndependentCheck() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("wrong_parent")
        val outer = File(root, "outer").apply { mkdirs() }
        val inner = File(outer, "inner").apply { mkdirs() }
        File(inner, "file.txt").writeText("x")
        val innerModel = listing(ctx, inner)
        val models = mapOf(PathBytes.of(inner.absolutePath) to innerModel)

        // The correct entry is accepted...
        val good = SelectionEntry(
            PathBytes.of(inner.absolutePath),
            "file.txt".toByteArray(),
            false,
            innerModel,
            innerModel.findEntry("file.txt".toByteArray()),
        )
        assertEquals(1, JobSources.build(listOf(good), currentModelOf = { models[it] }).size)

        // ...a D1-style wrong parent (the parent folder itself) is refused...
        val wrongParent = SelectionEntry(
            PathBytes.of(outer.absolutePath),
            "inner".toByteArray(),
            true,
            innerModel,
        )
        assertTrue(
            "a row pointing at its parent folder must be refused",
            runCatching { JobSources.build(listOf(wrongParent), currentModelOf = { models[it] }) }.isFailure,
        )

        // ...a wrong type is refused...
        val wrongType = SelectionEntry(
            PathBytes.of(inner.absolutePath),
            "file.txt".toByteArray(),
            true,
            innerModel,
            innerModel.findEntry("file.txt".toByteArray()),
        )
        assertTrue(
            "a file selected as a folder must be refused",
            runCatching { JobSources.build(listOf(wrongType), currentModelOf = { models[it] }) }.isFailure,
        )

        // ...a provider path is refused (it is not a local source).
        val host = SelectionEntry(PathBytes.of("/__host/1/dir"), "file.txt".toByteArray(), false)
        assertTrue(
            "a provider path must be refused",
            runCatching { JobSources.build(listOf(host), currentModelOf = { null }) }.isFailure,
        )
    }

    @Test
    fun selectionIsKeyedByBytesAndPrunedAfterARelist() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("selection_prune")
        val dir = File(root, "dir").apply { mkdirs() }
        File(dir, "keep.txt").writeText("k")
        File(dir, "gone.txt").writeText("g")
        val parent = PathBytes.of(dir.absolutePath)
        val model = listing(ctx, dir)
        val selection = Selection()
        selection.selectAllIn(parent, rows(parent, model))
        assertEquals(2, selection.size)

        // Two files whose names differ only in invalid bytes would collide in a
        // String-keyed selection; bytes keep them apart.
        val a = SelectionEntry(parent, byteArrayOf(0x61, 0xFF.toByte()), false)
        val b = SelectionEntry(parent, byteArrayOf(0x61, 0xFE.toByte()), false)
        selection.clear()
        selection.add(a)
        selection.add(b)
        assertEquals(2, selection.size)
        assertTrue(selection.containsPathBytes(a.pathBytes.bytes))

        File(dir, "gone.txt").delete()
        val reloaded = listing(ctx, dir)
        selection.clear()
        selection.selectAllIn(parent, rows(parent, model))
        val dropped = JobSources.revalidate(selection, modelOf = { if (it == parent) reloaded else null })
        assertEquals(1, dropped)
        assertEquals(1, selection.size)
        assertEquals("keep.txt", selection.all[0].name)
    }

    @Test
    fun aStaleEntryIsRefusedAtSubmitTime() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("stale")
        val dir = File(root, "dir").apply { mkdirs() }
        File(dir, "keep.txt").writeText("k")
        File(dir, "other.txt").writeText("o")
        val parent = PathBytes.of(dir.absolutePath)
        val model = listing(ctx, dir)

        // The guard checks name + type against the listing, not a stored index
        // (review F17): a renamed/deleted entry is refused...
        val keepIndex = model.findEntry("keep.txt".toByteArray())
        assertTrue(keepIndex >= 0)
        val gone = SelectionEntry(parent, "gone.txt".toByteArray(), false, model, keepIndex)
        assertTrue(
            "an entry that is no longer in the listing must be refused",
            runCatching { JobSources.build(listOf(gone), currentModelOf = { model }) }.isFailure,
        )
        // ...and a wrong type is refused too.
        val wrongType = SelectionEntry(parent, "keep.txt".toByteArray(), true, model, keepIndex)
        assertTrue(runCatching { JobSources.build(listOf(wrongType), currentModelOf = { model }) }.isFailure)

        val good = SelectionEntry(parent, "keep.txt".toByteArray(), false, model, keepIndex)
        assertEquals(1, JobSources.build(listOf(good), currentModelOf = { model }).size)
        assertTrue(runCatching { JobSources.build(emptyList()) }.isFailure)
    }

    /**
     * Review D2/P4: `a\\xff.txt` and the real `a\\uFFFD.txt` exist side by side;
     * deleting the first must not touch the second.
     *
     * The invalid name is created through the bridge itself (a rename job takes
     * raw name bytes), because the Java file API cannot express it.
     */
    @Test
    fun nonUtf8NameUsesTheExactListingBytes() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("non_utf8")
        val placeholder = File(root, "placeholder.tmp").apply { writeText("raw") }
        val invalidName = byteArrayOf(
            'a'.code.toByte(), 0xFF.toByte(), '.'.code.toByte(),
            't'.code.toByte(), 'x'.code.toByte(), 't'.code.toByte(),
        )
        val rename = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_RENAME,
            HostTestSupport.loc(placeholder.absolutePath),
            emptyArray(),
            invalidName,
        )
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, rename).state)
        val lookalike = "a\uFFFD.txt"
        File(root, lookalike).writeText("precious")

        val parent = PathBytes.of(root.absolutePath)
        val model = listing(ctx, root)
        val invalidEntry = (0 until model.positions)
            .map { model.entryIndexAt(it) }
            .firstOrNull { model.entryFlags(it) and ListingModel.ENTRY_NAME_NOT_UTF8 != 0 }
            ?: error("the invalid name is missing from the listing")
        val invalidRow = Row.ofEntry(1, parent, model, invalidEntry)
        // The display string is lossy and collides with the other file...
        assertEquals(lookalike, invalidRow.name())
        // ...but the raw bytes are exact.
        assertArrayEquals(invalidName, invalidRow.rawName)

        val sources = JobSources.build(listOf(entry(invalidRow)))
        assertArrayEquals(PathBytes.localLocationOf(parent.child(invalidName)), sources[0])
        val job = NativeBridge.nativeJobSubmit(ctx, JobSnapshot.JOB_DELETE, sources[0], sources.toTypedArray(), null)
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, job).state)

        val after = listing(ctx, root)
        val remaining = (0 until after.positions).map { after.entryIndexAt(it) }
        assertTrue(
            "the invalid-name file is gone",
            remaining.none { after.entryFlags(it) and ListingModel.ENTRY_NAME_NOT_UTF8 != 0 },
        )
        val lookalikeEntry = after.findEntry(lookalike.toByteArray(Charsets.UTF_8))
        assertTrue("the look-alike file survives", lookalikeEntry >= 0)
        assertEquals("precious", File(root, lookalike).readText())
    }
}
