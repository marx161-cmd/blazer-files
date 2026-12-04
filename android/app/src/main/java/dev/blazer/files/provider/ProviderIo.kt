package dev.blazer.files.provider

import android.content.Context
import android.os.Handler
import android.os.HandlerThread
import android.os.ParcelFileDescriptor
import android.os.ProxyFileDescriptorCallback
import android.os.storage.StorageManager
import android.system.ErrnoException
import android.system.OsConstants
import android.util.Log
import dev.blazer.files.NativeBridge
import dev.blazer.files.logic.NetIdentity
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.PlaceStore
import dev.blazer.files.ui.RootSupport
import dev.blazer.files.wire.ListingModel
import dev.blazer.files.wire.PropertiesRecord
import java.io.File
import java.io.FileNotFoundException
import java.io.IOException
import java.util.concurrent.ConcurrentHashMap

/**
 * The DocumentsProvider's own core session, and the proxy fds it hands out.
 *
 * Why a second native context: a document held open by another app must not be
 * able to queue ahead of the pane's listings, and the provider must not inherit
 * a UI session that a pane cancel tore down (plan, "Sessions and threads").  The
 * cost is one extra concurrency budget in-process and one root daemon process,
 * started lazily on the first root operation.
 *
 * Threading: every callback of a proxy fd runs on the single
 * `blazer-provider-io` [HandlerThread].  Nothing here touches the UI queue, the
 * [dev.blazer.files.Core] pools or any lock the pane holds, so a slow root read
 * can only delay other provider reads — never a listing.
 *
 * Read and write: [open] takes an [OpenMode]; a read-only mode serves `onRead`
 * only, a write mode `onWrite`/`onFsync`, and `rw`/`rwt` both.  A mode the
 * handle was not opened for is refused with `EBADF` instead of pretending.
 *
 * Create / delete / rename: [create], [remove] and [rename] are one synchronous
 * core call each on the calling (binder) thread — a document provider has to
 * answer those before it returns, and each is a single bounded call.
 *
 * Network places: [ensureNetPlace] registers a place on the same session before
 * any location of it is listed, stat-ed or opened, with the app's own
 * `known_hosts` and the SSH identity resolved exactly as the pane resolves it.
 * A location's tag picks the session it needs ([contextFor]): a network
 * location does not require `blazer-rootd`.
 */
object ProviderIo {

    private const val HANDLER_THREAD = "blazer-provider-io"
    private const val TAG = "BlazerProvider"

    /** Sort key 0 (name), dirs first: the same order the pane's listing uses. */
    private const val SORT_NAME = 0

    /** Tag 3 of a bridge location: a network place (`PathBytes.netLocationOf`). */
    private const val NET_TAG: Byte = 3

    @Volatile
    private var appContext: Context? = null

    @Volatile
    private var handle: Long = 0L

    /** Whether the root daemon path was told to [handle]. */
    @Volatile
    private var rootConfigured: Boolean = false

    @Volatile
    private var storage: StorageManager? = null

    /** The callback thread, held so it is never collected and can be named. */
    @Volatile
    private var thread: HandlerThread? = null

    @Volatile
    private var handler: Handler? = null

    /**
     * The places registered on this context, by place id: the spec and whether
     * it carried a secret.  A place **with** a secret is registered on every
     * call (the password may have changed without the spec changing), exactly
     * like the pane's `NetSession.configure`.
     */
    private data class NetRegistration(val spec: String, val hasSecret: Boolean)

    private val netRegistrations = ConcurrentHashMap<Int, NetRegistration>()

    /**
     * The one lock around this provider's native place table: [ensureNetPlace]
     * inserts a place (its spec, identity and **secret**) and [forgetNet]
     * removes one.
     *
     * Serialised *and* re-checked under the lock, so a caller that read a
     * removed place's secret just before the removal cannot put it back
     * afterwards (the insert would otherwise land after the clear, and the
     * password would outlive the place until the provider process dies).  This
     * is the provider's own lock; the pane's `NetSession.placeLock` guards its
     * own context and its own table.
     */
    private val netLock = Any()

    /**
     * Remember the provider's application context.  Cheap and idempotent: the
     * native context and the daemon extraction happen on first use, never in
     * `onCreate` (the system creates the provider for a mere `queryRoots`).
     */
    fun attach(context: Context) {
        appContext = context.applicationContext
    }

    // ----------------------------------------------------------- network places

