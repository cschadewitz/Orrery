// What the phone keeps after pairing: the one origin it may talk to, who it is, and the device
// credential. Stored only in the Keychain (KeychainCredentialVault.swift); the token is never
// written anywhere else, never logged and never shown.

import Foundation

public struct StoredEnrollment: Sendable, Hashable, Codable {
    /// The origin pinned at pairing (`https://host` or `https://host:port`). Every request goes
    /// here and nowhere else.
    public var origin: String
    public var workspaceId: String
    public var principalId: String
    public var enrollmentId: String
    public var credentialId: String
    /// The bearer token. Secret.
    public var token: String
    public var policyRevision: String
    /// When the credential expires, as the daemon wrote it (ISO 8601, UTC).
    public var expiresAt: String
    /// When the phone received this credential, in seconds since 1970 by its own clock. Renewal
    /// is due half way from here to `expiresAt`.
    public var receivedAt: Double
    /// Whether this pairing registered a confirmation key (`confirmKey`, protocol 2.124), the
    /// second key that signs commands. Absent in a credential stored before commands existed,
    /// which reads as none: such a phone pairs again to send commands.
    public var hasConfirmationKey: Bool?

    public init(
        origin: String, workspaceId: String, principalId: String, enrollmentId: String, credentialId: String,
        token: String, policyRevision: String, expiresAt: String, receivedAt: Double, hasConfirmationKey: Bool? = nil
    ) {
        self.hasConfirmationKey = hasConfirmationKey
        self.origin = origin
        self.workspaceId = workspaceId
        self.principalId = principalId
        self.enrollmentId = enrollmentId
        self.credentialId = credentialId
        self.token = token
        self.policyRevision = policyRevision
        self.expiresAt = expiresAt
        self.receivedAt = receivedAt
    }
}

extension StoredEnrollment: CustomStringConvertible, CustomDebugStringConvertible {
    /// Never the token.
    public var description: String {
        "StoredEnrollment(origin: \(origin), enrollmentId: \(enrollmentId), credentialId: \(credentialId), token: <redacted>)"
    }

    public var debugDescription: String { description }
}

/// Where the device credential is kept.
public protocol CredentialVault: Sendable {
    func load() throws -> StoredEnrollment?
    func save(_ enrollment: StoredEnrollment) throws
    /// Forget the credential. Used when it is revoked, expired or replaced by a new pairing.
    func clear() throws
}

/// A vault in memory: for tests and previews. Nothing survives the process.
public final class InMemoryCredentialVault: CredentialVault, @unchecked Sendable {
    private let lock = NSLock()
    private var stored: StoredEnrollment?

    public init(_ stored: StoredEnrollment? = nil) {
        self.stored = stored
    }

    public func load() throws -> StoredEnrollment? {
        lock.withLock { stored }
    }

    public func save(_ enrollment: StoredEnrollment) throws {
        lock.withLock { stored = enrollment }
    }

    public func clear() throws {
        lock.withLock { stored = nil }
    }
}
