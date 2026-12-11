// What a client holds that the wire never carries: the transport's connection state and a read
// that failed with a sanitized code. Mirrors `local.json` in packages/protocol/fixtures/mobile-v1/.

/// The connection states from the design system's semantics; `file` is not supported on a phone.
public enum ConnectionState: String, Sendable, Codable, CaseIterable {
    case live, reconnecting, disconnected, mismatch
}

/// The transport adapter's own view of freshness. The reducer computes its own per collection.
public enum Freshness: String, Sendable, Codable, CaseIterable {
    case fresh, stale, none
}

public enum ConnectionReason: String, Sendable, Codable, CaseIterable {
    case none, offline, recovering
    case expiredCache = "expired-cache"
    case `protocol`, denied, unavailable
}

/// A connection event from the transport. Receiving one again never refreshes a snapshot.
public struct ConnectionStatus: Sendable, Hashable, Codable {
    public var state: ConnectionState
    public var freshness: Freshness
    public var lastSuccessAt: String?
    public var reason: ConnectionReason

    public init(state: ConnectionState, freshness: Freshness, lastSuccessAt: String?, reason: ConnectionReason) {
        self.state = state
        self.freshness = freshness
        self.lastSuccessAt = lastSuccessAt
        self.reason = reason
    }
}

/// A failed read: a fixed code and whether retrying can help. Never a raw message or payload.
public enum ReadFailureCode: String, Sendable, Codable, CaseIterable {
    case denied = "DENIED"
    case revoked = "REVOKED"
    case identityMismatch = "IDENTITY_MISMATCH"
    case unavailable = "UNAVAILABLE"
    case capabilityMissing = "CAPABILITY_MISSING"
    case malformed = "MALFORMED"
    case tooLarge = "TOO_LARGE"
    case protocolMismatch = "PROTOCOL_MISMATCH"
}

public struct ReadFailure: Sendable, Hashable, Codable {
    public var code: ReadFailureCode
    public var retryable: Bool

    public init(code: ReadFailureCode, retryable: Bool) {
        self.code = code
        self.retryable = retryable
    }
}
