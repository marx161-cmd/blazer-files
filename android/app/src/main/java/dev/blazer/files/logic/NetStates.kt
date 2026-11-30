package dev.blazer.files.logic

/**
 * The state of one network place as the roots list shows it: connecting,
 * connected, unreachable (with the reason), or waiting for a host-key
 * decision.  Pure, so the transitions are unit-tested.
 */
object NetStates {

    // FsErrorKind codes the bridge reports (see fs-types/src/error.rs).
    const val CODE_AUTH_FAILED = 14
    const val CODE_HOST_KEY_UNKNOWN = 15
    const val CODE_TIMEOUT = 16
    const val CODE_DISCONNECTED = 18
    const val CODE_IO = 20
    const val CODE_HOST_KEY_CHANGED = 24
    const val CODE_NOT_SUPPORTED = 12

    enum class State { IDLE, CONNECTING, CONNECTED, UNREACHABLE, HOST_KEY_UNKNOWN, HOST_KEY_CHANGED }

    /** A host key the bridge is waiting to be told about. */
    data class Offer(
        val fingerprint: String,
        val algorithm: String,
        val changed: Boolean,
        val revoked: Boolean,
    ) {
        companion object {
            val NONE = Offer("", "", false, false)

            /**
             * Decode `[present u8][changed u8][revoked u8][fp_len u16][alg_len u16][fp][alg]`.
             * A malformed record is "no offer", never a guess.
             */
            fun decode(bytes: ByteArray?): Offer {
                if (bytes == null || bytes.size < 7 || bytes[0].toInt() != 1) return NONE
                val fpLen = (bytes[3].toInt() and 0xFF) or ((bytes[4].toInt() and 0xFF) shl 8)
                val algLen = (bytes[5].toInt() and 0xFF) or ((bytes[6].toInt() and 0xFF) shl 8)
                if (bytes.size < 7 + fpLen + algLen) return NONE
                val fp = String(bytes, 7, fpLen, Charsets.UTF_8)
                val alg = String(bytes, 7 + fpLen, algLen, Charsets.UTF_8)
                if (fp.isEmpty()) return NONE
                return Offer(
                    fingerprint = fp,
                    algorithm = alg,
                    changed = bytes[1].toInt() != 0,
                    revoked = bytes[2].toInt() != 0,
                )
            }
        }
    }

    data class Status(
        val state: State = State.IDLE,
        val detail: String = "",
        val offer: Offer = Offer.NONE,
        /** Set when the connection needed the numeric fallback host. */
        val usingFallback: Boolean = false,
    ) {
        val isBusy: Boolean get() = state == State.CONNECTING
        val needsDecision: Boolean
            get() = state == State.HOST_KEY_UNKNOWN || state == State.HOST_KEY_CHANGED

        /** The short line the roots row shows next to the place name. */
        fun label(): String = when (state) {
            State.IDLE -> "not connected"
            State.CONNECTING -> "connecting…"
            State.CONNECTED -> if (usingFallback) "connected (IP)" else "connected"
            State.UNREACHABLE -> "unreachable${if (detail.isEmpty()) "" else " · $detail"}"
            State.HOST_KEY_UNKNOWN -> "new host key — confirm"
            State.HOST_KEY_CHANGED -> "HOST KEY CHANGED — blocked"
        }
    }

    fun begin(previous: Status): Status =
        if (previous.state == State.CONNECTED) previous.copy(state = State.CONNECTING, detail = "")
        else Status(state = State.CONNECTING)

    fun listed(fallback: Boolean = false): Status =
        Status(state = State.CONNECTED, usingFallback = fallback)

    /**
     * A failed list/search/job.  A host-key offer from the bridge takes
     * precedence over the raw error text: the UI must ask, not say "unreachable".
     */
    fun failed(code: Int, message: String, offer: Offer?, fallback: Boolean = false): Status {
        if (offer != null && offer != Offer.NONE) {
            return if (offer.changed || offer.revoked) {
                Status(
                    state = State.HOST_KEY_CHANGED,
                    detail = if (offer.revoked) "key marked revoked" else "the key changed",
                    offer = offer,
                    usingFallback = fallback,
                )
            } else {
                Status(
                    state = State.HOST_KEY_UNKNOWN,
                    detail = "first connection",
                    offer = offer,
                    usingFallback = fallback,
                )
            }
        }
        val reason = when (code) {
            CODE_TIMEOUT -> "timed out"
            CODE_AUTH_FAILED -> "key refused"
            CODE_HOST_KEY_CHANGED -> "HOST KEY CHANGED"
            CODE_HOST_KEY_UNKNOWN -> "new host key"
            CODE_DISCONNECTED -> "connection dropped"
            CODE_IO -> "no route"
            CODE_NOT_SUPPORTED -> "not supported"
            else -> message.lineSequence().firstOrNull()?.take(80)?.ifBlank { "failed" } ?: "failed"
        }
        return Status(state = State.UNREACHABLE, detail = reason, usingFallback = fallback)
    }

    /** After the owner accepted/replaced a key: try again. */
    fun keyDecided(previous: Status): Status =
        Status(state = State.CONNECTING, usingFallback = previous.usingFallback)

    /**
     * True when a failure says something about the *place*, not about one
     * folder: a missing folder (code 1) must not turn the roots row red.
     */
    fun isConnectivity(code: Int): Boolean = when (code) {
        CODE_AUTH_FAILED, CODE_HOST_KEY_UNKNOWN, CODE_HOST_KEY_CHANGED,
        CODE_TIMEOUT, CODE_DISCONNECTED, CODE_IO, CODE_NOT_SUPPORTED,
        -> true
        else -> false
    }

    /** Everything the dialog shows for a host key decision. */
    fun hostKeyText(offer: Offer, label: String, host: String): String = buildString {
        if (offer.changed || offer.revoked) {
            append("The host key for “").append(label).append("” HAS CHANGED.\n\n")
            append("A different key now answers for ").append(host).append(".\n")
            append("This is either a reinstalled desktop or somebody intercepting the link.\n")
            append("Do not continue unless the desktop was reinstalled or its key was regenerated.\n\n")
        } else {
            append("First connection to “").append(label).append("” (").append(host).append(").\n")
            append("Check this fingerprint against the desktop once:\n\n")
        }
        append(offer.fingerprint)
        if (offer.algorithm.isNotEmpty()) append("\n(").append(offer.algorithm).append(')')
    }
}
