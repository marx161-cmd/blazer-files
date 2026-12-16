package dev.blazer.files.provider

import dev.blazer.files.logic.PathBytes
import dev.blazer.files.logic.Place
import dev.blazer.files.logic.Proto

/**
 * The rules of the provider's document operations (task 3c), as plain Kotlin:
 * create/delete/rename/move, the capability flags they are allowed to
 * advertise, and the location of a document in a network place (task 3 of the
 * network-roots plan).
 *
 * Nothing here touches an Android type, so the host tests pin every rule
 * without Robolectric, and [BlazerDocumentsProvider] is the only place that
 * turns a rule into a call.  The op numbers and the error codes are the bridge
 * contract (`android/rust-jni/src/abi.rs`, `fsop.rs`), pinned by
 * `DocumentOpsTest` against `NativeBridge`'s documentation and by
 * `rust-jni/tests/fs_op.rs` against the core.
 *
 * Capability flags are computed here rather than inline in the provider so that
 * "advertise only what is implemented" is one pure function with tests, not a
 * claim spread over three call sites.
 */
internal object DocumentOps {

    // -------------------------------------------------------------- contract

    /** `blazer_fs_op` op numbers (`blazer_fs_core::abi::FS_OP_*`). */
    const val FS_OP_MKDIR = 1
    const val FS_OP_CREATE_FILE = 2
    const val FS_OP_REMOVE = 3
    const val FS_OP_RENAME = 4

    /** The typed core codes these rules have to recognise. */
    const val CORE_EXISTS = 2
    const val CORE_NOT_EMPTY = 5
    const val CORE_CROSS_DEVICE = 8

    /**
     * `NotSupported`: the core's typed "this backend cannot serve that
     * operation".  It is no longer what a network place answers for
     * create/delete/rename — the app's `NetworkGate` refuses first, and the core
     * serves the place — so code 12 now means a backend or an op that genuinely
     * lacks the capability (an archive's write, an append on a network place).
     */
    const val CORE_NOT_SUPPORTED = 12

    /**
     * The op one create request means: `Document.MIME_TYPE_DIR` is the
     * framework's "new folder" and becomes `mkdir`; anything else is one empty
     * file.
     */
    fun createOp(directory: Boolean): Int = if (directory) FS_OP_MKDIR else FS_OP_CREATE_FILE

    // `DocumentsContract.Document` / `Root` capability bits, restated as values
    // so this file has no Android import (the provider and the picker both use
    // them, and `DocumentOps` is host-tested).
    //
    // The numbers are the platform's, and `DocumentOpsTest`/`ProviderWriteRulesTest`
    // now **anchor every one of them on the framework constant**
    // (`Document.FLAG_SUPPORTS_WRITE`, ...), which the host test can read because
    // a `static final int` is inlined at compile time.  The previous pair here
    // (0x200/0x2/0x40 for write/rename/move) were `FLAG_VIRTUAL_DOCUMENT`,
    // `FLAG_SUPPORTS_WRITE` and `FLAG_SUPPORTS_RENAME`: our rows claimed to be
    // virtual documents (a typed open throws for one), advertised rename with
    // the *write* bit and write with the *virtual* bit, and never advertised
    // rename at all.  Anchoring is what stops that kind of shift.
    /** `Document.FLAG_SUPPORTS_THUMBNAIL` (1). */
    const val FLAG_SUPPORTS_THUMBNAIL = 0x00000001
    /** `Document.FLAG_SUPPORTS_WRITE` (2). */
    const val FLAG_SUPPORTS_WRITE = 0x00000002
    /** `Document.FLAG_SUPPORTS_DELETE` (4). */
    const val FLAG_SUPPORTS_DELETE = 0x00000004
    /** `Document.FLAG_SUPPORTS_RENAME` (64). */
    const val FLAG_SUPPORTS_RENAME = 0x00000040
    /** `Document.FLAG_DIR_SUPPORTS_CREATE` (8; a directory that takes new children). */
    const val FLAG_DIR_SUPPORTS_CREATE = 0x00000008
    /**
     * `Root.FLAG_SUPPORTS_CREATE` (1).
     *
     * `DocumentsContract.Root` numbers its flags from **1 << 0**, unlike
     * `Document`'s 1 << 1 up, so this is 1, not the 8 it used to be — that value
     * (and the old `ROOT_FLAG_LOCAL_ONLY = 4`) are `FLAG_SUPPORTS_SEARCH` and
     * `FLAG_SUPPORTS_RECENTS`, which this provider does not implement.  Every
     * root used to advertise two operations it cannot serve and no create.
     */
    const val ROOT_FLAG_SUPPORTS_CREATE = 0x00000001
    /** `Root.FLAG_LOCAL_ONLY` (2). */
    const val ROOT_FLAG_LOCAL_ONLY = 0x00000002

