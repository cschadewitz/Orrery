// The one origin a phone talks to, fixed at pairing from the pairing payload.
package com.schadewitz.orrery.companion.client

import java.net.URI

/**
 * An `https` origin, exactly as the daemon's `PairingEndpointSchema` accepts one
 * (`new URL(value).origin === value`, packages/protocol/src/devices.ts): a lowercase host, an
 * optional port other than 443, and no path, query, fragment or user info. Every request, socket
 * and answer is checked against it; nothing the daemon or a page says can move it.
 *
 * Like the iPhone's `PinnedOrigin`, the phone is stricter than the schema in three ways: it refuses
 * `http` (the daemon allows it on loopback, which a phone never reaches), IPv6 literals and empty
 * host labels.
 */
public class PinnedOrigin private constructor(
    /** The origin text, as the payload and the device's claim proof carry it. */
    public val value: String,
    public val host: String,
    /** Null for the default port, 443. */
    public val port: Int?,
) {
    /** `POST` here for every call. */
    public val rpcUri: URI get() = URI.create("$value/rpc")

    /** The WebSocket endpoint, on the same host and port. */
    public val socketUri: URI get() = URI.create("wss://$host${port?.let { ":$it" }.orEmpty()}/socket")

    /** The port a connection opens. */
    public val effectivePort: Int get() = port ?: DEFAULT_PORT

    /** Whether [uri] is on this origin (same host and port, `https` or `wss`). An answer from anywhere else is never read. */
    public fun admits(uri: URI?): Boolean {
        if (uri == null) return false
        val scheme = uri.scheme?.lowercase() ?: return false
        if (scheme != "https" && scheme != "wss") return false
        if (uri.host?.lowercase() != host) return false
        val answered = if (uri.port == -1 || uri.port == DEFAULT_PORT) null else uri.port
        return answered == port
    }

    override fun equals(other: Any?): Boolean = other is PinnedOrigin && other.value == value

    override fun hashCode(): Int = value.hashCode()

    override fun toString(): String = value

    public companion object {
        private const val DEFAULT_PORT = 443
        private const val MAX_LENGTH = 300
        private const val SCHEME = "https://"
        private val HOST_CHARACTERS = ('a'..'z').toSet() + ('0'..'9').toSet() + setOf('-', '.', '_')

        /** The origin in [text], or null when the phone does not accept it. */
        public fun parse(text: String): PinnedOrigin? {
            if (text.length > MAX_LENGTH || !text.startsWith(SCHEME)) return null
            val rest = text.substring(SCHEME.length)
            if (rest.isEmpty()) return null
            var host = rest
            var port: Int? = null
            val colon = rest.lastIndexOf(':')
            if (colon >= 0) {
                host = rest.substring(0, colon)
                val digits = rest.substring(colon + 1)
                if (digits.isEmpty() || digits.length > 5 || !digits.all { it in '0'..'9' }) return null
                if (digits != "0" && digits.startsWith("0")) return null
                val number = digits.toInt()
                if (number > 65535 || number == DEFAULT_PORT) return null
                port = number
            }
            if (!validHost(host)) return null
            return PinnedOrigin(text, host, port)
        }

        private fun validHost(host: String): Boolean {
            if (host.isEmpty() || !host.all { it in HOST_CHARACTERS }) return false
            val labels = host.split('.').toMutableList()
            // One trailing dot is a fully qualified name; any other empty label is refused.
            if (labels.size > 1 && labels.last().isEmpty()) labels.removeAt(labels.size - 1)
            if (labels.any { it.isEmpty() }) return false
            // A name whose last label is a number is an IPv4 address to a URL parser, which rewrites
            // every form but the canonical dotted quad. Only that form is its own origin.
            val last = labels.last()
            if (last.all { it in '0'..'9' } || last.startsWith("0x")) {
                if (host.endsWith(".") || labels.size != 4) return false
                return labels.all { part ->
                    part.all { it in '0'..'9' } && (part == "0" || !part.startsWith("0")) && part.length <= 3 && part.toInt() <= 255
                }
            }
            return true
        }
    }
}
