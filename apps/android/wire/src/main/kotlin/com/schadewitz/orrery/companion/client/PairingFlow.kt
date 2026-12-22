// Pairing from the phone's side (docs/daemon-security.md, "Pairing"; packages/protocol/src/devices.ts).
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.Timestamps
import java.util.Base64
import java.util.UUID

/**
 * What the phone tells the daemon about itself in its claim. [name] is the inventory label until
 * the owner renames it (1 to 100 characters after trimming); [platform] matches
 * `^[a-z][a-z0-9-]{0,31}$` and [appVersion] `^[A-Za-z0-9][A-Za-z0-9.+_-]{0,63}$`.
 */
public class DeviceDescription(name: String, public val appVersion: String, public val platform: String = "android") {
    public val name: String = name.trim().take(100).trim().ifEmpty { "Android phone" }
}

/** Where a pairing is. */
public sealed interface PairingPhase {
    public data object Claiming : PairingPhase

    /** Claimed: show this code and wait for the owner to confirm it on the desktop. */
    public data class AwaitingConfirmation(val code: String) : PairingPhase

    /** Confirmed: proving the key and collecting the credential. */
    public data object Delivering : PairingPhase

    public class Paired(public val enrollment: StoredEnrollment) : PairingPhase {
        override fun toString(): String = "Paired"
    }

    public data class Failed(val failure: PairingFailure) : PairingPhase
}

/** Why pairing stopped. A phone is told only that a pairing was refused; the reason is in the desktop's audit log. */
public enum class PairingFailure {
    /** The pairing's ten minutes ran out. */
    EXPIRED,

    /** The daemon refused the pairing: voided, already claimed, or the token is no longer valid. */
    REFUSED,

    /** The daemon could not be reached. */
    OFFLINE,

    /** An answer that does not fit the pairing (another pairing, enrollment or workspace). */
    MISMATCH,

    /** The device key or the credential vault could not be used. */
    VAULT,

    /** The person stopped it. */
    CANCELLED,
}

/**
 * The pairing steps, run to their end on one background thread:
 *
 * 1. The payload names the pairing, its workspace, the one https origin and a pairing token.
 * 2. The phone makes a new device key and calls `devices.pairClaim` with the pairing token, its
 *    public key and a signature over `orrery-pairing-v1 / pairingId / workspaceId / endpoint`.
 * 3. Both screens show six digits from SHA-256(key | pairingId); the owner confirms on the desktop.
 * 4. The phone polls `devices.pairStatus`. Once confirmed it gets a nonce, signs
 *    `orrery-pairing-delivery-v1 / pairingId / enrollmentId / workspaceId / nonce` and calls
 *    `devices.pairStatus` with that proof, which delivers the device credential once.
 * 5. The credential goes to the vault with the pinned origin. The pairing token is dropped.
 *
 * A claim is never sent twice blindly: a second claim voids the pairing, so a claim whose answer
 * was lost is followed by a status poll, and the phone claims again only if the pairing is still
 * `open`. The same algorithm as the iPhone's `PairingFlow`.
 */