    /**
     * Register [place] on this provider's own context, so a location built from
     * it can be listed, stat-ed or opened.
     *
     * Idempotent: a place registered with the same [spec] and no secret is not
     * inserted again; a place **with** a secret is registered on every call, so
     * an edited password applies without restarting the provider process.
     *
     * The secret is handed to the bridge and nowhere else: it is never part of
     * the spec, a location, a docId, a log line or an exception message.
     *
     * The SSH identity is resolved **exactly as the pane resolves it**
     * ([NetIdentity.resolve] over Termux's own `~/.ssh/config`, else
     * `~/.ssh/id_ed25519`), so a passwordless place that falls back to Termux's
     * key works through the provider too; when the config is unreadable the
     * resolve falls back to the default key path, which is also what the pane
     * does.  An SMB place ignores the path, but `credentials()` requires one.
     * known_hosts is the app's own file, so the keys the pane accepted are the
     * keys the provider checks against.
     */
    fun ensureNetPlace(place: Place, spec: String, secret: String?): IoResult<Unit> {
        val app = appContext
            ?: return IoResult(null, "the provider was not initialised")
        val ctx = try {
            nativeContext()
        } catch (t: Throwable) {
            return IoResult(null, t.message ?: "provider IO is not available")
        }
        val wanted = NetRegistration(spec, secret != null)
        // The one lock with [forgetNet]: inside it, and after re-reading the
        // store, a place removed while this caller was reading its secret is
        // never inserted again.
        synchronized(netLock) {
            if (secret == null && netRegistrations[place.id] == wanted) return IoResult(Unit, null)
            if (!stillStored(app, place.id)) {
                return IoResult(null, "the place was removed")
            }
            val identity = NetIdentity.resolve(place.host(0), sshConfig()).identityFile
            val knownHosts = NetIdentity.knownHosts(app.filesDir.absolutePath)
            val rc = try {
                NativeBridge.nativeNetPlaceSet(
                    ctx,
                    place.id,
                    spec.toByteArray(Charsets.UTF_8),
                    identity.toByteArray(Charsets.UTF_8),
                    knownHosts.toByteArray(Charsets.UTF_8),
                    secret?.toByteArray(Charsets.UTF_8),
                )
            } catch (t: Throwable) {
                return IoResult(null, t.message ?: "the network place could not be registered")
            }
            if (rc != 0) return IoResult(null, lastErrorText())
            netRegistrations[place.id] = wanted
            return IoResult(Unit, null)
        }
    }

    /**
     * True when [id] is still one of the places the store publishes (comrade
     * and the owner's stored places).
     *
     * Read under [netLock], just before an insert: the store is the authority
     * on "this place exists", and it is updated before `NetSession.forget`
     * clears the tables, so a removal that happened while the caller was busy
     * is visible here and the secret is not re-inserted.  Cheap — a
     * `SharedPreferences` read and a handful of lines.
     *
     * A store that cannot be read answers **true**: the check exists to stop a
     * *re-insert after a removal*, and refusing every registration on a
     * preference read failure would make every place unreadable for a reason
     * that has nothing to do with the place.
     */
    private fun stillStored(app: Context, id: Int): Boolean =
        runCatching { PlaceStore.places(app).any { it.id == id } }.getOrDefault(true)

    /**
     * Drop [id] from this provider's own native place table and from the
     * registration memory, so a document another app already holds for a place
     * the owner removed cannot go on using its password.
     *
     * Safe before the context exists (nothing was registered then) and cheap
     * otherwise: two table removals, like the pane's `NetSession.forget`.  Both
     * slots the pane uses are cleared — the place's own id and the fallback
     * probe slot (`1000 + id`).  Under [netLock], the one lock
     * [ensureNetPlace] inserts under.
     */
    fun forgetNet(id: Int) {
        synchronized(netLock) {
            netRegistrations.remove(id)
            val ctx = handle
            if (ctx == 0L) return
            NativeBridge.nativeNetPlaceClear(ctx, id)
            NativeBridge.nativeNetPlaceClear(ctx, 1000 + id)
        }
    }

    /**
     * Termux's `~/.ssh/config`, the file the pane resolves identities from, or
     * `null` when this uid cannot read it (the resolve then falls back to the
     * default key path, as the pane does).
     */
    private fun sshConfig(): String? = runCatching {
        File("${NetIdentity.TERMUX_HOME}/.ssh/config").takeIf { it.isFile }?.readText()
    }.getOrNull()

    // ------------------------------------------------------------------ listings

