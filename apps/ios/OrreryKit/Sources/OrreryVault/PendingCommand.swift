// The one command this phone has confirmed and not yet seen settled (#476). It is written to
// protected storage after the confirmation key signs and before anything is sent, so a lost
// answer or a killed app can always ask the daemon what became of exactly that command
// (`mobile.commandGet`) and, where the contract allows, send the very same signed command again
// under the same id. A pending command is never signed again, never given a new id and never sent
// after a relaunch without the person asking. It belongs to its enrollment: revoking or pairing
// again forgets it with the credential.

import Foundation

public struct PendingCommand: Sendable, Hashable, Codable {
    /// Where the command stands as far as this phone knows.
    public enum Phase: String, Sendable, Hashable, Codable {
        /// Signed and stored; the submission may or may not have reached the daemon.
        case sent
        /// The daemon said `in-progress`: the outcome is not known yet.
        case inProgress = "in-progress"
        /// The daemon gave a resolved receipt; kept only until the person has seen it.
        case resolved
    }

    public var enrollmentId: String
    public var commandId: String
    public var kind: String
    public var target: [String: String]
    public var payload: [String: String]
    public var presentationRevision: String
    public var nonce: String
    /// The confirmation key's signature, DER as base64: sent again as it is, never remade.
    public var signature: String
    /// The nonce's expiry as the daemon wrote it. After it a same-id submission cannot land anew.
    public var expiresAt: String?
    /// When the phone signed it, by its own clock.
    public var signedAt: Double
    public var phase: Phase
    /// The resolved outcome's word and run status, when `phase` is `resolved`.
    public var outcome: String?
    public var status: String?

    public init(
        enrollmentId: String, commandId: String, kind: String, target: [String: String], payload: [String: String],
        presentationRevision: String, nonce: String, signature: String, expiresAt: String?, signedAt: Double,
        phase: Phase = .sent, outcome: String? = nil, status: String? = nil
    ) {
        self.enrollmentId = enrollmentId
        self.commandId = commandId
        self.kind = kind
        self.target = target
        self.payload = payload
        self.presentationRevision = presentationRevision
        self.nonce = nonce
        self.signature = signature
        self.expiresAt = expiresAt
        self.signedAt = signedAt
        self.phase = phase
        self.outcome = outcome
        self.status = status
    }
}

/// Where the pending command is kept.
///
/// `load` never deletes anything. A record that is there but cannot be decoded throws
/// `VaultError.undecodable` on every read and stays where it is, so the phone keeps refusing to
/// start another command until the person chooses to discard it (`clear`).
public protocol PendingCommandStore: Sendable {
    func load() throws -> PendingCommand?
    func save(_ command: PendingCommand) throws
    func clear() throws
}

/// The raw bytes of the pending slot: the Keychain item in the app, memory in tests.
public protocol PendingCommandBytes: Sendable {
    func read() throws -> Data?
    func write(_ data: Data) throws
    func delete() throws
}

/// The pending command as JSON over some bytes. A decode failure is reported, never repaired:
/// the bytes are left exactly as they were.
public struct EncodedPendingCommandStore<Bytes: PendingCommandBytes>: PendingCommandStore {
    public let bytes: Bytes

    public init(_ bytes: Bytes) {
        self.bytes = bytes
    }

    public func load() throws -> PendingCommand? {
        guard let data = try bytes.read() else { return nil }
        guard let command = try? JSONDecoder().decode(PendingCommand.self, from: data) else {
            throw VaultError.undecodable
        }
        return command
    }

    public func save(_ command: PendingCommand) throws {
        try bytes.write(JSONEncoder().encode(command))
    }

    public func clear() throws {
        try bytes.delete()
    }
}

/// Bytes in memory, for tests of the encoded store.
public final class InMemoryPendingCommandBytes: PendingCommandBytes, @unchecked Sendable {
    private let lock = NSLock()
    private var data: Data?

    public init(_ data: Data? = nil) {
        self.data = data
    }

    public var stored: Data? { lock.withLock { data } }

    public func read() throws -> Data? { lock.withLock { data } }
    public func write(_ data: Data) throws { lock.withLock { self.data = data } }
    public func delete() throws { lock.withLock { data = nil } }
}

/// A store in memory: for tests, previews and fixtures. Nothing survives the process.
public final class InMemoryPendingCommandStore: PendingCommandStore, @unchecked Sendable {
    private let lock = NSLock()
    private var stored: PendingCommand?
    /// Make the next save fail, as a full or locked Keychain would.
    private var failing = false
    public var failSaves: Bool {
        get { lock.withLock { failing } }
        set { lock.withLock { failing = newValue } }
    }
    /// Make reads fail, as a locked Keychain would: not the same as an empty store.
    private var failingLoads = false
    public var failLoads: Bool {
        get { lock.withLock { failingLoads } }
        set { lock.withLock { failingLoads = newValue } }
    }

    /// A record is stored that cannot be decoded: every read throws `VaultError.undecodable` and
    /// the record stays until it is saved over or cleared, as in the Keychain.
    private var garbled = false
    public var holdsUndecodable: Bool { lock.withLock { garbled } }
    /// How many times the store was cleared.
    private var clears = 0
    public var clearCount: Int { lock.withLock { clears } }

    public init(_ stored: PendingCommand? = nil) {
        self.stored = stored
    }

    /// Store a record that cannot be decoded, as a damaged or foreign Keychain item would be.
    public func storeUndecodable() {
        lock.withLock {
            stored = nil
            garbled = true
        }
    }

    public func load() throws -> PendingCommand? {
        let (fail, undecodable, command) = lock.withLock { (failingLoads, garbled, stored) }
        if fail { throw VaultError.keychain(-25308) }
        if undecodable { throw VaultError.undecodable }
        return command
    }

    public func save(_ command: PendingCommand) throws {
        let fail = lock.withLock { failing }
        if fail { throw VaultError.keychain(-1) }
        lock.withLock {
            stored = command
            garbled = false
        }
    }

    public func clear() throws {
        lock.withLock {
            stored = nil
            garbled = false
            clears += 1
        }
    }
}

#if canImport(Security)
/// The pending slot's bytes in the Keychain.
struct KeychainPendingCommandBytes: PendingCommandBytes {
    let service: String
    let account: String

    func read() throws -> Data? { try Keychain.read(service: service, account: account) }
    func write(_ data: Data) throws { try Keychain.write(data, service: service, account: account) }
    func delete() throws { try Keychain.delete(service: service, account: account) }
}

/// The pending command in the Keychain, "when passcode set, this device only", like the
/// credential: never synchronised, never in a backup another phone restores. A record that
/// cannot be decoded is kept: it is the phone's only record of a command that may have been
/// sent, so it goes only when the person discards it.
public struct KeychainPendingCommandStore: PendingCommandStore {
    public static let defaultService = "com.schadewitz.orrery.companion.pending-command"
    private let encoded: EncodedPendingCommandStore<KeychainPendingCommandBytes>

    public init(service: String = KeychainPendingCommandStore.defaultService) {
        encoded = EncodedPendingCommandStore(KeychainPendingCommandBytes(service: service, account: "pending-command"))
    }

    public func load() throws -> PendingCommand? { try encoded.load() }
    public func save(_ command: PendingCommand) throws { try encoded.save(command) }
    public func clear() throws { try encoded.clear() }
}
#endif