    /**
     * `Document.FLAG_SUPPORTS_MOVE` (256).
     *
     * **Deliberately not advertised.**  `moveDocument` is implemented only inside
     * one root; a move to another root is a copy plus a delete, which does not
     * exist yet, so the provider throws there.  A flag cannot say "same root
     * only", and DocumentsUI's "Move to" would offer folders it cannot move to —
     * so the bit is never set.  The value is kept here for the test that pins
     * that, and so the next round finds it by name.
     */
    const val FLAG_SUPPORTS_MOVE_NOT_ADVERTISED = 0x00000100

    /**
     * `Document.FLAG_VIRTUAL_DOCUMENT` (512).
     *
     * Never set by this provider: a virtual document has no bytes to open, and
     * every row here names a real file or folder (a typed open on a virtual
     * document throws).  Kept by name for the test that pins "no row claims it".
     */
    const val FLAG_VIRTUAL_DOCUMENT_NEVER_SET = 0x00000200

    // ------------------------------------------------------------------ names

    /**
     * Why [name] cannot be a new document name, or `null` when it can.
     *
     * A name is one path segment: a separator would create somewhere else, a
     * NUL is not addressable, and `.`/`..` are directory steps, not names.  The
     * check is on the *decoded* text the caller sent, so a name it could not
     * mean is refused instead of being quietly reinterpreted.
     */
    fun nameProblem(name: String): String? {
        if (name.isEmpty()) return "the name is empty"
        if (name == "." || name == "..") return "the name is a directory step"
        for (c in name) {
            if (c == '/') return "the name contains a separator"
            if (c == '\u0000') return "the name contains a NUL byte"
        }
        return null
    }

    /** [rel] without its last segment, or `null` when [rel] is the root itself. */
    fun parentRelOf(rel: ByteArray): ByteArray? {
        if (rel.isEmpty()) return null
        var at = rel.size
        while (at > 0 && rel[at - 1] != SLASH) at--
        return if (at <= 1) ByteArray(0) else rel.copyOfRange(0, at - 1)
    }

    /** [rel]'s last segment; empty for an empty [rel]. */
    fun lastSegmentOf(rel: ByteArray): ByteArray {
        var at = rel.size
        while (at > 0 && rel[at - 1] != SLASH) at--
        return rel.copyOfRange(at, rel.size)
    }

    /** [parentRel] + `/` + [name], or just [name] below the root. */
    fun childRelOf(parentRel: ByteArray, name: ByteArray): ByteArray {
        if (parentRel.isEmpty()) return name
        val out = ByteArray(parentRel.size + 1 + name.size)
        System.arraycopy(parentRel, 0, out, 0, parentRel.size)
        out[parentRel.size] = SLASH
        System.arraycopy(name, 0, out, parentRel.size + 1, name.size)
        return out
    }

    /**
     * Why a delete or rename may not name [doc], or `null` when it may.
     *
     * A root document (an empty relative path: `termux:`, `apps:<pkg>`, and a
     * place's own `net1:`) **is** the folder the rows live in.  Deleting
     * `termux:` would delete Termux home, and deleting `net1:` would ask a
     * server to remove the folder the provider root stands for; neither is
     * refused by the backends, so the provider refuses first.  [action] is the
     * verb of the message ("deleted", "renamed", "moved").
     */
    fun rootProblem(doc: DocIds.Doc, action: String): String? =
        if (doc.rel.isEmpty()) "a root cannot be $action" else null

    // ------------------------------------------------------- network places

    /**
     * The remote path of [rel] inside [place]: the place's root
     * (`providerRootPath()`) plus [rel], byte for byte — never a `String`
     * round-trip, because a name that is not UTF-8 is still a real name.
     */
    fun netPathOf(place: Place, rel: ByteArray): PathBytes {
        val base = (place.providerRootPath().ifEmpty { "/" }).toByteArray(Charsets.UTF_8)
        if (rel.isEmpty()) return PathBytes(base)
        val needsSlash = base[base.size - 1] != SLASH
        val out = ByteArray(base.size + (if (needsSlash) 1 else 0) + rel.size)
        System.arraycopy(base, 0, out, 0, base.size)
        var at = base.size
        if (needsSlash) out[at++] = SLASH
        System.arraycopy(rel, 0, out, at, rel.size)
        return PathBytes(out)
    }

