// Gives the daemon this phone's push address (docs/daemon-security.md, "Mobile attention
// alerts"): `mobile.pushRegister { token, environment, topic }` with the device credential, and
// `mobile.pushUnregister {}` when the phone stops being paired. An address grants nothing on the
// daemon; it only lets alerts reach this enrollment.
//
// When it registers:
// - after pairing, once notifications are allowed and iOS hands over a device token;
// - whenever iOS hands over a different token;
// - after the credential is renewed (a new credential id);
// - at most once a day otherwise, so an address the daemon dropped comes back.
// What was last registered is kept on the phone as a digest of the token, never the token.
//
// When it unregisters: before a new pairing replaces a working one. A revoked or expired
// enrollment is only forgotten here: its credential can no longer call anything, and revoking
// already deleted the address on the daemon.

import Foundation
import OrreryTransport
import OrreryVault
import OrreryWire

/// What `mobile.pushRegister` is given.
public struct PushAddress: Sendable, Hashable {
    /// Lowercase hex, as `MobilePushRegisterParamsSchema` takes it (64 to 200 characters).
    public let token: String
    public let environment: PushEnvironment
    /// The app's bundle id.
    public let topic: String

    public init?(deviceToken: [UInt8], environment: PushEnvironment, topic: String) {
        let digits = Array("0123456789abcdef")
        let token = String(deviceToken.flatMap { [digits[Int($0 >> 4)], digits[Int($0 & 0xF)]] })
        guard (64...200).contains(token.count), Self.isTopic(topic) else { return nil }
        self.token = token
        self.environment = environment
        self.topic = topic
    }

    /// `^[A-Za-z0-9-]+(\.[A-Za-z0-9-]+)+$`, at most 255 characters.
    static func isTopic(_ topic: String) -> Bool {
        guard topic.utf8.count <= 255 else { return false }
        let labels = topic.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count >= 2 else { return false }
        return labels.allSatisfy { label in
            !label.isEmpty
                && label.unicodeScalars.allSatisfy {
                    ("A"..."Z").contains($0) || ("a"..."z").contains($0) || ("0"..."9").contains($0) || $0 == "-"
                }
        }
    }

    var params: JSONValue {
        .object([
            JSONMember("token", .string(token)), JSONMember("environment", .string(environment.rawValue)),
            JSONMember("topic", .string(topic)),
        ])
    }
}

extension PushAddress: CustomStringConvertible, CustomDebugStringConvertible {
    /// Never the token.
    public var description: String { "PushAddress(environment: \(environment.rawValue), topic: \(topic), token: <redacted>)" }
    public var debugDescription: String { description }
}

/// What the phone remembers about push: the last registration, and whether it has explained
/// alerts and asked for them.
public struct PushLocalState: Sendable, Hashable, Codable {
    public struct Registration: Sendable, Hashable, Codable {
        public var enrollmentId: String
        public var credentialId: String
        /// SHA-256 of the token's hex, so a changed token is noticed without keeping it.
        public var tokenDigest: String
        public var environment: String
        public var topic: String
        /// Wall seconds since 1970.
        public var registeredAt: Double

        public init(
            enrollmentId: String, credentialId: String, tokenDigest: String, environment: String, topic: String, registeredAt: Double
        ) {
            self.enrollmentId = enrollmentId
            self.credentialId = credentialId
            self.tokenDigest = tokenDigest
            self.environment = environment
            self.topic = topic
            self.registeredAt = registeredAt
        }
    }

    public var registration: Registration?
    /// The explanation before the system's permission prompt was answered (either way).
    public var askedForAlerts: Bool

    public init(registration: Registration? = nil, askedForAlerts: Bool = false) {
        self.registration = registration
        self.askedForAlerts = askedForAlerts
    }
}

public protocol PushStateStore: Sendable {
    func load() -> PushLocalState
    func save(_ state: PushLocalState)
}

/// In memory: tests and previews.
public final class InMemoryPushStateStore: PushStateStore, @unchecked Sendable {
    private let lock = NSLock()
    private var state: PushLocalState

    public init(_ state: PushLocalState = PushLocalState()) {
        self.state = state
    }

    public func load() -> PushLocalState { lock.withLock { state } }
    public func save(_ state: PushLocalState) { lock.withLock { self.state = state } }
}

/// In the app's defaults. Holds no secret: a token digest, ids and two flags.
public final class DefaultsPushStateStore: PushStateStore, @unchecked Sendable {
    private let defaults: UserDefaults
    private let key: String

