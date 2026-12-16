package dev.blazer.files.logic

import java.net.URLDecoder
import java.net.URLEncoder

/**
 * One sorter rule as the UI edits it, and its two encodings:
 * - [toJson]: exactly `fs_sort::SortRule`'s serde JSON, which the bridge
 *   validates, plans and runs (Rust is the one rule model);
 * - [encode]/[decode]: one store line (`SorterStore`), fields URL-encoded and
 *   tab-separated, so a name or path can hold any character.
 *
 * Actions: Move, Copy and Delete.  A Delete rule never removes anything: the
 * bridge moves its files into the app's trash folder (journaled, so History →
 * Undo restores them).  A rule can also run on arrival (see `SorterService`).
 *
 * The "advanced" fields (round 2) all default to "not used", so a version-1
 * or version-2 store line reads with exactly its old meaning.  Patterns follow
 * FilePipe ([SortPatterns]): one per line, one RegEx switch per box, Exclude
 * lines ending in `/` are folders.
 */
data class SortRuleSpec(
    val id: Long,
    val name: String,
    val source: String,
    val recursive: Boolean,
    val action: Act,
    /** Move/Copy only; a Delete rule has no destination (stored empty). */
    val dest: String,
    /** A destination template (`{kind}`, `{year}/{month}`…), empty = flat. */
    val template: String,
    /** Lower-case extensions without dots; empty = any. */
    val extensions: List<String>,
    /** fs-sort kinds (`Image`, `Video`, …); empty = any. */
    val kinds: List<String>,
    val conflict: Conflict,
    /** Only files at least this many days old; null = any age. */
    val minAgeDays: Int?,
    /** An off rule neither runs by hand nor on arrival; new Delete rules start off. */
    val enabled: Boolean = true,
    /** Run by itself when a file arrives in the source folder. */
    val onArrival: Boolean = false,
    /** More source folders (same subfolder setting as [source]). */
    val extraSources: List<String> = emptyList(),
    /** Name patterns, one per line; empty = any name. */
    val namePatterns: List<String> = emptyList(),
    val nameRegex: Boolean = false,
    /** Exclude lines; a line ending in `/` is a folder (see [SortPatterns]). */
    val excludePatterns: List<String> = emptyList(),
    val excludeRegex: Boolean = false,
    val minSizeBytes: Long? = null,
    val maxSizeBytes: Long? = null,
    /** Only files at most this many days old; null = any age. */
    val maxAgeDays: Int? = null,
    /** Also files whose name, or a folder on the way, starts with a dot. */
    val includeHidden: Boolean = false,
    /** Keep the subfolder structure below the source in the destination (`{rel_dir}`). */
    val mirror: Boolean = false,
) {
    /** Every source folder, the main one first. */
    val sources: List<String> get() = listOf(source) + extraSources

    /** True when any field of the editor's Advanced part is in use (it then opens by itself). */
    val usesAdvanced: Boolean
        get() = extraSources.isNotEmpty() || namePatterns.isNotEmpty() || excludePatterns.isNotEmpty() ||
            minSizeBytes != null || maxSizeBytes != null || maxAgeDays != null || includeHidden || mirror

    enum class Act(val serde: String, val verb: String) {
        MOVE("Move", "move"),
        COPY("Copy", "copy"),
        DELETE("Delete", "trash"),
    }

    val isDelete: Boolean get() = action == Act.DELETE

    /** Watched in the background: on, and set to run on arrival. */
    val watched: Boolean get() = enabled && onArrival

    enum class Conflict(val serde: String, val label: String) {
        KEEP_BOTH("RenameSuffix", "Keep both (add a number)"),
        SKIP_IDENTICAL("SkipIfIdentical", "Skip identical, keep both otherwise"),
        SKIP("Skip", "Skip"),
        REPLACE("Overwrite", "Replace"),
    }

    /** `fs_sort::SortRule` as serde writes it (externally tagged enums). */
    fun toJson(): String = buildString {
        append('{')
        append("\"id\":").append(id).append(',')
        append("\"name\":").append(q(name)).append(',')
        append("\"enabled\":").append(enabled).append(',')
        append("\"sources\":[")
        append(sources.joinToString(",") { "{\"path\":" + q(it) + ",\"recursive\":" + recursive + ",\"max_depth\":32}" })
        append("],")
        if (isDelete) {
            // serde's unit variant: the bare name
            append("\"action\":\"Delete\",")
        } else {
            append("\"action\":{\"").append(action.serde).append("\":{\"dest\":{")
                .append("\"root\":").append(q(dest))
                .append(",\"template\":").append(q(template))
                .append(",\"mirror_source_subdirs\":").append(mirror).append("}}},")
        }
        append("\"matcher\":{")
        append("\"extensions\":")
        if (extensions.isEmpty()) append("\"Any\"") else {
            append("{\"Set\":[").append(extensions.joinToString(",") { q(it) }).append("]}")
        }
        append(",\"kinds\":[").append(kinds.joinToString(",") { q(it) }).append(']')
        val (fileEx, folderEx) = SortPatterns.splitExclude(excludePatterns, excludeRegex)
        append(",\"name\":").append(if (namePatterns.isEmpty()) "null" else pattern(namePatterns, nameRegex))
        append(",\"exclude\":[").append(if (fileEx.isEmpty()) "" else pattern(fileEx, excludeRegex)).append(']')
        append(",\"exclude_dirs\":[")
            .append(if (folderEx.isEmpty()) "" else pattern(folderEx.map { it.trim().trimEnd('/') }, excludeRegex))
            .append(']')
        append(",\"min_size\":").append(minSizeBytes?.toString() ?: "null")
        append(",\"max_size\":").append(maxSizeBytes?.toString() ?: "null")
        append(",\"min_age_days\":").append(minAgeDays?.toString() ?: "null")
        append(",\"max_age_days\":").append(maxAgeDays?.toString() ?: "null")
        append(",\"include_hidden\":").append(includeHidden).append(",\"skip_incomplete\":true},")
        append("\"conflict\":").append(q(conflict.serde)).append(',')
        append("\"triggers\":{\"on_arrival\":")
            .append(if (onArrival) "{\"quiet_ms\":2000,\"settle_checks\":2}" else "null")
            .append(",\"shortcut\":false},")
        append("\"schema_version\":1")
        append('}')
    }

    /** One line for the store (version 3; version-1 and -2 lines still decode). */
    fun encode(): String = listOf(
        "3", id.toString(), name, source, flag(recursive), action.name, dest, template,
        extensions.joinToString(","), kinds.joinToString(","), conflict.name, minAgeDays?.toString() ?: "",
        flag(enabled), flag(onArrival),
        list(extraSources), list(namePatterns), flag(nameRegex), list(excludePatterns), flag(excludeRegex),
        minSizeBytes?.toString() ?: "", maxSizeBytes?.toString() ?: "", maxAgeDays?.toString() ?: "",
        flag(includeHidden), flag(mirror),
    ).joinToString("\t") { URLEncoder.encode(it, "UTF-8") }

    /** A one-line description for the rule list. */
    fun summary(): String = buildString {
        if (!enabled) append("(off) ")
        append(if (isDelete) "delete " else action.verb + " ")
        append(
            when {
                kinds.isNotEmpty() -> kinds.joinToString("/") { it.lowercase() }
                extensions.isNotEmpty() -> extensions.joinToString(" ") { ".$it" }
                else -> "all files"
            }
        )
        append(" · ").append(shortPath(source))
        if (extraSources.isNotEmpty()) append(" +").append(extraSources.size)
        if (isDelete) append(" → trash") else {
            append(" → ").append(shortPath(dest))
            if (template.isNotEmpty()) append('/').append(template)
        }
        if (minAgeDays != null) append(" · ≥").append(minAgeDays).append(" d")
        if (maxAgeDays != null) append(" · ≤").append(maxAgeDays).append(" d")
        if (namePatterns.isNotEmpty() || excludePatterns.isNotEmpty() || minSizeBytes != null || maxSizeBytes != null) {
            append(" · filtered")
        }
        if (onArrival) append(" · on arrival")
    }

    companion object {
        /** The kinds fs-sort knows (`fs_sort::Kind`). */
        val KINDS = listOf("Image", "Video", "Audio", "Document", "Archive", "Apk")

        /** Destination layouts offered in the editor; the first is "flat". */
        val TEMPLATES = listOf("", "{kind}", "{ext}", "{year}", "{year}/{month}", "{kind}/{year}")

        private fun flag(b: Boolean) = if (b) "1" else "0"

        /** A list inside one store field: items URL-encoded, then joined by commas. */
        private fun list(items: List<String>) = items.joinToString(",") { URLEncoder.encode(it, "UTF-8") }

        private fun unlist(field: String): List<String> =
            field.split(',').filter { it.isNotEmpty() }.map { URLDecoder.decode(it, "UTF-8") }

        /** `fs_sort::NamePattern` JSON for one box. */
        private fun pattern(lines: List<String>, regex: Boolean): String =
            "{\"" + (if (regex) "Regexes" else "Globs") + "\":[" + lines.joinToString(",") { q(it) } + "]}"

        private fun shortPath(p: String): String = p.removePrefix("/storage/emulated/0").ifEmpty { "/" }
            .let { if (p.startsWith("/storage/emulated/0")) "sdcard$it" else it }

        /** A JSON string literal. */
        fun q(s: String): String = buildString {
            append('"')
            for (c in s) {
                when {
                    c == '"' -> append("\\\"")
                    c == '\\' -> append("\\\\")
                    c == '\n' -> append("\\n")
                    c == '\r' -> append("\\r")
                    c == '\t' -> append("\\t")
                    c < ' ' -> append(String.format("\\u%04x", c.code))
                    else -> append(c)
                }
            }
            append('"')
        }

        fun decode(line: String): SortRuleSpec? = runCatching {
            val f = line.split('\t').map { URLDecoder.decode(it, "UTF-8") }
            val v3 = f.size == 24 && f[0] == "3"
            val v2 = v3 || (f.size == 14 && f[0] == "2")
            if (!v2 && (f.size != 12 || f[0] != "1")) return null
            SortRuleSpec(
                id = f[1].toLong(),
                name = f[2],
                source = f[3],
                recursive = f[4] == "1",
                // version 1 stored a copy flag here
                action = if (v2) Act.valueOf(f[5]) else if (f[5] == "1") Act.COPY else Act.MOVE,
                dest = f[6],
                template = f[7],
                extensions = f[8].split(',').filter { it.isNotEmpty() },
                kinds = f[9].split(',').filter { it.isNotEmpty() },
                conflict = Conflict.valueOf(f[10]),
                minAgeDays = f[11].toIntOrNull(),
                enabled = if (v2) f[12] == "1" else true,
                onArrival = v2 && f[13] == "1",
                extraSources = if (v3) unlist(f[14]) else emptyList(),
                namePatterns = if (v3) unlist(f[15]) else emptyList(),
                nameRegex = v3 && f[16] == "1",
                excludePatterns = if (v3) unlist(f[17]) else emptyList(),
                excludeRegex = v3 && f[18] == "1",
                minSizeBytes = if (v3) f[19].toLongOrNull() else null,
                maxSizeBytes = if (v3) f[20].toLongOrNull() else null,
                maxAgeDays = if (v3) f[21].toIntOrNull() else null,
                includeHidden = v3 && f[22] == "1",
                mirror = v3 && f[23] == "1",
            )
        }.getOrNull()

        /**
         * A rule from `fs_sort::SortRule` JSON (an import), or null with the
         * reason when the editor cannot hold it.  The id and on/off come from
         * the caller.  A box that mixes wildcards and RegEx lines gets its
         * wildcards rewritten as the RegEx matching the same names.
         */
        fun fromCore(json: Map<String, Any?>): Pair<SortRuleSpec?, String?> {
            val sources = MiniJson.arr(json["sources"]).map { MiniJson.obj(it) }
            val first = sources.firstOrNull() ?: return null to "no source folder"
            val action = json["action"]
            val (act, destObj) = when {
                action == "Delete" -> Act.DELETE to emptyMap<String, Any?>()
                MiniJson.obj(action).containsKey("Move") ->
                    Act.MOVE to MiniJson.obj(MiniJson.obj(MiniJson.obj(action)["Move"])["dest"])
                MiniJson.obj(action).containsKey("Copy") ->
                    Act.COPY to MiniJson.obj(MiniJson.obj(MiniJson.obj(action)["Copy"])["dest"])
                else -> return null to "unknown action"
            }
            val m = MiniJson.obj(json["matcher"])
            val ext = m["extensions"]
            val extensions = when {
                ext == null || ext == "Any" -> emptyList()
                MiniJson.obj(ext).containsKey("Set") -> MiniJson.arr(MiniJson.obj(ext)["Set"]).map { MiniJson.str(it) }
                else -> return null to "files without an extension cannot be edited here"
            }
            val kinds = MiniJson.arr(m["kinds"]).map { MiniJson.str(it) }
            if (kinds.any { it !in KINDS }) return null to "unknown type"
            val (names, nameRe) = patternsOf(listOfNotNull(m["name"]), folders = false)
                ?: return null to "unreadable name pattern"
            val (fileEx, fileRe) = patternsOf(MiniJson.arr(m["exclude"]), folders = false)
                ?: return null to "unreadable exclude pattern"
            val (dirEx, dirRe) = patternsOf(MiniJson.arr(m["exclude_dirs"]), folders = true)
                ?: return null to "unreadable folder pattern"
            // One switch for the Exclude box: RegEx when either part needs it.
            val exRegex = fileRe || dirRe
            val folderLines = dirEx.map { it.trimEnd('/') + "/" }
            val fileLines = (if (exRegex && !fileRe) SortPatterns.toRegexLines(fileEx, false) else fileEx)
                ?: return null to "exclude pattern cannot be rewritten as RegEx exactly"
            val dirLines = (if (exRegex && !dirRe) SortPatterns.toRegexLines(folderLines, true) else folderLines)
                ?: return null to "folder pattern cannot be rewritten as RegEx exactly"
            val exclude = fileLines + dirLines
            val conflict = Conflict.values().firstOrNull { it.serde == MiniJson.str(json["conflict"]) } ?: Conflict.SKIP
            fun optLong(v: Any?): Long? = (v as? Long)?.takeIf { it >= 0 }
            return SortRuleSpec(
                id = 0,
                name = MiniJson.str(json["name"]),
                source = MiniJson.str(first["path"]),
                recursive = first["recursive"] == true,
                action = act,
                dest = MiniJson.str(destObj["root"]),
                template = MiniJson.str(destObj["template"]),
                extensions = extensions,
                kinds = kinds,
                conflict = conflict,
                minAgeDays = optLong(m["min_age_days"])?.toInt(),
                enabled = false,
                onArrival = MiniJson.obj(json["triggers"])["on_arrival"] != null,
                extraSources = sources.drop(1).map { MiniJson.str(it["path"]) },
                namePatterns = names,
                nameRegex = nameRe,
                excludePatterns = exclude,
                excludeRegex = exRegex,
                minSizeBytes = optLong(m["min_size"]),
                maxSizeBytes = optLong(m["max_size"]),
                maxAgeDays = optLong(m["max_age_days"])?.toInt(),
                includeHidden = m["include_hidden"] == true,
                mirror = destObj["mirror_source_subdirs"] == true,
            ) to null
        }

        /**
         * `NamePattern` JSON values as one box's lines + its RegEx switch;
         * globs are rewritten as RegEx when the list also holds a RegEx.
         * Null when a value is not a NamePattern.
         */
        private fun patternsOf(values: List<Any?>, folders: Boolean): Pair<List<String>, Boolean>? {
            val parts = ArrayList<Pair<List<String>, Boolean>>()
            for (v in values) {
                val o = MiniJson.obj(v)
                when {
                    o.containsKey("Globs") -> parts.add(MiniJson.arr(o["Globs"]).map { MiniJson.str(it) } to false)
                    o.containsKey("Regex") -> parts.add(listOf(MiniJson.str(o["Regex"])) to true)
                    o.containsKey("Regexes") -> parts.add(MiniJson.arr(o["Regexes"]).map { MiniJson.str(it) } to true)
                    else -> return null
                }
            }
            val regex = parts.any { it.second }
            val lines = ArrayList<String>()
            for ((ls, re) in parts) {
                if (regex && !re) {
                    // a folder glob keeps its `/` marker through the rewrite
                    val marked = if (folders) ls.map { it.trimEnd('/') + "/" } else ls
                    val conv = SortPatterns.toRegexLines(marked, folders) ?: return null
                    lines.addAll(if (folders) conv.map { it.trimEnd('/') } else conv)
                } else {
                    lines.addAll(ls)
                }
            }
            return lines.map { it.trim() }.filter { it.isNotEmpty() } to regex
        }

        /**
         * The rule as the editor saves it: a rule that becomes a Delete rule
         * (new, or switched from Move/Copy) is saved OFF and must be turned on
         * by hand; an existing Delete rule keeps its state.
         */
        fun forSave(edited: SortRuleSpec, before: SortRuleSpec?): SortRuleSpec = when {
            !edited.isDelete -> edited.copy(enabled = before?.enabled ?: true)
            before?.isDelete == true -> edited.copy(enabled = before.enabled, dest = "", template = "", mirror = false)
            else -> edited.copy(enabled = false, dest = "", template = "", mirror = false)
        }

        /**
         * Extensions from what the owner typed: `jpg, .PNG  heic` -> `jpg png heic`.
         * Null when an entry is not a plain extension.
         */
        fun parseExtensions(text: String): List<String>? {
            val parts = text.split(',', ' ', ';').map { it.trim().removePrefix(".").lowercase() }
                .filter { it.isNotEmpty() }
            if (parts.any { p -> p.any { !(it.isLetterOrDigit() || it == '_' || it == '-') } }) return null
            return parts.distinct()
        }

        /** The first problems the editor can see itself (Rust validates the rest). */
        fun localProblems(r: SortRuleSpec): List<String> {
            val out = ArrayList<String>()
            if (r.name.isBlank()) out.add("Name is required")
            if (r.sources.any { !it.startsWith("/") }) out.add("Every source folder must be a full path")
            if (!r.isDelete && !r.dest.startsWith("/")) out.add("The destination folder must be a full path")
            return out
        }
    }
}
