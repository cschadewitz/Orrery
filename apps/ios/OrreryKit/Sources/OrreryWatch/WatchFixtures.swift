// The boards the Watch simulator tests open (`-orrery-watch <name>`), made of synthetic words and
// labelled as such on screen. No phone is needed to draw one.

import Foundation
import OrreryDesign

public enum WatchFixture: String, Sendable, CaseIterable {
    case waiting
    case clear
    case unpaired
    case expired
    case unreachable
    case locked

    /// The fixture a launch argument names, or nil for the live app.
    public static func named(in arguments: [String]) -> WatchFixture? {
        guard let flag = arguments.firstIndex(of: "-orrery-watch"), flag + 1 < arguments.count else { return nil }
        return WatchFixture(rawValue: arguments[flag + 1])
    }

    public func board(now: Double) -> WatchBoard {
        var board = WatchBoard()
        let read = WatchSummary(state: .content, waiting: 2, readAt: now - 120)
        func answer(_ reply: WatchReply?) {
            let refresh = board.refreshStarted()
            board.refreshEnded(refresh, reply)
        }
        switch self {
        case .waiting:
            answer(WatchReply(outcome: .read, summary: read, detail: Self.detail))
        case .clear:
            let none = WatchDetail(attention: [], attentionPartial: false, runs: Self.detail.runs, runsPartial: false)
            answer(
                WatchReply(outcome: .read, summary: WatchSummary(state: .content, waiting: 0, readAt: now), detail: none))
        case .unpaired:
            board.received(WatchSummary(state: .unpaired))
        case .expired:
            board.received(WatchSummary(state: .content, waiting: 2, readAt: now - 3600))
        case .unreachable:
            board.received(read)
            answer(nil)
        case .locked:
            board.received(read)
            answer(WatchReply(outcome: .locked, summary: nil))
        }
        return board
    }

    static let detail = WatchDetail(
        attention: [
            WatchAttentionRow(
                subject: "Review the synthetic migration plan", kind: "Gate, durable", runTitle: "Synthetic migration",
                opened: "Opened 2026-10-04 12:00 UTC"),
            WatchAttentionRow(
                subject: "Allow a synthetic command", kind: "Permission ask, live", runTitle: "Synthetic tests",
                opened: "Opened 2026-10-04 12:05 UTC"),
        ],
        attentionPartial: false,
        runs: [
            WatchRunRow(
                title: "Synthetic migration", workflow: "migrate", status: .waiting, updated: "Updated 2026-10-04 12:00 UTC"),
            WatchRunRow(title: "Synthetic tests", workflow: "test", status: .running, updated: "Updated 2026-10-04 12:05 UTC"),
            WatchRunRow(title: "Synthetic release", workflow: "release", status: .failed, updated: "Updated 2026-10-04 11:40 UTC"),
        ],
        runsPartial: true)
}
