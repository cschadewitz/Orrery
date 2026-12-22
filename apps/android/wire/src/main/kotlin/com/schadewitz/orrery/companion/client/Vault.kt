// What the phone keeps after pairing, the device key, and the clock the client runs on.
package com.schadewitz.orrery.companion.client

import com.schadewitz.orrery.companion.wire.JsonValue
import com.schadewitz.orrery.companion.wire.StrictJson
import com.schadewitz.orrery.companion.wire.Timestamps
import com.schadewitz.orrery.companion.wire.WireRejected
import java.security.PrivateKey
import java.security.PublicKey
import java.security.Signature

/**
 * The one origin this phone may talk to, who it is, and the device credential. Stored only through
 * a [CredentialVault] (on a phone, encrypted under an Android Keystore key); the token is never
 * written anywhere else, never logged and never shown.
 */
public class StoredEnrollment(
    /** The origin pinned at pairing. Every request goes here and nowhere else. */
    public val origin: String,
    public val workspaceId: String,
    public val principalId: String,
    public val enrollmentId: String,
    public val credentialId: String,
    /** The bearer token. Secret. */
    public val token: String,
    public val policyRevision: String,
    /** When the credential expires, as the daemon wrote it (ISO 8601, UTC). */
    public val expiresAt: String,
    /** When the phone received this credential, by its own wall clock. Renewal is due half way from here to [expiresAt]. */
    public val receivedAtMillis: Long,
) {
    /** [expiresAt] in milliseconds since 1970, or null when it cannot be read. */
    public val expiresAtMillis: Long? get() = Timestamps.parse(expiresAt)?.toEpochMilli()

    /** The same enrollment with a renewed credential. */
    public fun renewed(token: String, credentialId: String, policyRevision: String, expiresAt: String, receivedAtMillis: Long): StoredEnrollment =
        StoredEnrollment(origin, workspaceId, principalId, enrollmentId, credentialId, token, policyRevision, expiresAt, receivedAtMillis)

    /** The bytes a vault stores (and encrypts). JSON, read back with the strict reader. */
    public fun encode(): ByteArray =
        Json.bytes(
            Json.obj(
                "v" to JsonValue.Num("1"),
                "origin" to Json.str(origin),
                "workspaceId" to Json.str(workspaceId),
                "principalId" to Json.str(principalId),
                "enrollmentId" to Json.str(enrollmentId),
                "credentialId" to Json.str(credentialId),
                "token" to Json.str(token),
                "policyRevision" to Json.str(policyRevision),
                "expiresAt" to Json.str(expiresAt),
                "receivedAtMillis" to JsonValue.Num(receivedAtMillis.toString()),
            ),
        )

    override fun equals(other: Any?): Boolean = other is StoredEnrollment && other.encode().contentEquals(encode())

    override fun hashCode(): Int = enrollmentId.hashCode() * 31 + credentialId.hashCode()

    /** Never the token. */
    override fun toString(): String = "StoredEnrollment(origin=$origin, enrollmentId=$enrollmentId, credentialId=$credentialId, token=<redacted>)"

    public companion object {
        /** What [encode] wrote, or null for anything else: a vault that cannot be read back pairs again. */
        public fun decode(bytes: ByteArray): StoredEnrollment? {
            val root =
                try {
                    StrictJson.parse(bytes)
                } catch (_: WireRejected) {
                    return null
                }
            fun text(name: String): String? = Json.string(Json.member(root, name))?.takeIf { it.isNotEmpty() }
            if ((Json.member(root, "v") as? JsonValue.Num)?.token != "1") return null
            val received = (Json.member(root, "receivedAtMillis") as? JsonValue.Num)?.token?.toLongOrNull() ?: return null
            val origin = text("origin")?.takeIf { PinnedOrigin.parse(it) != null } ?: return null
            return StoredEnrollment(
                origin = origin,
                workspaceId = text("workspaceId") ?: return null,
                principalId = text("principalId") ?: return null,
                enrollmentId = text("enrollmentId") ?: return null,
                credentialId = text("credentialId") ?: return null,
                token = text("token") ?: return null,
                policyRevision = text("policyRevision") ?: return null,
                expiresAt = text("expiresAt") ?: return null,
                receivedAtMillis = received,
            )
        }
    }
}

/** Why the vault could not do what was asked. Fixed words: no secret is ever in one. */
public enum class VaultFailure {
    /** No hardware-backed key store, or it refused the operation. */
    KEYSTORE_UNAVAILABLE,

