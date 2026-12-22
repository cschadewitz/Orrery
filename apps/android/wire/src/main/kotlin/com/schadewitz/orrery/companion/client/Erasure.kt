// Forget that reports failure: the credential file and the Keystore aliases are confirmed gone, or it throws.
package com.schadewitz.orrery.companion.client

import java.io.File

/** One file a Forget must remove. On a phone, a [LocalFile] in the app's no-backup directory. */
public interface ErasableFile {
    public fun exists(): Boolean

    /** Whether the platform says it deleted the file. [VerifiedEraser] checks [exists] afterwards either way. */
    public fun delete(): Boolean
}

/** A file on the local file system, through `java.io.File`: the same calls on a phone and in a test. */
public class LocalFile(private val file: File) : ErasableFile {
    override fun exists(): Boolean = file.exists()

    override fun delete(): Boolean = file.delete()

    override fun toString(): String = "LocalFile(${file.name})"
}

/** The key store's aliases. On a phone, the Android Keystore's `containsAlias` and `deleteEntry`; either may throw. */
public interface KeyAliases {
    public fun contains(alias: String): Boolean

    public fun delete(alias: String)
}

/**
 * The strict half of forgetting: deletes [files] and [aliases] and returns only once each is
 * confirmed absent. Already absent counts as erased. A delete that reports failure, throws, or
 * "succeeds" while the file or alias is still there throws [VaultException] with
 * [VaultFailure.NOT_ERASED] once everything has been tried (so one stuck item does not keep the
 * others), its message the reason's fixed name and never a path's contents or a secret.
 *
 * Forget, unpair, a revocation and an expiry use this ([CredentialVault.clear],
 * [DeviceKeyStore.delete]). Cleanup that may legitimately fail quietly goes through
 * [discardBestEffort] instead, at the call site, where it says why.
 */
public class VerifiedEraser(
    private val files: List<ErasableFile>,
    private val keyStore: KeyAliases,
    private val aliases: List<String>,
) {
    @Throws(VaultException::class)
    public fun erase() {
        val failures = mutableListOf<Throwable>()
        for (file in files) attempt(failures) { eraseFile(file) }
        for (alias in aliases) attempt(failures) { eraseAlias(alias) }
        if (failures.isEmpty()) return
        throw VaultException(VaultFailure.NOT_ERASED, failures.first()).apply {
            failures.drop(1).forEach(::addSuppressed)
        }
    }

    private fun eraseFile(file: ErasableFile) {
        if (!file.exists()) return
        file.delete()
        if (file.exists()) throw NotErased("a credential file remains")
    }

    private fun eraseAlias(alias: String) {
        if (!keyStore.contains(alias)) return
        keyStore.delete(alias)
        if (keyStore.contains(alias)) throw NotErased("a key store entry remains")
    }

    private inline fun attempt(failures: MutableList<Throwable>, step: () -> Unit) {
        try {
            step()
        } catch (failure: Exception) {
            failures += failure
        }
    }

    /** Why one item was not erased. Fixed words only. */
    private class NotErased(what: String) : Exception(what)
}

/**
 * Best-effort cleanup, for the paths where a failure must not stop what follows and leaves nothing
 * usable behind: a pairing that failed or was cancelled drops the key it made (the next pairing
 * replaces it), a new key replaces the old one under the same alias, and an unreadable or expired
 * credential found at launch is dropped before Pairing (the next pairing overwrites both). Never
 * for Forget: that is [VerifiedEraser], through [CompanionLifecycle.forget] and the [ForgetGate].
 * Returns whether [cleanup] finished.
 */
public fun discardBestEffort(cleanup: () -> Unit): Boolean =
    try {
        cleanup()
        true
    } catch (_: VaultException) {
        false
    }
