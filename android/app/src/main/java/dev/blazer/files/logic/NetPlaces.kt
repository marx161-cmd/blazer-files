package dev.blazer.files.logic

/**
 * Network places in the roots list: the desktop ("comrade") ships
 * preconfigured; more places can be added from the "add place" dialog, which
 * writes a [Place] into the place store (`Prefs.netPlaceEntries`).
 *
 * A place is a small value, so the list, the pane and the tests can all use it
 * without touching Android.
 */
data class Place(
    val id: Int,
    val label: String,
    val user: String,
    /** Tried in order: the Tailscale name first, the numeric address second. */
    val hosts: List<String>,
    val port: Int,
    val startPath: String,
    val subtitle: String,
    val icon: String = "ic_daemon_network",
) {
    /** The host currently in use; the first one until a fallback was needed. */
    fun host(index: Int): String = hosts.getOrElse(index) { hosts.first() }

    fun spec(hostIndex: Int = 0): String = NetPlaces.spec(user, host(hostIndex), port)

    /** Stable identity inside the app (not across reinstalls). */
    val key: String get() = "net:$id"
}

object NetPlaces {

    /** comrade: the desktop over Tailscale, SFTP on 22 as the Termux user. */
    const val PLACE_COMRADE = 1

    const val TERMUX_HOME = NetIdentity.TERMUX_HOME

    val COMRADE: Place = Place(
        id = PLACE_COMRADE,
        label = "comrade",
        user = "comrade",
        hosts = listOf("comrade.taile6163a.ts.net", "100.108.8.60"),
        port = 22,
        startPath = "/home/comrade",
        subtitle = "desktop · SFTP",
    )

    fun defaults(): List<Place> = listOf(COMRADE)

    fun spec(user: String, host: String, port: Int): String = "sftp://$user@$host:$port"

    /** Ids for places the owner adds later; 1 is comrade, 2..99 are reserved. */
    fun nextId(existing: Collection<Place>): Int =
        (existing.map { it.id }.filter { it >= 100 }.maxOrNull() ?: 99) + 1

    /**
     * Parse what the "add place" dialog collected: `user@host[:port]` and a
     * start folder.  Returns null with a reason when the text cannot be a
     * place, so the dialog can keep its input.
     */
    fun parseNewPlace(
        label: String,
        address: String,
        startPath: String,
        id: Int,
    ): Result<Place> {
        val trimmed = address.trim().removePrefix("sftp://")
        if (trimmed.isEmpty()) return Result.failure(IllegalArgumentException("Enter user@host"))
        val (user, hostPort) = trimmed.split('@').let {
            if (it.size != 2) return Result.failure(IllegalArgumentException("Use user@host"))
            it[0] to it[1]
        }
        if (user.isBlank()) return Result.failure(IllegalArgumentException("Enter a user name"))
        val host = hostPort.substringBefore(':').trim()
        if (host.isEmpty() || host.contains('/')) {
            return Result.failure(IllegalArgumentException("Enter a host name"))
        }
        val port = hostPort.substringAfter(':', "22").trim().toIntOrNull()
            ?: return Result.failure(IllegalArgumentException("The port is not a number"))
        if (port !in 1..65535) return Result.failure(IllegalArgumentException("Bad port"))
        val path = if (startPath.trim().isEmpty()) "/" else startPath.trim()
        if (!path.startsWith("/")) {
            return Result.failure(IllegalArgumentException("The start folder must be absolute"))
        }
        val name = label.trim().ifEmpty { host }
        return Result.success(
            Place(
                id = id,
                label = name,
                user = user,
                hosts = listOf(host),
                port = port,
                startPath = path,
                subtitle = "SFTP",
            )
        )
    }

    /** `label|user@host:port|startPath` — the store format (no secrets). */
    fun encode(place: Place): String =
        listOf(place.label, "${place.user}@${place.hosts.first()}:${place.port}", place.startPath)
            .joinToString("|")

    fun decode(line: String, id: Int): Place? {
        val parts = line.split('|')
        if (parts.size != 3) return null
        return parseNewPlace(parts[0], parts[1], parts[2], id).getOrNull()
    }
}
