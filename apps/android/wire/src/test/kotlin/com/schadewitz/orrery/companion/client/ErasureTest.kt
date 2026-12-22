// Forget reports failure unless the credential file and the key aliases are confirmed gone, and the gate offers Retry.
package com.schadewitz.orrery.companion.client

import java.nio.file.Files
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFalse
import kotlin.test.assertIs
import kotlin.test.assertNull
import kotlin.test.assertSame
import kotlin.test.assertTrue

class ErasureTest {
    /** A file whose delete the test can break: it reports failure (or lies about success) and the file stays. */
    private class FakeFile(var present: Boolean = true) : ErasableFile {
        var deleteWorks = true
        var deleteReports = true
        var deletes = 0

        override fun exists(): Boolean = present

        override fun delete(): Boolean {
            deletes++
            if (deleteWorks) present = false
            return if (deleteWorks) true else deleteReports
        }
    }

    /** A key store whose delete the test can make throw, or "succeed" while the alias stays. */
    private class FakeKeyStore(vararg present: String) : KeyAliases {
        val aliases = present.toMutableSet()
        var deleteThrows = false
        var deleteIgnored = false
        var containsThrows = false

        override fun contains(alias: String): Boolean {
            if (containsThrows) throw java.security.KeyStoreException("key store not loaded")
            return alias in aliases
        }

        override fun delete(alias: String) {
            if (deleteThrows) throw java.security.KeyStoreException("delete refused")
            if (!deleteIgnored) aliases -= alias
        }
    }

    /** The two Keystore adapters, as `platform/Keystore.kt` builds them, over fakes instead of the file system and the Android Keystore. */
    private class Phone {
        val credentialFile = FakeFile()
        val pendingFile = FakeFile(present = false)
        val keyStore = FakeKeyStore(CREDENTIAL_ALIAS, DEVICE_ALIAS)

        val vault =
            object : CredentialVault {
                private val eraser = VerifiedEraser(listOf(credentialFile, pendingFile), keyStore, listOf(CREDENTIAL_ALIAS))
                private var stored: StoredEnrollment? = null

                override fun load(): StoredEnrollment? = if (credentialFile.exists()) stored else null

                override fun save(enrollment: StoredEnrollment) {
                    stored = enrollment
                    credentialFile.present = true
                }

                override fun clear() = eraser.erase()
            }

        val keys =
            object : DeviceKeyStore {
                private val eraser = VerifiedEraser(emptyList(), keyStore, listOf(DEVICE_ALIAS))

                override fun load(): DeviceKey? = null

                override fun create(): DeviceKey = throw UnsupportedOperationException()

                override fun delete() = eraser.erase()
            }

        val lifecycle = CompanionLifecycle(GuardedVault(vault), keys)

        fun allGone(): Boolean = !credentialFile.present && !pendingFile.present && keyStore.aliases.isEmpty()
    }

    private fun notErased(failure: Throwable?): VaultException {
        val vault = assertIs<VaultException>(failure)
        assertEquals(VaultFailure.NOT_ERASED, vault.reason)
        assertEquals("NOT_ERASED", vault.message, "fixed words, nothing from a path or a secret")
        return vault
    }

    // ------------------------------------------------------------------ the eraser

    @Test
    fun everythingAlreadyAbsentIsErased() {
        val file = FakeFile(present = false)
        val store = FakeKeyStore()
        VerifiedEraser(listOf(file), store, listOf(CREDENTIAL_ALIAS, DEVICE_ALIAS)).erase()
        assertEquals(0, file.deletes, "nothing to delete")
    }

    @Test
    fun aFileDeleteThatReportsFailureAndLeavesTheFileFails() {
        val file = FakeFile().apply { deleteWorks = false; deleteReports = false }
        notErased(runCatching { VerifiedEraser(listOf(file), FakeKeyStore(), emptyList()).erase() }.exceptionOrNull())
    }

    @Test
    fun aFileDeleteThatReportsSuccessButLeavesTheFileFails() {
        val file = FakeFile().apply { deleteWorks = false; deleteReports = true }
        notErased(runCatching { VerifiedEraser(listOf(file), FakeKeyStore(), emptyList()).erase() }.exceptionOrNull())
    }

    @Test
    fun anAliasDeleteThatThrowsFails() {
        val store = FakeKeyStore(DEVICE_ALIAS).apply { deleteThrows = true }
        val failure = notErased(runCatching { VerifiedEraser(emptyList(), store, listOf(DEVICE_ALIAS)).erase() }.exceptionOrNull())
        assertIs<java.security.KeyStoreException>(failure.cause)
    }

    @Test
    fun anAliasDeleteThatSucceedsWhileTheAliasRemainsFails() {
        val store = FakeKeyStore(DEVICE_ALIAS).apply { deleteIgnored = true }
        notErased(runCatching { VerifiedEraser(emptyList(), store, listOf(DEVICE_ALIAS)).erase() }.exceptionOrNull())
    }

