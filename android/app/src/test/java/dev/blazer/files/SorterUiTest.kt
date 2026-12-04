package dev.blazer.files

import dev.blazer.files.logic.MiniJson
import dev.blazer.files.logic.SortRuleSpec
import dev.blazer.files.wire.JobSnapshot
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Assert.fail
import org.junit.Test
import java.io.File

/**
 * Step 4, sorter UI: the rule's store line and JSON, the small JSON reader, and
 * the contract that matters most — the JSON the editor writes is the JSON
 * `fs_sort::SortRule` reads — proven through the host library: preview, run as
 * a job, history, undo.
 */
class SorterUiTest {

    private fun rule(src: String, dest: String, name: String = "Photos \"tab\"\tand | pipe") = SortRuleSpec(
        id = 3,
        name = name,
        source = src,
        recursive = true,
        action = SortRuleSpec.Act.MOVE,
        dest = dest,
        template = "{kind}",
        extensions = listOf("jpg"),
        kinds = emptyList(),
        conflict = SortRuleSpec.Conflict.KEEP_BOTH,
        minAgeDays = null,
    )

    @Test
    fun storeLineRoundTripsAnyCharacter() {
        val r = rule("/sd/Down load", "/sd/Pictures,%x", name = "a\tb\nc|d%e,é")
        val back = SortRuleSpec.decode(r.encode())
        assertEquals(r, back)
        assertFalse(r.encode().contains('\n'))
        assertNull(SortRuleSpec.decode("garbage"))
        assertNull(SortRuleSpec.decode("2\tx"))
    }

    @Test
    fun extensionsAreParsedOrRefused() {
        assertEquals(listOf("jpg", "png", "heic"), SortRuleSpec.parseExtensions("jpg, .PNG  heic;jpg"))
        assertEquals(emptyList<String>(), SortRuleSpec.parseExtensions("  "))
        assertNull(SortRuleSpec.parseExtensions("jpg, *.png"))
        assertNull(SortRuleSpec.parseExtensions("a/b"))
    }

    @Test
    fun miniJsonReadsWhatTheBridgeWrites() {
        val v = MiniJson.obj(MiniJson.parse("""{"a":[1,2.5,"x\n\"y\"é",true,null],"b":{},"c":-3}"""))
        val a = MiniJson.arr(v["a"])
        assertEquals(1L, a[0])
        assertEquals(2.5, a[1])
        assertEquals("x\n\"y\"é", a[2])
        assertEquals(true, a[3])
        assertNull(a[4])
        assertEquals(emptyMap<String, Any?>(), v["b"])
        assertEquals(-3L, MiniJson.long(v["c"]))
        for (bad in listOf("{", "[1,]", "{\"a\" 1}", "\"open", "1 2", "")) {
            try {
                MiniJson.parse(bad)
                fail("accepted $bad")
            } catch (e: IllegalArgumentException) {
                // expected
            }
        }
    }

    @Test
    fun editorJsonIsTheCoreRuleAndRunsEndToEnd() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("sorter-ui")
        val src = File(root, "Download").apply { mkdirs() }
        File(src, "sub").mkdirs()
        File(src, "a.jpg").writeText("a")
        File(src, "sub/b.jpg").writeText("bb")
        File(src, "notes.txt").writeText("keep")
        val dest = File(root, "Pictures")
        val r = rule(src.absolutePath, dest.absolutePath)
        val json = r.toJson().toByteArray(Charsets.UTF_8)

        // Preview: Rust accepts the editor's JSON, two matches, nothing moved.
        val plan = MiniJson.obj(MiniJson.parse(String(NativeBridge.nativeSortPlan(ctx, json, null)!!)))
        assertEquals(plan.toString(), 0, MiniJson.arr(plan["errors"]).size)
        assertEquals(2L, MiniJson.long(plan["proceed"]))
        assertEquals(1L, MiniJson.long(plan["rejected"]))
        val first = MiniJson.obj(MiniJson.arr(plan["items"])[0])
        assertTrue(MiniJson.str(first["dst"]).endsWith("/Pictures/image/a.jpg"))
        assertTrue(File(src, "a.jpg").exists())

        // An invalid rule comes back as errors, not as a plan.
        val bad = r.copy(dest = File(src, "inside").absolutePath)
        val badPlan = MiniJson.obj(MiniJson.parse(String(NativeBridge.nativeSortPlan(ctx, bad.toJson().toByteArray(), null)!!)))
        assertTrue(MiniJson.arr(badPlan["errors"]).isNotEmpty())

