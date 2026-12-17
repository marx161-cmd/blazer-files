package dev.blazer.files.logic

import android.content.Context
import android.content.SharedPreferences

/**
 * Where the network places and their secrets live (app-private
 * `SharedPreferences`, as MaterialFiles does with its Parcel blob, but split:
 * the labels/authorities in one file, one secret key per place id in another).
 *
 * A place's id is stored with it (the last field of its line), so removing a
 * place can never hand its id — and with it its secret — to another.  A secret
 * is never written into a place, a log line, a docId or an error message;
 * [secretKey] names it by id only.
 */
object PlaceStore {

    /**
     * The file the pane has always kept its places in, so the places on an
     * installed build migrate without an export step.
     */
    private const val PREFS = "blazer_prefs"
    private const val KEY_ENTRIES = "net_places"

    /** The next place id to hand out (monotonic: a removed place's id is never reused). */
    private const val KEY_NEXT_ID = "net_place_next_id"

    /** Secrets get their own file: nothing lists, dumps or exports it by accident. */
    private const val SECRETS = "blazer_secrets"
    private const val SECRET_PREFIX = "place_"

    /** comrade and the reserved ids are built in, not stored. */
    private const val FIRST_ADDED_ID = NetPlaces.FIRST_ADDED_ID

    /** comrade first, then the owner's places in store order under their ids. */
    fun places(context: Context): List<Place> =
        NetPlaces.defaults() + NetPlaces.decodeAll(entries(context))

    /**
     * Insert or replace by id.  A place keeps the id it was given, so an edit
     * rewrites its own line and an old line's id is never reused.
     *
     * @throws IllegalArgumentException for a reserved id or a field that cannot
     *   be stored (the dialog is not the only writer any more).
     */
    fun save(context: Context, place: Place) {
        require(place.id >= FIRST_ADDED_ID) { "a stored place needs an id >= $FIRST_ADDED_ID" }
        // Validate before touching the store: encode rejects `|` and line breaks.
        NetPlaces.encode(place)
        val places = NetPlaces.decodeAll(entries(context)).toMutableList()
        val index = places.indexOfFirst { it.id == place.id }
        if (index >= 0) places[index] = place else places.add(place)
        write(context, places, places.map { it.id })
    }

    /**
     * Remove one of the owner's places and forget its secret.  The secret goes
     * first: a removed place's password must not outlive it.  The stored
     * counter moves past the removed id in the same write, so the id is never
     * handed out again ([nextId]).
     */
    fun remove(context: Context, id: Int) {
        setSecret(context, id, null)
        val places = NetPlaces.decodeAll(entries(context)).toMutableList()
        val used = places.map { it.id } + id
        if (!places.removeAll { it.id == id }) return
        write(context, places, used)
    }

    /**
     * The id for a new place: past the stored counter and every id in the
     * store, never one a removed place had (its secret, root-row line and
     * favourites stay with it).  Not reserved until [save] writes the place.
     */
    fun nextId(context: Context): Int = NetPlaces.nextId(places(context), storedCounter(context))

    /** The stored counter, 0 when absent or of a wrong type (read defensively). */
    private fun storedCounter(context: Context): Int =
        (runCatching { prefs(context).all[KEY_NEXT_ID] }.getOrNull() as? Int) ?: 0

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

    /** The places and the counter past [usedIds], in one write. */
    private fun write(context: Context, places: List<Place>, usedIds: List<Int>) {
        val counter = NetPlaces.counterAfter(storedCounter(context), usedIds)
        prefs(context).edit()
            .putString(KEY_ENTRIES, places.joinToString("\n") { NetPlaces.encode(it) })
            .putInt(KEY_NEXT_ID, counter)
            .apply()
    }

    private fun prefs(context: Context): SharedPreferences =
        context.applicationContext.getSharedPreferences(PREFS, Context.MODE_PRIVATE)

    private fun secrets(context: Context): SharedPreferences =
        context.applicationContext.getSharedPreferences(SECRETS, Context.MODE_PRIVATE)
}
