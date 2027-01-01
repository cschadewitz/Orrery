// Whether the app pairs or reads, and what is forgotten when it must pair again. The app shell
// asks `phase()` at launch; a session that ends with `AUTH_INVALID` or an expiry calls `forget`,
// which clears the credential, the device key, the summary cache and the fetched files, and returns to
// Pairing.

import Foundation
import OrreryTransport
import OrreryVault

public enum CompanionPhase: Sendable, Hashable {
    /// No usable credential: show Pairing, with why when there was one before.
    case needsPairing(PairingReason?)
    case paired(StoredEnrollment)
    /// The phone is locked and its credential cannot be read yet. Nothing is known and nothing is
    /// forgotten: ask again once it is unlocked. Only a launch in the background sees this (#2480).
    case locked
}

public enum PairingReason: Sendable, Hashable {
    case revoked
    case expired
    /// The Keychain item could not be read back.
    case unreadable

    public var message: String {
        switch self {
        case .revoked: "This phone's access was revoked or replaced. Pair it again from Orrery on your desktop."
        case .expired: "This phone's access expired. Pair it again from Orrery on your desktop."
        case .unreadable: "This phone's saved access could not be read. Pair it again from Orrery on your desktop."
        }
    }
}

public struct CompanionLifecycle: Sendable {
    public let vault: any CredentialVault
    public let keys: any DeviceKeyStore
    public let cache: any SummaryCacheStore
    /// The confirmation key (#476), forgotten with the device key.
    public let confirmKeys: (any DeviceKeyStore)?
    /// The confirmed command not yet seen settled (#476), forgotten with the credential.
    public let pendingCommands: (any PendingCommandStore)?
    /// The files of runs this phone fetched (#2548), removed with the credential.
    public let files: FileCache?

    public init(
        vault: any CredentialVault, keys: any DeviceKeyStore, cache: any SummaryCacheStore,
        confirmKeys: (any DeviceKeyStore)? = nil, pendingCommands: (any PendingCommandStore)? = nil, files: FileCache? = nil
    ) {
        self.files = files
        self.vault = vault
        self.keys = keys
        self.cache = cache
        self.confirmKeys = confirmKeys
        self.pendingCommands = pendingCommands
    }

    /// What to show at launch. An expired credential is forgotten here, before anything reads.
    public func phase(now: Double) -> CompanionPhase {
        let stored: StoredEnrollment?
        do {
            stored = try vault.load()
        } catch VaultError.locked {
            return .locked
        } catch {
            forget()
            return .needsPairing(.unreadable)
        }
        guard let stored else {
            // Nobody is paired: also remove what an earlier `forget` could not.
            try? files?.close()
            return .needsPairing(nil)
        }
        guard PinnedOrigin(stored.origin) != nil else {
            forget()
            return .needsPairing(.unreadable)
        }
        if RenewalSchedule.isExpired(stored, now: now) {
            forget()
            return .needsPairing(.expired)
        }
        return .paired(stored)
    }

    /// What a session's end means for the app.
    public func phase(after terminal: SessionTerminal) -> CompanionPhase? {
        switch terminal {
        case .revoked:
            forget()
            return .needsPairing(.revoked)
        case .expired:
            forget()
            return .needsPairing(.expired)
        case .identityMismatch:
            // Quarantined: the driver already fenced and purged the cache; this repeats it, marker
            // first, in case its purge failed. The credential is kept so the owner can review this
            // enrollment on the desktop. A later launch restores nothing until a live session read
            // verifies the enrollment, so the kept credential cannot bring the cache back.
            cache.quarantine(.identityMismatch, at: Date().timeIntervalSince1970)
            try? files?.close()
            return nil
        case .versionMismatch:
            return nil
        }
    }

    /// Clear the credential, the device key, the confirmation key, any pending command, every
    /// cached summary and every fetched file. The cache is quarantined
    /// first, so a purge that fails cannot be restored by the next pairing's first launch.
    public func forget() {
        cache.quarantine(.forgotten, at: Date().timeIntervalSince1970)
        try? files?.close()
        try? vault.clear()
        try? keys.delete()
        try? confirmKeys?.delete()
        try? pendingCommands?.clear()
    }
}