    /**
     * List one root-kind directory through the core.
     *
     * The listing cache entry is freed before returning: [ListingModel] owns its
     * own copy of the buffer, so keeping the native listing alive would only
     * evict something the pane still needs.
     */
    fun list(location: ByteArray, sortKey: Int, reverse: Boolean, hidden: Boolean): IoResult<ListingModel> {
        val ctx = try {
            contextFor(location)
        } catch (t: Throwable) {
            return IoResult(null, t.message ?: "provider IO is not available")
        }
        val id = NativeBridge.nativeList(ctx, location, sortKey, reverse, hidden)
        if (id <= 0) {
            return IoResult(null, lastErrorText())
        }
        val bytes = try {
            NativeBridge.nativeListBytes(ctx, id)
        } finally {
            NativeBridge.nativeListFree(ctx, id)
        }
        if (bytes == null) {
            return IoResult(null, lastErrorText())
        }
        return try {
            IoResult(ListingModel(bytes), null)
        } catch (t: Throwable) {
            IoResult(null, "the listing could not be decoded")
        }
    }

    /**
     * Stat one root-kind document.  A null value plus this call's error text.
     *
     * Uses the core's properties record (the fixed 96-byte entry record at
     * offset 8 plus the name blob) so no new bridge call is needed for a stat;
     * `recursive = false`, so it is one or two stats inside the daemon.
     */
    fun stat(location: ByteArray): IoResult<PropertiesRecord> {
        val ctx = try {
            contextFor(location)
        } catch (t: Throwable) {
            return IoResult(null, t.message ?: "provider IO is not available")
        }
        val bytes = NativeBridge.nativeProperties(ctx, location, false)
        if (bytes == null) {
            return IoResult(null, lastErrorText())
        }
        val record = PropertiesRecord.decode(bytes)
        if (record == null) {
            return IoResult(null, "the properties record could not be decoded")
        }
        return IoResult(record, null)
    }

    /**
     * The server's thumbnail of an Immich asset ([large]: the preview), or
     * null.  Blocking: a binder thread.
     */
    fun immichThumb(location: ByteArray, large: Boolean): ByteArray? {
        val ctx = try {
            nativeContext()
        } catch (t: Throwable) {
            return null
        }
        return NativeBridge.nativeImmichThumb(ctx, location, large)?.takeIf { it.isNotEmpty() }
    }

    /**
     * Make this provider's session for [location]'s transport live before a
     * **change** (task 6).
     *
     * Why: `fs-net` retries an idempotent call (`stat`, `list`, `open_read`) once
     * when it finds the cached session dead — it drops it and reconnects — but it
     * deliberately does not retry `open_write`/`mkdir`/`remove`/`rename` (the
     * change may already have landed).  A place whose SFTP session went away
     * while idle (Tailscale SSH ends an idle connection; observed on comrade)
     * therefore made the *first* create/rename/delete after the idle period fail
     * once with "session closed", although a second attempt always worked.
     *
     * One `stat` here is that retrying call: the session is replaced before the
     * change is attempted.  The answer is deliberately ignored — for a create
     * this stats the new name, which does not exist yet, and `NotFound` proves
     * the transport is alive just as well as a hit does.
     */
    fun warm(location: ByteArray) {
        stat(location)
    }

    // ------------------------------------------------------- reading / writing

