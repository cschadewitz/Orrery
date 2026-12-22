// The pairing payload the desktop shows (`PairingPayloadSchema` in packages/protocol/src/devices.ts).
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.StrictJson
import com.schadewitz.orrery.companion.wire.Timestamps
import com.schadewitz.orrery.companion.wire.WireRejected

/**
 * The payload's JSON text, exactly what the desktop's QR code holds. The contract says it is never
 * a URL, so no link opens it: it is scanned by the app's own scanner or pasted by hand. Read with
 * the strict reader and held to the same rules as the schema (strict members, `v` 1, the id and
 * length rules), plus the phone's own: an `https` endpoint ([PinnedOrigin]) and an expiry still
 * ahead.
 */
public class PairingPayload private constructor(
    public val endpoint: PinnedOrigin,
    public val workspaceId: String,
    public val pairingId: String,
    /** A bearer credential for `devices.pairClaim` and `devices.pairStatus` only. Never logged, stored or shown. */
    public val pairingToken: String,
    public val expiresAt: String,
    public val expiresAtMillis: Long,
) {
    /** Never the token. */
    override fun toString(): String = "PairingPayload(endpoint=$endpoint, pairingId=$pairingId, pairingToken=<redacted>)"

    public companion object {
        /** The longest text accepted: the schema's members at their limits fit well inside it. */
        public const val MAX_BYTES: Int = 2048

        private val MEMBERS = setOf("v", "endpoint", "workspaceId", "pairingId", "pairingToken", "expiresAt")

        /** Read pasted text. [nowMillis] is the phone's wall clock. */
        public fun parse(text: String, nowMillis: Long): PairingParse {
            val bytes = text.trim().toByteArray(Charsets.UTF_8)
            if (bytes.size > MAX_BYTES) return PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE)
            val root =
                try {
                    StrictJson.parse(bytes) as? JsonValue.Obj
                } catch (_: WireRejected) {
                    null
                } ?: return PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE)
            // Strict, as the schema is: an unknown member is a payload this build does not read.
            if (root.members.keys != MEMBERS) return PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE)
            val version = root.members["v"] as? JsonValue.Num ?: return PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE)
            // `z.literal(1)` over `JSON.parse`, which reads `1.0` as 1 too.
            if (version.token.toDouble() != 1.0) return PairingParse.Refused(PairingPayloadError.UNSUPPORTED_VERSION)
            val endpointText = Json.string(root.members["endpoint"])
            val workspaceId = Json.string(root.members["workspaceId"])
            val pairingId = Json.string(root.members["pairingId"])
            val pairingToken = Json.string(root.members["pairingToken"])
            val expiresAt = Json.string(root.members["expiresAt"])
            if (endpointText == null || workspaceId == null || pairingId == null || pairingToken == null || expiresAt == null) {
                return PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE)
            }
            val endpoint = PinnedOrigin.parse(endpointText) ?: return PairingParse.Refused(PairingPayloadError.ENDPOINT_NOT_HTTPS)
            // `z.string().min(1).max(200)` counts UTF-16 units, as Kotlin's length does.
            if (workspaceId.length !in 1..200 || !PairingIds.isId(pairingId) || pairingToken.length !in 1..200) {
                return PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE)
            }
            val expires = Timestamps.parse(expiresAt)?.toEpochMilli() ?: return PairingParse.Refused(PairingPayloadError.NOT_A_PAIRING_CODE)
            if (nowMillis >= expires) return PairingParse.Refused(PairingPayloadError.EXPIRED)
            return PairingParse.Parsed(PairingPayload(endpoint, workspaceId, pairingId, pairingToken, expiresAt, expires))
        }
    }
}

public sealed interface PairingParse {
    public class Parsed(public val payload: PairingPayload) : PairingParse

    public data class Refused(val error: PairingPayloadError) : PairingParse
}

/** Why pasted text is not used. The screen has fixed words for each. */
public enum class PairingPayloadError {
    NOT_A_PAIRING_CODE,
    UNSUPPORTED_VERSION,
    ENDPOINT_NOT_HTTPS,
    EXPIRED,
}

/** The id rules `devices.ts` applies. */
internal object PairingIds {
    private val ID = Regex("[A-Za-z0-9][A-Za-z0-9_-]{7,63}")
    private val NONCE = Regex("[A-Za-z0-9_-]{32,64}")

    fun isId(text: String): Boolean = ID.matches(text)

    /** A delivery nonce. */
    fun isNonce(text: String): Boolean = NONCE.matches(text)
}
