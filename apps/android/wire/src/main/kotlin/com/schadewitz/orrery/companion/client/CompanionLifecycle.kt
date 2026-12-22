// Whether the app pairs or reads, and what is forgotten when it must pair again.
package com.schadewitz.orrery.companion.client

/** What the app shows at launch, and after a session ends for good. */
public sealed interface CompanionPhase {
    /** No usable credential: show Pairing, with why when there was one before. */
    public data class NeedsPairing(val reason: PairingReason?) : CompanionPhase

    public class Paired(public val enrollment: StoredEnrollment) : CompanionPhase {
        override fun toString(): String = "Paired"
    }
}

/** Why a phone that was paired must pair again. The screen has fixed words for each. */
public enum class PairingReason {
    REVOKED,
    EXPIRED,

    /** The stored credential could not be read back. */
    UNREADABLE,
}

/**
 * The app shell asks [phase] at launch; a session that ends with `AUTH_INVALID` or an expiry asks
 * [phaseAfter], which forgets the credential and the device key and returns to Pairing. This build
 * keeps no summary cache on disk (everything read is memory only), so there is no cache to purge,
 * unlike the iPhone's.
 */
public class CompanionLifecycle(private val vault: CredentialVault, private val keys: DeviceKeyStore) {
    /**
     * What to show at launch. An expired or unreadable credential is dropped here, before anything
     * reads, best effort ([discardAtLaunch]): this runs before the first frame and must not throw.
     */
    public fun phase(nowMillis: Long): CompanionPhase =
        when (val found = check(vault, nowMillis)) {
            is Stored.Usable -> CompanionPhase.Paired(found.enrollment)
            Stored.None -> CompanionPhase.NeedsPairing(null)
            is Stored.Unusable -> {
                discardAtLaunch()
                CompanionPhase.NeedsPairing(found.reason)
            }
        }

    /** What the vault holds, read only. */
    private sealed interface Stored {
        data object None : Stored

        class Usable(val enrollment: StoredEnrollment) : Stored

        data class Unusable(val reason: PairingReason) : Stored
    }

    /**
     * What a session's end means for the app: pair again after a revocation or an expiry. An
     * identity or version mismatch keeps the credential (the owner reviews the enrollment on the
     * desktop, or updates an app or daemon) and stays on the blocked screens: null. Forgets strictly:
     * throws, as [forget] does, when the credential or the key could not be confirmed gone.
     */
    @Throws(VaultException::class)
    public fun phaseAfter(terminal: SessionTerminal): CompanionPhase? =
        reasonAfter(terminal)?.let { reason ->
            forget()
            CompanionPhase.NeedsPairing(reason)
        }

    /**
     * Why [terminal] means pairing again, or null when it does not, without forgetting anything:
     * the app shell closes the session first and then calls [forget], so the session cannot write
     * after the credential is gone.
     */
    public fun reasonAfter(terminal: SessionTerminal): PairingReason? =
        when (terminal) {
            SessionTerminal.REVOKED -> PairingReason.REVOKED
            SessionTerminal.EXPIRED -> PairingReason.EXPIRED
            SessionTerminal.IDENTITY_MISMATCH, SessionTerminal.VERSION_MISMATCH -> null
        }

    /**
     * Forget, unpair, a revocation or an expiry: clears the credential and the device key, strictly.
     * Returns only once the vault and the key store confirm both are gone (already gone counts);
     * otherwise throws [VaultException] after trying both, so the [ForgetGate] goes to
     * [ForgetState.Failed] and offers Retry, never Idle.
     */
    @Throws(VaultException::class)
    public fun forget() {
        val credential = runCatching { vault.clear() }.exceptionOrNull()
        val key = runCatching { keys.delete() }.exceptionOrNull()
        val first = credential ?: key ?: return
        if (credential != null && key != null) first.addSuppressed(key)
        throw first
    }

    /**
     * Best effort, at launch only: the credential found was expired, unreadable or pinned nowhere,
     * so it cannot open a session, and the pairing that follows overwrites the file and replaces both
     * keys. A failure here leaves the same unusable credential to be dropped again at the next
     * launch. Not Forget: that is [forget], through the [ForgetGate].
     */
    private fun discardAtLaunch() {
        discardBestEffort { vault.clear() }
        discardBestEffort { keys.delete() }
    }

    public companion object {
        /**
         * The vault's enrollment if it could open a session now (readable, pinned, unexpired), or
         * null. Reads only and never throws: a cold start asks it before deciding about push
         * ([PushColdStart]), possibly in a process an FCM message woke, and leaves discarding an
         * unusable credential to [phase].
         */
        public fun usable(vault: CredentialVault, nowMillis: Long): StoredEnrollment? =
            try {
                (check(vault, nowMillis) as? Stored.Usable)?.enrollment
            } catch (_: RuntimeException) {
                null
            }

        private fun check(vault: CredentialVault, nowMillis: Long): Stored {
            val stored =
                try {
                    vault.load()
                } catch (_: VaultException) {
                    return Stored.Unusable(PairingReason.UNREADABLE)
                } ?: return Stored.None
            if (PinnedOrigin.parse(stored.origin) == null) return Stored.Unusable(PairingReason.UNREADABLE)
            if (RenewalSchedule.isExpired(stored, nowMillis)) return Stored.Unusable(PairingReason.EXPIRED)
            return Stored.Usable(stored)
        }
    }
}
