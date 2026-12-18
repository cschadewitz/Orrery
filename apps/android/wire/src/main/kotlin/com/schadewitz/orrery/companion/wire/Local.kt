// What a client holds and the wire never carries: its connection state and sanitized read failures.
package com.schadewitz.orrery.companion.wire

import java.time.Instant

/**
 * A local event: the shapes of `local.json` in the shared fixtures. No packet carries these, and
 * no decoder of the contract reads them; the client's own transport produces them, and the
 * scenarios deliver them to the reducer.
 */
public sealed interface LocalEvent

/** The four connection states a phone can be in. Desktop's `file` mode does not exist here. */
public enum class ConnectionState(public val wire: String) {
    LIVE("live"),
    RECONNECTING("reconnecting"),
    DISCONNECTED("disconnected"),
    MISMATCH("mismatch"),
}

public enum class Freshness(public val wire: String) {
    FRESH("fresh"),
    STALE("stale"),
    NONE("none"),
}

public enum class ConnectionReason(public val wire: String) {
    NONE("none"),
    OFFLINE("offline"),
    RECOVERING("recovering"),
    EXPIRED_CACHE("expired-cache"),
    PROTOCOL("protocol"),
    DENIED("denied"),
    UNAVAILABLE("unavailable"),
}

/** A local adapter's view of the connection. Never a grant from the server. */
public data class ConnectionData(
    val state: ConnectionState,
    val freshness: Freshness,
    val lastSuccessAt: Instant?,
    val reason: ConnectionReason,
) : LocalEvent

/** A failed read, sanitized by the client to a fixed code. */
public enum class ErrorCode(public val wire: String) {
    DENIED("DENIED"),
    REVOKED("REVOKED"),
    IDENTITY_MISMATCH("IDENTITY_MISMATCH"),
    UNAVAILABLE("UNAVAILABLE"),
    CAPABILITY_MISSING("CAPABILITY_MISSING"),
    MALFORMED("MALFORMED"),
    TOO_LARGE("TOO_LARGE"),
    PROTOCOL_MISMATCH("PROTOCOL_MISMATCH"),
}

/** A sanitized, fixed code. No message, stack, path or server text ever accompanies it. */
public data class ErrorData(val code: ErrorCode, val retryable: Boolean) : LocalEvent

internal object LocalEvents {
    /** One `local.json` entry, or null when it is not in that shape: fixture input fails closed. */
    fun parse(value: JsonValue): LocalEvent? {
        val top = (value as? JsonValue.Obj)?.members ?: return null
        val data = (top["data"] as? JsonValue.Obj)?.members ?: return null
        return when ((top["kind"] as? JsonValue.Str)?.value) {
            "connection" ->
                ConnectionData(
                    state = data.oneOf("state", ConnectionState.entries) { it.wire } ?: return null,
                    freshness = data.oneOf("freshness", Freshness.entries) { it.wire } ?: return null,
                    lastSuccessAt =
                        when (val at = data["lastSuccessAt"]) {
                            JsonValue.Null -> null
                            is JsonValue.Str -> Timestamps.parse(at.value) ?: return null
                            else -> return null
                        },
                    reason = data.oneOf("reason", ConnectionReason.entries) { it.wire } ?: return null,
                )
            "error" ->
                ErrorData(
                    code = data.oneOf("code", ErrorCode.entries) { it.wire } ?: return null,
                    retryable = (data["retryable"] as? JsonValue.Bool)?.value ?: return null,
                )
            else -> null
        }
    }

    private fun <T> Map<String, JsonValue>.oneOf(name: String, values: List<T>, wire: (T) -> String): T? {
        val text = (this[name] as? JsonValue.Str)?.value ?: return null
        return values.firstOrNull { wire(it) == text }
    }
}
