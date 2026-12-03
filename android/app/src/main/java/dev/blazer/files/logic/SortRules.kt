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
 * The UI offers Move and Copy only (a Delete rule is the core's, not offered
 * here) and manual runs only; sort-on-arrival is not wired.
 */
data class SortRuleSpec(
    val id: Long,
    val name: String,
    val source: String,
    val recursive: Boolean,
    val copy: Boolean,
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
) {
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
        append("\"enabled\":true,")
        append("\"sources\":[{\"path\":").append(q(source))
            .append(",\"recursive\":").append(recursive).append(",\"max_depth\":32}],")
        append("\"action\":{\"").append(if (copy) "Copy" else "Move").append("\":{\"dest\":{")
            .append("\"root\":").append(q(dest))
            .append(",\"template\":").append(q(template))
            .append(",\"mirror_source_subdirs\":false}}},")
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
        append("\"triggers\":{\"on_arrival\":null,\"shortcut\":false},")
        append("\"schema_version\":1")
        append('}')
    }

    /** One line for the store. */
    fun encode(): String = listOf(
        "1", id.toString(), name, source, flag(recursive), flag(copy), dest, template,
        extensions.joinToString(","), kinds.joinToString(","), conflict.name, minAgeDays?.toString() ?: "",
    ).joinToString("\t") { URLEncoder.encode(it, "UTF-8") }

    /** A one-line description for the rule list. */
    fun summary(): String = buildString {
        append(if (copy) "copy " else "move ")
        append(
            when {
                kinds.isNotEmpty() -> kinds.joinToString("/") { it.lowercase() }
                extensions.isNotEmpty() -> extensions.joinToString(" ") { ".$it" }
                else -> "all files"
            }
        )
        append(" · ").append(shortPath(source)).append(" → ").append(shortPath(dest))
        if (template.isNotEmpty()) append('/').append(template)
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
            if (f.size != 12 || f[0] != "1") return null
            SortRuleSpec(
                id = f[1].toLong(),
                name = f[2],
                source = f[3],
                recursive = f[4] == "1",
                copy = f[5] == "1",
                dest = f[6],
                template = f[7],
                extensions = f[8].split(',').filter { it.isNotEmpty() },
                kinds = f[9].split(',').filter { it.isNotEmpty() },
                conflict = Conflict.valueOf(f[10]),
                minAgeDays = f[11].toIntOrNull(),
            )
        }.getOrNull()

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
            if (!r.dest.startsWith("/")) out.add("The destination folder must be a full path")
            return out
        }
    }
}
