// What the iPhone and the Watch say to each other over WatchConnectivity (#2480), and nothing
// else. Two shapes, because the system keeps one of them on disk:
//
// - `WatchSummary` travels as the application context, which watchOS stores until the next one
//   replaces it. So it holds a state, a count and a time: never a title, a summary, an id, a host.
// - `WatchReply` answers a refresh the Watch asked for. It may carry rows; the Watch keeps them in
//   memory only.
//
// The Watch can say one thing, `refresh`. There is no message for a command, so nothing on the
// wrist can reach one. Foundation only: both ends are tested on Linux.

import Foundation
import OrreryDesign

/// Whether the phone has something to show, or why it does not.
public enum WatchState: String, Sendable, Codable, CaseIterable {
    /// The phone read the daemon; `waiting` may hold its count.
    case content
    /// The phone is not paired, or its access ended.
    case unpaired
    /// The daemon refuses the phone this read.
    case denied
    /// The server answered as another workspace or enrollment.
    case wrongIdentity
    case versionMismatch
    /// The phone holds nothing it may show: it is offline, or no read has succeeded.
    case unread
}

/// The one thing kept on the Watch between launches.
public struct WatchSummary: Sendable, Hashable, Codable {
    public var state: WatchState
    /// The daemon's own count of what waits on a person, or nil when it was not read.
    public var waiting: Int?
    /// When the count was read, in seconds since 1970. Zero when there is nothing to age.
    public var readAt: Double

    public init(state: WatchState, waiting: Int? = nil, readAt: Double = 0) {
        self.state = state
        self.waiting = state == .content ? waiting : nil
        self.readAt = state == .content ? readAt : 0
    }
}

/// Something that waits on a person, as one row. No id: the Watch has nothing to do with one.
public struct WatchAttentionRow: Sendable, Hashable, Codable {
    public var subject: String
    public var kind: String
    public var runTitle: String?
    public var opened: String

    public init(subject: String, kind: String, runTitle: String?, opened: String) {
        self.subject = subject
        self.kind = kind
        self.runTitle = runTitle
        self.opened = opened
    }
}

public struct WatchRunRow: Sendable, Hashable, Codable {
    public var title: String
    public var workflow: String
    /// One of the eight run statuses, by its semantics name.
    public var status: String
    public var updated: String

    public init(title: String, workflow: String, status: OrreryRunStatus, updated: String) {
        self.title = title
        self.workflow = workflow
        self.status = status.rawValue
        self.updated = updated
    }

    public var design: OrreryRunStatus? { OrreryRunStatus(rawValue: status) }
}

/// The rows of one refresh. Memory only on the Watch.
public struct WatchDetail: Sendable, Hashable, Codable {
    public var attention: [WatchAttentionRow]
    /// More waits, or may, than the rows listed.
    public var attentionPartial: Bool
    public var runs: [WatchRunRow]
    public var runsPartial: Bool

    public init(attention: [WatchAttentionRow], attentionPartial: Bool, runs: [WatchRunRow], runsPartial: Bool) {
        self.attention = attention
        self.attentionPartial = attentionPartial
        self.runs = runs
        self.runsPartial = runsPartial
    }
}

/// How a refresh went on the phone.
public enum WatchOutcome: String, Sendable, Codable, CaseIterable {
    /// The phone read the daemon just now.
    case read
    /// The phone could not read the daemon. What it sent, if anything, is older.
    case notRead
    /// The phone is locked and cannot open its credential.
    case locked
}

public struct WatchReply: Sendable, Hashable, Codable {
    public var outcome: WatchOutcome
    /// Nil when the phone learnt nothing new (locked): the Watch keeps what it has.
    public var summary: WatchSummary?
    public var detail: WatchDetail?

    public init(outcome: WatchOutcome, summary: WatchSummary?, detail: WatchDetail? = nil) {
        self.outcome = outcome
        self.summary = summary
        self.detail = summary?.state == .content ? detail : nil
    }
}

public enum WatchLimits {
    /// Rows of each kind in one reply.
    public static let rows = 10
    /// Characters in any one text.
    public static let text = 240
    /// Bytes in any one message. WatchConnectivity refuses a message somewhat above this.
    public static let bytes = 48 * 1024
    /// How long a read may be shown, the phone's own cache limit (CachePolicy).
    public static let maxAgeSeconds: Double = 15 * 60

    /// `text` cut at its end, with an ellipsis, to what a message may carry.
    public static func clip(_ text: String) -> String {
        text.count <= self.text ? text : text.prefix(self.text - 1) + "\u{2026}"
    }
}

/// The dictionaries WatchConnectivity carries: JSON under one versioned key. A dictionary without
/// that key, an unknown state or anything out of bounds decodes to nil and is ignored.
public enum WatchCodec {
    static let summaryKey = "orrery.summary.v1"
    static let replyKey = "orrery.reply.v1"
    static let requestKey = "orrery.request.v1"
    static let refresh = "refresh"

    public static var refreshRequest: [String: Any] { [requestKey: refresh] }

    /// Whether `message` is the one request there is, and only that.
    public static func isRefresh(_ message: [String: Any]) -> Bool {
        message.count == 1 && message[requestKey] as? String == refresh
    }

    public static func encode(_ summary: WatchSummary) -> [String: Any] {
        (try? JSONEncoder().encode(summary)).map { [summaryKey: $0] } ?? [:]
    }

    public static func encode(_ reply: WatchReply) -> [String: Any] {
        guard let data = try? JSONEncoder().encode(reply) else { return [:] }
        if data.count <= WatchLimits.bytes { return [replyKey: data] }
        // Too large for one message: the count still arrives, the rows do not.
        let small = WatchReply(outcome: reply.outcome, summary: reply.summary)
        return (try? JSONEncoder().encode(small)).map { [replyKey: $0] } ?? [:]
    }

    public static func summary(_ context: [String: Any]) -> WatchSummary? {
        guard let summary: WatchSummary = decode(context[summaryKey]), isValid(summary) else { return nil }
        return summary
    }

    public static func reply(_ message: [String: Any]) -> WatchReply? {
        guard let reply: WatchReply = decode(message[replyKey]) else { return nil }
        if let summary = reply.summary, !isValid(summary) { return nil }
        if let detail = reply.detail {
            guard reply.summary?.state == .content, isValid(detail) else { return nil }
        }
        return reply
    }

    private static func decode<T: Decodable>(_ value: Any?) -> T? {
        guard let data = value as? Data, data.count <= WatchLimits.bytes else { return nil }
        return try? JSONDecoder().decode(T.self, from: data)
    }

    private static func isValid(_ summary: WatchSummary) -> Bool {
        guard summary.readAt.isFinite, summary.readAt >= 0, (summary.waiting ?? 0) >= 0 else { return false }
        return summary.state == .content || summary.waiting == nil
    }

    private static func isValid(_ detail: WatchDetail) -> Bool {
        guard detail.attention.count <= WatchLimits.rows, detail.runs.count <= WatchLimits.rows else { return false }
        let texts =
            detail.attention.flatMap { [$0.subject, $0.kind, $0.runTitle ?? "", $0.opened] }
            + detail.runs.flatMap { [$0.title, $0.workflow, $0.updated] }
        return texts.allSatisfy { $0.count <= WatchLimits.text } && detail.runs.allSatisfy { $0.design != nil }
    }
}