    /**
     * A seekable fd for one root-kind document, readable and/or writable
     * according to [mode].
     *
     * A proxy fd has to be able to answer `onGetSize`, so a document whose size
     * cannot be resolved fails the open instead of serving -1.
     *
     * **Truncation is the last step** (fix round 1, closing F1's remaining
     * window): the core open never truncates, this method creates the proxy fd,
     * and only then truncates a `w`/`wt`/`rwt` document.  Whatever fails before
     * that point — the open, the size, the fd itself — leaves the file exactly as
     * it was.  A refused truncation closes the fd and reports the errno; the file
     * is untouched because a failed `open(O_TRUNC)` truncates nothing.
     *
     * On any failure after the native handle was opened, `nativeDocClose` runs in
     * the `finally`: it finishes a write handle, so a refused open does not leave
     * half-open handles behind.  Provider writes are in place, so even a handle
     * that cannot be finished never removes the document.
     */
    internal fun open(location: ByteArray, mode: OpenMode): ParcelFileDescriptor {
        val app = appContext ?: throw FileNotFoundException("the provider was not initialised")
        val ctx = contextFor(location)
        var docHandle = NativeBridge.nativeDocOpen(ctx, location, mode.native)
        if (docHandle <= 0) throw FileNotFoundException(lastErrorText())
        try {
            // What the fd reports at handoff.  A truncating mode will be empty
            // before the fd is handed out (below), so 0 is the honest answer; the
            // core's own figure is the size *at open* and is only asked for a
            // mode that keeps the content.
            var size = if (mode.truncate) 0L else NativeBridge.nativeDocSize(docHandle)
            if (size < 0) {
                // -1 is "unknown" but also -NotFound: the error code says which.
                if (NativeBridge.nativeLastErrorCode() != 0) {
                    throw FileNotFoundException(lastErrorText())
                }
                // Unknown: stat once through the core before giving up.
                size = statSize(ctx, location)
                if (size < 0) throw FileNotFoundException("the size of this document is unknown")
            }
            val handle = docHandle
            val fd = try {
                storageManager(app).openProxyFileDescriptor(
                    proxyMode(mode),
                    DocCallback(handle, size, mode),
                    ioHandler(),
                )
            } catch (e: IOException) {
                // `openProxyFileDescriptor` declares IOException, and this
                // method's contract is FileNotFoundException: a checked
                // exception would cross the content-provider boundary
                // undeclared (review 3c F2, same class).  Nothing has been
                // truncated — the `finally` closes the handle.
                throw FileNotFoundException("cannot open a document fd: ${e.message}")
            }
            // The callback owns the handle from here; the finally block must not
            // close it.
            docHandle = 0L
            if (mode.truncate) {
                val rc = NativeBridge.nativeDocTruncate(handle)
                if (rc < 0) {
                    val errno = errnoForCoreCode(-rc)
                    val text = lastErrorText()
                    // The typed message is what makes a logcat useful; the
                    // caller gets the declared exception with the same text and
                    // the errno (review 3c F2: ErrnoException is a
                    // RuntimeException and must not escape openDocument).
                    Log.w(TAG, "truncating a document at open failed: $text")
                    // Closing the fd releases the callback, whose onRelease
                    // closes the handle.  If even that fails, the handle is left
                    // for the daemon's own idle shutdown (a leak, never data).
                    runCatching { fd.close() }.onFailure {
                        Log.w(TAG, "closing the refused document fd failed: ${it.message}")
                    }
                    throw FileNotFoundException("cannot truncate: $text (errno $errno)")
                }
            }
            return fd
        } finally {
            if (docHandle > 0) NativeBridge.nativeDocClose(docHandle)
        }
    }

    /**
     * The fd mode for the proxy.  A `w`/`wt`/`rwt` document is truncated by the
     * provider *after* this fd exists (`nativeDocTruncate`), and appending is the
     * handle's own semantics, so neither `MODE_TRUNCATE` nor `MODE_APPEND` is
     * passed: a `MODE_TRUNCATE` here would truncate before the fd can still fail
     * (exactly the window this ordering closes), and FUSE's append handling would
     * fight the handle's `O_APPEND` semantics.
     */
    private fun proxyMode(mode: OpenMode): Int = when {
        mode.read && mode.write -> ParcelFileDescriptor.MODE_READ_WRITE
        mode.write -> ParcelFileDescriptor.MODE_WRITE_ONLY
        else -> ParcelFileDescriptor.MODE_READ_ONLY
    }

    /** The size from one properties record, or -1 when it cannot be had. */
    private fun statSize(ctx: Long, location: ByteArray): Long {
        val bytes = NativeBridge.nativeProperties(ctx, location, false) ?: return -1L
        val record = PropertiesRecord.decode(bytes) ?: return -1L
        if (record.isDir) return -1L
        return record.entry.size
    }

