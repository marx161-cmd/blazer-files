package dev.blazer.files

import dev.blazer.files.logic.BatchRename
import dev.blazer.files.logic.BatchRename.Item
import dev.blazer.files.logic.BatchRename.Problem
import dev.blazer.files.logic.BatchRename.Spec
import dev.blazer.files.logic.PaneLocation
import dev.blazer.files.logic.RegexRename
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Batch / regex rename (round 4): the pure preview rule. */
class BatchRenameTest {

    private fun files(vararg n: String) = n.map { Item(it, false) }

    /**
     * Stand-in for the Rust engine (rust-jni batch_rename.rs, tested there):
     * the JVM's regex, enough to check how the preview uses the answer.
     */
    private val jvm = RegexRename.Engine { names, p, r ->
        try {
            val re = Regex(p)
            RegexRename.Outcome.Names(names.map { re.replace(it, r) })
        } catch (e: Exception) {
            RegexRename.Outcome.Failed(RegexRename.ERR_PATTERN, "RegEx: ${e.message}")
        }
    }

    private fun preview(
        spec: Spec,
        items: List<Item>,
        existing: Collection<String> = items.map { it.name },
        ci: Boolean = false,
    ): BatchRename.Result.Preview {
        val r = BatchRename.preview(spec, items, existing, ci, jvm)
        assertTrue("expected a preview, got $r", r is BatchRename.Result.Preview)
        return r as BatchRename.Result.Preview
    }

    @Test fun placeholders_name_ext_and_padded_counter() {
        val p = preview(Spec("holiday_{n}{ext}", start = 7, pad = 3), files("IMG_1.JPG", "IMG_2.jpeg", "notes"))
        assertEquals(listOf("holiday_007.JPG", "holiday_008.jpeg", "holiday_009"), p.lines.map { it.new })
        assertFalse(p.blocked)
        assertEquals(3, p.changes.size)
        val q = preview(Spec("{name} - copy{ext}"), files("a.tar.gz"))
        assertEquals("a.tar - copy.gz", q.lines[0].new)
    }

    @Test fun ext_rules_for_folders_dot_files_and_trailing_dots() {
        assertEquals("photos.2024" to "", BatchRename.splitExt("photos.2024", isDir = true))
        assertEquals(".bashrc" to "", BatchRename.splitExt(".bashrc", isDir = false))
        assertEquals("x." to "", BatchRename.splitExt("x.", isDir = false))
        assertEquals("x" to ".txt", BatchRename.splitExt("x.txt", isDir = false))
        assertEquals("-3", BatchRename.counter(Spec(start = -3), 0))
        assertEquals("0010", BatchRename.counter(Spec(start = 1, pad = 4), 9))
    }

    @Test fun plain_find_replace_runs_on_the_whole_name_first() {
        val p = preview(Spec(find = "IMG_", replace = "trip-"), files("IMG_1.jpg", "DSC_2.jpg"))
        assertEquals("trip-1.jpg", p.lines[0].new)
        // Unchanged is shown, not sent, and does not block.
        assertEquals(Problem.UNCHANGED, p.lines[1].problem)
        assertFalse(p.blocked)
        assertEquals(1, p.changes.size)
        // Plain text is literal: regex characters mean themselves.
        val q = preview(Spec(find = "(1)", replace = ""), files("a (1).txt"))
        assertEquals("a .txt", q.lines[0].new)
    }

    @Test fun regex_with_groups_and_bad_input_messages() {
        val p = preview(Spec(find = "^(\\d{4})-(\\d\\d)", replace = "$2.$1", regex = true), files("2024-05 beach.jpg"))
        assertEquals("05.2024 beach.jpg", p.lines[0].new)
        assertTrue(BatchRename.preview(Spec(find = "(", regex = true), files("a"), listOf("a"), false, jvm) is BatchRename.Result.BadInput)
        assertTrue(BatchRename.preview(Spec(find = "a", replace = "$3", regex = true), files("a"), listOf("a"), false, jvm) is BatchRename.Result.BadInput)
        assertTrue(BatchRename.preview(Spec("{nam}{ext}"), files("a"), listOf("a"), false, jvm) is BatchRename.Result.BadInput)
        assertTrue(BatchRename.preview(Spec(""), files("a"), listOf("a"), false, jvm) is BatchRename.Result.BadInput)
    }

