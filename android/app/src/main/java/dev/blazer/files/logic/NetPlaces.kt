package dev.blazer.files.logic

/**
 * The transports a place can speak, all backends in `fs-net`.  `IMMICH` is a
 * photo server browsed as virtual folders (`fs_net::immich`); its secret is
 * the API key.
 */
enum class Proto { SFTP, SMB, IMMICH }

/**
 * One network place: the authority (protocol, user, hosts, port, SMB domain)
 * and the folder the place starts at.  Ported from MaterialFiles' storage
 * entries (study/01_materialfiles_plumbing.md §2.10).
 *
 * A place carries **no secret**.  A password or key passphrase is stored per
 * place id by [PlaceStore] and handed to the transport on its own, so it can
 * never reach a log line, a docId, an error message or a `toString`.
 */
data class Place(
    val id: Int,
    val label: String,
    val proto: Proto,
    val user: String,
    /** Tried in order: the Tailscale name first, the numeric address second. */
    val hosts: List<String>,
    val port: Int,
    /** SMB only: the Windows domain in front of the user, or null. */
    val domain: String?,
    /** The start folder.  SFTP: an absolute path.  SMB: `share[/path]`. */
    val relativePath: String,
    val subtitle: String,
) {
    /** The host currently in use; the first one until a fallback was needed. */
    fun host(index: Int = 0): String = hosts.getOrElse(index) { hosts.first() }

    /**
     * The authority a transport is registered with: `sftp://user@host:port`, or
     * `smb://[domain\]user@host:port`, for the host at [hostIndex].  The start
     * folder travels as the location's path, never inside the spec.
     */
    fun spec(hostIndex: Int = 0): String = when (proto) {
        Proto.SFTP -> "sftp://" + authority(null, user, host(hostIndex), port)
        Proto.SMB -> "smb://" + authority(domain, user, host(hostIndex), port)
        Proto.IMMICH -> "immich://" + authority(null, NetPlaces.IMMICH_USER, host(hostIndex), port)
    }

    val isImmich: Boolean get() = proto == Proto.IMMICH

    /**
     * The backend path this place's provider root is.  SFTP reaches the whole
     * server (`/`); SMB cannot list a server root yet, so the named share is
     * the root.
     */
    fun providerRootPath(): String = when (proto) {
        Proto.SFTP, Proto.IMMICH -> "/"
        Proto.SMB -> {
            val share = relativePath.trim().trim('/').substringBefore('/')
            if (share.isEmpty()) "/" else "/$share"
        }
    }

    /**
     * The folder the pane starts at, as a path **inside** [providerRootPath]:
     * an SFTP place's start folder is already absolute; an SMB place's is
     * share-relative, so the share is joined to the server root
     * (`share[/path]` -> `/share[/path]`).
     *
     * Everything the pane treats as a place folder — the roots row's own path,
     * the warm-up listing, a tap on an SMB row — uses this, never
     * [relativePath]: a share-relative row cannot be listed, so an SMB place
     * could not be opened at all.
     */
    fun panePath(): String = when (proto) {
        Proto.SFTP -> relativePath
        Proto.IMMICH -> "/"
        Proto.SMB -> {
            val rel = relativePath.trim().trim('/')
            if (rel.isEmpty()) providerRootPath() else "/$rel"
        }
    }
}

/**
 * Which dialog field a refused place came from, so the dialog marks the field
 * the owner has to change instead of guessing from the message text.
 */
enum class PlaceField { NAME, ADDRESS, DOMAIN, PATH }

/**
 * A place the "add / edit place" dialog collected that cannot be stored, and
 * where it went wrong.  An [IllegalArgumentException], so a caller that only
 * knows the old contract still catches it.
 */
class PlaceError(val field: PlaceField, message: String) : IllegalArgumentException(message)

/** `[domain\]user@host:port` — the authority of a spec and of a store line. */
private fun authority(domain: String?, user: String, host: String, port: Int): String {
    val dom = domain?.trim()?.takeIf { it.isNotEmpty() }?.let { "$it\\" } ?: ""
    return "$dom$user@$host:$port"
}

/**
 * The network places: the desktop ("comrade") ships preconfigured, more places
 * come from the add dialog and live in [PlaceStore].
 *
 * Everything here is a pure value, so the codec, the migration and the specs
 * are unit-tested without Android.
 */