    /**
     * One proxy-fd callback per open document, each owning exactly one native
     * handle.  All methods run on [ioHandler]; each call is a single bounded
     * bridge call.
     *
     * [reportedSize] is the high-water mark, not a stat: it starts at the size
     * at open (0 after a truncating open) and only ever grows.  A write that
     * ends inside the old size — an interior or partial overwrite — leaves the
     * reported size unchanged, and a shrink is never visible through
     * `onGetSize` until the document is reopened.
     */
    private class DocCallback(
        @Volatile private var handle: Long,
        @Volatile private var reportedSize: Long,
        private val mode: OpenMode,
    ) : ProxyFileDescriptorCallback() {

        override fun onGetSize(): Long = reportedSize

        override fun onRead(offset: Long, size: Int, data: ByteArray): Int {
            // A write-only fd has no read handle behind it; EBADF is what the
            // kernel would say for reading one.
            if (handle <= 0 || !mode.read) throw ErrnoException("read", OsConstants.EBADF)
            val want = if (size < 0) 0 else minOf(size, data.size)
            // The framework may hand a bigger array than it asked to fill; read
            // only into what it asked for, then copy.
            if (want == data.size) {
                return readInto(offset, data, want)
            }
            val scratch = ByteArray(want)
            val n = readInto(offset, scratch, want)
            if (n > 0) System.arraycopy(scratch, 0, data, 0, n)
            return n
        }

        private fun readInto(offset: Long, target: ByteArray, len: Int): Int {
            if (len == 0) return 0
            val n = NativeBridge.nativeDocRead(handle, offset, target)
            if (n < 0) {
                // A short read is allowed; a failed one must not look like EOF,
                // or a caller would silently truncate a document.
                throw ErrnoException("read", OsConstants.EIO)
            }
            return n
        }

        override fun onWrite(offset: Long, size: Int, data: ByteArray): Int {
            if (handle <= 0 || !mode.write) throw ErrnoException("write", OsConstants.EBADF)
            val want = if (size < 0) 0 else minOf(size, data.size)
            if (want == 0) return 0
            // The bridge writes exactly the array it is given; copy only when
            // the framework handed a bigger one than it asked to fill.
            val payload = if (want == data.size) data else data.copyOf(want)
            val n = NativeBridge.nativeDocWrite(handle, offset, payload)
            if (n < 0) {
                // The typed core error is the caller's errno where it maps
                // cleanly (no space, access denied, ...); everything else is EIO.
                throw ErrnoException("write", errnoForCoreCode(-n))
            }
            if (n != want) {
                // Never a short write reported as success: the C ABI already
                // loops over the backend's chunks, so this is a real failure and
                // the caller must not believe the bytes are on disk.
                throw ErrnoException("write", OsConstants.EIO)
            }
            reportedSize = grownSize(reportedSize, offset, n, mode.append)
            return n
        }

        override fun onFsync() {
            if (handle <= 0 || !mode.write) throw ErrnoException("fsync", OsConstants.EBADF)
            val rc = NativeBridge.nativeDocFsync(handle)
            if (rc < 0) throw ErrnoException("fsync", errnoForCoreCode(-rc))
        }

        override fun onRelease() {
            // Called once per callback; the guard makes a second release a
            // no-op instead of a typed error nobody reads.
            val h = handle
            handle = 0L
            if (h > 0) {
                // `close` finishes a write handle: this is the flush for a
                // caller that went away without fsync (or crashed).
                val rc = NativeBridge.nativeDocClose(h)
                if (rc < 0) {
                    // The fd is already released and nobody is left to tell;
                    // log the one error the release path cannot return.
                    Log.w(
                        TAG,
                        "closing a document handle failed: ${NativeBridge.nativeLastError()}",
                    )
                }
            }
        }
    }

    // ------------------------------------------------- create / delete / rename

    /**
     * Create one directory or one empty file under one location.
     *
     * [directory] selects the op through [DocumentOps.createOp], so the
     * framework's "new folder" (`MIME_TYPE_DIR`) and "new file" requests cannot
     * drift apart from the bridge's numbers.  A file is created **exclusively**:
     * an existing name is the typed `Exists` code and nothing is truncated.
     * Both are finished before this returns, so the caller can hand out the new
     * docId immediately.
     */
    fun create(location: ByteArray, directory: Boolean, mode: Int = 0): OpResult =
        fsOp(DocumentOps.createOp(directory), location, null, mode)

    /**
     * Remove one file/symlink or one **empty** directory.  A folder with
     * entries is the typed `CORE_NOT_EMPTY` code: never a recursive delete.
     */
    fun remove(location: ByteArray): OpResult =
        fsOp(DocumentOps.FS_OP_REMOVE, location, null, 0)

    /**
     * Rename one location to another inside one backend.  An existing
     * destination is `CORE_EXISTS` (nothing is replaced); a destination served
     * by another backend is `CORE_CROSS_DEVICE` (a copy, not a rename).
     */
    fun rename(from: ByteArray, to: ByteArray): OpResult =
        fsOp(DocumentOps.FS_OP_RENAME, from, to, 0)

