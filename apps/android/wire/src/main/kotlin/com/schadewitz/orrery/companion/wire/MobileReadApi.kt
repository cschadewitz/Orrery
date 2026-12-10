// The read operations of the shared mobile facade, as the app will call them. No transport yet.
package com.schadewitz.orrery.companion.wire

/**
 * The five reads of the proposed `/mobile/v1` facade. The names are reserved by the shared
 * contract and implemented by the daemon under #472; until that lands nothing answers them, and
 * this client must not grow a second API of its own. There is deliberately no write here, and no
 * way to name a host, a path or a URL: evidence is fetched by run and artifact id only.
 */
public interface MobileReadApi {
    public fun session(): Decoded

    public fun runs(status: RunStatus? = null, cursor: String? = null, limit: Int = MobileRoutes.DEFAULT_LIMIT): Decoded

    public fun run(runId: String): Decoded

    public fun decisions(cursor: String? = null, limit: Int = MobileRoutes.DEFAULT_LIMIT): Decoded

    public fun artifact(runId: String, artifactId: String): Decoded
}

/** Builds the request path for each read. Ids are data: they can never add a path segment. */
public object MobileRoutes {
    public const val PREFIX: String = "/mobile/v1"
    public const val DEFAULT_LIMIT: Int = 50

    public fun session(): String = "$PREFIX/session"

    public fun runs(status: RunStatus? = null, cursor: String? = null, limit: Int = DEFAULT_LIMIT): String =
        "$PREFIX/runs" + query("status" to status?.wire, "cursor" to cursor, "limit" to limit(limit))

    public fun run(runId: String): String = "$PREFIX/runs/${segment(runId)}"

    public fun decisions(cursor: String? = null, limit: Int = DEFAULT_LIMIT): String =
        "$PREFIX/decisions" + query("cursor" to cursor, "limit" to limit(limit))

    public fun artifact(runId: String, artifactId: String): String =
        "$PREFIX/runs/${segment(runId)}/artifacts/${segment(artifactId)}"

    private fun limit(limit: Int): String {
        require(limit in 1..WireLimits.MAX_ROWS) { "limit must be 1..${WireLimits.MAX_ROWS}" }
        return limit.toString()
    }

    private fun segment(id: String): String {
        require(id.isNotEmpty() && id.length <= WireLimits.MAX_ID_LENGTH) { "id length" }
        require(id != "." && id != "..") { "id must not be a dot segment" }
        return percentEncode(id)
    }

    private fun query(vararg pairs: Pair<String, String?>): String {
        val present = pairs.filter { it.second != null }
        if (present.isEmpty()) return ""
        return present.joinToString(separator = "&", prefix = "?") { (name, value) -> "$name=${percentEncode(value!!)}" }
    }

    /** RFC 3986 unreserved characters pass; every other byte, `/` and `%` included, is escaped. */
    private fun percentEncode(text: String): String {
        val out = StringBuilder()
        for (byte in text.toByteArray(Charsets.UTF_8)) {
            val c = (byte.toInt() and 0xFF).toChar()
            if (c in 'A'..'Z' || c in 'a'..'z' || c in '0'..'9' || c == '-' || c == '.' || c == '_' || c == '~') {
                out.append(c)
            } else {
                out.append('%').append(HEX[(byte.toInt() shr 4) and 0xF]).append(HEX[byte.toInt() and 0xF])
            }
        }
        return out.toString()
    }

    private const val HEX = "0123456789ABCDEF"
}
