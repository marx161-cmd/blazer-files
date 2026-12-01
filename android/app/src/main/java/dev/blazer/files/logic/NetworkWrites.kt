package dev.blazer.files.logic

/**
 * Which network transports the **provider** may write through (task 6 of the
 * network-roots plan).
 *
 * A transport is enabled by fact, not by wish: it may be written through only
 * after its own live provider round-trip — create → write 17 B → read back →
 * rename → delete, in a scratch folder on a real server — has passed on the
 * phone.  The flag is **per protocol**, so a transport that fails or has not run
 * yet leaves the others exactly as they were; there is no global switch that a
 * single finding could turn off for every place at once.
 *
 * The default is `false`: [VERIFIED] is an allowlist, so a protocol added later
 * (or dropped from the list after a regression) is read-only until it is listed
 * here, and a call site that forgets to pass the answer gets the closed one.
 *
 * What derives from this gate — nothing else may restate it:
 * - the provider's root row (`Root.FLAG_SUPPORTS_CREATE`) and its document rows
 *   (write / create / delete / rename), via `DocumentOps`;
 * - the picker's create guard, `DocUri.netCreateAllowed(place)`;
 * - the provider's own refusal of a write, create, delete, rename or move on a
 *   place, so a caller holding an older grant cannot write through a transport
 *   that has not passed.
 *
 * Scope: the **provider** surface (the picker, and other apps through
 * `content://`).  The browser's own job engine talks to `fs-net` directly and is
 * not gated here; this file says what the provider advertises and serves.
 *
 * A place carries no secret, so nothing here can reach one: this decides by
 * [Place.proto] alone.
 */
object NetworkWrites {

    /**
     * The transports whose provider round-trip has passed, with the date it did.
     *
     * - **SFTP** — 2026-12-01, comrade (`/home/comrade/netprobe-scratch`):
     *   create → open `w` → write 17 B → read back byte-exact → rename → delete,
     *   through a third-party caller's tree grant.
     * - **SMB** — *not yet*.  Its round-trip needs the operator's `blazer`
     *   password on the real share, entered on the phone; the protocol's write
     *   path is unproven until then, so it stays read-only.  Adding it here is a
     *   one-line change **after** that run passes — never before.
     */
    private val VERIFIED: Set<Proto> = setOf(Proto.SFTP)

    /** True when [proto]'s provider round-trip has passed. */
    fun verified(proto: Proto): Boolean = proto in VERIFIED

    /**
     * True when the provider may write through [place]'s transport.  The one
     * question every call site asks; it is per place because it is per protocol.
     */
    fun allows(place: Place): Boolean = verified(place.proto)
}
