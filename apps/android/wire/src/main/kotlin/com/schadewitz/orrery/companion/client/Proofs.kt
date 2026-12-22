// The exact bytes the phone hashes and signs during pairing and renewal.
package com.schadewitz.orrery.companion.client

import java.security.MessageDigest

/**
 * The texts a device key signs: `pairingProofMessage` and `pairingDeliveryProofMessage` in
 * packages/protocol/src/devices.ts and `mobileRenewProofMessage` in packages/protocol/src/mobile.ts.
 * Each is fixed lines joined by `\n`, as UTF-8; the first line names the step, so a signature for
 * one step is never a proof for another. The tests hold them to vectors the daemon's own
 * TypeScript produced (apps/ios/OrreryKit/Tests/Vectors/pairing-vectors.json).
 */
public object ProofMessage {
    /** `devices.pairClaim`: which pairing, workspace and endpoint the key holder means. No confirmation key: this build sends no commands. */
    public fun claim(pairingId: String, workspaceId: String, endpoint: String): ByteArray? = lines("orrery-pairing-v1", pairingId, workspaceId, endpoint)

    /** `devices.pairStatus` with `proof`: delivery of the credential, bound to the enrollment and the daemon's nonce. */
    public fun delivery(pairingId: String, enrollmentId: String, workspaceId: String, nonce: String): ByteArray? =
        lines("orrery-pairing-delivery-v1", pairingId, enrollmentId, workspaceId, nonce)

    /** `mobile.renew` with `proof`: the credential being replaced, under the daemon's nonce. */
    public fun renewal(enrollmentId: String, workspaceId: String, credentialId: String, nonce: String): ByteArray? =
        lines("orrery-mobile-renew-v1", enrollmentId, workspaceId, credentialId, nonce)

    /** The lines as UTF-8, or null when a value would add a line of its own: the phone refuses to sign such a text. */
    private fun lines(vararg parts: String): ByteArray? {
        if (parts.any { part -> part.any { it == '\n' || it == '\r' } }) return null
        return parts.joinToString("\n").toByteArray(Charsets.UTF_8)
    }
}

public object PairingCode {
    /**
     * The six digits both screens show (`PAIRING_CODE_DERIVATION`): SHA-256 over the device key's
     * SPKI DER bytes, the byte `|` and the pairing id as UTF-8; the first four bytes as a big-endian
     * unsigned integer, modulo 1,000,000, as six digits with leading zeros.
     */
    public fun derive(deviceKey: ByteArray, pairingId: String): String {
        val digest = sha256(deviceKey + '|'.code.toByte() + pairingId.toByteArray(Charsets.UTF_8))
        var value = 0L
        for (index in 0 until 4) value = (value shl 8) or (digest[index].toLong() and 0xff)
        return (value % 1_000_000).toString().padStart(6, '0')
    }

    /** `sha256:` and the hex digest of the key's SPKI DER bytes: how the desktop's device list names a key. */
    public fun fingerprint(deviceKey: ByteArray): String = "sha256:" + sha256(deviceKey).joinToString("") { "%02x".format(it) }

    private fun sha256(bytes: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").digest(bytes)
}
