// The device key in the Secure Enclave. Apple only: on Linux the package builds without it and
// the tests sign with a test double.
//
// The private key is made inside the Secure Enclave and never leaves it. What the Keychain holds
// is CryptoKit's `dataRepresentation`, an opaque handle that only this device's Secure Enclave
// can use, so a backup restored to another phone holds a key it cannot sign with and the phone
// pairs again (design 4.1). The handle's Keychain item has the same "when passcode set, this
// device only" class as the credential, and the key's own access control says the same.

#if canImport(CryptoKit) && canImport(Security)
import CryptoKit
import Foundation
import Security

public struct SecureEnclaveKeyStore: DeviceKeyStore {
    public static let defaultService = "com.schadewitz.orrery.companion.device-key"
    private let service: String
    private let account = "device-key"

    public init(service: String = SecureEnclaveKeyStore.defaultService) {
        self.service = service
    }

    public func load() throws -> (any DeviceKey)? {
        guard let data = try Keychain.read(service: service, account: account) else { return nil }
        guard SecureEnclave.isAvailable else { throw VaultError.secureEnclaveUnavailable }
        do {
            return SecureEnclaveDeviceKey(key: try SecureEnclave.P256.Signing.PrivateKey(dataRepresentation: data))
        } catch {
            try? Keychain.delete(service: service, account: account)
            throw VaultError.corrupt
        }
    }

    public func create() throws -> any DeviceKey {
        guard SecureEnclave.isAvailable else { throw VaultError.secureEnclaveUnavailable }
        var error: Unmanaged<CFError>?
        guard
            let access = SecAccessControlCreateWithFlags(
                nil, kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly, .privateKeyUsage, &error)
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
        return SecureEnclaveDeviceKey(key: key)
    }

    public func delete() throws {
        try Keychain.delete(service: service, account: account)
    }
}

/// CryptoKit's key types are not marked `Sendable`; this one holds only an immutable handle.
struct SecureEnclaveDeviceKey: DeviceKey, @unchecked Sendable {
    let key: SecureEnclave.P256.Signing.PrivateKey

    var publicKeyDER: [UInt8] { Array(key.publicKey.derRepresentation) }

    func signature(for message: [UInt8]) throws -> [UInt8] {
        Array(try key.signature(for: Data(message)).derRepresentation)
    }
}

#if targetEnvironment(simulator)
/// The simulator has no Secure Enclave. There, and only there, the device key is a software P-256
/// key kept in the simulator's Keychain, so pairing can be exercised end to end. A device build
/// does not contain this type.
public struct SimulatorSoftwareKeyStore: DeviceKeyStore {
    private let service: String
    private let account = "device-key-simulator"

    public init(service: String = SecureEnclaveKeyStore.defaultService) {
        self.service = service
    }

    public func load() throws -> (any DeviceKey)? {
        guard let data = try Keychain.read(service: service, account: account) else { return nil }
        guard let key = try? P256.Signing.PrivateKey(rawRepresentation: data) else { throw VaultError.corrupt }
        return SoftwareDeviceKey(key: key)
    }

    public func create() throws -> any DeviceKey {
        let key = P256.Signing.PrivateKey()
        try Keychain.write(key.rawRepresentation, service: service, account: account)
        return SoftwareDeviceKey(key: key)
    }

    public func delete() throws {
        try Keychain.delete(service: service, account: account)
    }
}

struct SoftwareDeviceKey: DeviceKey, @unchecked Sendable {
    let key: P256.Signing.PrivateKey

    var publicKeyDER: [UInt8] { Array(key.publicKey.derRepresentation) }

    func signature(for message: [UInt8]) throws -> [UInt8] {
        Array(try key.signature(for: Data(message)).derRepresentation)
    }
}
#endif

/// The key store this build uses: the Secure Enclave on a device, a software key on the simulator.
public func platformDeviceKeyStore() -> any DeviceKeyStore {
    #if targetEnvironment(simulator)
    SimulatorSoftwareKeyStore()
    #else
    SecureEnclaveKeyStore()
    #endif
}
#endif
