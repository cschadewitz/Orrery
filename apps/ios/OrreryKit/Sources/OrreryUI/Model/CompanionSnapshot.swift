// What the screens render: the packets a session holds, the connection the transport reports and
// the last failed read, already checked against the enrollment. Foundation only, so the logic
// that decides what a screen may show is tested on Linux; the SwiftUI views only draw it.

import Foundation
import OrreryDesign
import OrrerySession
import OrreryWire

/// Everything one render of the app reads. Immutable: a new read makes a new snapshot.
public struct CompanionSnapshot: Sendable, Hashable {
    public var session: MobilePacket<MobileSessionData>?
    public var runs: MobilePacket<MobileRunsData>?
    public var attention: MobilePacket<MobileAttentionData>?
    /// Artifact packets by artifact id. Memory only, never cached.
    public var artifacts: [String: MobilePacket<MobileArtifactData>]
    public var connection: ConnectionStatus?
    public var failure: ReadFailure?
    /// Fixture playback, labelled "Synthetic preview" and never presented as a live daemon.
    public var isSynthetic: Bool

    public init(
        session: MobilePacket<MobileSessionData>? = nil,
        runs: MobilePacket<MobileRunsData>? = nil,
        attention: MobilePacket<MobileAttentionData>? = nil,
        artifacts: [String: MobilePacket<MobileArtifactData>] = [:],
        connection: ConnectionStatus? = nil,
        failure: ReadFailure? = nil,
        isSynthetic: Bool = false
    ) {
        self.session = session
        self.runs = runs
        self.attention = attention
        self.artifacts = artifacts
        self.connection = connection
        self.failure = failure
        self.isSynthetic = isSynthetic
    }

    /// The run with `runId`, when the held runs page has it.
    public func run(_ runId: String) -> MobileRun? {
        runs?.data.items.first { $0.runId == runId }
    }

    /// The artifact packet for a reference, only when it is bound to the same run, step and
    /// revision the reference names (a substituted artifact is never shown).
    public func artifact(for reference: MobileArtifactReference, runId: String) -> MobilePacket<MobileArtifactData>? {
        guard let packet = artifacts[reference.artifactId] else { return nil }
        let data = packet.data
        guard data.runId == runId, data.stepRunId == reference.stepRunId, data.revision == reference.revision
        else { return nil }
        return packet
    }

    /// What the screens may show, and the one notice above them.
    public var availability: Availability {
        if let failure {
            switch failure.code {
            case .revoked, .denied, .identityMismatch:
                return .blocked(BlockedNotice(failure.code))
            case .protocolMismatch:
                return .blocked(.versionMismatch)
            default:
                break
            }
        }
        let hasContent = session != nil || runs != nil || attention != nil
        if let connection, connection.state == .disconnected, !hasContent {
            return .blocked(.offlineEmpty)
        }
        if !hasContent {
            return failure == nil ? .loading : .blocked(.readFailed(retryable: failure?.retryable ?? false))
        }
        return .content(FreshnessNotice.make(connection: connection, failure: failure, asOf: latestAsOf))
    }

    /// The newest server `asOf` among the held packets.
    public var latestAsOf: String? {
        [session?.asOf, runs?.asOf, attention?.asOf].compactMap { $0 }.max()
    }
}

/// What the screens may show.
public enum Availability: Sendable, Hashable {
    /// Nothing held yet: a named loading state, never "zero runs".
    case loading
    /// Protected content is removed; only the notice and the desktop pointer remain.
    case blocked(BlockedNotice)
    /// Content, with an optional freshness notice above it.
    case content(FreshnessNotice?)
}

/// Why nothing is shown, in the words screens.md gives each case.
public enum BlockedNotice: Sendable, Hashable {
    case revoked
    case denied
    case identityMismatch
    case versionMismatch
    case offlineEmpty
    case readFailed(retryable: Bool)

    init(_ code: ReadFailureCode) {
        switch code {
        case .revoked: self = .revoked
        case .identityMismatch: self = .identityMismatch
        case .protocolMismatch: self = .versionMismatch
        default: self = .denied
        }
    }

    public var title: String {
        switch self {
        case .revoked: "Access revoked"
        case .denied: "Access unavailable"
        case .identityMismatch: "Wrong workspace or enrollment"
        case .versionMismatch: "Version mismatch"
        case .offlineEmpty: "Offline. No saved data available."
        case .readFailed: "Read failed"
        }
    }

    public var detail: String {
        switch self {
        case .revoked: "This phone can no longer read this workspace. Pair it again from Orrery on your desktop."
        case .denied: "This phone may not read this. Review its access in Orrery on your desktop."
        case .identityMismatch:
            "The server answered for a different workspace or enrollment, so nothing it sent is shown. Review this phone's pairing on your desktop."
        case .versionMismatch: "This server speaks a version this app does not read. Update the app or the server."
        case .offlineEmpty: "Nothing was saved from an earlier read. Retry when you are connected."
        case .readFailed: "The server could not answer. Nothing older is held to show instead."
        }
    }

    /// Whether Retry, which is only ever a read, is offered.
    public var offersRetry: Bool {
        switch self {
        case .offlineEmpty: true
        case .readFailed(let retryable): retryable
        default: false
        }
    }

    public var stateView: OrreryStateView {
        switch self {
        case .offlineEmpty: .disconnected
        default: .error
        }
    }
}

/// The line above content that is not known to be current.
public struct FreshnessNotice: Sendable, Hashable {
    public enum Kind: Sendable, Hashable {
        case offline, reconnecting, readFailed, stale
    }

    public var kind: Kind
    public var text: String
    public var offersRetry: Bool

    static func make(connection: ConnectionStatus?, failure: ReadFailure?, asOf: String?) -> FreshnessNotice? {
        let observed = (connection?.lastSuccessAt ?? asOf).map { Timestamps.absolute($0) } ?? "unknown"
        if let failure {
            return FreshnessNotice(
                kind: .readFailed,
                text: "Read failed (\(Words.failure(failure.code))). Showing what was last observed \(observed).",
                offersRetry: failure.retryable)
        }
        guard let connection else { return nil }
        switch connection.state {
        case .disconnected:
            return FreshnessNotice(kind: .offline, text: "Offline. Last observed \(observed).", offersRetry: true)
        case .reconnecting:
            return FreshnessNotice(kind: .reconnecting, text: "Reconnecting. Last observed \(observed).", offersRetry: false)
        case .mismatch:
            return FreshnessNotice(kind: .stale, text: "Version mismatch. Last observed \(observed).", offersRetry: false)
        case .live:
            if connection.freshness == .stale {
                return FreshnessNotice(kind: .stale, text: "May be out of date. Last observed \(observed).", offersRetry: true)
            }
            return nil
        }
    }
}
