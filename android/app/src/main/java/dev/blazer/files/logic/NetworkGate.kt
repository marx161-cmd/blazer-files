package dev.blazer.files.logic

/**
 * What the **provider** may do through each network transport: publish it, and
 * write through it (task 6 of the network-roots plan; the read half is the
 * final review's Important 2).
 *
 * A transport is enabled by fact, not by wish.  It is **published** only after a
 * live provider **read** round-trip (open a place folder, list it, read a file
 * back byte-exact, through `content://` on the phone), and **written through**
 * only after its own live provider **write** round-trip — create → write 17 B →
 * read back → rename → delete, in a scratch folder on a real server — has also
 * passed.  Two questions with two allowlists, because a transport can be proven
 * one way and not the other; each is **per protocol**, so a transport that fails
 * or has not run yet leaves the others exactly as they were.  There is no global
 * switch that a single finding could turn off for every place at once.
 *
 * The default for both is `false`: an allowlist, so a protocol added later (or
 * dropped from the list after a regression) is unpublished and read-only until
 * it is listed here, and a call site that forgets to pass an answer gets the
 * closed one.
 *
 * What derives from the **read** gate — nothing else may restate it:
 * - the provider's root rows (`queryRoots`) and the picker's own place rows,
 *   both through `DocUri.netRootRow`/`netRootRows`/`supportedPlaceIds`.  An
 *   unread place therefore has no `net<id>` root at all: its docIds do not
 *   decode, so no document, tree or create URI of it can be handed out.
 *
 * What derives from the **write** gate — nothing else may restate it:
 * - the provider's root row (`Root.FLAG_SUPPORTS_CREATE`) and its document rows
 *   (write / create / delete / rename), via `DocumentOps`;
 * - the picker's create guard, `DocUri.netCreateAllowed(place)`, and the single-
 *   document/tree grant's WRITE flag;
 * - the provider's own refusal of a write, create, delete, rename or move on a
 *   place, so a caller holding an older grant cannot write through a transport
 *   that has not passed.
 *
 * Scope: the **provider/picker** surface (the picker, and other apps through
 * `content://`).  The browser's own job engine talks to `fs-net` directly and is
 * the owner's action; it is not gated here.  This file says what the provider
 * advertises and serves.
 *
 * A place carries no secret, so nothing here can reach one: this decides by
 * [Place.proto] alone.
 */
object NetworkGate {

    /**
     * The transports whose provider **write** round-trip has passed, with the
     * date it did.
     *
     * - **SFTP** — 2026-12-01, comrade (`/home/comrade/netprobe-scratch`):
     *   create → open `w` → write 17 B → read back byte-exact → rename → delete,
     *   through a third-party caller's tree grant.
     * - **SMB** — 2026-12-01, DDRXT4 (`/mnt/DDRXT4/netprobe-scratch`): the same
     *   round-trip through a third-party tree grant (create → write 17 B → read
     *   back → rename → move → delete); append was refused and left the file
     *   intact.
     */
    private val WRITE_VERIFIED: Set<Proto> = setOf(Proto.SFTP, Proto.SMB)

    /**
     * The transports whose provider **read** round-trip has passed.
     *
     * - **SFTP** — 2026-12-01, comrade: the same device run listed a place
     *   folder through the provider and read a file back byte-exact (the write
     *   round-trip above includes both directions).
     * - **SMB** — 2026-12-01, DDRXT4: the write round-trip's reads, plus the
     *   pane's own listing of the share.  An SMB place is published now.
     * - **IMMICH** — 2026-12-04, comintern (Immich 2.7.5): `queryRoots` lists
     *   the place (search flag), the root and `Search/<query>` list through
     *   `content://`, an original reads back byte-exact through `content read`
     *   (after the full-buffer `read_at` fix), and another app (MiXplorer's
     *   image viewer) opened one from the pane's Open.  Its provider **write**
     *   path (create + write = upload) has not run on the phone, so it is not
     *   in [WRITE_VERIFIED]: the pane's own copy/paste uploads (job engine) are
     *   unaffected.
     */
    private val READ_VERIFIED: Set<Proto> = setOf(Proto.SFTP, Proto.SMB, Proto.IMMICH)

    /** True when [proto]'s provider read round-trip has passed. */
    fun readVerified(proto: Proto): Boolean = proto in READ_VERIFIED

    /** True when [proto]'s provider write round-trip has passed. */
    fun verified(proto: Proto): Boolean = proto in WRITE_VERIFIED

    /**
     * True when the provider may publish [place]'s root (and so serve reads of
     * it).  Asked by `DocUri.netRootRow` — the one builder both the provider's
     * root table and the picker's rows come from.
     */
    fun publishes(place: Place): Boolean = liveAnswers(place).publishes

    /**
     * True when the provider may write through [place]'s transport.  The one
     * question every write call site asks; it is per place because it is per
     * protocol.
     */
    fun allows(place: Place): Boolean = liveAnswers(place).allows

    /**
     * The answers the app runs with: exactly the two allowlists, for [place]'s
     * transport and nothing else about the place — unless [answersOverride] is
     * set (tests only).
     */
    internal fun liveAnswers(place: Place): GateAnswers =
        answersOverride?.invoke(place.proto)
            ?: answersFor(place.proto, readVerified(place.proto), verified(place.proto))

    /**
     * A test hook, `null` in production: when set, [liveAnswers] asks it first
     * and falls through to the allowlists for a `null` answer.
     *
     * It exists because every transport may be verified at a given time (both
     * are, since 2026-12-01), and the `false` side of an answer must still be
     * exercisable on the **live** path — `publishes`, the provider's root table,
     * the picker's rows, the create guard and the flags — not only through
     * [answersFor].  A test sets it, asserts, and restores it in a `finally`;
     * nothing in the app reads or writes it.
     */
    internal var answersOverride: ((Proto) -> GateAnswers?)? = null

    /**
     * The rule as a value: **publication is the read round-trip** and
     * **create/write is the write round-trip**, for [proto], and neither answer
     * implies the other.
     *
     * This is the seam a test asks for the `false` side of an answer: the two
     * allowlists contain whichever transports have been verified *on the phone*,
     * and a test that hardcoded one of them as unverified would break the day it
     * passes (which is exactly what happened when SMB was verified on 2026-12-01).
     * A test asserts what each answer *implies* through this, and compares the
     * live answer against the allowlists, so it never restates today's facts.
     */
    internal fun answersFor(
        proto: Proto,
        readVerified: Boolean,
        writeVerified: Boolean,
    ): GateAnswers = GateAnswers(proto, publishes = readVerified, allows = writeVerified)
}

/**
 * The two answers for one transport (see [NetworkGate.answersFor]).
 *
 * Every surface that promises something about a place asks one of these two
 * booleans — the published root row (`publishes`), the root's create flag, the
 * document flags and the picker's create guard (`allows`) — so there is one
 * place where "which transports are enabled" is decided and no second table.
 */
internal class GateAnswers(
    /** The transport these answers are about. */
    val proto: Proto,
    /** Its provider **read** round-trip passed: publish the root and serve reads. */
    val publishes: Boolean,
    /** Its provider **write** round-trip passed: create, write, delete, rename. */
    val allows: Boolean,
)
