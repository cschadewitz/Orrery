// What the Watch shows (#2480), decided here and only drawn by the views: the newest summary the
// phone sent, the rows of the last refresh, how old they are and why a refresh did not work.
// Pure and Foundation only, so it is tested on Linux.

import Foundation

public struct WatchBoard: Sendable, Hashable {
    /// Why the last refresh brought nothing new.
    public enum Trouble: Sendable, Hashable, CaseIterable {
        /// The iPhone is out of reach, or its app is not installed or did not answer.
        case phoneUnreachable
        case phoneLocked
        /// The iPhone answered, but could not read the daemon.
        case daemonUnreachable

        public var text: String {
            switch self {
            case .phoneUnreachable: "iPhone not reachable."
            case .phoneLocked: "Unlock your iPhone, then refresh."
            case .daemonUnreachable: "Your iPhone could not reach Orrery."
            }
        }
    }

    public private(set) var summary: WatchSummary?
    public private(set) var detail: WatchDetail?
    public private(set) var trouble: Trouble?
    /// When the read that supplied `detail` was made. A newer count does not make the rows newer.
    private var detailReadAt: Double = 0
    /// The refresh whose answer is awaited. Any other answer is too late and changes nothing.
    private var awaited: Int?
    private var refreshes = 0
    /// The phone said it has nothing to show after this refresh was asked for.
    private var accessEnded = false

    public var isRefreshing: Bool { awaited != nil }

    /// `summary` is what watchOS kept from an earlier launch, if anything.
    public init(summary: WatchSummary? = nil) {
        self.summary = summary
    }

    // MARK: What happened

    /// The phone sent a new summary by itself.
    public mutating func received(_ next: WatchSummary) {
        // Contexts and replies travel apart: one that was overtaken by a newer read says nothing.
        if let held = summary, held.state == .content, next.state == .content, next.readAt < held.readAt { return }
        // Rows belong to the count they came with.
        if next.state != .content || next.waiting != summary?.waiting { detail = nil }
        if next.state != .content { accessEnded = true }
        summary = next
    }

    /// Returns the refresh's number, which its answer has to name.
    public mutating func refreshStarted() -> Int {
        refreshes += 1
        awaited = refreshes
        accessEnded = false
        trouble = nil
        return refreshes
    }

    /// The phone's answer to refresh `number`, or nil when none came.
    public mutating func refreshEnded(_ number: Int, _ reply: WatchReply?) {
        guard number == awaited else { return }
        awaited = nil
        guard let reply else {
            trouble = .phoneUnreachable
            return
        }
        switch reply.outcome {
        case .read: trouble = nil
        case .notRead: trouble = .daemonUnreachable
        case .locked: trouble = .phoneLocked
        }
        guard let next = reply.summary else { return }
        // The phone may have read this before it lost access: the later word stands.
        if accessEnded, next.state == .content { return }
        if let held = summary, held.state == .content, next.state == .content, next.readAt < held.readAt {
            // A newer count came meanwhile. The rows still count as its rows only if it is the same.
            detail = next.waiting == held.waiting ? reply.detail : nil
        } else {
            summary = next
            detail = reply.detail
        }
        detailReadAt = next.readAt
    }

    /// The app left the front: rows are memory only and are not kept for the next look, and an
    /// answer still on its way may not bring them back.
    public mutating func leftFront() {
        detail = nil
        awaited = nil
    }

    // MARK: What to show

    public enum Content: Sendable, Hashable {
        /// No count, and why.
        case message(title: String, detail: String)
        /// The daemon's count of what waits.
        case waiting(Int)
    }

    public func content(now: Double) -> Content {
        guard let summary else {
            return .message(title: "Nothing read yet", detail: "Open Orrery on your iPhone, then refresh.")
        }
        switch summary.state {
        case .unpaired:
            return .message(title: "Not paired", detail: "Pair your iPhone from Orrery on your desktop.")
        case .denied:
            return .message(title: "Access unavailable", detail: "Review your iPhone's access in Orrery on your desktop.")
        case .wrongIdentity:
            return .message(title: "Wrong workspace", detail: "Review your iPhone's pairing in Orrery on your desktop.")
        case .versionMismatch:
            return .message(title: "Version mismatch", detail: "Update Orrery on your iPhone or your desktop.")
        case .unread:
            return .message(title: "Nothing to show", detail: "Your iPhone has no current read. Refresh to try again.")
        case .content:
            guard !Self.isExpired(summary.readAt, now: now) else {
                return .message(title: "Out of date", detail: "The last read is over 15 minutes old. Refresh to read again.")
            }
            guard let waiting = summary.waiting else {
                return .message(title: "No count", detail: "Your iPhone may not read what waits on you.")
            }
            return .waiting(waiting)
        }
    }

    /// The rows, while both the count and the read they came with may still be shown.
    public func rows(now: Double) -> WatchDetail? {
        guard let summary, summary.state == .content, !Self.isExpired(summary.readAt, now: now),
            !Self.isExpired(detailReadAt, now: now)
        else { return nil }
        return detail
    }

    /// How old the count is, or nil when nothing with an age is shown.
    public func age(now: Double) -> String? {
        guard let summary, summary.state == .content, !Self.isExpired(summary.readAt, now: now) else { return nil }
        return "Read \(Self.ago(summary.readAt, now: now))"
    }

    /// How old the rows are, when they come from an earlier read than the count above them.
    public func rowsAge(now: Double) -> String? {
        guard rows(now: now) != nil, let summary, detailReadAt < summary.readAt else { return nil }
        return "List read \(Self.ago(detailReadAt, now: now))"
    }

    private static func ago(_ readAt: Double, now: Double) -> String {
        let minutes = Int(max(0, now - readAt) / 60)
        return minutes == 0 ? "just now" : "\(minutes)\u{00A0}min ago"
    }

    /// A read from the future, past what two clocks may disagree by, has no known age: expired.
    private static func isExpired(_ readAt: Double, now: Double) -> Bool {
        let age = now - readAt
        return age > WatchLimits.maxAgeSeconds || age < -60
    }

    /// The words under a count.
    public static func waitingWords(_ count: Int) -> String {
        count == 0 ? "Nothing waiting" : "\(count) waiting"
    }

    public static let viewOnly = "View only. Use Orrery on your iPhone or desktop to act."
}
