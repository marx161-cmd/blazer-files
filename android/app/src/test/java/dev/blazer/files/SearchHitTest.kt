package dev.blazer.files

import dev.blazer.files.logic.JobSources
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.SelectionEntry
import dev.blazer.files.ui.Row
import dev.blazer.files.ui.SearchHitRow
import dev.blazer.files.wire.JobSnapshot
import dev.blazer.files.wire.ListingModel
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * Review F7 / proof P6: the bridge sends search hits as a path **relative to
 * the search root** ("sub/report.txt").  Building a row used to require
 * `root.child("sub/report.txt")`, which throws, and one nested hit dropped the
 * whole batch.
 *
 * Now the relative path is split once into (parent, last segment); the row and
 * its selection use the same split, so a nested hit can be selected, deleted
 * and only it disappears.
 */
class SearchHitTest {

    private fun searchAll(ctx: Long, root: File, query: String): List<ListingModel> {
        val handle = NativeBridge.nativeSearchStart(
            ctx,
            HostTestSupport.loc(root.absolutePath),
            query.toByteArray(),
            1000,
        )
        assertTrue("search handle: ${NativeBridge.nativeLastError()}", handle > 0)
        val batches = ArrayList<ListingModel>()
        val start = System.currentTimeMillis()
        while (System.currentTimeMillis() - start < 15_000) {
            fun drain() {
                val batch = NativeBridge.nativeSearchPoll(ctx, handle)
                if (batch != null && batch.isNotEmpty() && ListingModel.isListing(batch)) {
                    batches.add(ListingModel(batch))
                }
            }
            drain()
            if (NativeBridge.nativeSearchDone(handle)) {
                drain()
                break
            }
            Thread.sleep(10)
        }
        NativeBridge.nativeSearchFree(handle)
        return batches
    }

    @Test
    fun nestedHitsBecomeRowsWithoutThrowing() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("search_hits")
        File(root, "sub/deeper").mkdirs()
        File(root, "report-top.txt").writeText("1")
        File(root, "sub/report-sub.txt").writeText("2")
        File(root, "sub/deeper/report-deep.txt").writeText("3")

        val rootPath = PathBytes.of(root.absolutePath)
        val models = searchAll(ctx, root, "report")
        assertTrue("the search returned something", models.isNotEmpty())

        val rows = ArrayList<SearchHitRow>()
        for (model in models) {
            for (pos in 0 until model.positions) {
                val entry = model.entryIndexAt(pos)
                // The old code threw here on the first nested hit.
                rows.add(
                    SearchHitRow(
                        relativeNameBytes = model.nameBytes(entry),
                        rootPath = rootPath,
                        isDir = model.isDir(entry),
                        size = model.size(entry),
                        mtimeNs = model.mtimeNs(entry),
                        entryView = null,
                    )
                )
            }
        }
        assertEquals(3, rows.size)
        val nested = rows.first { it.nameBytes.contentEquals("report-sub.txt".toByteArray()) }
        assertEquals("report-sub.txt", String(nested.nameBytes))
        assertTrue("parent is the sub-folder", nested.parentPath.display.endsWith("/sub"))
        assertEquals(rootPath.child("sub").child("report-sub.txt"), nested.pathBytes)

        // The row and its selection share the split: deleting the nested hit
        // removes exactly that file.
        val row = Row.ofHit(nested, 1)
        assertEquals(nested.parentPath, row.parentPath)
        assertTrue(row.rawName.contentEquals("report-sub.txt".toByteArray()))
        val entry = SelectionEntry(row.parentPath, row.rawName, row.isDir())
        val sources = JobSources.build(listOf(entry))
        val job = NativeBridge.nativeJobSubmit(
            ctx,
            JobSnapshot.JOB_DELETE,
            sources[0],
            sources.toTypedArray(),
            null,
        )
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, job).state)
        assertFalse(File(root, "sub/report-sub.txt").exists())
        assertTrue("the top-level hit survives", File(root, "report-top.txt").exists())
        assertTrue("the deeper hit survives", File(root, "sub/deeper/report-deep.txt").exists())
    }

    @Test
    fun aTopLevelHitStillHasRootAsParent() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("search_top")
        File(root, "needle.txt").writeText("x")
        val rootPath = PathBytes.of(root.absolutePath)
        val models = searchAll(ctx, root, "needle")
        val entry = models.first().let { it.entryIndexAt(0) }
        val hit = SearchHitRow(
            models.first().nameBytes(entry),
            rootPath,
            false,
            models.first().size(entry),
            null,
            null,
        )
        assertEquals(rootPath, hit.parentPath)
        assertEquals("needle.txt", String(hit.nameBytes))
        assertEquals(rootPath.child("needle.txt"), hit.pathBytes)
    }
}
