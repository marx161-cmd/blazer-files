package dev.blazer.files.logic

import java.util.Locale

/**
 * Batch rename (MISSING §1 "batch / regex rename"): one pattern applied to
 * several ticked items of ONE folder, previewed old -> new before anything
 * runs.  Pure: the dialog feeds it names, it answers what each becomes and
 * which ones block OK.
 *
 * The rule, in order, for each item:
 * 1. find -> replace on the item's whole current name (plain text, every
 *    occurrence, case-sensitive; or, when [Spec.regex] is on, a RegEx run
 *    by [RegexRename.Engine] — in the app the linear-time Rust `regex` crate,
 *    so no pattern can hang the preview — with `$1` / `${name}` groups and
 *    `$$` for a literal `$`);
 * 2. that result is split into `{name}` and `{ext}` — `{ext}` is the last
 *    dot and what follows (".jpg"), empty for a folder, a name without a dot
 *    or a dot file (".bashrc");
 * 3. the pattern is filled: `{name}`, `{ext}` and `{n}` (the counter:
 *    [Spec.start] for the first item in folder order, +1 for each next,
 *    zero-padded to [Spec.pad] digits).
 *
 * Never overwrites: a new name that another item of the batch also gets, or
 * that an entry of the folder already has (other than the item itself),
 * blocks OK — even when that entry is itself being renamed away, because the
 * renames run one at a time and the order would decide.  On phone storage
 * (`/sdcard`, case-insensitive FUSE) names are compared ignoring case.
 */
object BatchRename {

    const val MAX_PAD = 9

    /** NAME_MAX of ext4 / f2fs / FUSE: one name, in bytes. */
    const val MAX_NAME_BYTES = 255

    private const val SMB_REFUSED = "\\:*?\"<>|"

    /** False for a name an SMB server refuses: see [Warning.SMB_CHARS]. */
    fun smbSafe(name: String): Boolean =
        name.none { it in SMB_REFUSED } && !name.endsWith('.') && !name.endsWith(' ')

    class Spec(
        val pattern: String = "{name}{ext}",
        val find: String = "",
        val replace: String = "",
        val regex: Boolean = false,
        val start: Int = 1,
        val pad: Int = 0,
    )

    /** One item: its current name and whether it is a folder. */
    class Item(val name: String, val isDir: Boolean)

    enum class Problem {
        /** Same name as before: left as it is (not an error, never sent). */
        UNCHANGED,
        /** Empty, `.`, `..`, a `/` or a NUL, or space at either end. */
        INVALID,
        /** Over [MAX_NAME_BYTES] bytes of UTF-8: no Linux file system takes it. */
        TOO_LONG,
        /** Another item of this batch gets the same name. */
        DUPLICATE_IN_BATCH,
        /** The folder already has an entry with this name. */
        EXISTS,
    }

    /** Not blocking: the rename may still work, or fail with the server's own error. */
    enum class Warning {
        /** A character an SMB server refuses (`\ : * ? " < > |`) or a trailing dot / space. */
        SMB_CHARS,
    }

    class Line(val old: String, val new: String, val problem: Problem?, val warning: Warning? = null) {
        /** True when this line stops OK (UNCHANGED does not). */
        val blocks: Boolean get() = problem != null && problem != Problem.UNCHANGED
    }

    sealed class Result {
        class Preview(val lines: List<Line>) : Result() {
            val blocked: Boolean get() = lines.any { it.blocks }
            /** The items that will actually be renamed. */
            val changes: List<Line> get() = lines.filter { it.problem == null }
        }

        /** The pattern or the find text cannot be used (message for the field). */
        class BadInput(val message: String) : Result()
    }

    /** `{ext}`: the last dot and what follows; none for folders and dot files. */
    fun splitExt(name: String, isDir: Boolean): Pair<String, String> {
        if (isDir) return name to ""
        val dot = name.lastIndexOf('.')
        if (dot <= 0 || dot == name.length - 1) return name to ""
        return name.substring(0, dot) to name.substring(dot)
    }

    /** `{n}` for the item at [index] (0-based, folder order). */
    fun counter(spec: Spec, index: Int): String {
        val value = spec.start.toLong() + index
        val pad = spec.pad.coerceIn(0, MAX_PAD)
        val digits = kotlin.math.abs(value).toString().padStart(pad, '0')
        return if (value < 0) "-$digits" else digits
    }

