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
public protocol PendingCommandStore: Sendable {
    func load() throws -> PendingCommand?
    func save(_ command: PendingCommand) throws
    func clear() throws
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

    public init(_ stored: PendingCommand? = nil) {
        self.stored = stored
    }

    public func load() throws -> PendingCommand? {
        let (fail, command) = lock.withLock { (failingLoads, stored) }
        if fail { throw VaultError.keychain(-25308) }
        return command
    }

    public func save(_ command: PendingCommand) throws {
        let fail = lock.withLock { failing }
        if fail { throw VaultError.keychain(-1) }
        lock.withLock { stored = command }
    }

    public func clear() throws {
        lock.withLock { stored = nil }
    }
}

#if canImport(Security)
/// The pending command in the Keychain, "when passcode set, this device only", like the
/// credential: never synchronised, never in a backup another phone restores.
public struct KeychainPendingCommandStore: PendingCommandStore {
    public static let defaultService = "com.schadewitz.orrery.companion.pending-command"
    private let service: String
    private let account = "pending-command"

    public init(service: String = KeychainPendingCommandStore.defaultService) {
        self.service = service
    }

    public func load() throws -> PendingCommand? {
        guard let data = try Keychain.read(service: service, account: account) else { return nil }
        do {
            return try JSONDecoder().decode(PendingCommand.self, from: data)
        } catch {
            try? Keychain.delete(service: service, account: account)
            throw VaultError.corrupt
        }
    }

    public func save(_ command: PendingCommand) throws {
        try Keychain.write(JSONEncoder().encode(command), service: service, account: account)
    }

    public func clear() throws {
        try Keychain.delete(service: service, account: account)
    }
}
#endif
