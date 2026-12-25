// The session's state and the events that change it: what the phone holds, which reads are in
// flight under which generation, each run's sequence watermark, and what must be reread. The
// reducer that applies events is in SessionReducer.swift; nothing here performs I/O.

import OrreryWire

/// The verified enrollment a session belongs to. Packets for anyone else are never shown.
public struct Enrollment: Sendable, Hashable, Codable {
    public var workspaceId: String
    public var principalId: String
    public var enrollmentId: String

    public init(workspaceId: String, principalId: String, enrollmentId: String) {
        self.workspaceId = workspaceId
        self.principalId = principalId
        self.enrollmentId = enrollmentId
    }
}

/// Something the phone reads, and so something that can need reading again.
public enum ReadResource: Sendable, Hashable {
    case session
    /// Page one of the runs list.
    case runs
    /// The next page of the runs list, continuing the held cursor.
    case runsNextPage
    /// One run (`mobile.run`).
    case run(String)
    case attention
    case artifact(runId: String, artifactId: String)

    var isRunsFamily: Bool {
        switch self {
        case .runs, .runsNextPage, .run: true
        default: false
        }
    }

    var isArtifact: Bool {
        if case .artifact = self { return true }
        return false
    }

    /// Whether a read of `self` is overtaken by a need to read `other`.
    func overlaps(_ other: ReadResource) -> Bool {
        switch (self, other) {
        case (.runs, .runs), (.runs, .run), (.runsNextPage, .runs), (.runsNextPage, .run), (.run, .runs): true
        case (.run(let a), .run(let b)): a == b
        default: self == other
        }
    }
}

/// A read in flight: its ticket, the generation it was issued in and what it reads. A reply is
/// used only while its ticket is outstanding and only if it answers that resource.
public struct Ticket: Sendable, Hashable {
    public let id: String
    public let generation: Int
    public let resource: ReadResource
}

/// A snapshot as received: the value, the server's `asOf`, and the local monotonic receipt time.
public struct Held<Value: Sendable & Hashable>: Sendable, Hashable {
    public var value: Value
    public var asOf: String
    public var receivedAt: Double
}

/// Why the session stopped reading. Each needs something outside this session to clear.
public enum SessionBlock: Sendable, Hashable {
    /// A packet for another workspace, principal or enrollment. Needs enrollment review.
    case identityMismatch
    /// The credential was revoked. Needs pairing again.
    case revoked
    /// The daemon speaks another schema or protocol major. Needs an app or daemon update.
    case versionMismatch
}

/// The latest failed read, sanitized.
public enum SessionFailure: Sendable, Hashable {
    case read(ReadFailure)
    /// A reply this build refused to decode (`MALFORMED`), with the fixed reason.
    case refused(MobileRejectReason)

    public var retryable: Bool {
        switch self {
        case .read(let failure): failure.retryable
        case .refused: false
        }
    }
}

/// What a delivered reply was used for.
public enum DeliveryOutcome: Sendable, Hashable {
    case applied
    case dropped(DropReason)
}

public enum DropReason: Sendable, Hashable {
    /// Issued in an older generation.
    case staleGeneration
    /// No read is outstanding under this ticket: never issued, cancelled, or already answered.
    case unmatchedTicket
    /// A reply for another resource than its ticket asked for.
    case resourceMismatch
    /// The session is blocked and reads nothing.
    case blocked
    /// For another workspace, principal or enrollment.
    case identityMismatch
    /// From another daemon boot than the session has discovered.
    case bootMismatch
    /// Produced under another policy revision than the current session's, or while a new
    /// revision awaits rediscovery.
    case policyMismatch
    /// Not the artifact the phone asked for, or no artifact was asked for.
    case artifactMismatch
    /// The page no longer continues the one before it; page one must be read again.
    case restartRequired
}

/// What an invalidation hint did.
public enum InvalidationOutcome: Sendable, Hashable {
    /// Already covered by a snapshot: a duplicate or lower sequence for that run.
    case covered
    case reread(Set<ReadResource>)
    /// More hints than the buffer holds: everything is read again from scratch.
    case overflow
}

/// Collections a screen shows freshness for.
public enum SessionCollection: Sendable, Hashable, CaseIterable {
    case session, runs, attention, artifact
}

/// Surfaces a session may advertise. A capability name not listed here enables nothing.
public enum Surface: String, Sendable, Hashable, CaseIterable {
    case runs, attention, artifact, watch
}

/// What a list screen shows.
public enum ListPresence: Sendable, Hashable {
    /// Nothing held: loading, or "No saved data" when offline. Never an empty success.
    case noData
    /// A successful read that found nothing in scope.
    case empty
    case rows(Int)
}

/// The notice a nested collection carries, independent of the outer page.
public enum DetailNotice: Sendable, Hashable {
    /// Some rows are shown and more exist: "Step list incomplete".
    case incomplete
    /// The collection was not projected: "Steps not included", never "No steps".
    case notIncluded
}

extension MobileCompleteness {
    public var notice: DetailNotice? {
        switch self {
        case .complete: nil
        case .truncated: .incomplete
        case .omitted: .notIncluded
        }
    }
}

