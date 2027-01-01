// The Codable models of the mobile read contract, one for each schema in
// packages/protocol/src/mobile.ts and with the same field names. Values off the wire must come
// through `MobileWire`, which enforces the contract; `Codable` is for the phone's own storage.

import Foundation

/// The eight statuses a run or step may carry (`DISPLAY_STATUSES`), never a ninth.
public enum MobileDisplayStatus: String, Sendable, Codable, CaseIterable {
    case running, waiting, succeeded, failed, cancelled, blocked, held, stale
}

/// How much of a bounded collection a packet holds. Never inferred from a row count.
public enum MobileCompleteness: String, Sendable, Codable, CaseIterable {
    case complete, truncated, omitted
}

/// The packet kinds this build reads.
public enum MobilePacketKind: String, Sendable, Codable, CaseIterable {
    case session, runs, attention, artifact
}

public struct MobileVersion: Sendable, Hashable, Codable {
    public var major: Int
    public var minor: Int

    public init(major: Int, minor: Int) {
        self.major = major
        self.minor = minor
    }
}

/// Who a packet was produced for. The phone compares it with its enrollment before rendering.
public struct MobileContext: Sendable, Hashable, Codable {
    public var workspaceId: String
    /// The daemon boot. A change resets cursors and live asks.
    public var instanceId: String
    public var principalId: String
    public var enrollmentId: String
    public var policyRevision: String

    public init(workspaceId: String, instanceId: String, principalId: String, enrollmentId: String, policyRevision: String) {
        self.workspaceId = workspaceId
        self.instanceId = instanceId
        self.principalId = principalId
        self.enrollmentId = enrollmentId
        self.policyRevision = policyRevision
    }
}

// MARK: - session

/// The only mode of schema major 1. Commands never change it: they are said by the session's
/// `policy` and the `commands` capability (schema minor 1).
public enum MobileSessionMode: String, Sendable, Codable, CaseIterable {
    case readOnly = "read-only"
}

public enum MobileRunVisibility: String, Sendable, Codable, CaseIterable {
    case owned, all
}

/// `"*"` or a list of workflow ids.
public enum MobileWorkflowScope: Sendable, Hashable, Codable {
    case all
    case only([String])

    public init(from decoder: any Decoder) throws {
        let container = try decoder.singleValueContainer()
        if let star = try? container.decode(String.self), star == "*" {
            self = .all
        } else {
            self = .only(try container.decode([String].self))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .all: try container.encode("*")
        case .only(let ids): try container.encode(ids)
        }
    }
}

public struct MobileVisibility: Sendable, Hashable, Codable {
    public var runs: MobileRunVisibility
    public var workflows: MobileWorkflowScope
}

/// The enrollment's policy as its owner set it (schema minor 1, protocol 2.124).
public struct MobileSessionPolicy: Sendable, Hashable, Codable {
    /// An open name: `read-only` or `commands` today. One this build does not know enables
    /// nothing, and commands are offered only when the session also lists `commands`.
    public var mode: String

    public init(mode: String) {
        self.mode = mode
    }
}

public struct MobileSessionLimits: Sendable, Hashable, Codable {
    public var pageSize: Int
    public var maxPageSize: Int
    public var textBytes: Int
    public var packetBytes: Int
}

public struct MobileSessionData: Sendable, Hashable, Codable {
    public var `protocol`: MobileVersion
    /// Always `read-only` in schema major 1.
    public var mode: MobileSessionMode
    /// Absent from a schema minor 0 session; encoded only when present.
    public var policy: MobileSessionPolicy?
    public var visibility: MobileVisibility
    /// Open names. One this build does not know enables nothing.
    public var capabilities: [String]
    public var credentialExpiresAt: String
    public var limits: MobileSessionLimits
}

// MARK: - runs

public struct MobileStep: Sendable, Hashable, Codable {
    public var stepRunId: String
    public var nodeId: String
    public var status: MobileDisplayStatus
    public var updatedAt: String
}

public struct MobileArtifactReference: Sendable, Hashable, Codable {
    public var artifactId: String
    public var stepRunId: String
    public var mediaType: String
    public var revision: String
}