    /**
     * One `nativeFsOp` call on the calling (binder) thread, like `stat`/`list`:
     * the framework expects these provider calls to answer synchronously, and
     * every one is a single bounded core call.
     *
     * The typed code is read from the same thread immediately after the call,
     * so two binder threads cannot read each other's failure.
     */
    private fun fsOp(op: Int, location: ByteArray, other: ByteArray?, mode: Int): OpResult {
        val ctx = try {
            contextFor(location)
        } catch (t: Throwable) {
            return OpResult(false, 0, t.message ?: "provider IO is not available")
        }
        val rc = NativeBridge.nativeFsOp(ctx, op, location, other, mode)
        if (rc == 0) return OpResult(true, 0, null)
        return OpResult(false, NativeBridge.nativeLastErrorCode(), lastErrorText())
    }

    // ------------------------------------------------------------------ session

    /**
     * The provider's native context, created once.  No root-daemon requirement:
     * a network place is served by its own transport, so a missing
     * `blazer-rootd` must not make a place unreadable.
     *
     * Throws [FileNotFoundException] when no context can be made at all.
     */
    @Synchronized
    private fun nativeContext(): Long {
        appContext ?: throw FileNotFoundException("the provider was not initialised")
        if (handle == 0L) {
            val created = NativeBridge.nativeContextNew(2)
            if (created == 0L) {
                throw FileNotFoundException("the native context could not be created")
            }
            // Immich uploads (a created document) are staged in the cache.
            NativeBridge.nativeSetCacheDir(created, appContext!!.cacheDir.absolutePath.toByteArray(Charsets.UTF_8))
            handle = created
        }
        return handle
    }

    /**
     * The session a location is served by: tag 3 (a network place) is served by
     * the network context, which needs no `blazer-rootd`; every other location
     * (local, root daemon) by the IO context, with the daemon configured.
     *
     * The two are the *same* native context instance; only the daemon setup
     * differs, so a handle opened here is not tied to either.
     */
    private fun contextFor(location: ByteArray): Long =
        if (location.isNotEmpty() && location[0] == NET_TAG) nativeContext() else context()

    /**
     * The provider's native context with the root daemon path configured on it.
     *
     * Throws [FileNotFoundException] when the daemon cannot be made available:
     * every caller here is serving a root-kind document, so a missing daemon is
     * "not found" for them, with the reason in the exception's message.
     */
    @Synchronized
    private fun context(): Long {
        val app = appContext ?: throw FileNotFoundException("the provider was not initialised")
        val ctx = nativeContext()
        if (!rootConfigured) {
            if (RootSupport.configure(app, ctx) == null) {
                throw FileNotFoundException(RootSupport.error ?: "the root daemon is not available")
            }
            rootConfigured = true
        }
        return ctx
    }

    @Synchronized
    private fun ioHandler(): Handler {
        handler?.let { return it }
        val t = HandlerThread(HANDLER_THREAD)
        t.start()
        thread = t
        val h = Handler(t.looper)
        handler = h
        return h
    }

    @Synchronized
    private fun storageManager(app: Context): StorageManager {
        storage?.let { return it }
        val manager = app.getSystemService(StorageManager::class.java)
            ?: throw FileNotFoundException("the storage service is not available")
        storage = manager
        return manager
    }

    /**
     * One native call's outcome: the value, or the text of that call's failure.
     *
     * The error travels with the result instead of sitting in an object-wide
     * field, so two binder threads cannot read each other's message (a second
     * `list` would otherwise overwrite the text a failing one just produced).
     */
    class IoResult<out T> internal constructor(val value: T?, val error: String?) {
        /** `": <reason>"` for an exception message, empty when there is none. */
        val reason: String get() = if (error.isNullOrEmpty()) "" else ": $error"
    }

    /**
     * One filesystem operation's outcome: success, or the typed core [code]
     * (positive, as `FsErrorKind` reports it; 0 when the failure is not a core
     * one) plus that call's error text.
     *
     * The code is what lets the provider tell `Exists` (refuse a create) and
     * `NotEmpty` (refuse a folder delete) from an ordinary failure; the text is
     * for the exception message.
     */
    class OpResult internal constructor(val ok: Boolean, val code: Int, val error: String?) {
        /** `": <reason>"` for an exception message, empty when there is none. */
        val reason: String get() = if (error.isNullOrEmpty()) "" else ": $error"
    }

    /**
     * True when *this* provider session is usable: its own native context
     * exists and its root daemon path was set on it.  Deliberately not
     * [RootSupport.isConfigured] — that one answers for the pane's context, and
     * the two are configured independently.
     */
    fun isConfigured(): Boolean = handle != 0L && rootConfigured

    private fun lastErrorText(): String =
        NativeBridge.nativeLastError()?.takeIf { it.isNotEmpty() } ?: "the operation failed"
}