    /** A stored value could not be read back. */
    CORRUPT,

    /** The device has no screen lock, which the key store needs for this key. */
    LOCK_REQUIRED,

    /** The session that tried to save was closed, or the credential was forgotten: nothing it holds is kept. */
    REVOKED,

    /** A Forget could not confirm that the credential file or a key store entry is gone. The screen offers Retry. */
    NOT_ERASED,
}

public class VaultException(public val reason: VaultFailure, cause: Throwable? = null) : Exception(reason.name, cause)

/** Where the device credential is kept. */
public interface CredentialVault {
    @Throws(VaultException::class)
    public fun load(): StoredEnrollment?

    @Throws(VaultException::class)
    public fun save(enrollment: StoredEnrollment)

    /**
     * Forget the credential: it was revoked, expired, or the person chose Forget. Strict: returns
     * only once no credential remains (none to begin with counts), and otherwise throws
     * [VaultException] ([VaultFailure.NOT_ERASED]), so the [ForgetGate] shows Retry rather than
     * Pairing. Best-effort callers wrap it in [discardBestEffort].
     */
    @Throws(VaultException::class)
    public fun clear()
}

/** A vault in memory, for tests and previews. Nothing survives the process. */
public class InMemoryCredentialVault(private var stored: StoredEnrollment? = null) : CredentialVault {
    @Synchronized override fun load(): StoredEnrollment? = stored

    @Synchronized override fun save(enrollment: StoredEnrollment) {
        stored = enrollment
    }

    @Synchronized override fun clear() {
        stored = null
    }
}

/**
 * The device key: a P-256 key the phone creates at pairing, whose public half the daemon records
 * and whose signatures prove delivery and renewal. On a phone it lives in the Android Keystore and
 * its private half never leaves it.
 */
public interface DeviceKey {
    /** The public key as SubjectPublicKeyInfo, DER: what `devices.pairClaim` sends (base64) and the pairing code is derived from. */
    public val publicKeyDer: ByteArray

    /** ECDSA P-256 SHA-256 over [message], DER encoded, as the daemon verifies it. */
    @Throws(VaultException::class)
    public fun sign(message: ByteArray): ByteArray
}

/** Where the device key is kept. One key per installation; pairing again replaces it. */
public interface DeviceKeyStore {
    @Throws(VaultException::class)
    public fun load(): DeviceKey?

    /** Make a new key, replacing any earlier one. */
    @Throws(VaultException::class)
    public fun create(): DeviceKey

    /**
     * Delete the key. Strict, like [CredentialVault.clear]: returns only once no key remains (none to
     * begin with counts), otherwise throws [VaultException] ([VaultFailure.NOT_ERASED]). Best-effort
     * callers (a failed pairing, replacing a key) wrap it in [discardBestEffort].
     */
    @Throws(VaultException::class)
    public fun delete()
}

/** A device key over the platform's JCA: the Android Keystore's keys sign through the same API. */
public class JcaDeviceKey(private val privateKey: PrivateKey, publicKey: PublicKey) : DeviceKey {
    override val publicKeyDer: ByteArray = publicKey.encoded

    override fun sign(message: ByteArray): ByteArray =
        try {
            Signature.getInstance("SHA256withECDSA").run {
                initSign(privateKey)
                update(message)
                sign()
            }
        } catch (failure: java.security.GeneralSecurityException) {
            throw VaultException(VaultFailure.KEYSTORE_UNAVAILABLE, failure)
        }

    override fun toString(): String = "JcaDeviceKey(${PairingCode.fingerprint(publicKeyDer)})"
}

/** Time, injected so the tests control it. */
public interface TransportClock {
    /** Milliseconds since 1970 by the phone's clock: credential and pairing expiry. */
    public fun wallMillis(): Long

    /** Milliseconds that only move forward: freshness and summary lifetime. */
    public fun monotonicMillis(): Long

    /** Blocks this thread. Throws [InterruptedException] when the work is cancelled. */
    @Throws(InterruptedException::class)
    public fun sleep(millis: Long)

    public companion object {
        public val SYSTEM: TransportClock =
            object : TransportClock {
                override fun wallMillis(): Long = System.currentTimeMillis()

                override fun monotonicMillis(): Long = System.nanoTime() / 1_000_000

                override fun sleep(millis: Long) = Thread.sleep(maxOf(0, millis))
            }
    }
}
