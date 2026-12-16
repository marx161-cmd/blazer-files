package dev.blazer.files

import dev.blazer.files.logic.MiniJson
import dev.blazer.files.logic.RuleStore
import dev.blazer.files.logic.SortRuleSpec
import dev.blazer.files.ui.SorterStore
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File

/**
 * Import never changes what a rule matches (review 2026-12-16): a rule the
 * editor cannot hold exactly is refused and named, never flattened.
 */
class SorterImportTest {

    /** A core rule JSON with one field replaced (`"key":value` text). */
    private fun core(
        sources: String = """[{"path":"/sd/in","recursive":true,"max_depth":32},{"path":"/sd/in2","recursive":true,"max_depth":32}]""",
        matcher: String = "",
        conflict: String = "\"conflict\":\"RenameSuffix\",",
        triggers: String = """"triggers":{"on_arrival":null,"shortcut":false}""",
        action: String = """{"Move":{"dest":{"root":"/sd/out","template":"","mirror_source_subdirs":false}}}""",
    ) = """{"id":3,"name":"imp","enabled":true,"sources":$sources,"action":$action,
        "matcher":{"extensions":"Any","kinds":[],"name":null,"exclude":[],"exclude_dirs":[],
        "min_size":null,"max_size":null,"min_age_days":null,"max_age_days":null,"include_hidden":false,
        "skip_incomplete":true${if (matcher.isEmpty()) "" else ",$matcher"}},$conflict$triggers,"schema_version":1}"""

    private fun import(json: String): Pair<SortRuleSpec?, String?> {
        // the matcher overrides come last: a repeated key replaces the earlier one
        return SortRuleSpec.fromCore(MiniJson.obj(MiniJson.parse(json)))
    }

    private fun refused(json: String, why: String) {
        val (r, reason) = import(json)
        assertNull("imported: $json", r)
        assertTrue("$reason does not say $why", reason!!.contains(why))
    }

    @Test
    fun aPlainRuleImportsExactly() {
        val (r, why) = import(core())
        assertNull(why)
        r!!
        assertEquals(listOf("/sd/in", "/sd/in2"), r.sources)
        assertTrue(r.recursive)
        // and what it exports is what came in (sources, depth, flags)
        val back = MiniJson.obj(MiniJson.parse(r.toJson()))
        assertEquals(MiniJson.obj(MiniJson.parse(core()))["sources"], back["sources"])
    }

    @Test
    fun sourcesTheEditorCannotHoldAreRefused() {
        refused(core(sources = """[{"path":"/a","recursive":true},{"path":"/b","recursive":false}]"""), "subfolders")
        refused(core(sources = """[{"path":"/a","recursive":true,"max_depth":5}]"""), "depth of 5")
        refused(core(sources = """[{"path":"/a","recursive":"yes"}]"""), "subfolders")
        refused(core(sources = """[{"path":7}]"""), "source folder")
        // absent fields are serde's defaults (not recursive, depth 32)
        assertNotNull(import(core(sources = """[{"path":"/a"},{"path":"/b","recursive":false}]""")).first)
    }

    @Test
    fun numbersMustBeWholeAndInRange() {
        refused(core(matcher = "\"min_size\":1.5"), "minimum size is not a whole number")
        refused(core(matcher = "\"max_size\":1e3"), "maximum size is not a whole number")
        refused(core(matcher = "\"min_size\":-1"), "minimum size is out of range")
        refused(core(matcher = "\"max_size\":99999999999999999999"), "maximum size is not a whole number")
        refused(core(matcher = "\"min_age_days\":4294967295"), "minimum age is out of range")
        refused(core(matcher = "\"max_age_days\":\"3\""), "maximum age is not a whole number")
        val (r, _) = import(core(matcher = "\"min_size\":9223372036854775807,\"max_age_days\":2147483647"))
        assertEquals(Long.MAX_VALUE, r!!.minSizeBytes)
        assertEquals(Int.MAX_VALUE, r.maxAgeDays)
    }

    @Test
    fun patternsTheBoxWouldReadDifferentlyAreRefused() {
        // a folder RegEx ending in `\`: `abc\/` in the box is a FILE regex
        refused(core(matcher = """"exclude_dirs":[{"Regexes":["abc\\"]}]"""), "would read as a file name")
        // a file exclude ending in `/` would become a folder line
        refused(core(matcher = """"exclude":[{"Globs":["foo/"]}]"""), "would read as a folder")
        refused(core(matcher = """"exclude":[{"Regexes":["foo/"]}]"""), "would read as a folder")
        // ...but an escaped `\/` file regex stays a file line
        assertNotNull(import(core(matcher = """"exclude":[{"Regexes":["foo\\/"]}]""")).first)
        refused(core(matcher = """"name":{"Globs":["a","  "]}"""), "blank")
        refused(core(matcher = """"name":{"Regex":"a\nb"}"""), "several lines")
        refused(core(matcher = """"name":{"Globs":[""]}"""), "blank")
        refused(core(matcher = """"name":{"Glob":["x"]}"""), "unreadable")
        // a RegEx `invoice` stays a RegEx (anywhere in the name), never a wildcard
        val (r, _) = import(core(matcher = """"exclude":[{"Regexes":["invoice"]}]"""))
        assertEquals(listOf("invoice"), r!!.excludePatterns)
        assertTrue(r.excludeRegex)
        // spaces stay
        assertEquals(listOf("^ "), import(core(matcher = """"name":{"Regexes":["^ ",""]}""")).first!!.namePatterns)
    }