public struct MobileDetailCompleteness: Sendable, Hashable, Codable {
    public var steps: MobileCompleteness
    public var artifacts: MobileCompleteness
}

public struct MobileRun: Sendable, Hashable, Codable {
    public var runId: String
    public var workflowId: String
    public var status: MobileDisplayStatus
    /// The public projection of the run's title, never a launch variable or a prompt.
    public var title: String
    public var updatedAt: String
    /// This run's own event position. Never compared with another run's.
    public var observedSeq: Int
    public var steps: [MobileStep]
    public var artifacts: [MobileArtifactReference]
    public var detailCompleteness: MobileDetailCompleteness
    /// What its steps made, in `mobile.run` of a daemon that names files (protocol 2.198).
    public var files: MobileFiles?
}

public struct MobileRunsData: Sendable, Hashable, Codable {
    public var items: [MobileRun]
    public var nextCursor: String?
    /// About the page of runs only; each run says how complete its own detail is.
    public var truncated: Bool
    /// The page no longer continues the one before it: drop the cursors and read page one.
    public var restartRequired: Bool

    private enum CodingKeys: String, CodingKey { case items, nextCursor, truncated, restartRequired }

    public init(items: [MobileRun], nextCursor: String?, truncated: Bool, restartRequired: Bool) {
        self.items = items
        self.nextCursor = nextCursor
        self.truncated = truncated
        self.restartRequired = restartRequired
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(items, forKey: .items)
        try container.encode(nextCursor, forKey: .nextCursor)  // `null` at the end, never absent
        try container.encode(truncated, forKey: .truncated)
        try container.encode(restartRequired, forKey: .restartRequired)
    }
}

// MARK: - attention

/// The attention sources this build renders in full. Any other value renders generically.
public enum MobileAttentionSource: String, Sendable, Codable, CaseIterable {
    case gate, permission, failure
}

public enum MobileAttentionLifetime: String, Sendable, Codable, CaseIterable {
    case durable, live
}

public enum MobileAttentionState: String, Sendable, Codable, CaseIterable {
    case pending, answered, expired
}

public enum MobileAttentionOwner: String, Sendable, Codable, CaseIterable {
    case available, unavailable, unknown
}

public struct MobileEvidence: Sendable, Hashable, Codable {
    public var completeness: MobileCompleteness
    public var artifactIds: [String]
}

public struct MobileAttentionItem: Sendable, Hashable, Codable {
    public var source: MobileAttentionSource
    public var runId: String
    public var stepRunId: String?
    /// A human-input id, not a Request id.
    public var requestId: String?
    public var lifetime: MobileAttentionLifetime
    public var state: MobileAttentionState
    public var summary: String
    public var openedAt: String
    public var owner: MobileAttentionOwner
    public var evidence: MobileEvidence
    /// A gate's evidence, or what an asking step made so far, as files (protocol 2.198).
    public var files: MobileFiles?
    /// A gate this phone may answer (protocol 2.172). Absent: it is answered on the desktop.
    public var phoneGate: MobilePhoneGate?
}

/// `MobilePhoneGateSchema` (protocol 2.172): a gate its workflow marked `phone: continue-or-stop`,
/// verified by the daemon from the graph the run pinned. Ids and the step's own id only: never the
/// question or a label. The phone words it itself (``question``, ``continueWords``, ``stopWords``).
public struct MobilePhoneGate: Sendable, Hashable, Codable {
    /// An open name. Only ``continueOrStop`` is answered from this phone; any other shape is
    /// answered on the desktop.
    public var shape: String
    /// The run's root workflow id.
    public var workflowId: String
    /// The gate node's id, as its author wrote it: at most 80 code points.
    public var stepName: String
    public var continueOptionId: String
    public var stopOptionId: String

    public init(shape: String, workflowId: String, stepName: String, continueOptionId: String, stopOptionId: String) {
        self.shape = shape
        self.workflowId = workflowId
        self.stepName = stepName
        self.continueOptionId = continueOptionId
        self.stopOptionId = stopOptionId
    }

