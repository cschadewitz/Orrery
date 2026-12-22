// Renewal of the device credential (docs/daemon-security.md, "mobile.renew").
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.Timestamps
import com.schadewitz.orrery.companion.wire.WireLimits
import java.util.UUID

/**
 * When to renew: a credential lasts 30 days and slides, and a phone renews when it is foregrounded
 * past half of its life (half way from when the phone received it to its expiry). An expiry that
 * cannot be read is due, and expired, at once.
 */
public object RenewalSchedule {
    public fun isDue(enrollment: StoredEnrollment, nowMillis: Long): Boolean {
        val expires = enrollment.expiresAtMillis ?: return true
        return nowMillis >= enrollment.receivedAtMillis + (expires - enrollment.receivedAtMillis) / 2
    }

    /** An expired credential cannot renew: pair again. */
    public fun isExpired(enrollment: StoredEnrollment, nowMillis: Long): Boolean {
        val expires = enrollment.expiresAtMillis ?: return true
        return nowMillis >= expires
    }
}

public sealed interface RenewalOutcome {
    public class Renewed(public val enrollment: StoredEnrollment) : RenewalOutcome {
        override fun toString(): String = "Renewed"
    }

    /** The credential is gone (`AUTH_INVALID`): clear it and pair again. */
    public data object Revoked : RenewalOutcome

    /** Not renewed this time. The credential works until it expires; try again at the next foreground. */
    public data class NotRenewed(val retryable: Boolean) : RenewalOutcome
}

/**
 * `mobile.renew`: ask for a challenge, sign `orrery-mobile-renew-v1 / enrollmentId / workspaceId /
 * credentialId / nonce` with the enrolled device key, and store the rotated credential. A copied
 * bearer without the key renews nothing. Answers are held to `MobileRenewResultSchema`.
 */
public class CredentialRenewer(
    origin: PinnedOrigin,
    http: HttpExchange,
    private val keys: DeviceKeyStore,
    private val vault: CredentialVault,
    private val clock: TransportClock = TransportClock.SYSTEM,
    makeId: () -> String = { UUID.randomUUID().toString() },
) {
    private val rpc = RpcClient(origin, http, makeId)

    /** Blocking. */
    public fun renew(enrollment: StoredEnrollment): RenewalOutcome {
        if (enrollment.origin != rpc.origin.value) return RenewalOutcome.NotRenewed(retryable = false)
        val challenge =
            when (val result = rpc.call(METHOD, Json.obj(), enrollment.token)) {
                is RpcResult.Ok -> result.result
                is RpcResult.Failed -> return outcome(result.failure)
            }
        val nonce = Json.string(Json.member(Json.member(challenge, "challenge"), "nonce"))
        if (Json.string(Json.member(challenge, "state")) != "challenge" ||
            Json.string(Json.member(challenge, "enrollmentId")) != enrollment.enrollmentId ||
            Json.string(Json.member(challenge, "credentialId")) != enrollment.credentialId ||
            nonce == null || nonce.isEmpty() || nonce.length > WireLimits.MAX_ID_LENGTH
        ) {
            return RenewalOutcome.NotRenewed(retryable = false)
        }
        val proof =
            try {
                val key = keys.load() ?: return RenewalOutcome.NotRenewed(retryable = false)
                val message =
                    ProofMessage.renewal(enrollment.enrollmentId, enrollment.workspaceId, enrollment.credentialId, nonce)
                        ?: return RenewalOutcome.NotRenewed(retryable = false)
                key.sign(message)
            } catch (_: VaultException) {
                return RenewalOutcome.NotRenewed(retryable = false)
            }
        val renewed =
            when (val result = rpc.call(METHOD, Json.obj("proof" to Json.str(PairingFlow.base64(proof))), enrollment.token)) {
                is RpcResult.Ok -> result.result
                is RpcResult.Failed -> return outcome(result.failure)
            }
        val credential = Json.member(renewed, "credential")
        fun id(name: String): String? = Json.string(Json.member(credential, name))?.takeIf { it.length in 1..WireLimits.MAX_ID_LENGTH }
        val token = Json.string(Json.member(credential, "token"))?.takeIf { it.isNotEmpty() }
        val credentialId = id("credentialId")
        val policyRevision = id("policyRevision")
        val expiresAt = Json.string(Json.member(credential, "expiresAt"))?.takeIf { Timestamps.valid(it) }
        val same = id("enrollmentId") == enrollment.enrollmentId && id("workspaceId") == enrollment.workspaceId &&
            id("principalId") == enrollment.principalId
        if (Json.string(Json.member(renewed, "state")) != "renewed" || token == null || credentialId == null ||
            policyRevision == null || expiresAt == null || !same
        ) {
            return RenewalOutcome.NotRenewed(retryable = false)
        }
        val next = enrollment.renewed(token, credentialId, policyRevision, expiresAt, clock.wallMillis())
        // The old credential is already revoked by the daemon: losing this write means pairing
        // again, so it is not retried with the old token.
        return try {
            vault.save(next)
            RenewalOutcome.Renewed(next)
        } catch (_: VaultException) {
            RenewalOutcome.NotRenewed(retryable = false)
        }
    }

    internal companion object {
        const val METHOD = "mobile.renew"

        fun outcome(failure: TransportFailure): RenewalOutcome =
            if (failure.isCredentialInvalid) RenewalOutcome.Revoked else RenewalOutcome.NotRenewed(failure.readFailure.retryable)
    }
}
