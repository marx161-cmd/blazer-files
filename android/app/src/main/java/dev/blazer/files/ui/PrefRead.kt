package dev.blazer.files.ui

import android.content.SharedPreferences

/**
 * Defensive reads for the Settings page's [Prefs] getters (round 5): a value
 * stored under the key with another type (an old build, a restore, a hand
 * edit) or out of range falls back to the default / is clamped — it never
 * throws into a list bind or an activity start.
 */
object PrefRead {

    fun int(sp: SharedPreferences, key: String, default: Int, min: Int, max: Int): Int {
        val v = try {
            sp.getInt(key, default)
        } catch (e: ClassCastException) {
            default
        }
        return v.coerceIn(min, max)
    }

    fun bool(sp: SharedPreferences, key: String, default: Boolean): Boolean =
        try {
            sp.getBoolean(key, default)
        } catch (e: ClassCastException) {
            default
        }

    /** A string of at most [maxLength] chars, else [default]. */
    fun string(sp: SharedPreferences, key: String, default: String, maxLength: Int): String {
        val v = try {
            sp.getString(key, default)
        } catch (e: ClassCastException) {
            null
        } ?: return default
        return if (v.length <= maxLength) v else default
    }
}
