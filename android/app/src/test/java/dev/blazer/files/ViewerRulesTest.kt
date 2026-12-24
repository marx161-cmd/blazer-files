package dev.blazer.files

import dev.blazer.files.logic.MarkdownHtml
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.ViewerRules
import dev.blazer.files.logic.ViewerRules.Candidate
import dev.blazer.files.logic.ViewerRules.Kind
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** 2026-12-24: the built-in viewers' type rule, neighbour rule, loading window, decoding and limits. */
class ViewerRulesTest {

    @Test
    fun typesByExtension() {
        for (n in listOf("a.jpg", "B.JPEG", "c.png", "d.webp", "e.gif", "f.heic", "g.avif", "h.bmp")) {
            assertEquals(n, Kind.IMAGE, ViewerRules.kindOf(n, null))
        }
        for (n in listOf("x.md", "README.MD", "notes.markdown")) assertEquals(n, Kind.MARKDOWN, ViewerRules.kindOf(n, null))
        val text = listOf(
            "a.txt", "b.log", "c.glsl", "d.frag", "e.vert", "f.comp", "g.sh", "h.json", "i.py", "j.rs", "k.kt",
            "l.toml", "m.yml", "n.yaml", "o.xml", "p.ini", "q.conf", "r.csv", "s.js", "t.ts", "u.c", "v.h",
            "w.cpp", "x.java", "y.gradle", "z.properties",
        )
        for (n in text) assertEquals(n, Kind.TEXT, ViewerRules.kindOf(n, null))
    }

    @Test
    fun otherTypesStayWithOtherApps() {
        for (n in listOf("v.mp4", "s.mp3", "d.pdf", "a.apk", "i.svg", "z.zip", "noext", ".hidden", "trail.")) {
            assertEquals(n, Kind.NONE, ViewerRules.kindOf(n, null))
        }
        assertEquals(Kind.NONE, ViewerRules.kindOf("v.mp4", "video/mp4"))
        assertEquals(Kind.NONE, ViewerRules.kindOf("i.svg", "image/svg+xml"))
    }

    @Test
    fun typeFallsBackToMime() {
        assertEquals(Kind.TEXT, ViewerRules.kindOf("Makefile", "text/x-makefile"))
        assertEquals(Kind.TEXT, ViewerRules.kindOf("weird.xyz", "text/plain"))
        assertEquals(Kind.IMAGE, ViewerRules.kindOf("IMG_0001", "image/jpeg"))
        assertEquals(Kind.MARKDOWN, ViewerRules.kindOf("notes", "text/markdown"))
        // The extension wins over the type.
        assertEquals(Kind.IMAGE, ViewerRules.kindOf("a.jpg", "application/octet-stream"))
    }

    @Test
    fun animationOnlyForGifAndWebp() {
        assertTrue(ViewerRules.mayAnimate("a.gif"))
        assertTrue(ViewerRules.mayAnimate("a.WEBP"))
        assertFalse(ViewerRules.mayAnimate("a.png"))
    }

    private fun p(s: String) = PathBytes.of(s)

    private fun file(dir: String, name: String) = Candidate(p(dir), p("$dir/$name"), false, name, null)

    private fun folder(dir: String, name: String) = Candidate(p(dir), p("$dir/$name"), true, name, null)

    @Test
    fun neighboursAreThePicturesOfTheSameFolderInPaneOrder() {
        val rows = listOf(
            folder("/sdcard", "DCIM"),
            file("/sdcard/DCIM", "z.jpg"), // an open subfolder's file: not a neighbour
            file("/sdcard", "c.png"),
            file("/sdcard", "notes.txt"),
            folder("/sdcard", "Pictures"),
            file("/sdcard/Pictures", "x.jpg"),
            file("/sdcard", "a.jpg"),
            file("/sdcard", "b.webp"),
        )
        val g = ViewerRules.imageGroup(rows, p("/sdcard/a.jpg"))!!
        assertEquals(listOf(2, 6, 7), g.indices) // pane order, not name order
        assertEquals(1, g.position)
        val first = ViewerRules.imageGroup(rows, p("/sdcard/c.png"))!!
        assertEquals(0, first.position)
        val sub = ViewerRules.imageGroup(rows, p("/sdcard/DCIM/z.jpg"))!!
        assertEquals(listOf(1), sub.indices)
    }

    @Test
    fun noGroupForANonPictureOrAMissingRow() {
        val rows = listOf(file("/d", "a.txt"), file("/d", "b.jpg"))
        assertNull(ViewerRules.imageGroup(rows, p("/d/a.txt")))
        assertNull(ViewerRules.imageGroup(rows, p("/d/none.jpg")))
    }

    @Test
    fun aFileListedTwiceIsShownOnce() {
        val rows = listOf(file("/d", "a.jpg"), file("/d", "b.jpg"), file("/d", "a.jpg"))
        val g = ViewerRules.imageGroup(rows, p("/d/b.jpg"))!!
        assertEquals(listOf(0, 1), g.indices)
        assertEquals(1, g.position)
    }

    @Test
    fun loadOrderIsCurrentThenNextThenPrevious() {
        assertEquals(listOf(5, 6, 4), ViewerRules.loadOrder(5, 10))
        assertEquals(listOf(0, 1), ViewerRules.loadOrder(0, 10))
        assertEquals(listOf(9, 8), ViewerRules.loadOrder(9, 10))
        assertEquals(listOf(0), ViewerRules.loadOrder(0, 1))
        assertEquals(emptyList<Int>(), ViewerRules.loadOrder(3, 2))
    }

    @Test
    fun keepWindowIsTwoEitherSide() {
        assertTrue(ViewerRules.keep(3, 5))
        assertTrue(ViewerRules.keep(7, 5))
        assertFalse(ViewerRules.keep(8, 5))
        assertFalse(ViewerRules.keep(2, 5))
    }

