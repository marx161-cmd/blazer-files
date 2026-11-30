package dev.blazer.files.logic

/** The transports a place can speak; both are ported backends in `fs-net`. */
enum class Proto { SFTP, SMB }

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
    }

    /**
     * The backend path this place's provider root is.  SFTP reaches the whole
     * server (`/`); SMB cannot list a server root yet, so the named share is
     * the root.
     */
    fun providerRootPath(): String = when (proto) {
        Proto.SFTP -> "/"
        Proto.SMB -> {
            val share = relativePath.trim().trim('/').substringBefore('/')
            if (share.isEmpty()) "/" else "/$share"
        }
    }
}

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

    /** Ids for places the owner adds later; 1 is comrade, 2..99 are reserved. */
    fun nextId(existing: Collection<Place>): Int =
        (existing.map { it.id }.filter { it >= FIRST_ADDED_ID }.maxOrNull()
            ?: (FIRST_ADDED_ID - 1)) + 1

    /**
     * Parse what the "add place" dialog collected: `user@host[:port]` and a
     * start folder.  Returns null with a reason when the text cannot be a
     * place, so the dialog can keep its input.
     *
     * The dialog has no protocol or SMB-domain field yet; it builds SFTP
     * places, as before (the protocol picker arrives with the add/edit work).
     */
    fun parseNewPlace(
        label: String,
        address: String,
        startPath: String,
        id: Int,
    ): Result<Place> {
        // A store line is pipe-separated: a separator or a line break inside a
        // free-text field would silently lose the place on the next start.
        if (listOf(label, address, startPath).any {
                it.contains('|') || it.contains('\n') || it.contains('\r')
            }
        ) {
            return Result.failure(IllegalArgumentException("No | or line breaks in a place"))
        }
        val trimmed = address.trim().removePrefix("sftp://")
        if (trimmed.isEmpty()) return Result.failure(IllegalArgumentException("Enter user@host"))
        val (user, hostPort) = trimmed.split('@').let {
            if (it.size != 2) return Result.failure(IllegalArgumentException("Use user@host"))
            it[0] to it[1]
        }
        if (user.isBlank()) {
            return Result.failure(IllegalArgumentException("Enter a user name"))
        }
        val host = hostPort.substringBefore(':').trim()
        // A comma separates the host list in a store line, so one host may not
        // contain one; the dialog adds a single host per place.
        if (host.isEmpty() || host.contains('/') || host.contains(',')) {
            return Result.failure(IllegalArgumentException("Enter a host name"))
        }
        val port = hostPort.substringAfter(':', SFTP_PORT.toString()).trim().toIntOrNull()
            ?: return Result.failure(IllegalArgumentException("The port is not a number"))
        if (port !in 1..65535) return Result.failure(IllegalArgumentException("Bad port"))
        val path = if (startPath.trim().isEmpty()) "/" else startPath.trim()
        if (!path.startsWith("/")) {
            return Result.failure(IllegalArgumentException("The start folder must be absolute"))
        }
        return Result.success(
            Place(
                id = id,
                label = label.trim().ifEmpty { host },
                proto = Proto.SFTP,
                user = user,
                hosts = listOf(host),
                port = port,
                domain = null,
                relativePath = path,
                subtitle = subtitleOf(Proto.SFTP),
            )
        )
    }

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
            else -> return null
        }
        val defaultPort = if (proto == Proto.SMB) SMB_PORT else SFTP_PORT
        val auth = parseAuthority(authorityText, defaultPort, proto) ?: return null
        val relativePath = path.trim()
        val pathOk = when (proto) {
            Proto.SFTP -> relativePath.startsWith("/")
            Proto.SMB -> relativePath.isNotEmpty()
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
    }

    private fun subtitleOf(proto: Proto): String = when (proto) {
        Proto.SFTP -> "SFTP"
        Proto.SMB -> "SMB"
    }
}
