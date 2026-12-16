package dev.blazer.files.logic

import java.net.URLDecoder
import java.net.URLEncoder
import java.time.Instant
import java.time.LocalTime
import java.time.ZoneId
import java.time.ZonedDateTime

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
    /** The rule list's main button runs at once (plan + run) instead of opening the preview. */
    val primaryRun: Boolean = false,
    /** Runs by itself at set times (`SorterService` + an alarm); null = never. */
    val schedule: SortSchedule? = null,
) {
    /** Every source folder, the main one first. */
    val sources: List<String> get() = listOf(source) + extraSources

    /** True when any field of the editor's Advanced part is in use (it then opens by itself). */
    val usesAdvanced: Boolean
        get() = extraSources.isNotEmpty() || namePatterns.isNotEmpty() || excludePatterns.isNotEmpty() ||
            minSizeBytes != null || maxSizeBytes != null || maxAgeDays != null || includeHidden || mirror || primaryRun

    enum class Act(val serde: String, val verb: String) {
        MOVE("Move", "move"),
        COPY("Copy", "copy"),
        DELETE("Delete", "trash"),
    }

    val isDelete: Boolean get() = action == Act.DELETE

    /** Watched in the background: on, and set to run on arrival. */
    val watched: Boolean get() = enabled && onArrival

    /** Run by itself at set times: on, and with a schedule. */
    val scheduled: Boolean get() = enabled && schedule != null

    /** Runs without being asked (on arrival or on a schedule). */
    val byItself: Boolean get() = onArrival || schedule != null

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
            .append(if (folderEx.isEmpty()) "" else pattern(folderEx.map { it.trimEnd('/') }, excludeRegex))
            .append(']')
        append(",\"min_size\":").append(minSizeBytes?.toString() ?: "null")
        append(",\"max_size\":").append(maxSizeBytes?.toString() ?: "null")
        append(",\"min_age_days\":").append(minAgeDays?.toString() ?: "null")
        append(",\"max_age_days\":").append(maxAgeDays?.toString() ?: "null")
        append(",\"include_hidden\":").append(includeHidden).append(",\"skip_incomplete\":true},")
        append("\"conflict\":").append(q(conflict.serde)).append(',')
        append("\"triggers\":{\"on_arrival\":")
            .append(if (onArrival) "{\"quiet_ms\":2000,\"settle_checks\":2}" else "null")
            .append(",\"shortcut\":false")
        if (primaryRun) append(",\"primary_run\":true")
        schedule?.let { append(",\"schedule\":").append(it.toJson()) }
        append("},")
        append("\"schema_version\":1")
        append('}')
    }

    /**
     * One line for the store (version 4; version 1-3 lines still decode).
     * A line of an unknown version or field count (a newer app's) is never
     * read as a rule — it could only be read as a broader one — and is kept
     * verbatim by [RuleStore] so a downgrade does not lose it.
     */
    fun encode(): String = listOf(
        STORE_VERSION.toString(), id.toString(), name, source, flag(recursive), action.name, dest, template,
        extensions.joinToString(","), kinds.joinToString(","), conflict.name, minAgeDays?.toString() ?: "",
        flag(enabled), flag(onArrival),
        list(extraSources), list(namePatterns), flag(nameRegex), list(excludePatterns), flag(excludeRegex),
        minSizeBytes?.toString() ?: "", maxSizeBytes?.toString() ?: "", maxAgeDays?.toString() ?: "",
        flag(includeHidden), flag(mirror),
        flag(primaryRun), schedule?.encode() ?: "",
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
        schedule?.let { append(" · ").append(it.describe()) }
    }

    /** The row's main button: Run at once, or Preview.  A Delete rule always previews first. */
    val mainRuns: Boolean get() = primaryRun && !isDelete

    companion object {
        /** The store line version [encode] writes. */
        const val STORE_VERSION = 4

        /**
         * The exact field counts of every known store version: 1 = 12,
         * 2 = 14, 3 = 24, 4 = 25 (the first round-4 lines) or 26 (+ schedule).
         */
        private val KNOWN_FIELDS = mapOf("1" to setOf(12), "2" to setOf(14), "3" to setOf(24), "4" to setOf(25, 26))

        /** The field counts this app knows for store [version]; null = an unknown (newer) version. */
        fun knownFieldCounts(version: String): Set<Int>? = KNOWN_FIELDS[version]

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
            // S5: exactly a known version's field count, else not a rule
            if (f.size !in KNOWN_FIELDS[f[0]].orEmpty()) return null
            val v4 = f[0] == "4"
            val v3 = v4 || f[0] == "3"
            val v2 = v3 || f[0] == "2"
            // a schedule this app cannot read is a newer app's: not loaded
            // (it would otherwise run by hand only, or lose its schedule on save)
            val scheduleField = if (v4) f.getOrNull(25).orEmpty() else ""
            if (scheduleField.isNotEmpty() && SortSchedule.decode(scheduleField) == null) return null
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
                primaryRun = v4 && f[24] == "1",
                // round 4, later field: absent in the first version-4 lines
                schedule = if (scheduleField.isNotEmpty()) SortSchedule.decode(scheduleField) else null,
            )
        }.getOrNull()

        /**
         * A rule from `fs_sort::SortRule` JSON (an import), or null with the
         * reason when the editor cannot hold it EXACTLY: an import never
         * changes what a rule matches.  Refused: sources that differ in
         * "subfolders" or have a depth other than 32, numbers that are not
         * whole numbers in range, both types and extensions, folder lines the
         * Exclude box would read as file lines (a RegEx ending in `\`), file
         * lines it would read as folders, blank or multi-line patterns,
         * wildcards that cannot be rewritten as RegEx exactly, an unknown
         * conflict policy, arrival timings or flags the editor does not show.
         * The id and on/off come from the caller.  A box that mixes wildcards
         * and RegEx lines gets its wildcards rewritten as the RegEx matching
         * exactly the same names ([SortPatterns.convert]).
         */
        fun fromCore(json: Map<String, Any?>): Pair<SortRuleSpec?, String?> = try {
            fromCoreStrict(json) to null
        } catch (e: Refused) {
            null to e.message
        }

        private class Refused(why: String) : Exception(why)

        private fun refuse(why: String): Nothing = throw Refused(why)

        /** A whole number in 0..[max] (JSON integer, not `1.0`), null when absent. */
        private fun strictCount(v: Any?, what: String, max: Long): Long? = when (v) {
            null -> null
            is Long -> v.takeIf { it in 0..max } ?: refuse("$what is out of range ($v)")
            else -> refuse("$what is not a whole number ($v)")
        }

        private fun strictBool(v: Any?, what: String, absent: Boolean): Boolean = when (v) {
            null -> absent
            is Boolean -> v
            else -> refuse("$what is not true/false")
        }

        private fun strictStr(v: Any?, what: String): String = v as? String ?: refuse("$what is not text")

        /** Refuses keys this app does not know (a newer app's rule): an import never drops a setting. */
        private fun onlyKnown(o: Map<String, Any?>, what: String, known: Set<String>) {
            o.keys.firstOrNull { it !in known }?.let {
                refuse("it uses \"$it\" in its $what, which this version of the app does not know (update the app)")
            }
        }

        private val RULE_KEYS = setOf("id", "name", "enabled", "sources", "action", "matcher", "conflict", "triggers", "schema_version")
        private val SOURCE_KEYS = setOf("path", "recursive", "max_depth")
        private val DEST_KEYS = setOf("root", "template", "mirror_source_subdirs")
        private val MATCHER_KEYS = setOf(
            "extensions", "kinds", "name", "exclude", "exclude_dirs", "min_size", "max_size",
            "min_age_days", "max_age_days", "include_hidden", "skip_incomplete",
        )
        private val TRIGGER_KEYS = setOf("on_arrival", "shortcut", "primary_run", "schedule")
        private val ARRIVAL_KEYS = setOf("quiet_ms", "settle_checks")

        private fun fromCoreStrict(json: Map<String, Any?>): SortRuleSpec {
            onlyKnown(json, "rule", RULE_KEYS)
            val schemaVersion = strictCount(json["schema_version"], "rule version", Int.MAX_VALUE.toLong()) ?: 1L
            if (schemaVersion != 1L) refuse("rule version $schemaVersion (this app reads version 1): update the app")
            val sources = MiniJson.arr(json["sources"]).map { MiniJson.obj(it) }
            sources.forEach { onlyKnown(it, "source folder", SOURCE_KEYS) }
            val first = sources.firstOrNull() ?: refuse("no source folder")
            val recursive = strictBool(first["recursive"], "subfolders", false)
            val paths = sources.map { src ->
                if (strictBool(src["recursive"], "subfolders", false) != recursive) {
                    refuse("its source folders differ in \"include subfolders\"")
                }
                val depth = strictCount(src["max_depth"], "folder depth", 255)
                if (depth != null && depth != 32L) refuse("a folder depth of $depth (the editor uses 32)")
                strictStr(src["path"], "a source folder")
            }
            val action = json["action"]
            val (act, destObj) = when {
                action == "Delete" -> Act.DELETE to emptyMap<String, Any?>()
                MiniJson.obj(action).containsKey("Move") ->
                    Act.MOVE to MiniJson.obj(MiniJson.obj(MiniJson.obj(action)["Move"])["dest"])
                MiniJson.obj(action).containsKey("Copy") ->
                    Act.COPY to MiniJson.obj(MiniJson.obj(MiniJson.obj(action)["Copy"])["dest"])
                else -> refuse("unknown action")
            }
            onlyKnown(destObj, "destination", DEST_KEYS)
            val m = MiniJson.obj(json["matcher"])
            onlyKnown(m, "filter", MATCHER_KEYS)
            val ext = m["extensions"]
            val extensions = when {
                ext == null || ext == "Any" -> emptyList()
                MiniJson.obj(ext).containsKey("Set") -> MiniJson.arr(MiniJson.obj(ext)["Set"]).map { strictStr(it, "an extension") }
                else -> refuse("files without an extension cannot be edited here")
            }
            val kinds = MiniJson.arr(m["kinds"]).map { strictStr(it, "a type") }
            if (kinds.any { it !in KINDS }) refuse("unknown type")
            // the editor keeps extensions only while no type is ticked
            if (kinds.isNotEmpty() && extensions.isNotEmpty()) refuse("both types and extensions")
            val (names, nameRe) = patternsOf(listOfNotNull(m["name"]), folders = false, "name pattern")
            val (fileEx, fileRe) = patternsOf(MiniJson.arr(m["exclude"]), folders = false, "exclude pattern")
            val (dirEx, dirRe) = patternsOf(MiniJson.arr(m["exclude_dirs"]), folders = true, "folder pattern")
            // One switch for the Exclude box: RegEx when either part needs it.
            val exRegex = fileRe || dirRe
            val fileLines = (if (exRegex && !fileRe) SortPatterns.toRegexLines(fileEx, false) else fileEx)
                ?: refuse("an exclude pattern cannot be rewritten as RegEx exactly")
            val folderLines = dirEx.map { it.trimEnd('/') + "/" }
            val dirLines = (if (exRegex && !dirRe) SortPatterns.toRegexLines(folderLines, true) else folderLines)
                ?: refuse("a folder pattern cannot be rewritten as RegEx exactly")
            // In the box a line ending in `/` is a folder: each part must read back as itself.
            fileLines.firstOrNull { SortPatterns.isFolderLine(it, exRegex) }
                ?.let { refuse("the exclude pattern \"$it\" would read as a folder") }
            dirLines.firstOrNull { !SortPatterns.isFolderLine(it, exRegex) }
                ?.let { refuse("the folder pattern \"${it.dropLast(1)}\" would read as a file name") }
            val conflictName = json["conflict"]
            val conflict = if (conflictName == null) Conflict.SKIP else {
                Conflict.values().firstOrNull { it.serde == conflictName } ?: refuse("unknown conflict policy")
            }
            val triggers = MiniJson.obj(json["triggers"])
            onlyKnown(triggers, "triggers", TRIGGER_KEYS)
            val arrival = triggers["on_arrival"]
            if (arrival != null) {
                val a = MiniJson.obj(arrival)
                onlyKnown(a, "arrival settings", ARRIVAL_KEYS)
                if (arrival !is Map<*, *> ||
                    (strictCount(a["quiet_ms"], "arrival quiet time", Int.MAX_VALUE.toLong()) ?: 2000L) != 2000L ||
                    (strictCount(a["settle_checks"], "arrival checks", 255) ?: 2L) != 2L
                ) {
                    refuse("arrival timings the editor does not show")
                }
            }
            if (strictBool(triggers["shortcut"], "shortcut", false)) refuse("a shortcut trigger")
            val primaryRun = strictBool(triggers["primary_run"], "main button", false)
            val schedule = triggers["schedule"]?.let { SortSchedule.fromCore(it) ?: refuse("a schedule this app cannot show") }
            if (!strictBool(m["skip_incomplete"], "skip incomplete", true)) refuse("it also sorts unfinished downloads")
            val maxInt = Int.MAX_VALUE.toLong()
            return SortRuleSpec(
                id = 0,
                name = strictStr(json["name"], "the name"),
                source = paths.first(),
                recursive = recursive,
                action = act,
                dest = if (act == Act.DELETE) "" else strictStr(destObj["root"], "the destination"),
                template = if (act == Act.DELETE) "" else (destObj["template"]?.let { strictStr(it, "the layout") } ?: ""),
                extensions = extensions,
                kinds = kinds,
                conflict = conflict,
                minAgeDays = strictCount(m["min_age_days"], "minimum age", maxInt)?.toInt(),
                enabled = false,
                onArrival = arrival != null,
                extraSources = paths.drop(1),
                namePatterns = names,
                nameRegex = nameRe,
                excludePatterns = fileLines + dirLines,
                excludeRegex = exRegex,
                minSizeBytes = strictCount(m["min_size"], "minimum size", Long.MAX_VALUE),
                maxSizeBytes = strictCount(m["max_size"], "maximum size", Long.MAX_VALUE),
                maxAgeDays = strictCount(m["max_age_days"], "maximum age", maxInt)?.toInt(),
                includeHidden = strictBool(m["include_hidden"], "hidden files", false),
                mirror = act != Act.DELETE && strictBool(destObj["mirror_source_subdirs"], "mirror subfolders", false),
                primaryRun = primaryRun,
                schedule = schedule,
            )
        }

        /**
         * `NamePattern` JSON values as one box's lines + its RegEx switch;
         * globs are rewritten as RegEx (exactly, or refused) when the list
         * also holds a RegEx.  Lines must be single lines the box keeps as
         * they are: a fully empty RegEx line is dropped (Rust skips it too),
         * any other empty or spaces-only line is refused.
         */
        private fun patternsOf(values: List<Any?>, folders: Boolean, what: String): Pair<List<String>, Boolean> {
            val parts = ArrayList<Pair<List<String>, Boolean>>()
            for (v in values) {
                val o = v as? Map<*, *> ?: refuse("unreadable $what")
                if (o.size != 1) refuse("unreadable $what")
                fun list(x: Any?) = (x as? List<*> ?: refuse("unreadable $what")).map { strictStr(it, "a $what") }
                when {
                    o.containsKey("Globs") -> parts.add(list(o["Globs"]) to false)
                    o.containsKey("Regex") -> parts.add(listOf(strictStr(o["Regex"], "a $what")) to true)
                    o.containsKey("Regexes") -> parts.add(list(o["Regexes"]).filter { it.isNotEmpty() } to true)
                    else -> refuse("unreadable $what")
                }
            }
            for ((ls, _) in parts) {
                for (l in ls) {
                    if (l.contains('\n') || l.contains('\r')) refuse("a $what spans several lines")
                    if (l.isBlank()) refuse("a blank $what")
                }
            }
            val regex = parts.any { it.second }
            val lines = ArrayList<String>()
            for ((ls, re) in parts) {
                if (regex && !re) {
                    // a folder glob keeps its `/` marker through the rewrite
                    val marked = if (folders) ls.map { it.trimEnd('/') + "/" } else ls
                    val conv = SortPatterns.toRegexLines(marked, folders)
                        ?: refuse("a $what cannot be rewritten as RegEx exactly")
                    lines.addAll(if (folders) conv.map { it.trimEnd('/') } else conv)
                } else {
                    lines.addAll(ls)
                }
            }
            return lines to regex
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

/**
 * The stored rule list's read-modify-write, one change at a time for the
 * whole process: the import adds rules on a background thread while the
 * owner may toggle or save one on the main thread, and two unserialized
 * read-modify-writes of the one preferences string would lose one change
 * (a rule turned off coming back on, an imported rule vanishing).  Every
 * change goes through [update]; ids and unique names are taken inside it.
 * [read] / [write] are the backing string (the app's preferences).
 */
class RuleStore(private val read: () -> String, private val write: (String) -> Unit) {

    fun rules(): List<SortRuleSpec> = parse(read())

    /**
     * Stored lines this app cannot read as a rule (a newer app's version or
     * field count, and damaged lines): never loaded, kept verbatim on every
     * write.
     */
    fun unknownLines(): List<String> = unknown(read())

    /** Lines of a NEWER app (unknown version / more fields): kept, not shown as broken. */
    fun newerLines(): List<String> = unknown(read()).filter { classify(it) == LineKind.NEWER }

    /**
     * Lines of a version this app knows that cannot be read (S5): listed as
     * "damaged rule" with their raw text, never silently lost; [removeLine]
     * deletes one on the user's word.
     */
    fun damagedLines(): List<String> = unknown(read()).filter { classify(it) == LineKind.DAMAGED }

    /** Deletes one stored line exactly as it is (a damaged rule). */
    fun removeLine(line: String) = synchronized(LOCK) {
        val text = read()
        val lines = text.lines().filter { it.isNotBlank() }
        val i = lines.indexOf(line)
        if (i >= 0) write((lines.take(i) + lines.drop(i + 1)).joinToString("\n"))
    }

    /** Applies [change] to the current list and stores the result, atomically. */
    fun <T> update(change: (List<SortRuleSpec>) -> Pair<List<SortRuleSpec>, T>): T = synchronized(LOCK) {
        val text = read()
        val kept = unknown(text)
        val (list, out) = change(parse(text))
        write((list.sortedBy { it.id }.map { it.encode() } + kept).joinToString("\n"))
        out
    }

    /** Replaces the rule with [rule]'s id (or adds it). */
    fun save(rule: SortRuleSpec) = update { l -> (l.filter { it.id != rule.id } + rule) to Unit }

    fun remove(id: Long) = update { l -> l.filter { it.id != id } to Unit }

    /** Turns the STORED rule [id] on or off; null when it is gone. */
    fun setEnabled(id: Long, on: Boolean): SortRuleSpec? = update { l ->
        val r = l.firstOrNull { it.id == id }?.copy(enabled = on)
        (if (r == null) l else l.map { if (it.id == id) r else it }) to r
    }

    /**
     * Adds [rule] under a new id (or its own when [keepId] and free) and,
     * with [uniqueName], `name (2)`… when its name is taken; returns what was
     * stored.
     */
    fun add(rule: SortRuleSpec, keepId: Boolean = false, uniqueName: Boolean = true): SortRuleSpec = update { l ->
        val taken = l.map { it.id } + unknownIds(read())
        val id = if (keepId && rule.id !in taken) rule.id else nextIdOf(taken)
        val name = if (uniqueName) freeName(rule.name, l.map { it.name }) else rule.name
        val stored = rule.copy(id = id, name = name)
        (l + stored) to stored
    }

    fun nextId(): Long = read().let { nextIdOf(parse(it).map { r -> r.id } + unknownIds(it)) }

    companion object {
        /** One lock for every instance: they all front the same preferences string. */
        private val LOCK = Any()

        fun parse(text: String): List<SortRuleSpec> =
            text.lines().filter { it.isNotBlank() }.mapNotNull { SortRuleSpec.decode(it) }

        /** The lines of [text] that are not rules this app reads (kept as they are). */
        fun unknown(text: String): List<String> =
            text.lines().filter { it.isNotBlank() && SortRuleSpec.decode(it) == null }

        enum class LineKind { RULE, NEWER, DAMAGED }

        /**
         * What a stored line is (S5, review 5): a rule; a NEWER app's (a
         * version this app does not know, more fields than this app knows for
         * its version, or a schedule this app cannot read — a newer app may add
         * all of these); or DAMAGED: a known version that does not read (too
         * few fields, a bad value, bad escaping).
         */
        fun classify(line: String): LineKind {
            if (SortRuleSpec.decode(line) != null) return LineKind.RULE
            val raw = line.split('\t')
            val version = raw[0]
            val known = SortRuleSpec.knownFieldCounts(version) ?: return LineKind.NEWER
            if (raw.size > known.max()) return LineKind.NEWER
            if (raw.size in known && version == "4") {
                val schedule = runCatching { URLDecoder.decode(raw.getOrNull(25).orEmpty(), "UTF-8") }.getOrNull()
                if (!schedule.isNullOrEmpty() && SortSchedule.decode(schedule) == null) return LineKind.NEWER
            }
            return LineKind.DAMAGED
        }

        /** The ids of the [unknown] lines, where readable: never handed out again. */
        private fun unknownIds(text: String): List<Long> = unknown(text).mapNotNull {
            runCatching { URLDecoder.decode(it.split('\t')[1], "UTF-8").toLong() }.getOrNull()
        }

        private fun nextIdOf(ids: List<Long>) = (ids.maxOrNull() ?: 0L) + 1

        /** [name], or `name (2)`, `name (3)`… — the first not in [taken]. */
        fun freeName(name: String, taken: Collection<String>): String {
            if (name !in taken) return name
            var n = 2
            while ("$name ($n)" in taken) n++
            return "$name ($n)"
        }
    }
}

/**
 * When a scheduled rule runs (`fs_sort::Schedule`): every [hours] hours, daily
 * at [minute] (minutes after local midnight), or weekly on [days] (1 = Monday
 * … 7 = Sunday) at [minute].  [nextAfter] is the next run after a moment: the
 * service runs a rule when that moment has passed (a missed slot — phone off,
 * asleep past it — runs ONCE, then the schedule goes on from then).
 */
data class SortSchedule(val kind: Kind, val hours: Int = 0, val minute: Int = 0, val days: List<Int> = emptyList()) {
    enum class Kind { EVERY_HOURS, DAILY, WEEKLY }

    val valid: Boolean
        get() = when (kind) {
            Kind.EVERY_HOURS -> hours in 1..MAX_HOURS
            Kind.DAILY -> minute in 0 until 1440
            Kind.WEEKLY -> minute in 0 until 1440 && days.isNotEmpty() && days.all { it in 1..7 }
        }

    /** The first run strictly after [fromMs], in [zone]'s local time. */
    fun nextAfter(fromMs: Long, zone: ZoneId = ZoneId.systemDefault()): Long {
        if (kind == Kind.EVERY_HOURS) return fromMs + hours * 3_600_000L
        val from = ZonedDateTime.ofInstant(Instant.ofEpochMilli(fromMs), zone)
        val at = LocalTime.of(minute / 60, minute % 60)
        // today's slot or one of the next 7 days' (a week always holds a weekday)
        for (d in 0..7L) {
            val date = from.toLocalDate().plusDays(d)
            if (kind == Kind.WEEKLY && date.dayOfWeek.value !in days) continue
            // a time that does not exist (DST gap) moves forward, as ZonedDateTime.of does
            val slot = ZonedDateTime.of(date, at, zone)
            if (slot.isAfter(from)) return slot.toInstant().toEpochMilli()
        }
        return fromMs + 7 * 86_400_000L // not reached for a valid schedule
    }

    /** `fs_sort::Schedule` JSON. */
    fun toJson(): String = when (kind) {
        Kind.EVERY_HOURS -> "{\"EveryHours\":{\"hours\":$hours}}"
        Kind.DAILY -> "{\"Daily\":{\"minute\":$minute}}"
        Kind.WEEKLY -> "{\"Weekly\":{\"days\":[" + days.sorted().joinToString(",") + "],\"minute\":$minute}}"
    }

    /** The store field: `H6`, `D540`, `W540:1,3,5`. */
    fun encode(): String = when (kind) {
        Kind.EVERY_HOURS -> "H$hours"
        Kind.DAILY -> "D$minute"
        Kind.WEEKLY -> "W$minute:" + days.sorted().joinToString(",")
    }

    /** For the rule list: "every 6 h", "daily 09:00", "Mon Wed 21:30". */
    fun describe(): String = when (kind) {
        Kind.EVERY_HOURS -> "every $hours h"
        Kind.DAILY -> "daily " + clock(minute)
        Kind.WEEKLY -> days.sorted().joinToString(" ") { DAY_NAMES[it - 1] } + " " + clock(minute)
    }

    companion object {
        const val MAX_HOURS = 168
        val DAY_NAMES = listOf("Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun")

        fun clock(minute: Int) = String.format("%02d:%02d", minute / 60, minute % 60)

        /** `HH:MM` (or `H:MM`) as minutes after midnight, or null. */
        fun parseClock(text: String): Int? {
            val m = Regex("""^\s*(\d{1,2}):(\d{2})\s*$""").find(text) ?: return null
            val h = m.groupValues[1].toInt()
            val min = m.groupValues[2].toInt()
            return if (h in 0..23 && min in 0..59) h * 60 + min else null
        }

        /** A store field, or null (empty, unreadable, invalid). */
        fun decode(field: String): SortSchedule? = runCatching {
            val s = when (field.firstOrNull()) {
                'H' -> SortSchedule(Kind.EVERY_HOURS, hours = field.drop(1).toInt())
                'D' -> SortSchedule(Kind.DAILY, minute = field.drop(1).toInt())
                'W' -> {
                    val (min, days) = field.drop(1).split(':', limit = 2)
                    SortSchedule(Kind.WEEKLY, minute = min.toInt(), days = days.split(',').map { it.toInt() })
                }
                else -> null
            }
            s?.takeIf { it.valid }
        }.getOrNull()

        /** `fs_sort::Schedule` JSON (an import); null when not exactly one this app can show. */
        fun fromCore(v: Any?): SortSchedule? {
            val o = v as? Map<*, *> ?: return null
            if (o.size != 1) return null
            fun whole(x: Any?): Int? = (x as? Long)?.takeIf { it in 0..100_000 }?.toInt()
            val (key, body) = o.entries.first()
            val b = body as? Map<*, *> ?: return null
            val s = when (key) {
                "EveryHours" -> if (b.keys == setOf("hours")) whole(b["hours"])?.let { SortSchedule(Kind.EVERY_HOURS, hours = it) } else null
                "Daily" -> if (b.keys == setOf("minute")) whole(b["minute"])?.let { SortSchedule(Kind.DAILY, minute = it) } else null
                "Weekly" -> if (b.keys == setOf("days", "minute")) {
                    val days = (b["days"] as? List<*>)?.map { whole(it) ?: return null }
                    val min = whole(b["minute"])
                    if (days == null || min == null || days.toSet().size != days.size) null
                    else SortSchedule(Kind.WEEKLY, minute = min, days = days.sorted())
                } else null
                else -> null
            }
            return s?.takeIf { it.valid }
        }
    }
}