    @Test fun regex_goes_to_the_engine_once_for_all_names_and_its_error_is_shown() {
        val calls = ArrayList<List<String>>()
        val engine = RegexRename.Engine { names, _, _ ->
            calls.add(names)
            RegexRename.Outcome.Names(names.map { it.uppercase() })
        }
        val r = BatchRename.preview(Spec(find = "x", regex = true), files("a.jpg", "b.jpg"), listOf("a.jpg", "b.jpg"), false, engine)
        assertEquals(listOf(listOf("a.jpg", "b.jpg")), calls)
        assertEquals(listOf("A.JPG", "B.JPG"), (r as BatchRename.Result.Preview).lines.map { it.new })
        // Plain find and an empty find never reach the engine.
        BatchRename.preview(Spec(find = "a"), files("a.jpg"), listOf("a.jpg"), false, engine)
        BatchRename.preview(Spec(regex = true), files("a.jpg"), listOf("a.jpg"), false, engine)
        assertEquals(1, calls.size)
        // The engine's typed error is the dialog's message.
        val failing = RegexRename.Engine { _, _, _ -> RegexRename.Outcome.Failed(RegexRename.ERR_TOO_BIG, "RegEx too large") }
        val bad = BatchRename.preview(Spec(find = "x", regex = true), files("a"), listOf("a"), false, failing)
        assertEquals("RegEx too large", (bad as BatchRename.Result.BadInput).message)
        // A short answer is refused, never indexed past its end.
        val short = RegexRename.Engine { _, _, _ -> RegexRename.Outcome.Names(listOf("x")) }
        assertTrue(BatchRename.preview(Spec(find = "x", regex = true), files("a", "b"), listOf("a", "b"), false, short) is BatchRename.Result.BadInput)
    }

    @Test fun regex_wire_encode_and_decode() {
        assertEquals("a\u0000b", String(RegexRename.encodeNames(listOf("a", "b")), Charsets.UTF_8))
        val ok = byteArrayOf(0) + "x\u0000ü".toByteArray(Charsets.UTF_8)
        assertEquals(listOf("x", "ü"), (RegexRename.decode(ok, 2) as RegexRename.Outcome.Names).names)
        assertEquals(emptyList<String>(), (RegexRename.decode(byteArrayOf(0), 0) as RegexRename.Outcome.Names).names)
        val err = byteArrayOf(RegexRename.ERR_REPLACEMENT.toByte()) + "Replace: no group \$3".toByteArray(Charsets.UTF_8)
        val f = RegexRename.decode(err, 1) as RegexRename.Outcome.Failed
        assertEquals(RegexRename.ERR_REPLACEMENT, f.status)
        assertEquals("Replace: no group \$3", f.message)
        assertTrue(RegexRename.decode(null, 1) is RegexRename.Outcome.Failed)
        assertTrue(RegexRename.decode(ok, 3) is RegexRename.Outcome.Failed)
    }

    @Test fun collisions_in_the_batch_and_with_the_folder_block_ok() {
        // Two items get the same name.
        val p = preview(Spec("same{ext}"), files("a.jpg", "b.jpg", "c.png"))
        assertEquals(Problem.DUPLICATE_IN_BATCH, p.lines[0].problem)
        assertEquals(Problem.DUPLICATE_IN_BATCH, p.lines[1].problem)
        assertNull(p.lines[2].problem)
        assertTrue(p.blocked)
        // An existing entry outside the batch.
        val q = preview(Spec("{name}_x{ext}"), files("a.jpg", "b.jpg"), listOf("a.jpg", "b.jpg", "a_x.jpg"))
        assertEquals(Problem.EXISTS, q.lines[0].problem)
        assertNull(q.lines[1].problem)
        // Another batch item's OLD name is still taken (renames run in order).
        val r = preview(Spec(find = "1", replace = "2"), files("f1.txt", "f2.txt"))
        assertEquals(Problem.EXISTS, r.lines[0].problem)
        // Invalid results block.
        val s = preview(Spec("{name}/x"), files("a"))
        assertEquals(Problem.INVALID, s.lines[0].problem)
        val t = preview(Spec(" {name}"), files("a"))
        assertEquals(Problem.INVALID, t.lines[0].problem)
    }

