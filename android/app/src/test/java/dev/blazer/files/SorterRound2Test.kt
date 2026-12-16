package dev.blazer.files

import dev.blazer.files.logic.MiniJson
import dev.blazer.files.logic.SortPatterns
import dev.blazer.files.logic.SortRuleSpec
import dev.blazer.files.ui.SorterStore
import dev.blazer.files.ui.SorterUi
import dev.blazer.files.wire.JobSnapshot
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.net.URLEncoder

/**
 * Round 2 of the sorter: the editor's advanced fields (store v3, JSON the core
 * reads), FilePipe's pattern boxes, folder excludes, previewed runs, import /
 * export and the size fields.
 */
class SorterRound2Test {

    private fun base(src: String = "/sd/in", dest: String = "/sd/out") = SortRuleSpec(
        id = 7,
        name = "r2",
        source = src,
        recursive = true,
        action = SortRuleSpec.Act.MOVE,
        dest = dest,
        template = "",
        extensions = emptyList(),
        kinds = emptyList(),
        conflict = SortRuleSpec.Conflict.KEEP_BOTH,
        minAgeDays = null,
    )

    private fun full() = base().copy(
        extraSources = listOf("/sd/a,b", "/sd/c d%"),
        namePatterns = listOf("IMG_*", "a,b?"),
        nameRegex = false,
        excludePatterns = listOf("*.tmp", "cache/", "/top/"),
        excludeRegex = false,
        minSizeBytes = 1_572_864,
        maxSizeBytes = 10,
        maxAgeDays = 9,
        includeHidden = true,
        mirror = true,
        kinds = listOf("Image", "Video"),
    )

    private fun enc(vararg f: String) = f.joinToString("\t") { URLEncoder.encode(it, "UTF-8") }

    @Test
    fun oldLinesKeepTheirMeaningAndV3RoundTrips() {
        // A version-2 Delete rule reads with every advanced field unused, and
        // its JSON is the old JSON (plus an empty exclude_dirs).
        val v2 = enc("2", "4", "logs", "/sd/x", "1", "DELETE", "", "", "log", "", "SKIP", "30", "1", "1")
        val r = SortRuleSpec.decode(v2)!!
        assertFalse(r.usesAdvanced)
        assertEquals(listOf("/sd/x"), r.sources)
        val json = r.toJson()
        assertTrue(json, json.contains("\"sources\":[{\"path\":\"/sd/x\",\"recursive\":true,\"max_depth\":32}]"))
        assertTrue(
            json,
            json.contains(
                "\"name\":null,\"exclude\":[],\"exclude_dirs\":[],\"min_size\":null,\"max_size\":null," +
                    "\"min_age_days\":30,\"max_age_days\":null,\"include_hidden\":false,\"skip_incomplete\":true"
            ),
        )
        val v1 = enc("1", "4", "old", "/sd/a", "0", "1", "/sd/b", "", "jpg", "", "SKIP", "")
        assertFalse(SortRuleSpec.decode(v1)!!.usesAdvanced)
        // v3: every field, odd characters included
        val f = full()
        assertTrue(f.encode().startsWith("4\t")) // round 4: the store writes version 4
        assertEquals(f, SortRuleSpec.decode(f.encode()))
        assertTrue(f.usesAdvanced)
        assertNull(SortRuleSpec.decode(enc("3", "1", "x")))
    }

    @Test
    fun jsonCarriesTheAdvancedFields() {
        val j = full().toJson()
        assertTrue(j, j.contains("{\"path\":\"/sd/c d%\",\"recursive\":true,\"max_depth\":32}"))
        assertTrue(j, j.contains("\"mirror_source_subdirs\":true"))
        assertTrue(j, j.contains("\"name\":{\"Globs\":[\"IMG_*\",\"a,b?\"]}"))
        assertTrue(j, j.contains("\"exclude\":[{\"Globs\":[\"*.tmp\"]}]"))
        assertTrue(j, j.contains("\"exclude_dirs\":[{\"Globs\":[\"cache\",\"/top\"]}]"))
        assertTrue(j, j.contains("\"min_size\":1572864,\"max_size\":10"))
        assertTrue(j, j.contains("\"max_age_days\":9,\"include_hidden\":true"))
        val re = full().copy(nameRegex = true, namePatterns = listOf("^x"), excludeRegex = true, excludePatterns = listOf("a\\/", "/^c$/"))
        val jr = re.toJson()
        assertTrue(jr, jr.contains("\"name\":{\"Regexes\":[\"^x\"]}"))
        // `a\/` ends in an escaped slash: a file pattern, not a folder
        assertTrue(jr, jr.contains("\"exclude\":[{\"Regexes\":[\"a\\\\/\"]}]"))
        assertTrue(jr, jr.contains("\"exclude_dirs\":[{\"Regexes\":[\"/^c$\"]}]"))
        // a Delete rule never mirrors
        val del = SortRuleSpec.forSave(full().copy(action = SortRuleSpec.Act.DELETE), null)
        assertFalse(del.mirror)
    }

