package dev.blazer.files

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.TreeBuilder
import dev.blazer.files.ui.Row
import dev.blazer.files.wire.ListingModel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * Review D1/C1: the tree builder.
 *
 * The old `Row.ofEntry` stored the **parent** directory as the row's path, so
 * (a) every directory row looked like its own parent and the builder recursed
 * into the same node until the depth cap (millions of rows), and (b) jobs acted
 * on the folder.
 *
 * These tests run the real listing decoder over a nested fixture on disk.
 */
class TreeBuilderTest {

    private fun listing(ctx: Long, dir: File): ListingModel {
        val id = NativeBridge.nativeList(ctx, HostTestSupport.loc(dir.absolutePath), 0, false, false)
        assertTrue("list $dir: ${NativeBridge.nativeLastError()}", id > 0)
        val bytes = NativeBridge.nativeListBytes(ctx, id)
        assertTrue(bytes != null && bytes.isNotEmpty())
        return ListingModel(bytes!!)
    }

    @Test
    fun everyRowPathIsParentPlusName() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("tree")
        val docs = File(root, "Documents").apply { mkdirs() }
        File(docs, "photos").mkdirs()
        File(docs, "music").mkdirs()
        File(docs, "notes").mkdirs()
        File(docs, "victim.txt").writeText("only me")
        File(docs, "important.doc").writeText("keep me")
        File(docs, "photos/holiday.jpg").writeText("photo")

        val parent = PathBytes.of(docs.absolutePath)
        val model = listing(ctx, docs)
        val models = mapOf(parent to model)

        // Expanded set contains only the listed folder, exactly as a pane does.
        val expanded = setOf(parent)
        val result = TreeBuilder.build(parent, expanded, TreeBuilder.MAX_ROWS, modelOf = { models[it] })
        val rows = result.rows