    @Test fun case_insensitive_on_phone_storage_but_own_case_change_allowed() {
        // On /sdcard "A.JPG" and "a.jpg" are one name.
        val p = preview(Spec(find = "b", replace = "A"), files("b.jpg"), listOf("b.jpg", "a.JPG"), ci = true)
        assertEquals(Problem.EXISTS, p.lines[0].problem)
        val q = preview(Spec(find = "b", replace = "A"), files("b.jpg"), listOf("b.jpg", "a.JPG"), ci = false)
        assertNull(q.lines[0].problem)
        // Case change of the item itself is a real rename, not a collision.
        val r = preview(Spec(find = "JPG", replace = "jpg"), files("x.JPG"), listOf("x.JPG"), ci = true)
        assertNull(r.lines[0].problem)
        assertEquals("x.jpg", r.lines[0].new)
        // Two items folding to one name collide in the batch.
        val s = preview(Spec("Pic{ext}"), files("a.jpg", "b.JPG"), ci = true)
        assertTrue(s.lines.all { it.problem == Problem.DUPLICATE_IN_BATCH })
        // Which folders count as case-insensitive.
        assertTrue(BatchRename.caseInsensitiveFolder(PaneLocation.KIND_LOCAL, "/storage/emulated/0/DCIM"))
        assertTrue(BatchRename.caseInsensitiveFolder(PaneLocation.KIND_LOCAL, "/sdcard"))
        assertTrue(BatchRename.caseInsensitiveFolder(PaneLocation.KIND_ROOT, "/data/media/0/x"))
        assertFalse(BatchRename.caseInsensitiveFolder(PaneLocation.KIND_ROOT, "/data/local/tmp"))
        assertFalse(BatchRename.caseInsensitiveFolder(PaneLocation.KIND_NET, "/storage/x"))
    }

    // -- review round 4 fix: names the file system or the server refuses ----

    @Test fun new_names_over_255_bytes_or_reserved_are_blocking_red_rows() {
        // 255 bytes is the limit: 255 ASCII passes, 256 blocks.
        val ok = preview(Spec("{name}" + "x".repeat(254)), files("a"))
        assertNull(ok.lines[0].problem)
        val long = preview(Spec("{name}" + "x".repeat(255)), files("a"))
        assertEquals(Problem.TOO_LONG, long.lines[0].problem)
        assertTrue(long.blocked)
        // Bytes, not characters: 128 "ü" are 256 bytes.
        val wide = preview(Spec("ü".repeat(128)), files("a"))
        assertEquals(Problem.TOO_LONG, wide.lines[0].problem)
        // Empty, `.`, `..`, `/`, NUL.
        assertEquals(Problem.INVALID, preview(Spec(find = "a", replace = ""), files("a")).lines[0].problem)
        assertEquals(Problem.INVALID, preview(Spec("."), files("a")).lines[0].problem)
        assertEquals(Problem.INVALID, preview(Spec(".."), files("a")).lines[0].problem)
        assertEquals(Problem.INVALID, preview(Spec("a/b"), files("a")).lines[0].problem)
        assertEquals(Problem.INVALID, preview(Spec("a\u0000b"), files("a")).lines[0].problem)
    }

    @Test fun smb_unsafe_names_warn_without_blocking_only_on_smb() {
        val items = files("a.txt", "b.txt", "c.txt", "d.txt")
        val names = listOf("a:x.txt", "b?.txt", "c.", "d.txt")
        val engine = RegexRename.Engine { _, _, _ -> RegexRename.Outcome.Names(names) }
        val smb = BatchRename.preview(Spec(find = "x", regex = true), items, items.map { it.name }, true, engine, smb = true)
            as BatchRename.Result.Preview
        assertEquals(
            listOf(BatchRename.Warning.SMB_CHARS, BatchRename.Warning.SMB_CHARS, BatchRename.Warning.SMB_CHARS, null),
            smb.lines.map { it.warning },
        )
        assertFalse(smb.blocked)
        assertEquals(3, smb.changes.size) // d.txt is unchanged
        val local = BatchRename.preview(Spec(find = "x", regex = true), items, items.map { it.name }, false, engine)
            as BatchRename.Result.Preview
        assertTrue(local.lines.all { it.warning == null })
        assertTrue(BatchRename.smbSafe("normal name.txt"))
        for (bad in listOf("a\\b", "a*", "a\"b", "<a", "a>", "a|b", "a.", "a ")) assertFalse(bad, BatchRename.smbSafe(bad))
    }