/// One input to the reducer.
public enum SessionEvent: Sendable {
    /// A read is issued under the current generation.
    case beginRead(ticket: String, resource: ReadResource)
    /// A reply to a read issued under `generation` with `ticket`.
    case deliver(ticket: String, generation: Int, Delivery)
    /// A `mobile.invalidated` notification that decoded.
    case invalidated(MobileInvalidatedParams)
    /// A `mobile.invalidated` notification that did not decode: reread everything.
    case invalidationRefused
    /// Hints that arrived together, faster than they could be applied one by one.
    case invalidationBurst([MobileInvalidatedParams])
    case connection(ConnectionStatus)
    /// The person opened an artifact; only a packet bound to it may be shown.
    case openArtifact(runId: String, artifactId: String)
    case closeArtifact
    /// The person opened a run: its files are named only by a read of that one run (#2548).
    case openRun(runId: String)
    case background
    case foreground
    /// Monotonic time passes.
    case advance(seconds: Double)
    /// A tapped push. Untrusted: it can only cause an authenticated attention read.
    case notificationHint(route: String)
}

/// A reply to a read.
public enum Delivery: Sendable {
    case packet(AnyMobilePacket)
    case refused(MobileRefusal)
    case failure(ReadFailure)
}

/// Everything the phone holds for one enrollment.
public struct SessionState: Sendable, Hashable {
    public let enrollment: Enrollment
    public let policy: CachePolicy

    public internal(set) var generation = 1
    /// Monotonic seconds since the session began.
    public internal(set) var now: Double = 0
    public internal(set) var outstanding: [String: Ticket] = [:]
    public internal(set) var block: SessionBlock?
    public internal(set) var lastFailure: SessionFailure?
    public internal(set) var connection: ConnectionStatus?

    /// The daemon boot and policy the session has discovered.
    public internal(set) var instanceId: String?
    public internal(set) var policyRevision: String?
    /// A policy revision a verified reply showed before the session was read again. Protected
    /// data was purged when it was first seen; nothing protected is held until a session
    /// confirms it.
    public internal(set) var pendingPolicyRevision: String?

    public internal(set) var session: Held<MobileSessionData>?
    public internal(set) var runs: Held<MobileRunsData>?
    public internal(set) var attention: Held<MobileAttentionData>?
    /// Memory only, dropped on background.
    public internal(set) var artifact: Held<MobileArtifactData>?
    public internal(set) var openArtifact: ReadResource?
    /// The run opened last, while the held list has it.
    public internal(set) var openRun: String?

    /// Each run's highest `observedSeq` from a snapshot. Never compared across runs.
    public internal(set) var watermarks: [String: Int] = [:]
    /// Each run's highest hinted `seq` that no snapshot has covered yet.
    public internal(set) var hinted: [String: Int] = [:]
    public internal(set) var needsRead: Set<ReadResource> = []

    public internal(set) var lastOutcome: DeliveryOutcome?
    public internal(set) var lastInvalidation: InvalidationOutcome?

    public init(enrollment: Enrollment, policy: CachePolicy = .standard) {
        self.enrollment = enrollment
        self.policy = policy
    }

    /// A view-only build never offers an action, whatever the session's `mode` says.
    public var canMutate: Bool { false }

    public var canBeginRead: Bool { block == nil }

    /// Capabilities this build knows, from the session. Unknown names grant nothing.
    public var availableSurfaces: Set<Surface> {
        Set(session?.value.capabilities.compactMap(Surface.init(rawValue:)) ?? [])
    }

    /// Whether a Retry control makes sense: not blocked, and the last failure or the transport
    /// says a later read may succeed.
    public var retryAvailable: Bool {
        guard block == nil else { return false }
        if let lastFailure { return lastFailure.retryable }
        switch connection?.state {
        case .disconnected?, .reconnecting?: return true
        default: return false
        }
    }

    public func freshness(of collection: SessionCollection) -> Freshness {
        let receivedAt: Double?
        let pending: Bool
        switch collection {
        case .session:
            receivedAt = session?.receivedAt
            pending = needsRead.contains(.session)
        case .runs:
            receivedAt = runs?.receivedAt
            pending = needsRead.contains { $0.isRunsFamily }
        case .attention:
            receivedAt = attention?.receivedAt
            pending = needsRead.contains(.attention)
        case .artifact:
            receivedAt = artifact?.receivedAt
            pending = needsRead.contains { $0.isArtifact }
        }
        guard let receivedAt else { return .none }
        if pending || block != nil { return .stale }
        if let state = connection?.state, state != .live { return .stale }
        if now - receivedAt > policy.staleAfterSeconds { return .stale }
        return .fresh
    }

    public var runsPresence: ListPresence {
        guard let runs else { return .noData }
        return runs.value.items.isEmpty ? .empty : .rows(runs.value.items.count)
    }

    public var attentionPresence: ListPresence {
        guard let attention else { return .noData }
        return attention.value.items.isEmpty ? .empty : .rows(attention.value.items.count)
    }
}
