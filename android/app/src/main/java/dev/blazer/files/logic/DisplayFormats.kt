package dev.blazer.files.logic

import java.text.SimpleDateFormat
import java.util.Date
import java.util.Locale
import java.util.TimeZone

/**
 * Date and size formatting options of the Settings page (round 5).  Android
 * free so the host tests pin every rule; `Format` applies the chosen ones.
 */
object DisplayFormats {

    /** Stored as the ordinal (prefs `date_style`). */
    enum class DateStyle {
        /** The phone's own short date + time (what rows showed before round 5). */
        SYSTEM,

        /** `dd/MM/yyyy HH:mm` */
        DMY,

        /** `yyyy-MM-dd HH:mm` */
        ISO,

        /** "3 h ago" for the last 7 days, then the phone's own date. */
        RELATIVE;

        companion object {
            fun of(value: Int): DateStyle = entries.getOrElse(value) { SYSTEM }
        }
    }

    const val PATTERN_DMY = "dd/MM/yyyy HH:mm"
    const val PATTERN_ISO = "yyyy-MM-dd HH:mm"
    const val PATTERN_DMY_SECONDS = "dd/MM/yyyy HH:mm:ss"
    const val PATTERN_ISO_SECONDS = "yyyy-MM-dd HH:mm:ss"

    const val MINUTE_MS = 60_000L
    const val HOUR_MS = 60 * MINUTE_MS
    const val DAY_MS = 24 * HOUR_MS
    const val RELATIVE_DAYS = 7

    private val dmy = object : ThreadLocal<SimpleDateFormat>() {
        override fun initialValue() = SimpleDateFormat(PATTERN_DMY, Locale.US)
    }
    private val iso = object : ThreadLocal<SimpleDateFormat>() {
        override fun initialValue() = SimpleDateFormat(PATTERN_ISO, Locale.US)
    }
    private val dmySeconds = object : ThreadLocal<SimpleDateFormat>() {
        override fun initialValue() = SimpleDateFormat(PATTERN_DMY_SECONDS, Locale.US)
    }
    private val isoSeconds = object : ThreadLocal<SimpleDateFormat>() {
        override fun initialValue() = SimpleDateFormat(PATTERN_ISO_SECONDS, Locale.US)
    }

    /**
     * [ms] (epoch millis) in [style].  [system] is the phone's own format (the
     * caller's DateFormat); [nowMs] and [zone] are parameters for the tests.
     */
    fun date(
        ms: Long,
        style: DateStyle,
        nowMs: Long,
        system: (Long) -> String,
        zone: TimeZone = TimeZone.getDefault(),
        words: RelativeWords = English,
    ): String = when (style) {
        DateStyle.SYSTEM -> system(ms)
        DateStyle.DMY -> pattern(dmy.get()!!, ms, zone)
        DateStyle.ISO -> pattern(iso.get()!!, ms, zone)
        DateStyle.RELATIVE -> relative(ms, nowMs, words) ?: system(ms)
    }

    /**
     * The words of a relative date.  The app's come from `strings.xml`
     * (plurals `rel_minutes` / `rel_hours` / `rel_days`, `rel_just_now`);
     * [English] is the same text for the host tests and before a context.
     */
    interface RelativeWords {
        fun justNow(): String
        fun minutes(n: Int): String
        fun hours(n: Int): String
        fun days(n: Int): String
    }

    object English : RelativeWords {
        override fun justNow() = "just now"
        override fun minutes(n: Int) = "$n min ago"
        override fun hours(n: Int) = "$n h ago"
        override fun days(n: Int) = "$n d ago"
    }

    /**
     * The absolute style an exact date uses: the chosen one, RELATIVE falls
     * back to the phone's own ([DateStyle.SYSTEM]).
     */
    fun exactStyle(style: DateStyle): DateStyle = if (style == DateStyle.RELATIVE) DateStyle.SYSTEM else style

    /**
     * [ms] as an exact time, never "3 h ago": Properties, the conflict /
     * replace question, the sorter's History.  Relative dates are for list
     * rows and grid tiles only.  [seconds] adds the seconds (Properties, the
     * conflict question: two versions saved in the same minute must not look
     * alike); [system] is the phone's own format, given [seconds].
     */
    fun exact(
        ms: Long,
        style: DateStyle,
        seconds: Boolean,
        system: (ms: Long, seconds: Boolean) -> String,
        zone: TimeZone = TimeZone.getDefault(),
    ): String = when (exactStyle(style)) {
        DateStyle.DMY -> pattern((if (seconds) dmySeconds else dmy).get()!!, ms, zone)
        DateStyle.ISO -> pattern((if (seconds) isoSeconds else iso).get()!!, ms, zone)
        else -> system(ms, seconds)
    }

    /**
     * The two sides of a name conflict: `existing: <size>, <date>` and
     * `new: <size>, <date>`, each date through [date] (an exact formatter).
     */
    fun conflictSides(
        existingSize: Long,
        existingMs: Long?,
        newSize: Long,
        newMs: Long?,
        size: (Long) -> String,
        date: (Long) -> String,
    ): String = buildString {
        append("existing: ").append(size(existingSize))
        existingMs?.let { append(", ").append(date(it)) }
        append("\nnew: ").append(size(newSize))
        newMs?.let { append(", ").append(date(it)) }
    }

    private fun pattern(f: SimpleDateFormat, ms: Long, zone: TimeZone): String {
        f.timeZone = zone
        return f.format(Date(ms))
    }

    /**
     * "just now", "12 min ago", "3 h ago", "2 d ago" for a time at most
     * [RELATIVE_DAYS] days back; null for older or future times (a clock
     * skew of up to a minute still counts as "just now").
     */
    fun relative(ms: Long, nowMs: Long, words: RelativeWords = English): String? {
        val age = nowMs - ms
        if (age < -MINUTE_MS) return null
        return when {
            age < MINUTE_MS -> words.justNow()
            age < HOUR_MS -> words.minutes((age / MINUTE_MS).toInt())
            age < DAY_MS -> words.hours((age / HOUR_MS).toInt())
            age < RELATIVE_DAYS * DAY_MS -> words.days((age / DAY_MS).toInt())
            else -> null
        }
    }

    /**
     * A byte count.  Binary (the default, as before round 5): steps of 1024,
     * labelled KB / MB / GB / TB as the rows always were; decimal: steps of
     * 1000, kB / MB / GB / TB.
     */
    fun size(bytes: Long, decimal: Boolean): String {
        if (bytes < 0) return "?"
        val step = if (decimal) 1000.0 else 1024.0
        if (bytes < step) return "$bytes B"
        val units = if (decimal) arrayOf("kB", "MB", "GB", "TB") else arrayOf("KB", "MB", "GB", "TB")
        var value = bytes.toDouble() / step
        var unit = 0
        while (value >= step && unit < units.lastIndex) {
            value /= step
            unit++
        }
        return if (value >= 100) {
            String.format(Locale.US, "%.0f %s", value, units[unit])
        } else {
            String.format(Locale.US, "%.1f %s", value, units[unit])
        }
    }
}
