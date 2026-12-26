// The confirmation key (#476): a second P-256 key the phone makes at pairing, apart from the
// device key, whose only use is to sign one command at a time (`ProofMessage.command`). On a phone
// it lives in the Secure Enclave with user-presence access control, so every signature asks for
// Face ID, Touch ID or the passcode, and the daemon verifies that signature: the proof that a
// person confirmed is the signature itself, never a flag the app reports. It is made, kept and
// forgotten with the enrollment, so revoking or pairing again wipes it.
//
// It uses the same `DeviceKeyStore` protocol as the device key, so the pairing and command logic
// runs on Linux against the in-memory test double; only the Apple stores differ.

import Foundation

#if canImport(CryptoKit) && canImport(Security)
import CryptoKit
import Security
#if canImport(LocalAuthentication)
import LocalAuthentication
#endif

public struct SecureEnclaveConfirmationKeyStore: DeviceKeyStore {
    public static let defaultService = "com.schadewitz.orrery.companion.confirmation-key"
    private let service: String
    private let account = "confirmation-key"
    /// What the system's Face ID or passcode prompt says.
    private let reason: String

    public init(
        service: String = SecureEnclaveConfirmationKeyStore.defaultService,
        reason: String = "Confirm this command for Orrery"
    ) {
        self.service = service
        self.reason = reason
    }

    public func load() throws -> (any DeviceKey)? {
        guard let data = try Keychain.read(service: service, account: account) else { return nil }
        guard SecureEnclave.isAvailable else { throw VaultError.secureEnclaveUnavailable }
        // Read the public half once, without a prompt, to check the handle still opens here.
        let publicKey: [UInt8]
        do {
            publicKey = Array(try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: data).publicKey.derRepresentation)
        } catch {
            try? Keychain.delete(service: service, account: account)
            throw VaultError.corrupt
        }
        return ConfirmationEnclaveKey(handle: data, publicKeyDER: publicKey, reason: reason)
    }

    public func create() throws -> any DeviceKey {
        guard SecureEnclave.isAvailable else { throw VaultError.secureEnclaveUnavailable }
        var error: Unmanaged<CFError>?
        // User presence: biometry or the passcode, on this device only, for every signature.
        guard
            let access = SecAccessControlCreateWithFlags(
                nil, kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly, [.privateKeyUsage, .userPresence], &error)
        else {
            error?.release()
            throw VaultError.passcodeRequired
        }
        let key: SecureEnclave.P256.Signing.PrivateKey
        do {
            key = try SecureEnclave.P256.Signing.PrivateKey(compactRepresentable: false, accessControl: access)
        } catch {
            throw VaultError.passcodeRequired
        }
        try Keychain.write(key.dataRepresentation, service: service, account: account)
        return ConfirmationEnclaveKey(
            handle: key.dataRepresentation, publicKeyDER: Array(key.publicKey.derRepresentation), reason: reason)
    }

    public func delete() throws {
        try Keychain.delete(service: service, account: account)
    }
}

/// The Secure Enclave confirmation key. Each signature opens the key under a fresh
/// authentication context, so the system asks for the person every time: nothing is reused.
struct ConfirmationEnclaveKey: DeviceKey {
    let handle: Data
    let publicKeyDER: [UInt8]
    let reason: String

    func signature(for message: [UInt8]) throws -> [UInt8] {
        #if canImport(LocalAuthentication)
        let context = LAContext()
        context.localizedReason = reason
        let key = try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: handle, authenticationContext: context)
        #else
        let key = try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: handle)
        #endif
        return Array(try key.signature(for: Data(message)).derRepresentation)
    }
}

/// The confirmation key store this build uses: the Secure Enclave on a device, a software key on
/// the simulator (which has no Secure Enclave and no Face ID to ask).
public func platformConfirmationKeyStore() -> any DeviceKeyStore {
    #if targetEnvironment(simulator)
    SimulatorSoftwareKeyStore(service: SecureEnclaveConfirmationKeyStore.defaultService)
    #else
    SecureEnclaveConfirmationKeyStore()
    #endif
}
#endif

/// A key store in memory: for tests and previews. Each `create` makes a distinct key through
/// `make`; nothing survives the process.
public final class InMemoryKeyStore: DeviceKeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private var key: (any DeviceKey)?
    private let make: @Sendable () -> any DeviceKey

    public init(make: @escaping @Sendable () -> any DeviceKey) {
        self.make = make
    }

    public func load() throws -> (any DeviceKey)? {
        lock.withLock { key }
    }

    public func create() throws -> any DeviceKey {
        let made = make()
        lock.withLock { key = made }
        return made
    }

    public func delete() throws {
        lock.withLock { key = nil }
    }
}