    @Test
    fun patternBoxesConvertLikeFilePipe() {
        fun re(t: String, folders: Boolean) = SortPatterns.convert(t, folders, toRegex = true).text
        fun wc(t: String, folders: Boolean) = SortPatterns.convert(t, folders, toRegex = false)
        assertEquals("(?s)^IMG_.*\\.jpg$\n\n(?s)^a.b$", re("IMG_*.jpg\n\na?b", false))
        assertEquals("(?s)^\\(1\\)\\+$", re("(1)+", false))
        assertEquals("(?s)^cache$/\n/(?s)^to.*$/\n(?s)^\\.x$", re("cache/\n/to*/\n.x", true))
        // one real RegEx line refuses the whole switch; the text is not rewritten
        val refused = wc("(?s)^IMG_.*\\.jpg$\n\\d{4}\n/(?s)^to.*$/", true)
        assertNull(refused.text)
        assertEquals(listOf(2), refused.badLines)
        assertEquals("IMG_*.jpg\n/to*/", wc("(?s)^IMG_.*\\.jpg$\n/(?s)^to.*$/", true).text)
        // round trip for any wildcard text
        for (w in listOf("*.tmp", "a?c", "x(1)[2]{3}^$|+.y", "/cache/", "a/b*/")) {
            assertEquals(w, wc(re(w, true)!!, true).text)
        }
        // only line breaks separate lines; spaces stay (`^ ` = a name starting with a space)
        assertEquals(listOf("  a ", " b c", "^ ", "  "), SortPatterns.lines("  a \n\n b c\r\n^ \n  \n"))
        assertTrue(SortPatterns.isFolderLine("x/", regex = false))
        assertFalse(SortPatterns.isFolderLine("x/ ", regex = false))
        assertTrue(SortPatterns.isFolderLine("x/", regex = true))
        assertFalse(SortPatterns.isFolderLine("x\\/", regex = true))
        assertTrue(SortPatterns.isFolderLine("x\\/", regex = false))
    }

    @Test
    fun importReadsWhatExportWrites() {
        val rules = listOf(full(), base().copy(name = "del", action = SortRuleSpec.Act.DELETE, dest = "", onArrival = true))
        val text = SorterStore.exportText(rules, "2026-12-16")
        val (back, refused) = SorterStore.parseExport(text)!!
        assertTrue(refused.isEmpty())
        assertEquals(rules.map { it.copy(id = 0, enabled = false) }, back)
        assertNull(SorterStore.parseExport("{\"format\":\"other\",\"version\":1,\"rules\":[]}"))
        // round 4: a newer version is refused with a reason, not "no such file"
        assertTrue(SorterStore.parseExport("{\"format\":\"blazer-sorter-rules\",\"version\":99,\"rules\":[]}")!!.first.isEmpty())
        assertNull(SorterStore.parseExport("not json"))
        // a rule the editor cannot hold is refused with its reason, the rest imports
        val odd = text.replace("\"extensions\":\"Any\"", "\"extensions\":\"NoExt\"")
        val (ok, why) = SorterStore.parseExport(odd)!!
        assertEquals(0, ok.size)
        assertEquals(2, why.size)
        assertEquals("a", SorterStore.freeName("a", listOf("b")))
        assertEquals("a (3)", SorterStore.freeName("a", listOf("a", "a (2)")))
    }