    @Test
    fun decodeUtf8AndBoms() {
        val s = "Grüße ✓"
        assertEquals(s, ViewerRules.decode(s.toByteArray(Charsets.UTF_8)).text)
        assertEquals("UTF-8", ViewerRules.decode(s.toByteArray(Charsets.UTF_8)).charset)
        val bom = byteArrayOf(0xEF.toByte(), 0xBB.toByte(), 0xBF.toByte()) + "hi".toByteArray()
        assertEquals("hi", ViewerRules.decode(bom).text)
        val le = byteArrayOf(0xFF.toByte(), 0xFE.toByte()) + "hé".toByteArray(Charsets.UTF_16LE)
        assertEquals("hé", ViewerRules.decode(le).text)
        val be = byteArrayOf(0xFE.toByte(), 0xFF.toByte()) + "hé".toByteArray(Charsets.UTF_16BE)
        assertEquals("UTF-16BE", ViewerRules.decode(be).charset)
        assertEquals("hé", ViewerRules.decode(be).text)
    }

    @Test
    fun decodeFallsBackToWindows1252ThenLatin1() {
        val latin = "Grüße".toByteArray(charset("windows-1252"))
        val d = ViewerRules.decode(latin)
        assertEquals("windows-1252", d.charset)
        assertEquals("Grüße", d.text)
        // 0x81 is undefined in windows-1252: ISO-8859-1 reads every byte.
        val odd = byteArrayOf('a'.code.toByte(), 0x81.toByte(), 0xFC.toByte())
        assertEquals("ISO-8859-1", ViewerRules.decode(odd).charset)
        assertEquals(3, ViewerRules.decode(odd).text.length)
    }

    @Test
    fun aCharacterSplitByTheLimitIsDropped() {
        val bytes = "ab€".toByteArray(Charsets.UTF_8) // € = 3 bytes
        val cut = bytes.copyOf(bytes.size - 1)
        val d = ViewerRules.decode(cut, cut.size, truncated = true)
        assertEquals("UTF-8", d.charset)
        assertEquals("ab", d.text)
        // Without the truncation flag the same bytes are not UTF-8.
        assertEquals("windows-1252", ViewerRules.decode(cut, cut.size, truncated = false).charset)
    }

    @Test
    fun decodeHonoursLength() {
        val buf = "hello world".toByteArray()
        assertEquals("hello", ViewerRules.decode(buf, 5).text)
    }

    @Test
    fun blocksCoverTheTextAndBreakAtLines() {
        val line = "x".repeat(99) + "\n"
        val text = line.repeat(200) // 20,000 chars
        val b = ViewerRules.blocks(text, target = 4096, hardMax = 16384)
        assertEquals(0, b[0])
        for (i in 1 until b.size) {
            assertTrue(b[i] > b[i - 1])
            assertEquals('\n', text[b[i] - 1]) // each block starts after a line break
        }
        assertTrue(b.size in 4..6)
        assertArrayEquals(intArrayOf(0), ViewerRules.blocks(""))
        assertArrayEquals(intArrayOf(0), ViewerRules.blocks("short"))
    }

    @Test
    fun aVeryLongLineIsCutAtTheHardLimit() {
        val text = "y".repeat(50_000)
        val b = ViewerRules.blocks(text, target = 4096, hardMax = 16384)
        assertArrayEquals(intArrayOf(0, 16384, 32768, 49152), b)
    }

    @Test
    fun blocksNeverSplitASurrogatePair() {
        val text = "a".repeat(9) + "😀" + "b".repeat(20)
        val b = ViewerRules.blocks(text, target = 4, hardMax = 10)
        for (i in b) assertFalse(i > 0 && Character.isHighSurrogate(text[i - 1]))
    }

    @Test
    fun copyIsCutAtTheClipboardLimit() {
        val small = "abc"
        assertEquals(small to false, ViewerRules.copyText(small))
        val big = "z".repeat(ViewerRules.COPY_MAX_CHARS + 10)
        val (clip, cut) = ViewerRules.copyText(big)
        assertTrue(cut)
        assertEquals(ViewerRules.COPY_MAX_CHARS, clip.length)
    }

    @Test
    fun limits() {
        assertEquals(4 * 1024 * 1024, ViewerRules.TEXT_MAX_BYTES)
        assertEquals(1024 * 1024, ViewerRules.MARKDOWN_RENDER_MAX_CHARS)
        assertEquals(200_000, ViewerRules.COPY_MAX_CHARS)
        assertEquals("3 / 41", ViewerRules.positionLabel(2, 41))
    }

    @Test
    fun markdownRendersTheCommonSubsetAndEscapes() {
        val html = MarkdownHtml.render("# Title\n\nSome **bold** and `code`.\n\n- one\n- two\n\n<script>x</script>", dark = true)
        assertTrue(html.contains("<h1>Title</h1>"))
        assertTrue(html.contains("<strong>bold</strong>"))
        assertTrue(html.contains("<code>code</code>"))
        assertTrue(html.contains("<li>one</li>"))
        assertFalse(html.contains("<script>"))
        assertTrue(html.contains("&lt;script&gt;"))
        assertTrue(html.contains("#0d1117")) // dark page
        assertFalse(MarkdownHtml.render("x", dark = false).contains("#0d1117"))
    }

    @Test
    fun markdownTablesAndFences() {
        val html = MarkdownHtml.render("| a | b |\n|---|---|\n| 1 | 2 |\n\n```glsl\nvoid main(){}\n```\n")
        assertTrue(html.contains("<th>a</th>"))
        assertTrue(html.contains("<td>2</td>"))
        assertTrue(html.contains("<pre><code class=\"language-glsl\">void main(){}"))
    }
}