    /**
     * The bridge location of a document of [place]: tag 3, the place's spec and
     * the place root + [rel] ([netPathOf]).
     *
     * [hostIndex] must be the host the place was registered for on the same
     * context: the bridge resolves credentials by root spec, so a location and
     * its registration that name different hosts would be two places.
     */
    fun netLocationOf(place: Place, rel: ByteArray, hostIndex: Int = 0): ByteArray =
        PathBytes.netLocationOf(place.spec(hostIndex), netPathOf(place, rel))

    /**
     * [source] with its last segment replaced by [name], or `null` when the
     * codec refuses it ([source] is a root, or the name is not addressable).
     *
     * The parent is preserved byte for byte: a rename inside the same folder
     * never changes the folder.  A document inside a network place keeps its
     * place (`net<id>`), so the new id decodes back into the same place.
     */
    fun withName(source: DocIds.Doc, name: String): DocIds.Doc? {
        val parent = parentRelOf(source.rel) ?: return null
        if (nameProblem(name) != null) return null
        val rel = childRelOf(parent, name.toByteArray(Charsets.UTF_8))
        val encoded = try {
            when {
                source.pkg != null -> DocIds.encodeApps(source.pkg, rel)
                DocIds.root(source.rootId)?.kind == DocIds.Kind.NETWORK -> {
                    val placeId = DocIds.placeIdOf(source.rootId) ?: return null
                    DocIds.encodeNet(placeId, rel)
                }
                else -> DocIds.encodePath(source.rootId, rel)
            }
        } catch (e: IllegalArgumentException) {
            return null
        }
        return DocIds.decode(encoded).getOrNull()
    }

    /**
     * True when [name] is already the document's own name, so a "rename" to it
     * is not a rename at all (pressing OK in DocumentsUI's dialog without
     * editing the name sends exactly this).
     *
     * Compared as **bytes** against the path segment, not through
     * [DocIds.displayName]: a name whose bytes are not valid UTF-8 displays with
     * replacement characters, and comparing the display text would then claim
     * two different names are equal.  A case change is not "the same name" —
     * that is a real rename, handled by the providers' own rules.
     */
    fun isSameName(source: DocIds.Doc, name: String): Boolean =
        lastSegmentOf(source.rel).contentEquals(name.toByteArray(Charsets.UTF_8))

    // ------------------------------------------------------------------ flags

    /**
     * True when a directory of [kind] can take new children.  [hasPath] is
     * false only for the synthetic `apps:` node itself, which names a listing
     * of packages rather than a directory.
     *
     * [netWrites] is the transport gate's answer for the place
     * (`NetworkGate.allows(place)`), **per place**, never per kind: an SFTP
     * place that passed its round-trip takes children while an SMB place that
     * has not takes none.  The default is the closed answer, so a call site that
     * omits it cannot open a place by accident.
     */
    fun canCreateIn(kind: DocIds.Kind, hasPath: Boolean, netWrites: Boolean = false): Boolean = when (kind) {
        DocIds.Kind.LOCAL, DocIds.Kind.SYSTEM_ROOT -> true
        DocIds.Kind.SYNTHETIC -> hasPath
        DocIds.Kind.NETWORK -> netWrites
    }

    /**
     * The capability word of one document row.
     *
     * - a network document advertises nothing until its transport passed its
     *   provider round-trip (task 6), and then exactly what a path document
     *   does: write, delete, rename, and create for a folder that takes
     *   children.  [netWrites] is `NetworkGate.allows(place)`;
     * - a file advertises write, delete and rename;
     * - a directory advertises delete and rename, plus
     *   [FLAG_DIR_SUPPORTS_CREATE] when [canCreate] says new children can be
     *   created in it;
     * - a **root** document (`termux:`, `apps:`, `apps:<pkg>`, `net1:`) is never
     *   deleted or renamed — deleting `termux:` would delete Termux home, and
     *   deleting `net1:` would ask a server to remove its own root — so it only
     *   ever keeps the create flag its directories need.
     *
     * Everything advertised here is implemented.  `moveDocument` works only
     * inside one root, and a flag cannot express that, so
     * [FLAG_SUPPORTS_MOVE_NOT_ADVERTISED] is never set (a "Move to" for another
     * root would fail on use).
     */
    /**
     * [FLAG_SUPPORTS_THUMBNAIL] for a local file the thumbnail cache can draw
     * (image, video, audio cover, PDF); 0 for everything else, including any
     * root-daemon or network document.
     */
    fun thumbnailFlag(kind: DocIds.Kind, mime: String): Int =
        if (kind == DocIds.Kind.LOCAL && dev.blazer.files.logic.ThumbRules.typeOf(mime) != null) FLAG_SUPPORTS_THUMBNAIL else 0