        assertEquals(
            "one row per entry, no recursion into the same node",
            model.positions,
            rows.size,
        )
        for (row in rows) {
            assertEquals("parent + name", parent.child(row.rawName), row.pathBytes)
            assertNotEquals("a row is never its own parent", parent, row.pathBytes)
            assertEquals("display path is the full path", row.pathBytes.display, row.path)
        }
        // A nested folder's own listing expands exactly once.
        val photos = PathBytes.of(File(docs, "photos").absolutePath)
        val photoModel = listing(ctx, File(docs, "photos"))
        val nested = TreeBuilder.build(parent, setOf(parent, photos), TreeBuilder.MAX_ROWS, modelOf = {
            when (it) {
                parent -> model
                photos -> photoModel
                else -> null
            }
        })
        assertEquals(model.positions + photoModel.positions, nested.rows.size)
    }

    @Test
    fun aDirectoryRowNeverEqualsItsOwnDirectory() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("tree_self")
        val dir = File(root, "a").apply { mkdirs() }
        File(dir, "sub").mkdirs()
        val parent = PathBytes.of(dir.absolutePath)
        val model = listing(ctx, dir)
        val row = (0 until model.positions)
            .map { Row.ofEntry(1, parent, model, model.entryIndexAt(it)) }
            .first { it.isDir() }
        assertEquals(parent.child("sub"), row.pathBytes)
        assertNotEquals(parent, row.pathBytes)
    }

    @Test
    fun theRowCapStopsAPathologicalTree() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("tree_cap")
        val dir = File(root, "many").apply { mkdirs() }
        for (i in 0 until 30) File(dir, "d$i").mkdirs()
        val parent = PathBytes.of(dir.absolutePath)
        val model = listing(ctx, dir)
        // Every directory marked expanded would be a cycle in the old code; the
        // cap must stop it regardless.
        val expanded = (0 until 30).map { parent.child("d$it") }.toSet() + parent
        val result = TreeBuilder.build(parent, expanded, TreeBuilder.MAX_ROWS, modelOf = { if (it == parent) model else null })
        assertEquals(model.positions, result.rows.size)
        assertTrue(!result.truncated)
    }

    // ---------------------------------------------------------- the chain

    /**
     * `goTo`/`EXTRA_INITIAL_URI` into a deep path used to list only the target,
     * so the walk below the source root stopped at the first unlisted ancestor
     * and the pane showed the root rows with nothing in them (device test of
     * phase 2b: `document/termux:enByb2Jl`).  [TreeBuilder.chain] is what the
     * pane lists instead, so the walk always has a path down to the target.
     */
    @Test
    fun theChainFromARootToADeepPathIsSegmentAware() {
        val termux = PathBytes.of("/data/data/com.termux/files/home")
        val target = PathBytes.of("/data/data/com.termux/files/home/notes/a b.txt")
        assertEquals(
            "every directory that must be listed, in order",
            listOf(termux, termux.child("notes"), target),
            TreeBuilder.chain(termux, target),
        )
        assertEquals("the root itself", listOf(termux), TreeBuilder.chain(termux, termux))
        assertEquals(
            listOf(
                PathBytes.ROOT,
                PathBytes.of("/data"),
                PathBytes.of("/data/local"),
                PathBytes.of("/data/local/tmp"),
            ),
            TreeBuilder.chain(PathBytes.ROOT, PathBytes.of("/data/local/tmp")),
        )
        assertEquals(
            "a child of the device root",
            listOf(PathBytes.ROOT, PathBytes.of("/system")),
            TreeBuilder.chain(PathBytes.ROOT, PathBytes.of("/system")),
        )
        assertTrue(
            "a sibling name is not inside the root",
            TreeBuilder.chain(termux, PathBytes.of("/data/data/com.termux/files/homex")).isEmpty(),
        )
        assertTrue(
            "an ancestor is not below its descendant",
            TreeBuilder.chain(PathBytes.of("/a/b"), PathBytes.of("/a")).isEmpty(),
        )
    }

    @Test
    fun anUnlistedAncestorHidesADeepDirectoryUntilTheChainIsListed() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("tree_chain")
        val docs = File(root, "Documents").apply { mkdirs() }
        val photos = File(docs, "photos").apply { mkdirs() }
        File(photos, "holiday.jpg").writeText("photo")
        val parent = PathBytes.of(docs.absolutePath)
        val target = PathBytes.of(photos.absolutePath)
        val expanded = setOf(parent, target)
        val photosModel = listing(ctx, photos)
        val parentModel = listing(ctx, docs)

        // The target is expanded *and* listed, but its parent is not: the walk
        // stops at the parent, which is exactly the device's broken screen.
        val broken = TreeBuilder.build(
            parent,
            expanded,
            TreeBuilder.MAX_ROWS,
            modelOf = { if (it == target) photosModel else null },
        )
        assertEquals("no rows without the ancestor's listing", 0, broken.rows.size)

        // Listing the chain (what the chain returns) reaches the target's rows.
        val chain = TreeBuilder.chain(parent, target)
        assertEquals(listOf(parent, target), chain)
        val models = mapOf(parent to parentModel, target to photosModel)
        val fixed = TreeBuilder.build(
            parent,
            expanded,
            TreeBuilder.MAX_ROWS,
            modelOf = { models[it] },
        )
        assertTrue(
            "the target has its own directory row",
            fixed.rows.any { it.pathBytes == target && it.isDir() },
        )
        assertEquals(
            "and its children follow it",
            target.child("holiday.jpg"),
            fixed.rows.last().pathBytes,
        )
        assertEquals("photos row + holiday.jpg", 2, fixed.rows.size)

        // Listing the chain alone is not enough: the walk descends only into a
        // directory that is in `expanded`.  The pane must expand the chain too
        // (PaneFragment.listChainTo does both from one `chain` result).
        val notExpanded = TreeBuilder.build(
            parent,
            setOf(parent),
            TreeBuilder.MAX_ROWS,
            modelOf = { models[it] },
        )
        assertEquals("the target row without its children", 1, notExpanded.rows.size)
        assertTrue(notExpanded.rows.any { it.pathBytes == target && it.isDir() })
    }
}
