// The device key: a P-256 key the phone creates at pairing, whose public half the daemon records
// and whose signatures prove delivery and renewal. On a phone it lives in the Secure Enclave
// (SecureEnclaveKeyStore.swift) and never leaves it. The protocols here let the pairing and
// renewal logic run on Linux against a test double.

/// A P-256 signing key held by this device.
public protocol DeviceKey: Sendable {
    /// The public key as SubjectPublicKeyInfo, DER: the bytes `devices.pairClaim` sends (base64)
    /// and the pairing code is derived from.
    var publicKeyDER: [UInt8] { get }
    /// An ECDSA P-256 SHA-256 signature over `message`, DER encoded, as the daemon verifies it
    /// (`verify("sha256", message, { dsaEncoding: "der" })`).
    func signature(for message: [UInt8]) throws -> [UInt8]
}

/// Where the device key is kept. One key per installation; pairing again replaces it.
public protocol DeviceKeyStore: Sendable {
    /// The key made at the last pairing, if it is still here.
    func load() throws -> (any DeviceKey)?
    /// Make a new key, replacing any earlier one.
    func create() throws -> any DeviceKey
    /// Forget the key. Nothing it signed can be repeated afterwards.
    func delete() throws
}

/// Why the vault could not do what was asked. Fixed words: no secret is ever in one.
public enum VaultError: Error, Sendable, Hashable {
    /// The device has no passcode, so nothing can be stored "when passcode set, this device only".
    case passcodeRequired
    /// No Secure Enclave (a simulator, or an unsupported device) and no allowed substitute.
    case secureEnclaveUnavailable
    /// The device is locked, so what is stored cannot be read now. It is still there.
    case locked
    /// A Keychain call failed with this `OSStatus`.
    case keychain(Int32)
    /// A stored value could not be read back.
    case corrupt
    /// A stored record is there but could not be decoded. It is kept, never deleted on a read:
    /// only the person's explicit choice lets it go.
    case undecodable
    /// A value was too large to store.
    case tooLarge
}