    fun documentFlags(
        kind: DocIds.Kind,
        isDirectory: Boolean,
        isRoot: Boolean,
        canCreate: Boolean,
        netWrites: Boolean = false,
    ): Int {
        if (kind == DocIds.Kind.NETWORK && !netWrites) return 0
        var flags = if (isDirectory) {
            if (canCreate) FLAG_DIR_SUPPORTS_CREATE else 0
        } else {
            FLAG_SUPPORTS_WRITE
        }
        if (isRoot) return flags
        flags = flags or FLAG_SUPPORTS_DELETE or FLAG_SUPPORTS_RENAME
        return flags
    }

    /**
     * The flags of one published root row.
     *
     * `Root.FLAG_SUPPORTS_CREATE` is advertised only where create *inside the
     * root* is implemented: every path root can (local storage and the root
     * daemon both serve it), but the synthetic `apps:` root lists packages and
     * `createDocument` there always fails ("not a folder"), so it must not offer
     * "New file"/"New folder".  Same rule as [canCreateIn], one row up.
     *
     * A network place answers from its transport ([netWrites] =
     * `NetworkGate.allows(place)`): `Root.FLAG_SUPPORTS_CREATE` once its
     * round-trip passed, nothing at all before that — a create offered there
     * would fail on save.
     *
     * `Root.FLAG_LOCAL_ONLY` means the content lives on this device (not in a
     * cloud that syncs it).  A network place must never claim it — its documents
     * are on another machine — so a place's flags never include it.
     */
    fun rootFlags(kind: DocIds.Kind, netWrites: Boolean = false): Int = when (kind) {
        DocIds.Kind.LOCAL, DocIds.Kind.SYSTEM_ROOT ->
            ROOT_FLAG_LOCAL_ONLY or ROOT_FLAG_SUPPORTS_CREATE
        DocIds.Kind.SYNTHETIC -> ROOT_FLAG_LOCAL_ONLY
        DocIds.Kind.NETWORK -> if (netWrites) ROOT_FLAG_SUPPORTS_CREATE else 0
    }

    /**
     * True when a root's published flags say "create inside me works".
     *
     * The one arithmetic both the picker's create path and the New button use,
     * so a place is never treated as writable in one place and read-only in
     * another.
     */
    fun rootSupportsCreate(flags: Int): Boolean = flags and ROOT_FLAG_SUPPORTS_CREATE != 0

    /**
     * True when a network root's published flags say "create inside me works",
     * for the transport gate's answer [netWrites] of **that** place.
     *
     * The picker offers a Create (and a New folder/file) in a place only when
     * this answers true, and it asks with the place's own answer from
     * `NetworkGate.allows(place)` — the same call the provider's root row
     * makes, so the flag and the guard cannot disagree (task 4 minor (f)).
     */
    fun netRootSupportsCreate(netWrites: Boolean): Boolean =
        rootSupportsCreate(rootFlags(DocIds.Kind.NETWORK, netWrites))

    // --------------------------------------------------------------- open modes

    /**
     * Why an **append** open (`wa`) of a document of [kind] must be refused, or
     * `null` when it may be served.
     *
     * Append is honoured by `fs-local`, by the root daemon and, since round 3
     * (2026-12-16), by SFTP: `fs-net` opens with `SSH_FXF_APPEND` and keeps its
     * cursor at the end of the file.  SMB has the same code but no proof against
     * a live server yet, and Immich has no append at all, so both stay refused
     * here, before any connection, and again in `rust-jni`'s `DocHandle::open`.
     * A handle that ignored append would write over the first bytes of the file.
     *
     * [proto] is the place's transport for a [DocIds.Kind.NETWORK] document;
     * `null` (unknown place) is refused.
     */
    fun appendProblem(kind: DocIds.Kind, proto: Proto? = null): String? =
        if (kind == DocIds.Kind.NETWORK && proto != Proto.SFTP) {
            "append (\"wa\") is not supported on this network place: only SFTP places serve it"
        } else {
            null
        }

    private const val SLASH: Byte = '/'.code.toByte()
}