    @Test
    fun settingsTheEditorDoesNotShowAreRefused() {
        refused(core(conflict = "\"conflict\":\"Merge\","), "conflict")
        assertEquals(SortRuleSpec.Conflict.SKIP, import(core(conflict = "")).first!!.conflict)
        refused(core(triggers = """"triggers":{"on_arrival":{"quiet_ms":500,"settle_checks":2}}"""), "arrival timings")
        refused(core(triggers = """"triggers":{"on_arrival":{"quiet_ms":2000,"settle_checks":5}}"""), "arrival timings")
        refused(core(triggers = """"triggers":{"on_arrival":null,"shortcut":true}"""), "shortcut")
        assertTrue(import(core(triggers = """"triggers":{"on_arrival":{}}""")).first!!.onArrival)
        refused(core(matcher = "\"skip_incomplete\":false"), "unfinished downloads")
        refused(core(matcher = """"kinds":["Image"],"extensions":{"Set":["jpg"]}"""), "both types and extensions")
    }

    @Test
    fun refusedRulesAreNamedAndTheRestImports() {
        val good = SortRuleSpec(
            id = 4, name = "ok", source = "/sd/a", recursive = false, action = SortRuleSpec.Act.MOVE,
            dest = "/sd/b", template = "", extensions = emptyList(), kinds = emptyList(),
            conflict = SortRuleSpec.Conflict.SKIP, minAgeDays = null,
        )
        val text = SorterStore.exportText(listOf(good), "2026-12-16")
            .replace("]}", "," + core(matcher = "\"min_size\":2.5") + "]}")
        val (ok, why) = SorterStore.parseExport(text)!!
        assertEquals(listOf("ok"), ok.map { it.name })
        assertEquals(1, why.size)
        assertTrue(why[0], why[0].startsWith("imp: "))
    }

    /**
     * An import on one thread and toggles on another, through two stores over
     * the same backing string (as the app's background and main thread do):
     * no change is lost, ids stay unique, names get "(2)".
     */
    @Test
    fun importAndTogglesThroughTheStoreNeverLoseAChange() {
        val backing = java.util.concurrent.atomic.AtomicReference("")
        fun store() = RuleStore({ backing.get() }, { text ->
            // a slow writer widens any race
            Thread.yield()
            backing.set(text)
        })
        val first = store().add(
            SortRuleSpec(
                id = 0, name = "one", source = "/sd/a", recursive = false, action = SortRuleSpec.Act.MOVE,
                dest = "/sd/b", template = "", extensions = emptyList(), kinds = emptyList(),
                conflict = SortRuleSpec.Conflict.SKIP, minAgeDays = null,
            )
        )
        val n = 300
        val importer = Thread {
            val s = store()
            repeat(n) { s.add(first.copy(id = 0, name = "imp", enabled = false)) }
        }
        var last = true
        val toggler = Thread {
            val s = store()
            repeat(n) { i ->
                last = i % 2 == 0
                s.setEnabled(first.id, last)
            }
        }
        importer.start(); toggler.start(); importer.join(); toggler.join()
        val rules = store().rules()
        assertEquals(n + 1, rules.size)
        assertEquals(rules.size, rules.map { it.id }.toSet().size)
        assertEquals(rules.size, rules.map { it.name }.toSet().size)
        assertEquals(last, rules.first { it.id == first.id }.enabled)
        assertNull(store().setEnabled(9999, true))
        // restoring a deleted rule keeps its id while free, and its name
        val s = store()
        s.remove(first.id)
        assertEquals(first.id, s.add(first, keepId = true, uniqueName = false).id)
        assertEquals("one", s.add(first, keepId = true, uniqueName = false).name)
        assertTrue(s.rules().count { it.name == "one" } == 2)
    }

    /**
     * Run-of-a-preview checks the rule as STORED (SorterUi.runPreview sends
     * the stored rule): an edit saved after the preview refuses the run.
     */
    @Test
    fun aRuleEditedAfterItsPreviewDoesNotRun() {
        HostTestSupport.requireLibrary()
        val ctx = HostTestSupport.context()
        val root = HostTestSupport.workDir("sorter-preview-stored")
        val src = File(root, "in").apply { mkdirs() }
        val dest = File(root, "out").apply { mkdirs() }
        File(src, "a.jpg").writeText("a")
        val backing = java.util.concurrent.atomic.AtomicReference("")
        val store = RuleStore({ backing.get() }, { backing.set(it) })
        val rule = store.add(
            SortRuleSpec(
                id = 0, name = "p", source = src.absolutePath, recursive = false, action = SortRuleSpec.Act.MOVE,
                dest = dest.absolutePath, template = "", extensions = emptyList(), kinds = emptyList(),
                conflict = SortRuleSpec.Conflict.SKIP, minAgeDays = null,
            )
        )
        val journal = File(root, "journal.jsonl").absolutePath.toByteArray()
        val plan = MiniJson.obj(MiniJson.parse(String(NativeBridge.nativeSortPreview(ctx, rule.toJson().toByteArray(), journal, null)!!)))
        val planId = MiniJson.long(plan["plan_id"])
        // edited and saved while the preview dialog was open
        store.save(rule.copy(extensions = listOf("png")))
        val stored = store.rules().first { it.id == rule.id }
        assertNull(NativeBridge.nativeSortRunPreview(ctx, planId, stored.toJson().toByteArray(), journal))
        assertTrue(File(src, "a.jpg").exists())
    }
}