    /// `MOBILE_PHONE_GATE_SHAPES`: the one shape this build answers.
    public static let continueOrStop = "continue-or-stop"
    /// `MOBILE_PHONE_GATE_WORDS`.
    public static let continueWords = "Continue"
    public static let stopWords = "Stop the run"

    /// Whether this build knows the shape, so it may offer the two answers.
    public var isContinueOrStop: Bool { sameScalars(shape, Self.continueOrStop) }

    /// "Let <workflow> continue past <step>?": Orrery's words, filled with two ids.
    public var question: String { "Let \(workflowId) continue past \(stepName)?" }

    /// One of the two answers.
    public enum Answer: Sendable, Hashable { case proceed, stop }

    /// Which answer an option id names, compared scalar by scalar as the daemon compares ids.
    public func answer(for optionId: String?) -> Answer? {
        guard let optionId else { return nil }
        if sameScalars(optionId, continueOptionId) { return .proceed }
        if sameScalars(optionId, stopOptionId) { return .stop }
        return nil
    }
}

/// What is kept of an item whose `source` this build does not know: enough to place a row that
/// says whether something is waiting on the desktop (or was answered, or expired), and nothing
/// whose meaning that source defines. `lifetime` and `state` are common to every source.
public struct MobileGenericAttentionItem: Sendable, Hashable, Codable {
    public var source: String
    public var runId: String
    public var lifetime: MobileAttentionLifetime
    public var state: MobileAttentionState
    public var openedAt: String

    public init(
        source: String, runId: String, lifetime: MobileAttentionLifetime, state: MobileAttentionState, openedAt: String
    ) {
        self.source = source
        self.runId = runId
        self.lifetime = lifetime
        self.state = state
        self.openedAt = openedAt
    }
}

/// One attention row: an item this build renders, or a generic open-on-desktop row.
public enum MobileAttentionRow: Sendable, Hashable, Codable {
    case known(MobileAttentionItem)
    case generic(MobileGenericAttentionItem)

    public var runId: String {
        switch self {
        case .known(let item): item.runId
        case .generic(let item): item.runId
        }
    }

    public var openedAt: String {
        switch self {
        case .known(let item): item.openedAt
        case .generic(let item): item.openedAt
        }
    }

    public var lifetime: MobileAttentionLifetime {
        switch self {
        case .known(let item): item.lifetime
        case .generic(let item): item.lifetime
        }
    }

    public var state: MobileAttentionState {
        switch self {
        case .known(let item): item.state
        case .generic(let item): item.state
        }
    }

    public var known: MobileAttentionItem? {
        if case .known(let item) = self { return item }
        return nil
    }

    public init(from decoder: any Decoder) throws {
        if let item = try? MobileAttentionItem(from: decoder) {
            self = .known(item)
        } else {
            self = .generic(try MobileGenericAttentionItem(from: decoder))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        switch self {
        case .known(let item): try item.encode(to: encoder)
        case .generic(let item): try item.encode(to: encoder)
        }
    }
}

public struct MobileAttentionData: Sendable, Hashable, Codable {
    public var items: [MobileAttentionRow]
    /// The daemon's one count of what waits on a person. Never tallied from `items`.
    public var waiting: Int
    public var nextCursor: String?
    public var truncated: Bool

    private enum CodingKeys: String, CodingKey { case items, waiting, nextCursor, truncated }