object NetPlaces {

    /** comrade: the desktop over Tailscale, SFTP on 22 as the comrade user. */
    const val PLACE_COMRADE = 1

    const val SFTP_PORT = 22
    const val SMB_PORT = 445
    const val IMMICH_PORT = 2283

    /** The fixed user part of an Immich spec: the API key is the secret. */
    const val IMMICH_USER = "api"

    /** The port a place of [proto] gets when the dialog names none. */
    fun defaultPort(proto: Proto): Int = when (proto) {
        Proto.SMB -> SMB_PORT
        Proto.SFTP -> SFTP_PORT
        Proto.IMMICH -> IMMICH_PORT
    }

    /**
     * The address the edit dialog shows after its protocol is switched from
     * [from] to [to]: a port that is still the old protocol's default
     * (`445` <-> `22`) becomes the new one, and a port the owner typed is left
     * alone — an SMB place edited into an SFTP one must not keep `:445`.
     *
     * An address without a port is unchanged: the new protocol's default then
     * applies when the dialog parses it.  Only the port moves; the user and host
     * are what the owner typed.
     */
    fun addressForSwitch(address: String, from: Proto, to: Proto): String {
        val text = address.trim()
        if (text.isEmpty()) return address
        // An Immich address is a URL, the others are user@host: nothing carries over.
        if ((from == Proto.IMMICH) != (to == Proto.IMMICH)) return ""
        val at = text.lastIndexOf('@')
        if (at <= 0) return address
        val user = text.substring(0, at)
        val hostPort = text.substring(at + 1)
        val colon = hostPort.lastIndexOf(':')
        if (colon < 0) return address
        val host = hostPort.substring(0, colon)
        val port = hostPort.substring(colon + 1).trim().toIntOrNull()
        if (port == null || port != defaultPort(from)) return address
        return "$user@$host:${defaultPort(to)}"
    }

    /** 1 is comrade, 2..99 are reserved, the owner's places start here. */
    const val FIRST_ADDED_ID = 100

    val COMRADE: Place = Place(
        id = PLACE_COMRADE,
        label = "comrade",
        proto = Proto.SFTP,
        user = "comrade",
        // Tailscale SSH accepts `none` auth for this user (Task 2 turns it on),
        // so the place carries no secret.
        hosts = listOf("comrade.taile6163a.ts.net", "100.108.8.60"),
        port = SFTP_PORT,
        domain = null,
        relativePath = "/home/comrade",
        subtitle = "desktop · SFTP",
    )

    fun defaults(): List<Place> = listOf(COMRADE)

    /**
     * The bridge's fallback probe slot of a place is `PROBE_OFFSET + id`
     * (NetSession, ProviderIo): a new id never lands on the slot of a place
     * that exists.
     */
    const val PROBE_OFFSET = 1000

    /**
     * Id for a place the owner adds; 1 is comrade, 2..99 are reserved.
     *
     * [counter] is the stored "next id" ([PlaceStore]): ids are never handed
     * out twice, so a removed place's root-row line, favourites, per-folder
     * sorts, another app's granted document ids (`net<id>:`) — anything keyed
     * by its id — can never pass to the next place added.  Without a stored
     * counter (0, a build from before it) it starts after the highest id that
     * exists.
     */
    fun nextId(existing: Collection<Place>, counter: Int = 0): Int {
        val ids = existing.mapTo(HashSet()) { it.id }
        val highest = ids.filter { it >= FIRST_ADDED_ID }.maxOrNull() ?: (FIRST_ADDED_ID - 1)
        var id = maxOf(counter, FIRST_ADDED_ID, highest + 1)
        // The id is above every existing one, so only `PROBE_OFFSET + existing` can meet it.
        while (id in ids || (id - PROBE_OFFSET) in ids) id++
        return id
    }

    /**
     * The stored "next id" after [ids] were in use: never lower than it was,
     * always past every id that exists (first use initialises it from them).
     */
    fun counterAfter(stored: Int, ids: Collection<Int>): Int =
        maxOf(stored, (ids.maxOrNull() ?: 0) + 1, FIRST_ADDED_ID)