    // -- review round 4 fix: the rename-order cases -----------------------

    @Test fun a_full_swap_is_blocked_because_renames_run_one_at_a_time() {
        // a -> b and b -> a: each new name is the other's OLD name, still
        // taken when its rename runs; never an overwrite.
        val swap = RegexRename.Engine { names, _, _ -> RegexRename.Outcome.Names(names.map { if (it == "a") "b" else "a" }) }
        val p = BatchRename.preview(Spec(find = "x", regex = true), files("a", "b"), listOf("a", "b"), false, swap)
            as BatchRename.Result.Preview
        assertEquals(listOf("b", "a"), p.lines.map { it.new })
        assertEquals(listOf(Problem.EXISTS, Problem.EXISTS), p.lines.map { it.problem })
        assertTrue(p.blocked)
    }

    @Test fun a_three_item_chain_blocks_every_link_onto_a_batch_name() {
        // f1 -> f2, f2 -> f3, f3 -> f4: only the last link is free.
        val p = preview(Spec(find = "x", regex = true), files("f1", "f2", "f3"))
        assertTrue(p.lines.all { it.problem == Problem.UNCHANGED })
        val chain = RegexRename.Engine { names, _, _ -> RegexRename.Outcome.Names(names.map { "f" + (it.drop(1).toInt() + 1) }) }
        val q = BatchRename.preview(Spec(find = "x", regex = true), files("f1", "f2", "f3"), listOf("f1", "f2", "f3"), false, chain)
            as BatchRename.Result.Preview
        assertEquals(listOf("f2", "f3", "f4"), q.lines.map { it.new })
        assertEquals(listOf(Problem.EXISTS, Problem.EXISTS, null), q.lines.map { it.problem })
        assertTrue(q.blocked)
    }

    @Test fun hidden_names_are_renamed_and_collide_like_any_other() {
        // A dot file has no {ext}: the whole name is {name}.
        val p = preview(Spec("{name}.bak{ext}"), files(".bashrc", "notes.txt"))
        assertEquals(listOf(".bashrc.bak", "notes.bak.txt"), p.lines.map { it.new })
        assertFalse(p.blocked)
        // A hidden entry of the folder (not shown, not ticked) is still taken.
        val q = preview(Spec(".{name}{ext}"), files("cache"), listOf("cache", ".cache"))
        assertEquals(Problem.EXISTS, q.lines[0].problem)
        // Turning a hidden name into a visible one that exists.
        val r = preview(Spec(find = ".", replace = ""), files(".profile"), listOf(".profile", "profile"))
        assertEquals(Problem.EXISTS, r.lines[0].problem)
    }

    @Test fun case_insensitive_collision_with_an_existing_entry_and_inside_the_batch() {
        // On a case-insensitive folder "README.md" exists as "readme.MD".
        val p = preview(Spec("README{ext}"), files("notes.md"), listOf("notes.md", "readme.MD"), ci = true)
        assertEquals("README.md", p.lines[0].new)
        assertEquals(Problem.EXISTS, p.lines[0].problem)
        // ... but not on a case-sensitive one.
        assertNull(preview(Spec("README{ext}"), files("notes.md"), listOf("notes.md", "readme.MD"), ci = false).lines[0].problem)
        // Two batch items whose new names differ only in case.
        val q = preview(Spec(find = "\\d", replace = "", regex = true), files("x1.txt", "X2.TXT"), ci = true)
        assertEquals(listOf("x.txt", "X.TXT"), q.lines.map { it.new })
        assertTrue(q.lines.all { it.problem == Problem.DUPLICATE_IN_BATCH })
        // Case-sensitive: two different names.
        val r = preview(Spec(find = "\\d", replace = "", regex = true), files("x1.txt", "X2.TXT"), ci = false)
        assertTrue(r.lines.all { it.problem == null })
    }
}