        // Run: one job; the files move.
        val journal = File(root, "sorter/journal.jsonl").absolutePath.toByteArray()
        val job = NativeBridge.nativeSortRun(ctx, json, journal, null)
        assertTrue("run: ${NativeBridge.nativeLastError()}", job > 0)
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, job).state)
        assertTrue(File(dest, "image/a.jpg").exists())
        assertTrue(File(dest, "image/b.jpg").exists())

        // History, then undo puts them back.
        val runs = MiniJson.arr(MiniJson.parse(String(NativeBridge.nativeSortHistory(journal)!!)))
        assertEquals(1, runs.size)
        val run = MiniJson.obj(runs[0])
        assertEquals(2L, MiniJson.long(run["done"]))
        assertEquals(r.name, MiniJson.str(run["rule_name"]))
        val report = MiniJson.obj(MiniJson.parse(String(NativeBridge.nativeSortUndo(ctx, journal, MiniJson.long(run["run_id"]))!!)))
        assertEquals(2L, MiniJson.long(report["restored"]))
        assertEquals("bb", File(src, "sub/b.jpg").readText())
    }

    // ---- step 5: Delete rules (into the trash), on/off, run on arrival

    @Test
    fun versionOneLinesStillDecodeAndVersionTwoRoundTrips() {
        val v1 = listOf("1", "4", "old", "/sd/a", "0", "1", "/sd/b", "", "jpg", "", "SKIP", "")
            .joinToString("\t") { java.net.URLEncoder.encode(it, "UTF-8") }
        val r = SortRuleSpec.decode(v1)!!
        assertEquals(SortRuleSpec.Act.COPY, r.action)
        assertTrue(r.enabled)
        assertFalse(r.onArrival)
        val d = rule("/sd/x", "").copy(action = SortRuleSpec.Act.DELETE, enabled = false, onArrival = true, minAgeDays = 30)
        assertEquals(d, SortRuleSpec.decode(d.encode()))
        assertTrue(d.summary().startsWith("(off) delete"))
        assertTrue(d.summary(), d.summary().contains("→ trash") && d.summary().contains("on arrival"))
    }

    @Test
    fun aRuleThatBecomesADeleteRuleIsSavedOff() {
        val move = rule("/sd/a", "/sd/b")
        val newDelete = SortRuleSpec.forSave(move.copy(action = SortRuleSpec.Act.DELETE), null)
        assertFalse(newDelete.enabled)
        assertEquals("", newDelete.dest)
        // switched from Move to Delete: off again
        assertFalse(SortRuleSpec.forSave(move.copy(action = SortRuleSpec.Act.DELETE), move).enabled)
        // an existing Delete rule that is on stays on when edited
        val onDelete = newDelete.copy(enabled = true)
        assertTrue(SortRuleSpec.forSave(onDelete.copy(name = "x"), onDelete).enabled)
        // Move/Copy rules are saved on
        assertTrue(SortRuleSpec.forSave(move, null).enabled)
        assertTrue(SortRuleSpec.localProblems(newDelete).isEmpty())
    }

    @Test
    fun deleteAndArrivalJsonIsTheCoreRule() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("sorter-ui-trash")
        val src = File(root, "old").apply { mkdirs() }
        File(src, "x.jpg").writeText("x")
        val trash = File(root, "files/sorter/trash").absolutePath.toByteArray()
        val journal = File(root, "files/sorter/journal.jsonl").absolutePath.toByteArray()
        val off = SortRuleSpec.forSave(rule(src.absolutePath, "").copy(action = SortRuleSpec.Act.DELETE), null)
        val on = off.copy(enabled = true)
        assertTrue(on.toJson().contains("\"action\":\"Delete\""))

        // Preview names the trash; nothing moves.
        val plan = MiniJson.obj(MiniJson.parse(String(NativeBridge.nativeSortPlan(ctx, on.toJson().toByteArray(), trash)!!)))
        assertEquals(plan.toString(), 1L, MiniJson.long(plan["proceed"]))
        assertEquals("trash", MiniJson.str(MiniJson.obj(MiniJson.arr(plan["items"])[0])["outcome"]))
        assertTrue(File(src, "x.jpg").exists())
        // An off rule cannot watch; an on rule with arrival can, and stops.
        assertTrue(NativeBridge.nativeSortWatchStart(ctx, off.toJson().toByteArray(), journal, trash) < 0)
        val w = NativeBridge.nativeSortWatchStart(ctx, on.copy(onArrival = true).toJson().toByteArray(), journal, trash)
        assertTrue("watch: ${NativeBridge.nativeLastError()}", w > 0)
        assertEquals(1, NativeBridge.nativeSortWatchStop(w))

        // Run: to the trash; again = nothing to do (0); undo restores.
        val job = NativeBridge.nativeSortRun(ctx, on.toJson().toByteArray(), journal, trash)
        assertTrue("run: ${NativeBridge.nativeLastError()}", job > 0)
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, job).state)
        assertFalse(File(src, "x.jpg").exists())
        assertEquals(0L, NativeBridge.nativeSortRun(ctx, on.toJson().toByteArray(), journal, trash))
        val run = MiniJson.obj(MiniJson.arr(MiniJson.parse(String(NativeBridge.nativeSortHistory(journal)!!)))[0])
        assertEquals("trash", MiniJson.str(run["op"]))
        val report = MiniJson.obj(MiniJson.parse(String(NativeBridge.nativeSortUndo(ctx, journal, MiniJson.long(run["run_id"]))!!)))
        assertEquals(1L, MiniJson.long(report["restored"]))
        assertEquals("x", File(src, "x.jpg").readText())
    }
}
