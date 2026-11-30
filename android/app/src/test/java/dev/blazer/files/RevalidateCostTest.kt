package dev.blazer.files

import dev.blazer.files.logic.JobSources
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.Selection
import dev.blazer.files.wire.ListingModel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * Review F12 / proof P11: pruning the selection must be O(selected), not
 * O(selected x entries).
 *
 * The old `revalidate` scanned every entry of the parent for every selected
 * item and copied each name; select-all in a 19k folder took 2.3 s on the main
 * thread on every rebuild.  The new one looks the name up in the listing's
 * cached visible set.
 */
class RevalidateCostTest {

    @Test
    fun selectAllPruneIsLinear() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("revalidate_cost")
        val dir = File(root, "big").apply { mkdirs() }
        val n = 10_000
        for (i in 0 until n) File(dir, String.format("IMG_2026%06d.jpg", i)).createNewFile()

        val parent = PathBytes.of(dir.absolutePath)
        val id = NativeBridge.nativeList(ctx, HostTestSupport.loc(dir.absolutePath), 0, false, false)
        val model = ListingModel(NativeBridge.nativeListBytes(ctx, id)!!)
        assertEquals(n, model.positions)
        val models = mapOf(parent to model)

        val rows = dev.blazer.files.logic.TreeBuilder.build(
            parent, setOf(parent), dev.blazer.files.logic.TreeBuilder.MAX_ROWS, modelOf = { models[it] },
        ).rows
        assertEquals(n, rows.size)

        val selection = Selection()
        selection.selectAllIn(parent, rows, model.visibleNameSet())
        assertEquals(n, selection.size)

        // Warm the visible set the way ensureDir does on the IO thread.
        model.visibleNameSet()

        val t0 = System.nanoTime()
        val dropped = JobSources.revalidate(selection, modelOf = { models[it] })
        val first = (System.nanoTime() - t0) / 1e6
        assertEquals(0, dropped)
        assertEquals(n, selection.size)

        val t1 = System.nanoTime()
        JobSources.revalidate(selection, modelOf = { models[it] })
        val second = (System.nanoTime() - t1) / 1e6

        // Review R16 / proof P13: building the job sources must not be
        // O(selected x entries) on the main thread any more.
        val t2 = System.nanoTime()
        val sources = JobSources.build(selection.all, currentModelOf = { models[it] })
        val build = (System.nanoTime() - t2) / 1e6
        assertEquals(n, sources.size)

        println("revalidate with $n selected: first %.1f ms, second %.1f ms, build %.1f ms".format(first, second, build))
        assertTrue("JobSources.build must be linear (%.1f ms for $n)".format(build), build < 700.0)
        // The old code was O(n^2): about 100M name copies at n=10,000.
        assertTrue("revalidate must not be quadratic (first pass %.1f ms)".format(first), first < 700.0)
        assertTrue("the second pass reuses the cached visible set (%.1f ms)".format(second), second < 200.0)
    }

    @Test
    fun tickingOneRowDoesNotBuildEveryPath() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("tick_cost")
        val dir = File(root, "big").apply { mkdirs() }
        for (i in 0 until 2_000) File(dir, "f$i.txt").createNewFile()
        val parent = PathBytes.of(dir.absolutePath)
        val id = NativeBridge.nativeList(ctx, HostTestSupport.loc(dir.absolutePath), 0, false, false)
        val model = ListingModel(NativeBridge.nativeListBytes(ctx, id)!!)
        val rows = dev.blazer.files.logic.TreeBuilder.build(
            parent, setOf(parent), dev.blazer.files.logic.TreeBuilder.MAX_ROWS, modelOf = { model },
        ).rows

        val selection = Selection()
        selection.add(
            dev.blazer.files.logic.SelectionEntry(
                rows[0].parentPath, rows[0].rawName, rows[0].isDir(), rows[0].model, rows[0].entryIndex,
            )
        )
        // The adapter asks `contains(parent, name)` per row; no path is built.
        val t0 = System.nanoTime()
        var hits = 0
        for (row in rows) {
            if (selection.contains(row.parentPath, row.rawName)) hits++
        }
        val ms = (System.nanoTime() - t0) / 1e6
        assertEquals(1, hits)
        assertTrue("contains() over 2,000 rows took %.1f ms".format(ms), ms < 300.0)
    }
}
