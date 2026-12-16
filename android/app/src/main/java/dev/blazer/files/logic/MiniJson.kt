package dev.blazer.files.logic

/**
 * A small JSON reader for the sorter's answers from the bridge (plan,
 * history, undo report).  Objects become `Map<String, Any?>`, arrays
 * `List<Any?>`, numbers `Long` (or `Double` with a fraction/exponent or
 * beyond `Long`), strings, booleans and `null`.
 *
 * Here instead of `org.json` because the JVM unit tests run with Android's
 * stubbed `org.json` (`isReturnDefaultValues`), which would parse nothing.
 * Throws [IllegalArgumentException] on malformed input.
 */
object MiniJson {

    fun parse(text: String): Any? {
        val p = Parser(text)
        p.ws()
        val v = p.value()
        p.ws()
        require(p.i == text.length) { "trailing data at ${p.i}" }
        return v
    }

    @Suppress("UNCHECKED_CAST")
    fun obj(v: Any?): Map<String, Any?> = v as? Map<String, Any?> ?: emptyMap()

    @Suppress("UNCHECKED_CAST")
    fun arr(v: Any?): List<Any?> = v as? List<Any?> ?: emptyList()

    fun long(v: Any?): Long = when (v) {
        is Long -> v
        is Double -> v.toLong()
        else -> 0L
    }

    fun str(v: Any?): String = v as? String ?: ""

    private class Parser(val s: String) {
        var i = 0

        fun ws() {
            while (i < s.length && s[i].isWhitespace()) i++
        }

        fun value(): Any? {
            require(i < s.length) { "unexpected end" }
            return when (s[i]) {
                '{' -> obj()
                '[' -> arr()
                '"' -> string()
                't' -> word("true", true)
                'f' -> word("false", false)
                'n' -> word("null", null)
                else -> number()
            }
        }

        private fun word(w: String, v: Any?): Any? {
            require(s.startsWith(w, i)) { "bad literal at $i" }
            i += w.length
            return v
        }

        private fun obj(): Map<String, Any?> {
            val out = LinkedHashMap<String, Any?>()
            i++
            ws()
            if (s.getOrNull(i) == '}') { i++; return out }
            while (true) {
                ws()
                require(s.getOrNull(i) == '"') { "key expected at $i" }
                val k = string()
                ws()
                require(s.getOrNull(i) == ':') { ": expected at $i" }
                i++
                ws()
                out[k] = value()
                ws()
                when (s.getOrNull(i)) {
                    ',' -> i++
                    '}' -> { i++; return out }
                    else -> throw IllegalArgumentException(", or } expected at $i")
                }
            }
        }

        private fun arr(): List<Any?> {
            val out = ArrayList<Any?>()
            i++
            ws()
            if (s.getOrNull(i) == ']') { i++; return out }
            while (true) {
                ws()
                out.add(value())
                ws()
                when (s.getOrNull(i)) {
                    ',' -> i++
                    ']' -> { i++; return out }
                    else -> throw IllegalArgumentException(", or ] expected at $i")
                }
            }
        }

        private fun string(): String {
            val sb = StringBuilder()
            i++
            while (true) {
                require(i < s.length) { "unterminated string" }
                val c = s[i++]
                when (c) {
                    '"' -> return sb.toString()
                    '\\' -> {
                        require(i < s.length) { "bad escape" }
                        when (val e = s[i++]) {
                            '"', '\\', '/' -> sb.append(e)
                            'b' -> sb.append('\b')
                            'f' -> sb.append('\u000C')
                            'n' -> sb.append('\n')
                            'r' -> sb.append('\r')
                            't' -> sb.append('\t')
                            'u' -> {
                                require(i + 4 <= s.length) { "bad \\u escape" }
                                sb.append(s.substring(i, i + 4).toInt(16).toChar())
                                i += 4
                            }
                            else -> throw IllegalArgumentException("bad escape \\$e")
                        }
                    }
                    else -> sb.append(c)
                }
            }
        }

        private fun number(): Any {
            val start = i
            while (i < s.length && (s[i].isDigit() || s[i] in "+-.eE")) i++
            val t = s.substring(start, i)
            require(t.isNotEmpty()) { "value expected at $start" }
            // an integer beyond Long reads as a Double (callers that need a
            // whole number in range refuse it) rather than failing the document
            return if (t.any { it == '.' || it == 'e' || it == 'E' }) t.toDouble() else t.toLongOrNull() ?: t.toDouble()
        }
    }
}
