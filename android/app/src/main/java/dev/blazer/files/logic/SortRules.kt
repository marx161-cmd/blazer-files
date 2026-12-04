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
) {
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
        append("\"sources\":[{\"path\":").append(q(source))
            .append(",\"recursive\":").append(recursive).append(",\"max_depth\":32}],")
        if (isDelete) {
            // serde's unit variant: the bare name
            append("\"action\":\"Delete\",")
        } else {
            append("\"action\":{\"").append(action.serde).append("\":{\"dest\":{")
                .append("\"root\":").append(q(dest))
                .append(",\"template\":").append(q(template))
                .append(",\"mirror_source_subdirs\":false}}},")
        }
        append("\"matcher\":{")
        append("\"extensions\":")
        if (extensions.isEmpty()) append("\"Any\"") else {
            append("{\"Set\":[").append(extensions.joinToString(",") { q(it) }).append("]}")
        }
        append(",\"kinds\":[").append(kinds.joinToString(",") { q(it) }).append(']')
        append(",\"name\":null,\"exclude\":[],\"min_size\":null,\"max_size\":null")
        append(",\"min_age_days\":").append(minAgeDays?.toString() ?: "null")
        append(",\"max_age_days\":null,\"include_hidden\":false,\"skip_incomplete\":true},")
        append("\"conflict\":").append(q(conflict.serde)).append(',')
        append("\"triggers\":{\"on_arrival\":")
            .append(if (onArrival) "{\"quiet_ms\":2000,\"settle_checks\":2}" else "null")
            .append(",\"shortcut\":false},")
        append("\"schema_version\":1")
        append('}')
    }

    /** One line for the store (version 2; version-1 lines still decode). */
    fun encode(): String = listOf(
        "2", id.toString(), name, source, flag(recursive), action.name, dest, template,
        extensions.joinToString(","), kinds.joinToString(","), conflict.name, minAgeDays?.toString() ?: "",
        flag(enabled), flag(onArrival),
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
        if (isDelete) append(" → trash") else {
            append(" → ").append(shortPath(dest))
            if (template.isNotEmpty()) append('/').append(template)
        }
        if (minAgeDays != null) append(" · ≥").append(minAgeDays).append(" d")
        if (onArrival) append(" · on arrival")
    }

    companion object {
        /** The kinds fs-sort knows (`fs_sort::Kind`). */
        val KINDS = listOf("Image", "Video", "Audio", "Document", "Archive", "Apk")

        /** Destination layouts offered in the editor; the first is "flat". */
        val TEMPLATES = listOf("", "{kind}", "{ext}", "{year}", "{year}/{month}", "{kind}/{year}")

        private fun flag(b: Boolean) = if (b) "1" else "0"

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
            val v2 = f.size == 14 && f[0] == "2"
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
            )
        }.getOrNull()

        /**
         * The rule as the editor saves it: a rule that becomes a Delete rule
         * (new, or switched from Move/Copy) is saved OFF and must be turned on
         * by hand; an existing Delete rule keeps its state.
         */
        fun forSave(edited: SortRuleSpec, before: SortRuleSpec?): SortRuleSpec = when {
            !edited.isDelete -> edited.copy(enabled = before?.enabled ?: true)
            before?.isDelete == true -> edited.copy(enabled = before.enabled, dest = "", template = "")
            else -> edited.copy(enabled = false, dest = "", template = "")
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
            if (!r.source.startsWith("/")) out.add("The source folder must be a full path")
            if (!r.isDelete && !r.dest.startsWith("/")) out.add("The destination folder must be a full path")
            return out
        }
    }
}