    /**
     * Parse what the "add / edit place" dialog collected: the protocol, a
     * `user@host[:port]` address, the SMB domain (optional) and the start
     * folder (`/path` for SFTP, `share[/path]` for SMB).  Returns a failure
     * with a reason when the text cannot be a place, so the dialog can keep the
     * owner's input and mark the field the reason names.
     *
     * The result is always a place the store can hold and read back: the
     * authority goes through the same [parseAuthority] the codec's decoder
     * uses, so the dialog cannot create a place that silently vanishes on the
     * next start.  An SFTP place has no domain, and a backslash in its address
     * is refused here instead of being stored and then dropped.
     */
    fun parseNewPlace(
        label: String,
        address: String,
        startPath: String,
        id: Int,
        proto: Proto = Proto.SFTP,
        domain: String? = null,
    ): Result<Place> {
        // A store line is pipe-separated: a separator or a line break inside a
        // free-text field would silently lose the place on the next start.
        if (proto == Proto.IMMICH) return parseImmich(label, address, id)
        val dom = domain?.trim()?.takeIf { it.isNotEmpty() }
        when {
            breaks(label) -> return Result.failure(PlaceError(PlaceField.NAME, "No | in a name"))
            breaks(address) -> return Result.failure(PlaceError(PlaceField.ADDRESS, "No | in an address"))
            breaks(startPath) -> return Result.failure(PlaceError(PlaceField.PATH, "No | in a folder"))
            dom != null && breaks(dom) ->
                return Result.failure(PlaceError(PlaceField.DOMAIN, "No | in a domain"))
        }
        if (proto == Proto.SFTP && (dom != null || address.contains('\\'))) {
            return Result.failure(
                PlaceError(PlaceField.ADDRESS, "An SFTP address cannot contain a backslash")
            )
        }
        if (dom != null && dom.contains('\\')) {
            return Result.failure(PlaceError(PlaceField.DOMAIN, "A domain cannot contain a backslash"))
        }
        // The address and the domain field are two spellings of one authority:
        // `WORKGROUP\alice@nas` with the domain set to `WORKGROUP` would store
        // the user as `WORKGROUP\alice` and read back `WORKGROUP\WORKGROUP\alice`,
        // an account that can never authenticate.  One domain, in one field.
        if (dom != null && address.contains('\\')) {
            return Result.failure(
                PlaceError(PlaceField.ADDRESS, "The domain is already set: use user@host here")
            )
        }
        val raw = address.trim().removePrefix("sftp://").removePrefix("smb://")
        if (raw.isEmpty()) {
            return Result.failure(PlaceError(PlaceField.ADDRESS, "Enter user@host"))
        }
        // One host per place: a comma separates a store line's host list, and
        // the dialog adds a single host, so it may not appear in the address.
        if (raw.substringAfter('@').contains(',')) {
            return Result.failure(PlaceError(PlaceField.ADDRESS, "One host per place"))
        }
        val fallbackPort = defaultPort(proto)
        val text = if (dom == null) raw else "$dom\\$raw"
        val auth = parseAuthority(text, fallbackPort, proto)
            ?: return Result.failure(PlaceError(PlaceField.ADDRESS, "Use user@host[:port]"))
        val path = startPath.trim()
        val relativePath = when (proto) {
            Proto.SFTP -> if (path.isEmpty()) "/" else path
            // The place's root is the share, so the start folder is
            // share-relative: a pasted `/share/x` would become `//share/x` once
            // [panePath] joins it to the server root, so the slashes are dropped.
            Proto.SMB -> path.trim('/').trim()
            Proto.IMMICH -> "/" // handled by parseImmich above
        }
        if (proto == Proto.SFTP) {
            if (!relativePath.startsWith("/")) {
                return Result.failure(
                    PlaceError(PlaceField.PATH, "The start folder must be absolute")
                )
            }
        } else {
            if (relativePath.isEmpty()) {
                return Result.failure(PlaceError(PlaceField.PATH, "Enter a share"))
            }
            if (relativePath.contains('\\')) {
                return Result.failure(PlaceError(PlaceField.PATH, "Use / between folders"))
            }
        }
        return Result.success(
            Place(
                id = id,
                label = label.trim().ifEmpty { auth.hosts.first() },
                proto = proto,
                user = auth.user,
                hosts = auth.hosts,
                port = auth.port,
                domain = auth.domain,
                relativePath = relativePath,
                subtitle = subtitleOf(proto),
            )
        )
    }

