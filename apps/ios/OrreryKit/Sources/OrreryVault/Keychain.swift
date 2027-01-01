// Keychain storage for the device credential and the Secure Enclave key's handle. Apple only:
// on Linux the package builds without it and the tests use the in-memory doubles.
//
// Every item is a generic password with `kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly`: never
// synchronised to iCloud, never in a backup that restores to another device, unreadable while the
// device is locked, and deleted by the system if the passcode is removed. A device without a
// passcode cannot store one, which the app reports as `VaultError.passcodeRequired`.

#if canImport(Security)
import Foundation
import Security

enum Keychain {
    static func read(service: String, account: String) throws -> Data? {
        var query = base(service: service, account: account)
        query[kSecReturnData as String] = true
        query[kSecMatchLimit as String] = kSecMatchLimitOne
        var item: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &item)
        switch status {
        case errSecSuccess:
            guard let data = item as? Data else { throw VaultError.corrupt }
            return data
        case errSecItemNotFound:
            return nil
        case errSecInteractionNotAllowed:
            throw VaultError.locked
        default:
            throw VaultError.keychain(status)
        }
    }

    /// Replace the item, never update it in place, so its accessibility is always the one set here.
    static func write(
        _ data: Data, service: String, account: String,
        accessible: CFString = kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly
    ) throws {
        try delete(service: service, account: account)
        var item = base(service: service, account: account)
        item[kSecValueData as String] = data
        item[kSecAttrAccessible as String] = accessible
        let status = SecItemAdd(item as CFDictionary, nil)
        switch status {
        case errSecSuccess: return
        // The class needs a passcode; with none set the add is refused.
        case errSecNotAvailable, errSecInteractionNotAllowed: throw VaultError.passcodeRequired
        default: throw VaultError.keychain(status)
        }
    }

    static func delete(service: String, account: String) throws {
        let status = SecItemDelete(base(service: service, account: account) as CFDictionary)
        guard status == errSecSuccess || status == errSecItemNotFound else { throw VaultError.keychain(status) }
    }

    private static func base(service: String, account: String) -> [String: Any] {
        [
            kSecClass as String: kSecClassGenericPassword,
            kSecAttrService as String: service,
            kSecAttrAccount as String: account,
            kSecAttrSynchronizable as String: false,
            kSecUseDataProtectionKeychain as String: true,
        ]
    }
}

/// The device credential in the Keychain.
public struct KeychainCredentialVault: CredentialVault {
    public static let defaultService = "com.schadewitz.orrery.companion.credential"
    private let service: String
    private let account = "device-credential"

    public init(service: String = KeychainCredentialVault.defaultService) {
        self.service = service
    }

    public func load() throws -> StoredEnrollment? {
        guard let data = try Keychain.read(service: service, account: account) else { return nil }
        do {
            return try JSONDecoder().decode(StoredEnrollment.self, from: data)
        } catch {
            // Unreadable is gone: pair again rather than guess.
            try? Keychain.delete(service: service, account: account)
            throw VaultError.corrupt
        }
    }

    public func save(_ enrollment: StoredEnrollment) throws {
        try Keychain.write(JSONEncoder().encode(enrollment), service: service, account: account)
    }

    public func clear() throws {
        try Keychain.delete(service: service, account: account)
    }
}
/// The summary cache's quarantine marker in the Keychain: a store apart from the file system, so
/// a file error that stops the purge does not also lose the marker. It holds no summary and no
/// secret, so it is readable after the first unlock, and never leaves the device.
public struct KeychainQuarantineMarker: QuarantineMarkerStore {
    public static let defaultService = "com.schadewitz.orrery.companion.cache-quarantine"
    private let service: String
    private let account = "summary-cache"

    public init(service: String = KeychainQuarantineMarker.defaultService) {
        self.service = service
    }

    public func read() throws -> CacheQuarantine? {
        guard let data = try Keychain.read(service: service, account: account) else { return nil }
        return (try? JSONDecoder().decode(CacheQuarantine.self, from: data)) ?? CacheQuarantine(reason: .unreadable, at: 0)
    }

    public func write(_ marker: CacheQuarantine) throws {
        try Keychain.write(
            JSONEncoder().encode(marker), service: service, account: account,
            accessible: kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly)
    }

    public func clear() throws {
        try Keychain.delete(service: service, account: account)
    }
}
#endif
