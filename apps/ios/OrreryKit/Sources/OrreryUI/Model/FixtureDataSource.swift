// The screens' data source for previews, simulator tests and snapshots: the shared fixtures in
// packages/protocol/fixtures/mobile-v1/, decoded through the same strict decoder a live reply
// goes through. Every snapshot it makes is marked synthetic.

import Foundation
import OrrerySession
import OrreryWire

/// The connection conditions `local.json` describes, by fixture id.
public enum FixtureConnection: String, Sendable, CaseIterable {
    case connected
    case offline
    case reconnecting
    case offlineEmpty = "offline-empty"
    case revoked
    case unavailable
}

public enum FixtureDataSourceError: Error, Equatable {
    case refused(String, MobileRejectReason)
    case missing(String)
    case wrongIdentity(String)
    case shape(String)
}

public struct FixtureDataSource: Sendable {
    public let session: MobilePacket<MobileSessionData>
    public let runs: MobilePacket<MobileRunsData>
    public private(set) var attention: MobilePacket<MobileAttentionData>
    public let artifacts: [String: MobilePacket<MobileArtifactData>]
    private let local: [String: LocalFixture]

    /// The enrollment the fixtures were produced for, read off the session packet.
    public var enrollment: Enrollment {
        Enrollment(
            workspaceId: session.context.workspaceId, principalId: session.context.principalId,
            enrollmentId: session.context.enrollmentId)
    }

    /// Reads `packets.json` and `local.json` from `directory`.
    public init(directory: URL) throws {
        try self.init(
            packets: try Data(contentsOf: directory.appendingPathComponent("packets.json")),
            local: try Data(contentsOf: directory.appendingPathComponent("local.json")))
    }

    /// Decodes the bytes of `packets.json` and `local.json`. Each packet goes through
    /// `MobileWire.parsePacket`, and every packet must carry the session's identity.
    public init(packets: Data, local: Data) throws {
        guard case .success(.object(let members)) = MobileWire.decodeJSON(packets) else {
            throw FixtureDataSourceError.shape("packets")
        }
        var session: MobilePacket<MobileSessionData>?
        var runs: MobilePacket<MobileRunsData>?
        var attention: MobilePacket<MobileAttentionData>?
        var artifacts: [String: MobilePacket<MobileArtifactData>] = [:]
        var contexts: [(String, MobileContext)] = []
        for member in members {
            switch MobileWire.parsePacket(member.value) {
            case .failure(let refusal):
                throw FixtureDataSourceError.refused(member.key, refusal.reason)
            case .success(let packet):
                contexts.append((member.key, packet.context))
                switch packet {
                case .session(let p): session = p
                case .runs(let p): runs = p
                case .attention(let p): attention = p
                case .artifact(let p): artifacts[p.data.artifactId] = p
                }
            }
        }
        guard let session else { throw FixtureDataSourceError.missing("session") }
        guard let runs else { throw FixtureDataSourceError.missing("runs") }
        guard let attention else { throw FixtureDataSourceError.missing("attention") }
        for (id, context) in contexts {
            let same =
                context.workspaceId == session.context.workspaceId
                && context.principalId == session.context.principalId
                && context.enrollmentId == session.context.enrollmentId
            if !same { throw FixtureDataSourceError.wrongIdentity(id) }
        }
        self.session = session
        self.runs = runs
        self.attention = attention
        self.artifacts = artifacts
        self.local = try LocalFixture.parse(local)
    }

    /// These fixtures with Attention replaced by `phone-gates.json`'s `attention` packet (protocol
    /// 2.172): a phone gate first, then the other items. It goes through the same strict decoder
    /// and must carry the session's identity.
    public func withPhoneGates(_ data: Data) throws -> FixtureDataSource {
        guard case .success(let value) = MobileWire.decodeJSON(data), let packet = value[member: "attention"] else {
            throw FixtureDataSourceError.shape("phone-gates")
        }
        guard case .success(let parsed) = MobileWire.parsePacket(packet) else {
            throw FixtureDataSourceError.shape("phone-gates.attention")
        }
        guard case .attention(let attention) = parsed else { throw FixtureDataSourceError.shape("phone-gates.attention") }
        let same =
            attention.context.workspaceId == session.context.workspaceId
            && attention.context.principalId == session.context.principalId
            && attention.context.enrollmentId == session.context.enrollmentId
        guard same else { throw FixtureDataSourceError.wrongIdentity("phone-gates.attention") }
        var copy = self
        copy.attention = attention
        return copy
    }

    /// The snapshot a phone would hold under `connection`, with the packets it would still show.
    /// With `commands` `.on`, the session is the fixture's with the owner's `commands` policy and
    /// the `commands` capability (schema minor 1), as `cases.json` `commands-session` has it.
    public func snapshot(_ connection: FixtureConnection = .connected, commands: FixtureCommands? = nil) -> CompanionSnapshot {
        var shown = session
        if commands == .on {
            shown.data.policy = MobileSessionPolicy(mode: "commands")
            if !shown.data.capabilities.contains(MobileContract.commandsCapability) {
                shown.data.capabilities.append(MobileContract.commandsCapability)
            }
        }
        var snapshot = CompanionSnapshot(
            session: shown, runs: runs, attention: attention, artifacts: artifacts, isSynthetic: true)
        switch local[connection.rawValue] {
        case .connection(let status)?:
            snapshot.connection = status
            if status.freshness == Freshness.none {
                // Offline with no eligible cache: nothing was saved, so nothing is shown.
                snapshot.session = nil
                snapshot.runs = nil
                snapshot.attention = nil
                snapshot.artifacts = [:]
            }
        case .failure(let failure)?:
            snapshot.failure = failure
            if !failure.retryable {
                // Revoked or denied: protected content and cached pages are removed.
                snapshot.session = nil
                snapshot.runs = nil
                snapshot.attention = nil
                snapshot.artifacts = [:]
            }
        case nil:
            break
        }
        return snapshot
    }
}

/// One entry of local.json.
enum LocalFixture: Sendable {
    case connection(ConnectionStatus)
    case failure(ReadFailure)

    static func parse(_ data: Data) throws -> [String: LocalFixture] {
        guard case .success(.object(let members)) = MobileWire.decodeJSON(data) else {
            throw FixtureDataSourceError.shape("local")
        }
        var out: [String: LocalFixture] = [:]
        for member in members {
            guard case .string(let kind)? = member.value[member: "kind"], let body = member.value[member: "data"] else {
                throw FixtureDataSourceError.shape(member.key)
            }
            switch kind {
            case "connection":
                guard case .string(let state)? = body[member: "state"], let state = ConnectionState(rawValue: state),
                    case .string(let freshness)? = body[member: "freshness"], let freshness = Freshness(rawValue: freshness),
                    case .string(let reason)? = body[member: "reason"], let reason = ConnectionReason(rawValue: reason)
                else { throw FixtureDataSourceError.shape(member.key) }
                var lastSuccessAt: String?
                if case .string(let at)? = body[member: "lastSuccessAt"] { lastSuccessAt = at }
                out[member.key] = .connection(
                    ConnectionStatus(state: state, freshness: freshness, lastSuccessAt: lastSuccessAt, reason: reason))
            case "error":
                guard case .string(let code)? = body[member: "code"], let code = ReadFailureCode(rawValue: code),
                    case .bool(let retryable)? = body[member: "retryable"]
                else { throw FixtureDataSourceError.shape(member.key) }
                out[member.key] = .failure(ReadFailure(code: code, retryable: retryable))
            default:
                throw FixtureDataSourceError.shape(member.key)
            }
        }
        return out
    }
}