    /**
     * An Immich place from the dialog: the server's address as
     * `http://host[:port]` (or just `host[:port]`), no user and no folder.
     * Only plain HTTP: the server is reached inside the tailnet.
     */
    private fun parseImmich(label: String, address: String, id: Int): Result<Place> {
        if (breaks(label)) return Result.failure(PlaceError(PlaceField.NAME, "No | in a name"))
        if (breaks(address)) return Result.failure(PlaceError(PlaceField.ADDRESS, "No | in an address"))
        var raw = address.trim()
        if (raw.startsWith("https://", ignoreCase = true)) {
            return Result.failure(PlaceError(PlaceField.ADDRESS, "Use http:// (the server is reached inside the tailnet)"))
        }
        raw = raw.removePrefix("http://").removePrefix("immich://").trimEnd('/')
        raw = raw.removeSuffix("/api").trimEnd('/')
        raw = raw.substringAfter('@')
        if (raw.isEmpty()) return Result.failure(PlaceError(PlaceField.ADDRESS, "Enter http://host:2283"))
        val auth = parseAuthority("$IMMICH_USER@$raw", IMMICH_PORT, Proto.IMMICH)
            ?: return Result.failure(PlaceError(PlaceField.ADDRESS, "Use http://host[:port]"))
        if (auth.hosts.size != 1) return Result.failure(PlaceError(PlaceField.ADDRESS, "One host per place"))
        return Result.success(
            Place(
                id = id,
                label = label.trim().ifEmpty { "Immich" },
                proto = Proto.IMMICH,
                user = IMMICH_USER,
                hosts = auth.hosts,
                port = auth.port,
                domain = null,
                relativePath = "/",
                subtitle = subtitleOf(Proto.IMMICH),
            )
        )
    }

    /** True when [field] would break the pipe-separated store line. */
    private fun breaks(field: String): Boolean =
        field.contains('|') || field.contains('\n') || field.contains('\r')

    /**
     * `proto|label|user[@domain]@host1,host2:port|relativePath|id` — the store
     * format.  The hosts keep their try order; the comma is the separator, and
     * the id is stored with the place so removing one can never hand its
     * identity (or its secret) to the next.
     *
     * @throws IllegalArgumentException when a field could not survive the line
     *   (a `|` or a line break), because that place would silently vanish.
     */
    fun encode(place: Place): String {
        val fields = listOf(
            scheme(place.proto),
            place.label,
            authority(place.domain, place.user, place.hosts.joinToString(","), place.port),
            place.relativePath,
            place.id.toString(),
        )
        for (field in fields) {
            require(!field.contains('|') && !field.contains('\n') && !field.contains('\r')) {
                "a place field cannot contain | or a line break"
            }
        }
        return fields.joinToString("|")
    }

    /**
     * Read one store line: five fields carry the id; four (the unshipped first
     * cut) and three (`label|user@host:port|start`, v1) are legacy lines that
     * take [legacyId] — the caller passes their position, and the next save
     * writes the id in.  A line that names no usable authority or a reserved id
     * is dropped, never guessed.
     */
    fun decode(line: String, legacyId: Int = 0): Place? {
        val parts = line.split('|')
        return when (parts.size) {
            5 -> {
                val id = parts[4].trim().toIntOrNull() ?: return null
                decode(parts[0], parts[1], parts[2], parts[3], id)
            }
            4 -> decode(parts[0], parts[1], parts[2], parts[3], legacyId)
            3 -> decode(scheme(Proto.SFTP), parts[0], parts[1], parts[2], legacyId)
            else -> null
        }
    }

    /**
     * The owner's places in store order, each under its stored id.  A legacy
     * line takes `100 + its position`, once: from the next save on the id is in
     * the line.
     */
    fun decodeAll(lines: Iterable<String>): List<Place> {
        val out = ArrayList<Place>()
        for ((index, line) in lines.withIndex()) {
            val place = decode(line, FIRST_ADDED_ID + index) ?: continue
            out.add(place)
        }
        return out
    }