    public init(items: [MobileAttentionRow], waiting: Int, nextCursor: String?, truncated: Bool) {
        self.items = items
        self.waiting = waiting
        self.nextCursor = nextCursor
        self.truncated = truncated
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.container(keyedBy: CodingKeys.self)
        try container.encode(items, forKey: .items)
        try container.encode(waiting, forKey: .waiting)
        try container.encode(nextCursor, forKey: .nextCursor)
        try container.encode(truncated, forKey: .truncated)
    }
}

// MARK: - artifact

public enum MobileArtifactState: String, Sendable, Codable, CaseIterable {
    case available, redacted, missing, binary, tooLarge
}

public struct MobileArtifactData: Sendable, Hashable, Codable {
    public var runId: String
    public var stepRunId: String
    public var artifactId: String
    public var revision: String
    public var mediaType: String
    public var state: MobileArtifactState
    /// Inert text. Markup and links in it are shown as written, never rendered or followed.
    public var text: String?
    public var truncated: Bool
}

// MARK: - packets

/// One packet: the envelope every `mobile.*` read answers with.
public struct MobilePacket<Payload: Sendable & Hashable & Codable>: Sendable, Hashable, Codable {
    public var schema: MobileVersion
    public var kind: MobilePacketKind
    public var context: MobileContext
    /// UTC, for presentation only.
    public var asOf: String
    /// Opaque: compare for equality, never order.
    public var revision: String
    public var data: Payload

    /// A packet the phone already holds, rebuilt for display (for example from its summary
    /// cache). Never a substitute for ``MobileWire/parsePacket(_:expecting:)`` on a reply.
    public init(schema: MobileVersion, kind: MobilePacketKind, context: MobileContext, asOf: String, revision: String, data: Payload) {
        self.schema = schema
        self.kind = kind
        self.context = context
        self.asOf = asOf
        self.revision = revision
        self.data = data
    }
}

/// A decoded packet of any kind.
public enum AnyMobilePacket: Sendable, Hashable, Codable {
    case session(MobilePacket<MobileSessionData>)
    case runs(MobilePacket<MobileRunsData>)
    case attention(MobilePacket<MobileAttentionData>)
    case artifact(MobilePacket<MobileArtifactData>)

    public var kind: MobilePacketKind {
        switch self {
        case .session: .session
        case .runs: .runs
        case .attention: .attention
        case .artifact: .artifact
        }
    }

    public var context: MobileContext {
        switch self {
        case .session(let packet): packet.context
        case .runs(let packet): packet.context
        case .attention(let packet): packet.context
        case .artifact(let packet): packet.context
        }
    }

    public var asOf: String {
        switch self {
        case .session(let packet): packet.asOf
        case .runs(let packet): packet.asOf
        case .attention(let packet): packet.asOf
        case .artifact(let packet): packet.asOf
        }
    }

    public var revision: String {
        switch self {
        case .session(let packet): packet.revision
        case .runs(let packet): packet.revision
        case .attention(let packet): packet.revision
        case .artifact(let packet): packet.revision
        }
    }

    public init(from decoder: any Decoder) throws {
        let kind = try decoder.container(keyedBy: KindKey.self).decode(MobilePacketKind.self, forKey: .kind)
        switch kind {
        case .session: self = .session(try MobilePacket(from: decoder))
        case .runs: self = .runs(try MobilePacket(from: decoder))
        case .attention: self = .attention(try MobilePacket(from: decoder))
        case .artifact: self = .artifact(try MobilePacket(from: decoder))
        }
    }

    public func encode(to encoder: any Encoder) throws {
        switch self {
        case .session(let packet): try packet.encode(to: encoder)
        case .runs(let packet): try packet.encode(to: encoder)
        case .attention(let packet): try packet.encode(to: encoder)
        case .artifact(let packet): try packet.encode(to: encoder)
        }
    }

    private enum KindKey: String, CodingKey { case kind }
}

// MARK: - mobile.invalidated

public enum MobileInvalidatedCollection: String, Sendable, Codable, CaseIterable {
    case runs, attention, session
}

/// `mobile.invalidated`: reread `collection`, or one run of it. `seq` is that run's source event
/// position, not a projection revision and not a cursor across runs, so it comes only with a
/// `runId`. A `runId` narrows `runs` or `attention` only; `session` is reread whole.
public struct MobileInvalidatedParams: Sendable, Hashable, Codable {
    public var collection: MobileInvalidatedCollection
    public var runId: String?
    public var seq: Int?
    /// A sanitized word for logs and tests. Never shown.
    public var reason: String

    public init(collection: MobileInvalidatedCollection, runId: String? = nil, seq: Int? = nil, reason: String) {
        self.collection = collection
        self.runId = runId
        self.seq = seq
        self.reason = reason
    }
}
