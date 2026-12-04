package dev.blazer.files.ui

import android.content.Context
import dev.blazer.files.Core
import dev.blazer.files.NativeBridge
import dev.blazer.files.logic.NetIdentity
import dev.blazer.files.logic.NetPlaces
import dev.blazer.files.logic.NetStates
import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.PlaceStore
import dev.blazer.files.provider.ProviderIo
import java.io.File
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CopyOnWriteArrayList

/**
 * The live state of the network places: which host answered, whether the
 * desktop is reachable, and the host key that needs a decision.
 *
 * All network calls happen on [Core.net] (its own pool), so a desktop that is
 * off costs at most one probe timeout (0.8 s) or one fs-net connect timeout
 * (5 s) and never blocks a listing, a dialog or the main thread.  The state
 * itself is a value ([NetStates.Status]) so the roots row and the tests agree.
 */
object NetSession {

    interface Listener {
        fun onNetChanged(placeId: Int)
        /** A host key needs the owner's decision; called on the main thread. */
        fun onHostKey(place: Place, offer: NetStates.Offer)
    }

    /** Probe timeout: short, because this only decides what the row says. */
    private const val PROBE_MS = 800L

    @Volatile
    var places: List<Place> = NetPlaces.defaults()

    private val statuses = ConcurrentHashMap<Int, NetStates.Status>()
    private val activeHost = ConcurrentHashMap<Int, Int>()
    private val registered = ConcurrentHashMap<Int, String>()
    private val listeners = CopyOnWriteArrayList<Listener>()

    /**
     * The one lock around the native place table: [configure] inserts a place
     * (its spec, identity and **secret**), [forget] removes one, and [probe]
     * inserts the fallback probe slot (`1000 + id`).  Serialised, a removal
     * cannot be followed by an insert of the same id — a NET listing asks
     * [configure] from its own pool at any moment, so an unserialised configure
     * (or fallback probe registration) could put a removed place's password back
     * after `removePlace` cleared it.  In-process only: every writer to a
     * context's table is here (the provider has its own context and its own
     * tables).
     */
    private val placeLock = Any()

    /** The app context [load] was given; its files dir holds known_hosts. */
    @Volatile
    private var context: Context? = null

    @Volatile
    private var warmed = false

    fun addListener(listener: Listener) {
        listeners.addIfAbsent(listener)
    }

    fun removeListener(listener: Listener) {
        listeners.remove(listener)
    }

    private fun notify(placeId: Int) {
        Core.main { for (l in listeners) l.onNetChanged(placeId) }
    }

    fun status(placeId: Int): NetStates.Status =
        statuses[placeId] ?: NetStates.Status()

    fun place(id: Int?): Place? = id?.let { pid -> places.firstOrNull { it.id == pid } }

    /** The host index that last answered (0 = the first host, the Tailscale name). */
    fun hostIndex(place: Place): Int = activeHost[place.id] ?: 0

    /** The spec every location for this place uses right now. */
    fun specFor(place: Place): String = place.spec(hostIndex(place))

    fun isConnected(place: Place): Boolean = status(place.id).state == NetStates.State.CONNECTED

    /**
     * Re-read the store: comrade plus the places the owner saved.
     *
     * State that belongs to an id no longer in the store is dropped, so a
     * removed place's "connected (IP)" can never show up on another place.
     */
    fun load(context: Context) {
        this.context = context.applicationContext
        val previous = places.map { it.id }
        val loaded = PlaceStore.places(context)
        places = loaded
        val ids = loaded.mapTo(HashSet()) { it.id }
        // A place that is gone must be gone from the bridge too: the native
        // table keeps its own copy of the secret (and of the fallback slot).
        for (gone in vanishedIds(previous, ids)) forget(gone)
        statuses.keys.retainAll(ids)
        activeHost.keys.retainAll(ids)
        registered.keys.retainAll(ids)
    }

    /**
     * Drop a place from the bridge: its own id and the fallback probe slot
     * (`1000 + id`, see [probe]), **and** from the provider's table.  Without
     * this the native table would hold a removed place's password until the
     * process dies, and a document another app already holds for the place
     * would stay readable.  [load] calls this for every id that disappeared, and
     * the pane calls it when the owner removes a place.
     *
     * Under [placeLock], so a concurrent [configure] can neither run before this
     * clear and then be undone by it, nor run after it and put the id back.
     */
    fun forget(id: Int) {
        synchronized(placeLock) {
            NativeBridge.nativeNetPlaceClear(Core.ctx, id)
            NativeBridge.nativeNetPlaceClear(Core.ctx, 1000 + id)
            // The provider has its own context (its own place table): a removal
            // clears both, never just the one the pane happens to be using.
            ProviderIo.forgetNet(id)
            statuses.remove(id)
            activeHost.remove(id)
            registered.remove(id)
        }
    }