    @Test
    fun aKeyStoreThatCannotBeAskedFails() {
        val store = FakeKeyStore().apply { containsThrows = true }
        notErased(runCatching { VerifiedEraser(emptyList(), store, listOf(DEVICE_ALIAS)).erase() }.exceptionOrNull())
    }

    @Test
    fun oneStuckItemDoesNotKeepTheOthers() {
        val file = FakeFile().apply { deleteWorks = false }
        val store = FakeKeyStore(CREDENTIAL_ALIAS, DEVICE_ALIAS)
        notErased(runCatching { VerifiedEraser(listOf(file), store, listOf(CREDENTIAL_ALIAS, DEVICE_ALIAS)).erase() }.exceptionOrNull())
        assertTrue(store.aliases.isEmpty(), "both aliases were still deleted")
    }

    @Test
    fun aRealFileIsDeletedAndAnAbsentOneCounts() {
        val dir = Files.createTempDirectory("erasure-test").toFile()
        try {
            val file = java.io.File(dir, "enrollment.bin").apply { writeBytes(byteArrayOf(1, 2, 3)) }
            val missing = java.io.File(dir, "enrollment.bin.next")
            VerifiedEraser(listOf(LocalFile(file), LocalFile(missing)), FakeKeyStore(), emptyList()).erase()
            assertFalse(file.exists())
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test
    fun bestEffortSwallowsOnlyVaultFailures() {
        assertFalse(discardBestEffort { throw VaultException(VaultFailure.NOT_ERASED) })
        assertTrue(discardBestEffort {})
    }

    // ------------------------------------------------------------------ through Forget and the gate

    private val teardown = SerialWork("erasure-test")
    private val gate = ForgetGate { work -> teardown.submit { work.run() } }

    @Test
    fun aCredentialFileThatWillNotDeleteFailsForgetThenRetrySucceeds() {
        val phone = Phone()
        phone.vault.save(enrollment)
        phone.credentialFile.deleteWorks = false
        phone.credentialFile.deleteReports = false
        var pairings = 0
        gate.forget { phone.lifecycle.forget() }
        gate.whenIdle { pairings++ }

        val failed = assertIs<ForgetState.Failed>(gate.await(5_000))
        notErased(failed.cause)
        assertTrue(teardown.awaitIdle(5_000))
        assertEquals(0, pairings, "no pairing while the credential may remain")
        assertTrue(phone.credentialFile.present)
        assertFalse(DEVICE_ALIAS in phone.keyStore.aliases, "the device key was still deleted")

        phone.credentialFile.deleteWorks = true
        gate.retry()
        assertSame(ForgetState.Idle, gate.await(5_000))
        assertTrue(teardown.awaitIdle(5_000))
        assertEquals(1, pairings)
        assertTrue(phone.allGone())
        assertNull(phone.vault.load())
    }

    @Test
    fun aDeviceKeyAliasThatThrowsFailsForget() {
        val phone = Phone()
        phone.keyStore.deleteThrows = true
        gate.forget { phone.lifecycle.forget() }
        notErased(assertIs<ForgetState.Failed>(gate.await(5_000)).cause)
        phone.keyStore.deleteThrows = false
        gate.retry()
        assertSame(ForgetState.Idle, gate.await(5_000))
        assertTrue(phone.allGone())
    }

    @Test
    fun anAliasThatSurvivesItsDeleteFailsForget() {
        val phone = Phone()
        phone.keyStore.deleteIgnored = true
        gate.forget { phone.lifecycle.forget() }
        notErased(assertIs<ForgetState.Failed>(gate.await(5_000)).cause)
        assertTrue(teardown.awaitIdle(5_000))
        phone.keyStore.deleteIgnored = false
        gate.retry()
        assertSame(ForgetState.Idle, gate.await(5_000))
        assertTrue(phone.allGone())
    }

    @Test
    fun forgettingWhatIsAlreadyGoneSucceeds() {
        val phone = Phone()
        phone.credentialFile.present = false
        phone.keyStore.aliases.clear()
        gate.forget { phone.lifecycle.forget() }
        assertSame(ForgetState.Idle, gate.await(5_000))
    }

    @Test
    fun launchDropsAnExpiredCredentialBestEffortWithoutThrowing() {
        val phone = Phone()
        phone.vault.save(enrollment)
        phone.keyStore.deleteThrows = true
        // Long after expiry: the launch path does not throw even though the key store refuses.
        val phase = phone.lifecycle.phase(Long.MAX_VALUE / 2)
        assertEquals(CompanionPhase.NeedsPairing(PairingReason.EXPIRED), phase)
        assertFalse(phone.credentialFile.present, "what could be deleted was")
    }

    private companion object {
        const val CREDENTIAL_ALIAS = "orrery-credential-key"
        const val DEVICE_ALIAS = "orrery-device-key"

        val enrollment =
            StoredEnrollment(
                origin = "https://desktop.example:7443",
                workspaceId = "ws-1",
                principalId = "pr-1",
                enrollmentId = "en-1",
                credentialId = "cred-1",
                token = "secret-token",
                policyRevision = "rev-1",
                expiresAt = "2027-01-01T00:00:00.000Z",
                receivedAtMillis = 0,
            )
    }
}
