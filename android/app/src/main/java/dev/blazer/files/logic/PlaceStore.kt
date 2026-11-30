package dev.blazer.files.logic

import android.content.Context
import android.content.SharedPreferences

/**
 * Where the network places and their secrets live (app-private
 * `SharedPreferences`, as MaterialFiles does with its Parcel blob, but split:
 * the labels/authorities in one file, one secret key per place id in another).
 *
 * A secret is never written into a place, a log line, a docId or an error
 * message; [secretKey] names it by id only.  Everything here takes a [Context]
 * lazily so the row, the pane and the picker share one store.
 */
object PlaceStore {

    /**
     * The file the pane has always kept its places in, so the places on an
     * installed build migrate without an export step.
     */
    private const val PREFS = "blazer_prefs"
    private const val KEY_ENTRIES = "net_places"

    /** Secrets get their own file: nothing lists, dumps or exports it by accident. */
    private const val SECRETS = "blazer_secrets"
    private const val SECRET_PREFIX = "place_"

    /** comrade and the reserved ids are built in, not stored. */
    private const val FIRST_ADDED_ID = NetPlaces.FIRST_ADDED_ID

    /** comrade first, then the owner's places in store order under their ids. */
    fun places(context: Context): List<Place> =
        NetPlaces.defaults() + NetPlaces.decodeAll(entries(context))

    /**
     * Insert or replace by id.  A place's id is its position in the store, so
     * adding always appends and editing rewrites that line in place.
     */
    fun save(context: Context, place: Place) {
        if (place.id < FIRST_ADDED_ID) return
        val places = NetPlaces.decodeAll(entries(context)).toMutableList()
        val index = place.id - FIRST_ADDED_ID
        if (index in places.indices) places[index] = place else places.add(place)
        write(context, places)
    }

    /** Remove one of the owner's places; the built-in ones cannot be removed. */
    fun remove(context: Context, id: Int) {
        val places = NetPlaces.decodeAll(entries(context)).toMutableList()
        val index = id - FIRST_ADDED_ID
        if (index !in places.indices) return
        places.removeAt(index)
        write(context, places)
    }

    /** The password or key passphrase of a place, or null when it has none. */
    fun secret(context: Context, id: Int): String? =
        secrets(context).getString(secretKey(id), null)

    /** `null` forgets the secret; the value is never logged. */
    fun setSecret(context: Context, id: Int, value: String?) {
        val edit = secrets(context).edit()
        if (value == null) edit.remove(secretKey(id)) else edit.putString(secretKey(id), value)
        edit.apply()
    }

    /** The preference name a place's secret is stored under: its id, nothing else. */
    fun secretKey(id: Int): String = "$SECRET_PREFIX$id"

    /** The stored lines, in order. */
    private fun entries(context: Context): List<String> =
        when (val stored = prefs(context).all[KEY_ENTRIES]) {
            is String -> stored.split('\n').filter { it.isNotEmpty() }
            // v1 kept the lines as an unordered string set; read it as is, the
            // next save writes the ordered list.
            is Set<*> -> stored.filterIsInstance<String>()
            else -> emptyList()
        }

    private fun write(context: Context, places: List<Place>) {
        prefs(context).edit()
            .putString(KEY_ENTRIES, places.joinToString("\n") { NetPlaces.encode(it) })
            .apply()
    }

    private fun prefs(context: Context): SharedPreferences =
        context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    private fun secrets(context: Context): SharedPreferences =
        context.applicationContext.getSharedPreferences(SECRETS, Context.MODE_PRIVATE)
}