    public init(defaults: UserDefaults = .standard, key: String = "orrery.push.state.v1") {
        self.defaults = defaults
        self.key = key
    }

    public func load() -> PushLocalState {
        guard let data = defaults.data(forKey: key), let state = try? JSONDecoder().decode(PushLocalState.self, from: data)
        else { return PushLocalState() }
        return state
    }

    public func save(_ state: PushLocalState) {
        guard let data = try? JSONEncoder().encode(state) else { return }
        defaults.set(data, forKey: key)
    }
}

public enum PushRegistrationOutcome: Sendable, Hashable {
    case registered
    /// The same address was registered for this credential within the refresh interval.
    case unchanged
    /// The credential is gone: pair again.
    case revoked
    /// This daemon does not take push addresses (an older daemon, or the flag is off).
    case unsupported
    /// Not registered this time; the next token, renewal or launch tries again.
    case failed(retryable: Bool)
}

public actor PushRegistrar {
    public static let registerMethod = "mobile.pushRegister"
    public static let unregisterMethod = "mobile.pushUnregister"
    /// An unchanged registration is repeated after this long.
    public static let refreshSeconds: Double = 24 * 60 * 60

    private let http: any HTTPExchanging
    private let store: any PushStateStore
    private let wall: @Sendable () -> Double
    private let makeId: @Sendable () -> String

    public init(
        http: any HTTPExchanging, store: any PushStateStore, wall: @escaping @Sendable () -> Double = { Date().timeIntervalSince1970 },
        makeId: @escaping @Sendable () -> String = { UUID().uuidString.lowercased() }
    ) {
        self.http = http
        self.store = store
        self.wall = wall
        self.makeId = makeId
    }

    /// Register `address` for `enrollment`, unless exactly that was registered recently.
    public func register(_ address: PushAddress, for enrollment: StoredEnrollment) async -> PushRegistrationOutcome {
        guard let origin = PinnedOrigin(enrollment.origin) else { return .failed(retryable: false) }
        let now = wall()
        let registration = PushLocalState.Registration(
            enrollmentId: enrollment.enrollmentId, credentialId: enrollment.credentialId,
            tokenDigest: OrrerySHA256.hex(Array(address.token.utf8)), environment: address.environment.rawValue,
            topic: address.topic, registeredAt: now)
        var state = store.load()
        if let last = state.registration, last.enrollmentId == registration.enrollmentId,
            last.credentialId == registration.credentialId, last.tokenDigest == registration.tokenDigest,
            last.environment == registration.environment, last.topic == registration.topic,
            now >= last.registeredAt, now - last.registeredAt < Self.refreshSeconds
        {
            return .unchanged
        }
        let rpc = RPCClient(origin: origin, http: http, makeId: makeId)
        switch await rpc.call(Self.registerMethod, params: address.params, bearer: enrollment.token) {
        case .success(let result):
            guard result[member: "registered"] == .bool(true) else { return .failed(retryable: false) }
            state = store.load()
            state.registration = registration
            store.save(state)
            return .registered
        case .failure(let failure):
            return Self.outcome(failure)
        }
    }

    /// Remove this enrollment's address while its credential still works. Best effort: the local
    /// record is cleared whatever the daemon answers. Returns whether the daemon answered.
    @discardableResult
    public func unregister(_ enrollment: StoredEnrollment) async -> Bool {
        forget()
        guard let origin = PinnedOrigin(enrollment.origin) else { return false }
        let rpc = RPCClient(origin: origin, http: http, makeId: makeId)
        switch await rpc.call(Self.unregisterMethod, params: .object([]), bearer: enrollment.token) {
        case .success(let result):
            if case .bool = result[member: "unregistered"] { return true }
            return false
        case .failure:
            return false
        }
    }

    /// Forget the last registration without calling anything: the enrollment was revoked or has
    /// expired, and the daemon deleted its address itself.
    public func forget() {
        var state = store.load()
        state.registration = nil
        store.save(state)
    }

    static func outcome(_ failure: TransportFailure) -> PushRegistrationOutcome {
        if failure.isCredentialInvalid { return .revoked }
        switch failure {
        case .server(DaemonErrorCode.protocolMethod, _), .server(DaemonErrorCode.authForbidden, _),
            .server(DaemonErrorCode.mobileUnavailable, false):
            return .unsupported
        default:
            return .failed(retryable: failure.readFailure.retryable)
        }
    }
}
