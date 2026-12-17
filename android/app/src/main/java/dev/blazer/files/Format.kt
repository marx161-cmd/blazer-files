package dev.blazer.files

import dev.blazer.files.logic.DisplayFormats
import java.text.DateFormat
import java.util.Date
import java.util.Locale
import java.util.concurrent.TimeUnit

/** Small formatters shared by rows, dialogs and notifications. */
object Format {

    /** Settings page (round 5): decimal kB/MB instead of binary 1024 steps. */
    @Volatile
    var decimalSizes: Boolean = false

    /** Settings page (round 5): [DisplayFormats.DateStyle] for every date shown. */
    @Volatile
    var dateStyle: DisplayFormats.DateStyle = DisplayFormats.DateStyle.SYSTEM

    /** The words of a RELATIVE date: `strings.xml` plurals once [dev.blazer.files.ui.Prefs] exists. */
    @Volatile
    var relativeWords: DisplayFormats.RelativeWords = DisplayFormats.English

    fun size(bytes: Long): String = DisplayFormats.size(bytes, decimalSizes)

    // One formatter per thread: constructing a DateFormat per row bind was
    // measurable in a long list (review P4).
    private val formatter = object : ThreadLocal<DateFormat>() {
        override fun initialValue(): DateFormat =
            DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.SHORT)
    }

    private val formatterSeconds = object : ThreadLocal<DateFormat>() {
        override fun initialValue(): DateFormat =
            DateFormat.getDateTimeInstance(DateFormat.SHORT, DateFormat.MEDIUM)
    }

    /**
     * The row / tile date: the chosen style, "3 h ago" included.  Everything
     * else (Properties, questions, History) uses [dateExact].
     */
    fun date(ns: Long?): String {
        if (ns == null) return ""
        return DisplayFormats.date(ns / 1_000_000, dateStyle, System.currentTimeMillis(), { ms ->
            formatter.get()!!.format(Date(ms))
        }, words = relativeWords)
    }

    /**
     * An exact time in the chosen absolute style (RELATIVE -> the phone's own
     * format), with [seconds] where two times may differ by less than a
     * minute (Properties, the conflict question).
     */
    fun dateExact(ns: Long?, seconds: Boolean = false): String {
        if (ns == null) return ""
        return DisplayFormats.exact(ns / 1_000_000, dateStyle, seconds, { ms, withSeconds ->
            (if (withSeconds) formatterSeconds else formatter).get()!!.format(Date(ms))
        })
    }

    /** rwxr-xr-x from mode bits including the file type. */
    fun mode(mode: Int): String {
        val sb = StringBuilder(10)
        sb.append(kindChar(mode ushr 12 and 0xF))
        val bits = arrayOf(
            0x100 to 'r', 0x80 to 'w', 0x40 to 'x',
            0x20 to 'r', 0x10 to 'w', 0x8 to 'x',
            0x4 to 'r', 0x2 to 'w', 0x1 to 'x',
        )
        for ((mask, ch) in bits) sb.append(if (mode and mask != 0) ch else '-')
        return sb.toString()
    }

    fun octal(mode: Int): String = String.format(Locale.US, "%04o", mode and 0xFFF)

    private fun kindChar(high: Int): Char = when (high) {
        0x4 -> 'd'
        0xA -> 'l'
        0x1 -> 'p'
        0x2 -> 'c'
        0x6 -> 'b'
        0x3 -> 's'
        else -> '-'
    }

    fun typeLabel(kind: Int): String = when (kind) {
        1 -> "Folder"
        2 -> "File"
        3 -> "Symlink"
        4 -> "Pipe"
        5 -> "Socket"
        6 -> "Character device"
        7 -> "Block device"
        else -> "Unknown"
    }

    fun duration(seconds: Long): String {
        if (seconds <= 0) return "0s"
        val h = TimeUnit.SECONDS.toHours(seconds)
        val m = TimeUnit.SECONDS.toMinutes(seconds) % 60
        val s = seconds % 60
        return when {
            h > 0 -> String.format(Locale.US, "%dh %02dm", h, m)
            m > 0 -> String.format(Locale.US, "%dm %02ds", m, s)
            else -> "${s}s"
        }
    }

    /** ETA from the remaining bytes and the EWMA rate. */
    fun eta(bytesLeft: Long, rateBps: Long): String? {
        if (rateBps <= 0 || bytesLeft <= 0) return null
        return duration(bytesLeft / rateBps)
    }
}