public class PairingFlow(
    private val payload: PairingPayload,
    http: HttpExchange,
    private val keys: DeviceKeyStore,
    private val vault: CredentialVault,
    private val device: DeviceDescription,
    private val clock: TransportClock = TransportClock.SYSTEM,
    private val pollMillis: Long = 2_000,
    makeId: () -> String = { UUID.randomUUID().toString() },
) {
    private val rpc = RpcClient(payload.endpoint, http, makeId)

    /** Held by [cancel] and by the credential's commit in [store]: one of the two wins, never both. */
    private val commitLock = Any()

    @Volatile private var cancelled = false

    private var committed = false

    /**
     * Stops the flow at its next step. Nothing is kept from a pairing that did not finish: a
     * credential delivered after this is dropped, not stored. Returns false when the credential was
     * already stored, which a cancel cannot take back: the pairing finished.
     */
    public fun cancel(): Boolean =
        synchronized(commitLock) {
            if (committed) return false
            cancelled = true
            true
        }

    /** Runs the pairing to its end, reporting each phase, and returns the last. Blocking. */
    public fun run(onPhase: (PairingPhase) -> Unit = {}): PairingPhase {
        val outcome =
            try {
                pair(onPhase)
            } catch (_: InterruptedException) {
                Thread.currentThread().interrupt()
                PairingPhase.Failed(PairingFailure.CANCELLED)
            } catch (_: VaultException) {
                PairingPhase.Failed(PairingFailure.VAULT)
            }
        // Best effort: a failed or cancelled pairing drops the key it made; the next pairing
        // replaces it under the same alias, and a Forget deletes it strictly.
        if (outcome is PairingPhase.Failed) discardBestEffort { keys.delete() }
        onPhase(outcome)
        return outcome
    }

    private val expired: Boolean get() = clock.wallMillis() >= payload.expiresAtMillis

    private fun pair(onPhase: (PairingPhase) -> Unit): PairingPhase {
        if (expired) return PairingPhase.Failed(PairingFailure.EXPIRED)
        onPhase(PairingPhase.Claiming)
        val key = keys.create()
        val spki = key.publicKeyDer
        claim(key, spki)?.let { return PairingPhase.Failed(it) }
        onPhase(PairingPhase.AwaitingConfirmation(PairingCode.derive(spki, payload.pairingId)))
        var offlineStreak = 0
        while (true) {
            if (cancelled) return PairingPhase.Failed(PairingFailure.CANCELLED)
            if (expired) return PairingPhase.Failed(PairingFailure.EXPIRED)
            when (val status = status(proof = null)) {
                is Status.Failed -> {
                    if (status.failure != PairingFailure.OFFLINE) return PairingPhase.Failed(status.failure)
                    offlineStreak++
                    if (offlineStreak > MAX_OFFLINE_POLLS) return PairingPhase.Failed(PairingFailure.OFFLINE)
                }
                Status.Waiting -> offlineStreak = 0
                // The claim's answer said claimed; an open pairing now means it was voided and
                // reopened, which a daemon does not do. Stop rather than claim twice.
                Status.Open -> return PairingPhase.Failed(PairingFailure.REFUSED)
                // A credential without a proof is not one the phone asked for.
                is Status.Paired -> return PairingPhase.Failed(PairingFailure.MISMATCH)
                is Status.Confirmed -> {
                    onPhase(PairingPhase.Delivering)
                    return deliver(key, status.enrollmentId, status.nonce)
                }
            }
            clock.sleep(pollMillis)
        }
    }

    /** `devices.pairClaim`, and if its answer is lost, a poll to learn whether it landed. */
    private fun claim(key: DeviceKey, spki: ByteArray): PairingFailure? {
        val message = ProofMessage.claim(payload.pairingId, payload.workspaceId, payload.endpoint.value) ?: return PairingFailure.MISMATCH
        val proof = key.sign(message)
        val params =
            Json.obj(
                "pairingId" to Json.str(payload.pairingId),
                "workspaceId" to Json.str(payload.workspaceId),
                "deviceKey" to Json.str(base64(spki)),
                "deviceName" to Json.str(device.name),
                "platform" to Json.str(device.platform),
                "appVersion" to Json.str(device.appVersion),
                "proof" to Json.str(base64(proof)),
            )
        repeat(MAX_ATTEMPTS) {
            when (val result = rpc.call(CLAIM_METHOD, params, payload.pairingToken)) {
                is RpcResult.Ok -> {
                    val claimed = Json.string(Json.member(result.result, "pairingId")) == payload.pairingId &&
                        Json.string(Json.member(result.result, "state")) == "claimed"
                    return if (claimed) null else PairingFailure.MISMATCH
                }
                is RpcResult.Failed ->
                    if (result.failure == TransportFailure.Offline || result.failure == TransportFailure.Cancelled) {
                        // Did the claim land? Only a pairing still `open` may be claimed again.
                        when (val lost = settleLostClaim()) {
                            LostClaim.ClaimAgain -> Unit
                            LostClaim.Landed -> return null
                            is LostClaim.Stop -> return lost.failure
                        }
                    } else {
                        return pairingFailure(result.failure)
                    }
            }
        }
        return PairingFailure.OFFLINE
    }

    private sealed interface LostClaim {
        data object ClaimAgain : LostClaim

        data object Landed : LostClaim

        data class Stop(val failure: PairingFailure) : LostClaim
    }

    private fun settleLostClaim(): LostClaim {
        repeat(MAX_ATTEMPTS) {
            clock.sleep(pollMillis)
            when (val status = status(proof = null)) {
                Status.Open -> return LostClaim.ClaimAgain
                Status.Waiting, is Status.Confirmed -> return LostClaim.Landed
                is Status.Paired -> return LostClaim.Stop(PairingFailure.MISMATCH)
                is Status.Failed -> if (status.failure != PairingFailure.OFFLINE) return LostClaim.Stop(status.failure)
            }
        }
        return LostClaim.Stop(PairingFailure.OFFLINE)
    }

    private sealed interface Status {
        data object Open : Status

        data object Waiting : Status

        data class Confirmed(val enrollmentId: String, val nonce: String) : Status

        class Paired(val credential: JsonValue) : Status

        data class Failed(val failure: PairingFailure) : Status
    }

    /** `devices.pairStatus`, read to `DevicesPairStatusResultSchema`'s own rules. */
    private fun status(proof: ByteArray?): Status {
        val params =
            if (proof == null) {
                Json.obj("pairingId" to Json.str(payload.pairingId))
            } else {
                Json.obj("pairingId" to Json.str(payload.pairingId), "proof" to Json.str(base64(proof)))
            }
        val result =
            when (val answer = rpc.call(STATUS_METHOD, params, payload.pairingToken)) {
                is RpcResult.Failed -> return Status.Failed(pairingFailure(answer.failure))
                is RpcResult.Ok -> answer.result
            }
        if (Json.string(Json.member(result, "pairingId")) != payload.pairingId) return Status.Failed(PairingFailure.MISMATCH)
        return when (Json.string(Json.member(result, "state"))) {
            "open" -> Status.Open
            "claimed" -> Status.Waiting
            "confirmed" -> {
                val enrollmentId = Json.string(Json.member(result, "enrollmentId"))
                val nonce = Json.string(Json.member(Json.member(result, "challenge"), "nonce"))
                if (enrollmentId == null || !PairingIds.isId(enrollmentId) || nonce == null || !PairingIds.isNonce(nonce)) {
                    Status.Failed(PairingFailure.MISMATCH)
                } else {
                    Status.Confirmed(enrollmentId, nonce)
                }
            }
            "paired" -> Json.member(result, "credential")?.let { Status.Paired(it) } ?: Status.Failed(PairingFailure.MISMATCH)
            else -> Status.Failed(PairingFailure.MISMATCH)
        }
    }

    /**
     * Signs the delivery message and collects the credential. A nonce is spent by the first proof
     * that reaches the daemon, so a lost answer is followed by a fresh poll and a fresh proof.
     */
    private fun deliver(key: DeviceKey, firstEnrollment: String, firstNonce: String): PairingPhase {
        var enrollmentId = firstEnrollment
        var nonce = firstNonce
        repeat(MAX_ATTEMPTS) {
            if (cancelled) return PairingPhase.Failed(PairingFailure.CANCELLED)
            if (expired) return PairingPhase.Failed(PairingFailure.EXPIRED)
            val message =
                ProofMessage.delivery(payload.pairingId, enrollmentId, payload.workspaceId, nonce)
                    ?: return PairingPhase.Failed(PairingFailure.MISMATCH)
            when (val status = status(key.sign(message))) {
                is Status.Paired -> return store(status.credential, enrollmentId)
                is Status.Confirmed -> {
                    enrollmentId = status.enrollmentId
                    nonce = status.nonce
                }
                is Status.Failed ->
                    if (status.failure == PairingFailure.OFFLINE) {
                        clock.sleep(pollMillis)
                        when (val again = status(proof = null)) {
                            is Status.Confirmed -> {
                                enrollmentId = again.enrollmentId
                                nonce = again.nonce
                            }
                            is Status.Failed -> if (again.failure != PairingFailure.OFFLINE) return PairingPhase.Failed(again.failure)
                            // Delivered while the answer was lost: the token is spent and the
                            // credential is not recoverable. The owner pairs again.
                            else -> return PairingPhase.Failed(PairingFailure.MISMATCH)
                        }
                    } else {
                        return PairingPhase.Failed(status.failure)
                    }
                else -> return PairingPhase.Failed(PairingFailure.MISMATCH)
            }
        }
        return PairingPhase.Failed(PairingFailure.OFFLINE)
    }

    /** `DeviceCredentialSchema`, and that it is the credential of this pairing's enrollment and workspace. */
    private fun store(credential: JsonValue, enrollmentId: String): PairingPhase {
        fun text(name: String, max: Int): String? = Json.string(Json.member(credential, name))?.takeIf { it.length in 1..max }
        val token = text("token", 200)
        val credentialId = text("credentialId", 64)
        val principalId = text("principalId", 64)
        val policyRevision = text("policyRevision", 64)
        val expiresAt = Json.string(Json.member(credential, "expiresAt"))?.takeIf { Timestamps.parse(it) != null }
        val matches = Json.string(Json.member(credential, "enrollmentId")) == enrollmentId &&
            Json.string(Json.member(credential, "workspaceId")) == payload.workspaceId
        if (token == null || credentialId == null || principalId == null || policyRevision == null || expiresAt == null || !matches) {
            return PairingPhase.Failed(PairingFailure.MISMATCH)
        }
        val enrollment =
            StoredEnrollment(
                origin = payload.endpoint.value,
                workspaceId = payload.workspaceId,
                principalId = principalId,
                enrollmentId = enrollmentId,
                credentialId = credentialId,
                token = token,
                policyRevision = policyRevision,
                expiresAt = expiresAt,
                receivedAtMillis = clock.wallMillis(),
            )
        // The delivery's answer may arrive after a cancel: storing it and cancelling exclude each other.
        synchronized(commitLock) {
            if (cancelled) return PairingPhase.Failed(PairingFailure.CANCELLED)
            vault.save(enrollment)
            committed = true
        }
        return PairingPhase.Paired(enrollment)
    }

    internal companion object {
        const val CLAIM_METHOD = "devices.pairClaim"
        const val STATUS_METHOD = "devices.pairStatus"
        private const val MAX_ATTEMPTS = 3
        private const val MAX_OFFLINE_POLLS = 5

        fun base64(bytes: ByteArray): String = Base64.getEncoder().encodeToString(bytes)

        fun pairingFailure(failure: TransportFailure): PairingFailure =
            when {
                failure == TransportFailure.Offline || failure == TransportFailure.Cancelled -> PairingFailure.OFFLINE
                failure.isRateLimited -> PairingFailure.OFFLINE
                failure is TransportFailure.Server || failure is TransportFailure.Http -> PairingFailure.REFUSED
                else -> PairingFailure.MISMATCH
            }
    }
}
