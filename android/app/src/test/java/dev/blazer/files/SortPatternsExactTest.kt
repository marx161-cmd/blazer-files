package dev.blazer.files

import dev.blazer.files.logic.MiniJson
import dev.blazer.files.logic.SortPatterns
import dev.blazer.files.logic.SortRuleSpec
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.File
import java.util.regex.Pattern

/**
 * The RegEx switch of a pattern box (review 2026-12-16, MUST): it rewrites
 * the box only when EVERY line keeps matching exactly the same names, in
 * either direction; otherwise it refuses and names the lines.
 *
 * Exactness is checked twice: here against `java.util.regex` (as close to
 * Rust's `regex` crate as the JVM gets: case-insensitive + Unicode case,
 * `(?s)`; names ending in a line break are left out, where Java's `$`
 * differs), and in Rust by `fs-sort/tests/round2_fixes.rs`, which compiles
 * the committed fixture `fixtures/sort_patterns.json` (written by
 * [fixtureMatchesTheConverter] with `BLAZER_WRITE_FIXTURES=1`) through the
 * real matcher.
 *
 * Names holding a literal `*` are left out of the equality: Rust's
 * `glob_match` lets a pattern `*` facing a name `*` match it as a plain
 * character (no wildcard backtracking from there), so `*x` does not match
 * `*ax`, while the RegEx does.  Changing `glob_match` would change what
 * existing rules match, so this stays a documented limit (MISSING.md §2);
 * FAT/exFAT SD cards cannot hold such names.
 */
class SortPatternsExactTest {

    /** Rust's `fs_sort::glob_match` on lower-cased name and pattern (`matches`). */
    private fun globMatch(name: String, pattern: String): Boolean {
        val n = name.lowercase().codePoints().toArray()
        val p = pattern.lowercase().codePoints().toArray()
        var ni = 0
        var pi = 0
        var star = -1
        var starN = 0
        while (ni < n.size) {
            if (pi < p.size && (p[pi] == '?'.code || p[pi] == n[ni])) {
                ni++; pi++
            } else if (pi < p.size && p[pi] == '*'.code) {
                star = pi; starN = ni; pi++
            } else if (star >= 0) {
                pi = star + 1; starN++; ni = starN
            } else {
                return false
            }
        }
        while (pi < p.size && p[pi] == '*'.code) pi++
        return pi == p.size
    }

    private fun regexFind(name: String, regex: String): Boolean =
        Pattern.compile(regex, Pattern.CASE_INSENSITIVE or Pattern.UNICODE_CASE).matcher(name).find()

    /** Folder lines: Rust matches the folder's name, or its path below the source when relative. */
    private fun dirHit(relDir: String, line: String, regex: Boolean): Boolean {
        val p = line.trimEnd('/')
        val anchored = p.startsWith("/")
        val body = p.trimStart('/')
        val relative = anchored || body.contains('/')
        val target = if (relative) relDir else relDir.substringAfterLast('/')
        return if (regex) regexFind(target, body) else globMatch(target, body)
    }

    @Test
    fun everyWildcardBecomesARegexMatchingTheSameNames() {
        for (w in WILDCARDS) {
            val c = SortPatterns.convert(w, folders = false, toRegex = true)
            val r = c.text ?: error("refused $w: ${c.badLines}")
            for (name in NAMES.filter { !it.endsWith("\n") && !it.contains('*') }) {
                assertEquals("$w vs $r on ${name.replace("\n", "\\n")}", globMatch(name, w), regexFind(name, r))
            }
            // and back, unchanged
            assertEquals(w, SortPatterns.convert(r, folders = false, toRegex = false).text)
        }
        for (w in FOLDERS) {
            val r = SortPatterns.convert(w, folders = true, toRegex = true).text ?: error("refused $w")
            assertTrue(SortPatterns.isFolderLine(r, regex = true))
            for (d in DIRS) assertEquals("$w vs $r on $d", dirHit(d, w, false), dirHit(d, r, true))
            assertEquals(w, SortPatterns.convert(r, folders = true, toRegex = false).text)
        }
    }

    @Test
    fun aRegexThatIsNoWildcardRefusesTheSwitchAndKeepsTheText() {
        // the review's scenario: an Exclude regex `invoice` (anywhere in the
        // name) must not become the wildcard `invoice` (only that exact name)
        val box = "(?s)^.*\\.tmp$\ninvoice\n\n(?s)^cache$/"
        val c = SortPatterns.convert(box, folders = true, toRegex = false)
        assertNull(c.text)
        assertEquals(listOf(2), c.badLines)
        // the include box too
        for (re in listOf("^IMG_", "\\d{4}", "^IMG_.*$" /* no (?s): `.` misses line breaks */, "(?s)^a\\/b$", "(?s)^.*$|x")) {
            val r = SortPatterns.convert("(?s)^ok$\n$re", folders = false, toRegex = false)
            assertNull(re, r.text)
            assertEquals(re, listOf(2), r.badLines)
        }
        // a RegEx file line whose wildcard would end in `/` (= a folder line)
        assertEquals(listOf(1), SortPatterns.convert("(?s)^a/$", folders = true, toRegex = false).badLines)
        // a folder line naming no folder, or a line of spaces, never converts
        assertEquals(listOf(1, 2), SortPatterns.convert("/\n  \nok/", folders = true, toRegex = true).badLines)
        assertEquals(listOf(1), SortPatterns.convert("  ", folders = false, toRegex = false).badLines)
        // all lines or none: a good line is not rewritten when another is bad
        assertNull(SortPatterns.convert("IMG_*\n/", folders = true, toRegex = true).text)
        // fully empty lines stay
        assertEquals("(?s)^a$\n\n(?s)^b$", SortPatterns.convert("a\n\nb", folders = false, toRegex = true).text)
    }

