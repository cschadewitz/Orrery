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
    public private(set) var isRefreshing = false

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
        summary = next
    }

    public mutating func refreshStarted() {
        isRefreshing = true
        trouble = nil
    }

    /// The phone's answer, or nil when none came.
    public mutating func refreshEnded(_ reply: WatchReply?) {
        isRefreshing = false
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
        // A reply is the phone's whole current view, so it replaces rather than merges.
        summary = next
        detail = reply.detail
    }

    /// The app left the front: rows are memory only and are not kept for the next look.
    public mutating func leftFront() {
        detail = nil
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
            guard !isExpired(now: now) else {
                return .message(title: "Out of date", detail: "The last read is over 15 minutes old. Refresh to read again.")
            }
            guard let waiting = summary.waiting else {
                return .message(title: "No count", detail: "Your iPhone may not read what waits on you.")
            }
            return .waiting(waiting)
        }
    }

    /// The rows, while the read they came with may still be shown.
    public func rows(now: Double) -> WatchDetail? {
        guard summary?.state == .content, !isExpired(now: now) else { return nil }
        return detail
    }

    /// How old the read is, or nil when nothing with an age is shown.
    public func age(now: Double) -> String? {
        guard let summary, summary.state == .content, !isExpired(now: now) else { return nil }
        let minutes = Int(max(0, now - summary.readAt) / 60)
        return minutes == 0 ? "Read just now" : "Read \(minutes)\u{00A0}min ago"
    }

    /// A read from the future, past what two clocks may disagree by, has no known age: expired.
    private func isExpired(now: Double) -> Bool {
        guard let summary else { return true }
        let age = now - summary.readAt
        return age > WatchLimits.maxAgeSeconds || age < -60
    }

    /// The words under a count.
    public static func waitingWords(_ count: Int) -> String {
        count == 0 ? "Nothing waiting" : "\(count) waiting"
    }

    public static let viewOnly = "View only. Use Orrery on your iPhone or desktop to act."
}