    @Test
    fun coreJsonWithMixedPatternsImportsWithTheSameMeaning() {
        val core = """{"id":3,"name":"mix","sources":[{"path":"/sd/in","recursive":false}],"action":"Delete",
            "matcher":{"extensions":{"Set":["log"]},"kinds":[],"name":{"Regex":"^a"},
            "exclude":[{"Globs":["*.bak"]},{"Regexes":["^draft"]}],"exclude_dirs":[{"Globs":["cache","/top"]}],
            "min_size":null,"max_size":null,"min_age_days":3,"max_age_days":null,"include_hidden":false,"skip_incomplete":true},
            "conflict":"Skip","triggers":{"on_arrival":null}}"""
        val (r, why) = SortRuleSpec.fromCore(MiniJson.obj(MiniJson.parse(core)))
        assertNull(why)
        r!!
        assertEquals(listOf("^a"), r.namePatterns)
        assertTrue(r.nameRegex && r.excludeRegex)
        assertEquals(listOf("(?s)^.*\\.bak$", "^draft", "(?s)^cache$/", "/(?s)^top$/"), r.excludePatterns)
        assertFalse(r.enabled)
        assertEquals(3, r.minAgeDays)
    }

    @Test
    fun sizesAreExactMegabytes() {
        assertEquals("", SorterUi.mb(null))
        assertEquals("1.5", SorterUi.mb(1_572_864))
        assertEquals(1_572_864L, SorterUi.parseMb("1,5"))
        assertEquals(1000L, SorterUi.parseMb(SorterUi.mb(1000)))
        assertNull(SorterUi.parseMb("  "))
        assertEquals(SorterUi.BAD, SorterUi.parseMb("x"))
        assertEquals(SorterUi.BAD, SorterUi.parseMb("-1"))
    }

    /** Through the host library: the editor's JSON with every field, folder excludes, and Run = the preview. */
    @Test
    fun advancedRuleValidatesPreviewsAndRunsExactlyThePreview() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("sorter-round2")
        val src = File(root, "in").apply { mkdirs() }
        val src2 = File(root, "in2").apply { mkdirs() }
        File(src, "cache").mkdirs()
        File(src, "keep").mkdirs()
        File(src, "IMG_1.jpg").writeText("1")
        File(src, "keep/IMG_2.jpg").writeText("2")
        File(src, "cache/IMG_3.jpg").writeText("3")
        File(src, "other.jpg").writeText("o")
        File(src2, "IMG_4.jpg").writeText("4")
        val dest = File(root, "out")
        val r = base(src.absolutePath, dest.absolutePath).copy(
            extraSources = listOf(src2.absolutePath),
            namePatterns = listOf("IMG_*"),
            excludePatterns = listOf("cache/"),
            mirror = true,
        )
        val json = r.toJson().toByteArray()
        val v = MiniJson.obj(MiniJson.parse(String(NativeBridge.nativeSortValidate(json)!!)))
        assertEquals(v.toString(), 0, MiniJson.arr(v["errors"]).size)
        val bad = r.copy(nameRegex = true, namePatterns = listOf("("))
        val bv = MiniJson.obj(MiniJson.parse(String(NativeBridge.nativeSortValidate(bad.toJson().toByteArray())!!)))
        assertTrue(MiniJson.arr(bv["errors"]).isNotEmpty())

        val journal = File(root, "sorter/journal.jsonl").absolutePath.toByteArray()
        val plan = MiniJson.obj(MiniJson.parse(String(NativeBridge.nativeSortPreview(ctx, json, journal, null)!!)))
        assertEquals(plan.toString(), 3L, MiniJson.long(plan["total"]))
        val planId = MiniJson.long(plan["plan_id"])
        File(src, "IMG_late.jpg").writeText("late")
        val answer = MiniJson.obj(MiniJson.parse(String(NativeBridge.nativeSortRunPreview(ctx, planId, json, journal)!!)))
        assertEquals(0L, MiniJson.long(answer["stale_count"]))
        val job = MiniJson.long(answer["job"])
        assertEquals(JobSnapshot.STATE_DONE, HostTestSupport.waitFinished(ctx, job).state)
        assertTrue(File(dest, "IMG_1.jpg").exists())
        assertTrue(File(dest, "keep/IMG_2.jpg").exists())
        assertTrue(File(dest, "IMG_4.jpg").exists())
        assertTrue(File(src, "cache/IMG_3.jpg").exists())
        assertTrue("not in the preview, not run", File(src, "IMG_late.jpg").exists())
        // used up: a second run of the same preview is refused
        assertNull(NativeBridge.nativeSortRunPreview(ctx, planId, json, journal))
        // pruning a fresh journal drops nothing
        assertEquals(0L, NativeBridge.nativeSortPrune(journal))
    }
}