    /** Through the host library: what the editor saves keeps its spaces; blank lines are errors at save. */
    @Test
    fun spacesReachRustAndBlankLinesAreErrorsAtSave() {
        HostTestSupport.requireLibrary()
        val base = SortRuleSpec(
            id = 1, name = "p", source = "/storage/emulated/0/Download", recursive = false,
            action = SortRuleSpec.Act.DELETE, dest = "", template = "", extensions = emptyList(),
            kinds = emptyList(), conflict = SortRuleSpec.Conflict.KEEP_BOTH, minAgeDays = null,
        )
        fun errors(r: SortRuleSpec) = MiniJson.arr(
            MiniJson.obj(MiniJson.parse(String(NativeBridge.nativeSortValidate(r.toJson().toByteArray())!!)))["errors"]
        )
        val spaced = base.copy(namePatterns = SortPatterns.lines("^ \n\nx"), nameRegex = true)
        assertEquals(listOf("^ ", "x"), spaced.namePatterns)
        assertTrue(spaced.toJson().contains("\"Regexes\":[\"^ \",\"x\"]"))
        assertEquals(0, errors(spaced).size)
        for (bad in listOf(
            base.copy(namePatterns = SortPatterns.lines("a\n  ")),
            base.copy(excludePatterns = SortPatterns.lines("/")),
            base.copy(excludePatterns = SortPatterns.lines("*.tmp\n /"), excludeRegex = true),
        )) {
            assertTrue(bad.toJson(), errors(bad).isNotEmpty())
        }
    }

    @Test
    fun fixtureMatchesTheConverter() {
        val text = fixtureText()
        if (System.getenv("BLAZER_WRITE_FIXTURES") == "1") {
            File("src/test/resources/fixtures/$FIXTURE").writeText(text)
        }
        val committed = javaClass.classLoader!!.getResourceAsStream("fixtures/$FIXTURE")
            ?.readBytes()?.toString(Charsets.UTF_8)
        assertEquals("regenerate with BLAZER_WRITE_FIXTURES=1", text, committed)
    }

    /** What Rust checks: each converted line, the names and folder paths to try. */
    private fun fixtureText(): String = buildString {
        val q = { s: String -> SortRuleSpec.q(s) }
        append("{\n\"files\":[\n")
        append(WILDCARDS.joinToString(",\n") { w ->
            "{\"wildcard\":${q(w)},\"regex\":${q(SortPatterns.convert(w, false, true).text!!)}}"
        })
        append("\n],\n\"folders\":[\n")
        append(FOLDERS.joinToString(",\n") { w ->
            "{\"wildcard\":${q(w)},\"regex\":${q(SortPatterns.convert(w, true, true).text!!)}}"
        })
        append("\n],\n\"names\":[").append(NAMES.joinToString(",") { q(it) }).append("],\n")
        append("\"dirs\":[").append(DIRS.joinToString(",") { q(it) }).append("]\n}\n")
    }

    companion object {
        const val FIXTURE = "sort_patterns.json"

        val WILDCARDS = listOf(
            "IMG_*", "*.jpg", "?.txt", "a.b", "a+b", "x(1)*", "[x]", "^a$", "a|b", "{x}", "a\\b",
            "café*", "*", "?", "**", "*.tmp", " leading*", "*trailing ", "日本*", "*?*",
            "a*b*c", "x.y.z", "....", "invoice", "*invoice*", "Ünï*", "#a&b-c~d", "a\\", "$",
        )

        val FOLDERS = listOf(
            "cache/", "/top/", "a/b*/", "Cache/", "*cache*/", "/x.y/", "/a/b/", "my cache/", "a\\/",
        )

        val NAMES = listOf(
            "IMG_1.jpg", "img_2.JPG", "IMG_.jpg", "xIMG_1.jpg", "a.b", "axb", "a+b", "aab", "x(1).txt",
            "x1.txt", "[x]", "x", "^a$", "a", "a|b", "{x}", "a\\b", "ab", "café.png", "CAFÉ.PNG",
            "cafe.png", "new\nline.txt", "tab\tname", "", ".hidden", " leading", "trailing ", "a.tmp",
            "b.TMP", "a.tmpx", "invoice", "invoice_2026.pdf", "my invoice", "日本.txt", "Ünïcödé",
            "x.y.z", "xaycz", "?", "*", "...", "....", "#a&b-c~d", "a\\", "$", "end\n",
        )

        val DIRS = listOf(
            "cache", "x/cache", "Cache", "cachet", "top", "x/top", "a/b", "a/bee", "z/a/bee", "my cache",
            "x.y", "xzy", "a/b/c", "a\\", "mycachefolder",
        )
    }
}
