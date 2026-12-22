// The Android-only half of the vault: the device key and the credential, both under the Android Keystore.
package com.schadewitz.orrery.companion.platform

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.security.keystore.StrongBoxUnavailableException
import com.schadewitz.orrery.companion.client.CredentialVault
import com.schadewitz.orrery.companion.client.DeviceKey
import com.schadewitz.orrery.companion.client.DeviceKeyStore
import com.schadewitz.orrery.companion.client.JcaDeviceKey
import com.schadewitz.orrery.companion.client.KeyAliases
import com.schadewitz.orrery.companion.client.LocalFile
import com.schadewitz.orrery.companion.client.StoredEnrollment
import com.schadewitz.orrery.companion.client.VaultException
import com.schadewitz.orrery.companion.client.VaultFailure
import com.schadewitz.orrery.companion.client.VerifiedEraser
import com.schadewitz.orrery.companion.client.discardBestEffort
import java.io.File
import java.io.IOException
import java.security.GeneralSecurityException
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.spec.ECGenParameterSpec
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

private const val ANDROID_KEYSTORE = "AndroidKeyStore"

private fun keyStore(): KeyStore = KeyStore.getInstance(ANDROID_KEYSTORE).apply { load(null) }

/**
 * The Android Keystore's aliases, for [VerifiedEraser]: `containsAlias` and `deleteEntry` on a
 * freshly loaded key store each time, so a check after a delete reads the key store, not a cache.
 * Either may throw (`KeyStoreException`, or an IOException loading the key store); the eraser
 * counts that as not erased.
 */
object AndroidKeyAliases : KeyAliases {
    override fun contains(alias: String): Boolean = keyStore().containsAlias(alias)

    override fun delete(alias: String) {
        keyStore().deleteEntry(alias)
    }
}

/**
 * The device key: P-256, signing only, made inside the Android Keystore (StrongBox when the phone
 * has one) and never exported. Its signatures go through the same JCA calls the tests make with a
 * software key ([JcaDeviceKey]).
 */
class KeystoreDeviceKeys(
    private val alias: String = "orrery-device-key",
    aliases: KeyAliases = AndroidKeyAliases,
) : DeviceKeyStore {
    private val eraser = VerifiedEraser(files = emptyList(), keyStore = aliases, aliases = listOf(alias))

    override fun load(): DeviceKey? =
        try {
            val entry = keyStore().getEntry(alias, null) as? KeyStore.PrivateKeyEntry
            entry?.let { JcaDeviceKey(it.privateKey, it.certificate.publicKey) }
        } catch (failure: GeneralSecurityException) {
            throw VaultException(VaultFailure.KEYSTORE_UNAVAILABLE, failure)
        } catch (failure: IOException) {
            throw VaultException(VaultFailure.KEYSTORE_UNAVAILABLE, failure)
        }

    override fun create(): DeviceKey {
        // Best effort: generating under the same alias replaces any key left behind.
        discardBestEffort { delete() }
        return try {
            generate(strongBox = true)
        } catch (_: StrongBoxUnavailableException) {
            try {
                generate(strongBox = false)
            } catch (failure: GeneralSecurityException) {
                throw VaultException(VaultFailure.KEYSTORE_UNAVAILABLE, failure)
            }
        } catch (failure: GeneralSecurityException) {
            throw VaultException(VaultFailure.KEYSTORE_UNAVAILABLE, failure)
        }
    }

    private fun generate(strongBox: Boolean): DeviceKey {
        val generator = KeyPairGenerator.getInstance(KeyProperties.KEY_ALGORITHM_EC, ANDROID_KEYSTORE)
        generator.initialize(
            KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_SIGN)
                .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
                .setDigests(KeyProperties.DIGEST_SHA256)
                .setIsStrongBoxBacked(strongBox)
                .build(),
        )
        val pair = generator.generateKeyPair()
        return JcaDeviceKey(pair.private, pair.public)
    }

    /** Strict: returns only once the key store confirms the alias is gone (or never was); otherwise throws [VaultException]. */
    override fun delete() = eraser.erase()
}

/**
 * The device credential, encrypted with AES-256-GCM under a Keystore key that never leaves the
 * key store, in the app's no-backup directory: never in a backup, a log or shared preferences.
 * What is encrypted is [StoredEnrollment.encode]; a file that does not decrypt or decode is
 * [VaultFailure.CORRUPT], and the app pairs again.
 */
class KeystoreCredentialVault(
    context: Context,
    private val alias: String = "orrery-credential-key",
    aliases: KeyAliases = AndroidKeyAliases,
) : CredentialVault {
    private val file = File(context.noBackupFilesDir, "enrollment.bin")

    /** Where [save] writes before it renames over [file]: a crash between the two can leave it, sealed, so Forget removes it too. */
    private val pending = File(file.parentFile, file.name + ".next")

    /** The credential file, the half-written one, and the key that opens them: all confirmed gone, or [clear] throws. */
    private val eraser = VerifiedEraser(listOf(LocalFile(file), LocalFile(pending)), aliases, listOf(alias))

    @Synchronized
    override fun load(): StoredEnrollment? {
        if (!file.exists()) return null
        try {
            val bytes = file.readBytes()
            val ivLength = bytes.firstOrNull()?.toInt() ?: throw VaultException(VaultFailure.CORRUPT)
            if (ivLength !in 12..16 || bytes.size <= 1 + ivLength) throw VaultException(VaultFailure.CORRUPT)
            val key = existingKey() ?: throw VaultException(VaultFailure.CORRUPT)
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, bytes, 1, ivLength))
            val plain = cipher.doFinal(bytes, 1 + ivLength, bytes.size - 1 - ivLength)
            return StoredEnrollment.decode(plain) ?: throw VaultException(VaultFailure.CORRUPT)
        } catch (failure: GeneralSecurityException) {
            throw VaultException(VaultFailure.CORRUPT, failure)
        } catch (failure: IOException) {
            throw VaultException(VaultFailure.CORRUPT, failure)
        }
    }

    @Synchronized
    override fun save(enrollment: StoredEnrollment) {
        try {
            val cipher = Cipher.getInstance(TRANSFORMATION)
            cipher.init(Cipher.ENCRYPT_MODE, existingKey() ?: newKey())
            val iv = cipher.iv
            val sealed = cipher.doFinal(enrollment.encode())
            pending.writeBytes(byteArrayOf(iv.size.toByte()) + iv + sealed)
            if (!pending.renameTo(file)) throw IOException("could not replace the credential file")
        } catch (failure: GeneralSecurityException) {
            throw VaultException(VaultFailure.KEYSTORE_UNAVAILABLE, failure)
        } catch (failure: IOException) {
            throw VaultException(VaultFailure.KEYSTORE_UNAVAILABLE, failure)
        }
    }

    /**
     * Strict: deletes the credential file (and a half-written one) and the encryption key, and
     * returns only once each is confirmed absent; already absent counts. Otherwise throws
     * [VaultException] with [VaultFailure.NOT_ERASED], and the Forget screen offers Retry.
     */
    @Synchronized
    override fun clear() = eraser.erase()

    private fun existingKey(): SecretKey? = (keyStore().getEntry(alias, null) as? KeyStore.SecretKeyEntry)?.secretKey

    private fun newKey(): SecretKey {
        val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, ANDROID_KEYSTORE)
        generator.init(
            KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .build(),
        )
        return generator.generateKey()
    }

    private companion object {
        const val TRANSFORMATION = "AES/GCM/NoPadding"
    }
}