    private fun decode(
        protoText: String,
        label: String,
        authorityText: String,
        path: String,
        id: Int,
    ): Place? {
        // 1 is comrade, 2..99 are reserved: a stored place never owns one.
        if (id < FIRST_ADDED_ID) return null
        val proto = when (protoText.trim().lowercase()) {
            "sftp" -> Proto.SFTP
            "smb" -> Proto.SMB
            "immich" -> Proto.IMMICH
            else -> return null
        }
        val fallbackPort = defaultPort(proto)
        val auth = parseAuthority(authorityText, fallbackPort, proto) ?: return null
        val relativePath = path.trim()
        val pathOk = when (proto) {
            Proto.SFTP -> relativePath.startsWith("/")
            Proto.SMB -> relativePath.isNotEmpty()
            Proto.IMMICH -> relativePath == "/"
        }
        if (!pathOk) return null
        return Place(
            id = id,
            label = label.trim().ifEmpty { auth.hosts.first() },
            proto = proto,
            user = auth.user,
            hosts = auth.hosts,
            port = auth.port,
            domain = auth.domain,
            relativePath = relativePath,
            subtitle = subtitleOf(proto),
        )
    }

    private class Authority(
        val domain: String?,
        val user: String,
        val hosts: List<String>,
        val port: Int,
    )

    /**
     * `[domain\]user@host1[,host2][:port]`; the scheme of a pasted address is
     * ignored.  Empty entries, slashes and a domain on SFTP (which has none,
     * and would otherwise reload as a different user) are refused.
     */
    private fun parseAuthority(text: String, defaultPort: Int, proto: Proto): Authority? {
        val raw = text.trim().removePrefix("sftp://").removePrefix("smb://")
        val at = raw.lastIndexOf('@')
        if (at <= 0) return null
        val userPart = raw.substring(0, at)
        val hostPort = raw.substring(at + 1)
        val slash = userPart.indexOf('\\')
        if (slash >= 0 && proto != Proto.SMB) return null
        val domain = if (slash >= 0) userPart.substring(0, slash).trim().ifEmpty { null } else null
        val user = if (slash >= 0) userPart.substring(slash + 1).trim() else userPart.trim()
        if (user.isEmpty()) return null
        val hostText = hostPort.substringBefore(':').trim()
        if (hostText.isEmpty()) return null
        val hosts = hostText.split(',').map { it.trim() }
        if (hosts.any { it.isEmpty() || it.contains('/') || it.contains('\\') }) return null
        val portText = hostPort.substringAfter(':', "").trim()
        val port = if (portText.isEmpty()) defaultPort else portText.toIntOrNull() ?: return null
        if (port !in 1..65535) return null
        return Authority(domain, user, hosts, port)
    }

    private fun scheme(proto: Proto): String = when (proto) {
        Proto.SFTP -> "sftp"
        Proto.SMB -> "smb"
        Proto.IMMICH -> "immich"
    }

    private fun subtitleOf(proto: Proto): String = when (proto) {
        Proto.SFTP -> "SFTP"
        Proto.SMB -> "SMB"
        Proto.IMMICH -> "Immich"
    }

    // ------------------------------------------------------------------
    // SMB share discovery ("Find shares" in the place dialog)

    /**
     * The `smb://` spec to list shares with, from the dialog's address and
     * domain: the same parse a saved place goes through (a placeholder share
     * stands in for the start folder, which discovery does not need).
     */
    fun discoverySpec(address: String, domain: String?): Result<String> =
        parseNewPlace("", address, "x", FIRST_ADDED_ID, Proto.SMB, domain).map { it.spec() }

    /** One disk share from the bridge's `[{"name":…,"remark":…}]` answer. */
    data class FoundShare(val name: String, val remark: String) {
        /** The list row: the name, and the server's remark when it has one. */
        val row: String get() = if (remark.isBlank()) name else "$name — $remark"
    }

    fun sharesFromJson(text: String): List<FoundShare> =
        MiniJson.arr(MiniJson.parse(text)).mapNotNull { v ->
            val o = MiniJson.obj(v)
            val name = MiniJson.str(o["name"])
            // A name the store line or the share path cannot hold is left out.
            if (name.isEmpty() || name.contains('/') || name.contains('|')) null
            else FoundShare(name, MiniJson.str(o["remark"]))
        }

    /**
     * The start-folder text after picking [share]: a folder already typed
     * under the same share stays (`DDRXT4/music` keeps `music`), any other
     * text is replaced.
     */
    fun startWithShare(current: String, share: String): String {
        val cur = current.trim().trim('/')
        val (curShare, rest) = cur.substringBefore('/') to cur.substringAfter('/', "")
        return if (curShare.equals(share, ignoreCase = true) && rest.isNotEmpty()) "$share/$rest" else share
    }
}