    /** True for a folder on phone storage, where names differ only by more than case. */
    fun caseInsensitiveFolder(kind: Int, folder: String): Boolean {
        if (kind != PaneLocation.KIND_LOCAL && kind != PaneLocation.KIND_ROOT) return false
        return folder == "/sdcard" || folder.startsWith("/sdcard/") ||
            folder.startsWith("/storage/") || folder == "/storage" ||
            folder.startsWith("/data/media/") || folder == "/data/media"
    }

    /**
     * The preview for [items] (in folder order) of a folder whose entries are
     * [existing]; a RegEx find goes through [regex] (one call for all items).
     */
    fun preview(
        spec: Spec,
        items: List<Item>,
        existing: Collection<String>,
        caseInsensitive: Boolean,
        regex: RegexRename.Engine,
        smb: Boolean = false,
    ): Result {
        if (spec.pattern.isEmpty()) return Result.BadInput("The pattern is empty")
        unknownToken(spec.pattern)?.let { return Result.BadInput("Unknown placeholder $it") }
        val fold: (String) -> String = if (caseInsensitive) { s -> s.lowercase(Locale.ROOT) } else { s -> s }
        val replaced: List<String> = when {
            spec.find.isEmpty() -> items.map { it.name }
            spec.regex -> when (val r = regex.replaceAll(items.map { it.name }, spec.find, spec.replace)) {
                is RegexRename.Outcome.Failed -> return Result.BadInput(r.message)
                is RegexRename.Outcome.Names -> {
                    if (r.names.size != items.size) return Result.BadInput("RegEx failed")
                    r.names
                }
            }
            else -> items.map { it.name.replace(spec.find, spec.replace) }
        }
        val news = ArrayList<String>(items.size)
        for ((i, item) in items.withIndex()) {
            val (base, ext) = splitExt(replaced[i], item.isDir)
            news.add(fill(spec.pattern, base, ext, counter(spec, i)))
        }
        val own = items.map { fold(it.name) }.toHashSet()
        // Entries that are not part of the batch keep their names; a batch
        // item's OLD name is still taken while the renames run in order.
        val taken = existing.mapTo(HashSet()) { fold(it) }
        val counts = HashMap<String, Int>()
        for ((i, n) in news.withIndex()) {
            if (n != items[i].name) counts.merge(fold(n), 1, Int::plus)
        }
        val lines = ArrayList<Line>(items.size)
        for ((i, item) in items.withIndex()) {
            val n = news[i]
            val key = fold(n)
            val problem = when {
                n == item.name -> Problem.UNCHANGED
                !EntryNames.isValid(n) || n != n.trim() -> Problem.INVALID
                n.toByteArray(Charsets.UTF_8).size > MAX_NAME_BYTES -> Problem.TOO_LONG
                (counts[key] ?: 0) > 1 -> Problem.DUPLICATE_IN_BATCH
                // Only a case change of the item itself may keep its own name.
                key == fold(item.name) -> null
                key in taken || key in own -> Problem.EXISTS
                else -> null
            }
            val warning = if (smb && problem == null && !smbSafe(n)) Warning.SMB_CHARS else null
            lines.add(Line(item.name, n, problem, warning))
        }
        return Result.Preview(lines)
    }

    // Android's ICU regex rejects an unescaped `}` or `{` (the JVM accepts it): escape every brace.
    private val TOKEN = Regex("\\{[^\\{\\}]*\\}")
    private val KNOWN = setOf("{name}", "{ext}", "{n}")

    private fun unknownToken(pattern: String): String? =
        TOKEN.findAll(pattern).map { it.value }.firstOrNull { it !in KNOWN }

    private fun fill(pattern: String, name: String, ext: String, n: String): String {
        val out = StringBuilder(pattern.length + name.length + 8)
        var i = 0
        while (i < pattern.length) {
            when {
                pattern.startsWith("{name}", i) -> { out.append(name); i += 6 }
                pattern.startsWith("{ext}", i) -> { out.append(ext); i += 5 }
                pattern.startsWith("{n}", i) -> { out.append(n); i += 3 }
                else -> { out.append(pattern[i]); i++ }
            }
        }
        return out.toString()
    }
}