    // ------------------------------------------------------------------
    // the ssh identity

    private fun readSshConfig(): String? = runCatching {
        File("${NetIdentity.TERMUX_HOME}/.ssh/config").takeIf { it.isFile }?.readText()
    }.getOrNull()

    /**
     * Register every place with the bridge once (idempotent per spec).  The
     * identity is resolved exactly as the phone's ssh would: the ssh_config
     * block for the host, else `~/.ssh/id_ed25519`.  known_hosts is the app's
     * own file.
     *
     * The **primary** host is what the place's own id holds: [probe] tests
     * `place.id` for host 0 and only overwrites the `1000 + id` slot for a
     * fallback, so registering the active host here would make the next host-0
     * probe test the fallback address.  Locations still use the active host
     * ([specFor]); [attempt] registers the host that answered before listing.
     *
     * A place's password comes from [PlaceStore] here and nowhere else: it is
     * never part of a spec, a docId, a label or a log line.  A place *with* a
     * secret is registered on every call — the editor can change the password
     * without the spec changing, and a registration is a table insert, not a
     * connection.
     */
    fun configure() {
        val app = context ?: return
        // The SSH config is a file read: outside the lock, so a removal never
        // waits for I/O.
        val config = readSshConfig()
        val knownHosts = NetIdentity.knownHosts(app.filesDir.absolutePath)
        // One lock with [forget].  The list is read under it, and [load] assigns
        // `places` **before** it forgets what disappeared, so a place removed
        // while this loop was waiting on the lock is never inserted again.
        synchronized(placeLock) {
            for (place in places) {
                val spec = place.spec(0)
                val secret = PlaceStore.secret(app, place.id)
                if (secret == null && registered[place.id] == spec) continue
                val id = NetIdentity.resolve(place.host(0), config)
                val rc = NativeBridge.nativeNetPlaceSet(
                    Core.ctx,
                    place.id,
                    spec.toByteArray(Charsets.UTF_8),
                    id.identityFile.toByteArray(Charsets.UTF_8),
                    knownHosts.toByteArray(Charsets.UTF_8),
                    secret?.toByteArray(Charsets.UTF_8),
                )
                if (rc == 0) {
                    if (secret == null) registered[place.id] = spec else registered.remove(place.id)
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // background warm-up / state transitions

    /** Called once when the browser starts and after a place is added. */
    fun warmUp() {
        if (warmed) return
        warmed = true
        for (place in places) warmPlace(place)
    }

    fun warmPlace(place: Place) {
        val current = status(place.id)
        if (current.isBusy) return
        statuses[place.id] = NetStates.begin(current)
        notify(place.id)
        Core.net { attempt(place, listAfterProbe = true) }
    }

    /**
     * Probe the hosts in order, then list the start folder on the one that
     * answered.  A failed listing reads the pending host key from the bridge so
     * the row can say "confirm the key" instead of "unreachable".
     */
    private fun attempt(place: Place, listAfterProbe: Boolean) {
        configure()
        var hostIndex = -1
        for ((i, _) in place.hosts.withIndex()) {
            if (probe(place, place.spec(i), i)) {
                hostIndex = i
                break
            }
        }
        if (hostIndex < 0) {
            activeHost.remove(place.id)
            fail(
                place,
                NetStates.CODE_TIMEOUT,
                "no route to ${place.hosts.joinToString(" or ")}",
                null,
                false,
            )
            return
        }
        activeHost[place.id] = hostIndex
        if (!listAfterProbe) {
            statuses[place.id] = NetStates.listed(hostIndex > 0)
            notify(place.id)
            return
        }
        // Probe answers "something listens"; the listing is the real test.
        // The folder is the place's pane path (`/share[/path]` for SMB), never
        // the stored share-relative text, which no backend can list.
        // An Immich place's top folder is local to the core; its album list
        // is the first call that needs the server and the API key.
        val probePath = if (place.isImmich) dev.blazer.files.logic.ImmichRules.ALBUMS else place.panePath()
        val id = NativeBridge.nativeList(
            Core.ctx,
            Core.netLocation(place.spec(hostIndex), PathBytes.of(probePath)),
            0,
            false,
            false,
        )
        if (id > 0) {
            NativeBridge.nativeListFree(Core.ctx, id)
            statuses[place.id] = NetStates.listed(hostIndex > 0)
            notify(place.id)
        } else {
            fail(place, Core.lastErrorCode(), Core.lastError(), offerFor(place), hostIndex > 0)
        }
    }

    /**
     * The probe needs a place id, and `nativeNetProbe` checks the *configured*
     * spec; a fallback host therefore gets a probe against its own address
     * through a second registration slot, derived from the place id so it is
     * stable (`1000 + id` for the fallback).
     */
    private fun probe(place: Place, spec: String, hostIndex: Int): Boolean {
        val probeId = if (hostIndex == 0) place.id else 1000 + place.id
        if (hostIndex != 0) {
            val app = context ?: return false
            // The ssh config is a file read: outside the lock, like [configure].
            val identity = NetIdentity.resolve(place.host(hostIndex), readSshConfig()).identityFile
            val knownHosts = NetIdentity.knownHosts(app.filesDir.absolutePath)
            val secret = PlaceStore.secret(app, place.id)
            // Under the one lock with [configure] and [forget]: a removal that
            // lands between the caller's read and this insert must not be undone
            // by it, or the fallback slot would outlive the place (with its
            // password) until the process dies (final review, minor 5).
            val rc = synchronized(placeLock) {
                NativeBridge.nativeNetPlaceSet(
                    Core.ctx,
                    probeId,
                    spec.toByteArray(Charsets.UTF_8),
                    identity.toByteArray(Charsets.UTF_8),
                    knownHosts.toByteArray(Charsets.UTF_8),
                    secret?.toByteArray(Charsets.UTF_8),
                )
            }
            if (rc != 0) return false
        }
        return NativeBridge.nativeNetProbe(Core.ctx, probeId, PROBE_MS) == 1
    }

    private fun offerFor(place: Place): NetStates.Offer? =
        runCatching {
            val bytes = NativeBridge.nativeNetHostKeyOffer(Core.ctx, bridgeId(place))
            NetStates.Offer.decode(bytes)
        }.getOrNull()

    /**
     * The bridge id that owns the connection currently in use: the place's own
     * id for the primary host, `1000 + id` for the fallback (registered by
     * [probe], so a host-key decision reaches the right session).
     */
    private fun bridgeId(place: Place): Int = if (hostIndex(place) > 0) 1000 + place.id else place.id

    private fun fail(
        place: Place,
        code: Int,
        message: String,
        offer: NetStates.Offer?,
        fallback: Boolean,
    ) {
        val st = NetStates.failed(code, message, offer, fallback)
        statuses[place.id] = st
        notify(place.id)
        if (st.needsDecision && st.offer.fingerprint.isNotEmpty()) {
            Core.main { for (l in listeners) l.onHostKey(place, st.offer) }
        }
    }

    /** A pane's list/search/job on this place finished (success). */
    fun reportConnected(place: Place, fallback: Boolean = false) {
        val current = status(place.id)
        if (current.state == NetStates.State.CONNECTED && current.usingFallback == fallback) return
        statuses[place.id] = NetStates.listed(fallback)
        notify(place.id)
    }

    /** A pane's list/search/job on this place failed with the given code. */
    fun reportFailure(place: Place, code: Int, message: String) {
        val offer = offerFor(place)
        val fallback = hostIndex(place) > 0
        val st = NetStates.failed(code, message, offer, fallback)
        statuses[place.id] = st
        notify(place.id)
        if (st.needsDecision && st.offer.fingerprint.isNotEmpty()) {
            Core.main { for (l in listeners) l.onHostKey(place, st.offer) }
        }
    }

    // ------------------------------------------------------------------
    // host key decisions

    fun accept(place: Place, fingerprint: String, done: (Boolean, String) -> Unit) {
        Core.net {
            val rc = NativeBridge.nativeNetHostKeyAccept(
                Core.ctx,
                bridgeId(place),
                fingerprint.toByteArray(Charsets.UTF_8),
            )
            onDecision(place, rc, done)
        }
    }

    fun replace(place: Place, fingerprint: String, done: (Boolean, String) -> Unit) {
        Core.net {
            val rc = NativeBridge.nativeNetHostKeyReplace(
                Core.ctx,
                bridgeId(place),
                fingerprint.toByteArray(Charsets.UTF_8),
            )
            onDecision(place, rc, done)
        }
    }

    private fun onDecision(place: Place, rc: Int, done: (Boolean, String) -> Unit) {
        if (rc == 0) {
            statuses[place.id] = NetStates.keyDecided(status(place.id))
            notify(place.id)
            warmed = false
            warmPlace(place)
            Core.main { done(true, "") }
        } else {
            val message = Core.lastError()
            Core.main { done(false, message) }
        }
    }

    /** Forget the caching of the warm-up so the next start re-probes. */
    fun resetWarmUp() {
        warmed = false
    }
}

/**
 * The place ids [before] had that [after] (a freshly read store) no longer
 * lists.  Pure, so the "clear what disappeared" rule is unit-tested: [load]
 * must not clear a place that is still there, nor touch an id it has not
 * registered yet.
 */
internal fun vanishedIds(before: Collection<Int>, after: Collection<Int>): List<Int> =
    before.filterNot { it in after }
