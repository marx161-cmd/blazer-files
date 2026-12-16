package dev.blazer.files.logic

/**
 * The RegEx half of batch rename's find -> replace.  The matching runs in
 * Rust (`rust-jni/src/batch_rename.rs`, the linear-time `regex` crate):
 * Android's java.util.regex matches in native ICU on a copy of the string,
 * so nothing on the Kotlin side can stop a catastrophic pattern.  This file
 * is the pure wire half (encode the names, decode the answer) plus the
 * [Engine] seam the preview is written against, so JVM tests can feed it.
 *
 * Replacement syntax (the dialog hint says the same): `$1` / `${1}` a
 * numbered group, `${name}` a named group `(?P<name>…)`, `$0` the whole
 * match, `$$` a literal `$`.
 */
object RegexRename {

    /** Status bytes, as in batch_rename.rs. */
    const val OK = 0
    const val ERR_PATTERN = 1
    const val ERR_TOO_BIG = 2
    const val ERR_REPLACEMENT = 3
    const val ERR_INPUT = 4

    sealed class Outcome {
        /** The new names, in input order. */
        class Names(val names: List<String>) : Outcome()

        /** The pattern or the replacement cannot be used (message for the dialog). */
        class Failed(val status: Int, val message: String) : Outcome()
    }

    /** Every match of `pattern` in each name replaced by `replacement`. */
    fun interface Engine {
        fun replaceAll(names: List<String>, pattern: String, replacement: String): Outcome
    }

    /** The names for the native call: UTF-8, joined by NUL (a name never holds one). */
    fun encodeNames(names: List<String>): ByteArray =
        names.joinToString("\u0000").toByteArray(Charsets.UTF_8)

    /** The native answer for [count] names; null (the call failed) is an error. */
    fun decode(buffer: ByteArray?, count: Int): Outcome {
        if (buffer == null || buffer.isEmpty()) return Outcome.Failed(ERR_INPUT, "RegEx failed")
        val status = buffer[0].toInt() and 0xff
        val body = String(buffer, 1, buffer.size - 1, Charsets.UTF_8)
        if (status != OK) return Outcome.Failed(status, body.ifEmpty { "RegEx failed" })
        val names = if (count == 0) emptyList() else body.split('\u0000')
        if (names.size != count) return Outcome.Failed(ERR_INPUT, "RegEx answer has ${names.size} names, not $count")
        return Outcome.Names(names)
    }
}
