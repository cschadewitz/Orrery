// The phone's end of the Watch link (#2480): what a snapshot becomes for the wrist. It decides
// nothing about access: a snapshot that may not be shown on the phone is not shown on the Watch.
// Foundation only; the WatchConnectivity bridge is in the app shell (App/WatchBridge.swift).

import Foundation
import OrreryWatch
import OrreryWire

public struct WatchFeed: Sendable {
    /// The attention read last sent and when, so sending it again does not make it look newer.
    private var attentionAsOf: String?
    private var readAt: Double = 0
    /// Content went out in this process, so losing it has to be said.
    private var sentContent = false

    public init() {}

    /// The summary for `snapshot`, or nil while the first read of a launch is still on its way.
    public mutating func summary(_ snapshot: CompanionSnapshot, now: Double) -> WatchSummary? {
        switch snapshot.availability {
        case .loading:
            // Nothing held. After content that is a purge (a new policy): take the count back.
            guard sentContent else { return nil }
            return end(.unread)
        case .blocked(let notice):
            return end(Self.state(notice))
        case .content:
            guard let attention = snapshot.attention else { return end(.content, now: now) }
            if attention.asOf != attentionAsOf {
                attentionAsOf = attention.asOf
                // The server's time when it is earlier, so a cached read keeps its age; never
                // later than now, so a server clock that runs ahead cannot make a read look newer.
                let server = Timestamps.parse(attention.asOf)?.timeIntervalSince1970 ?? 0
                readAt = max(0, min(now, server))
            }
            sentContent = true
            return WatchSummary(state: .content, waiting: max(0, attention.data.waiting), readAt: readAt)
        }
    }

    /// The phone has no enrollment any more, or none yet.
    public mutating func unpaired() -> WatchSummary { end(.unpaired) }

    /// The answer to a refresh, from the snapshot the read left.
    public mutating func reply(_ snapshot: CompanionSnapshot, now: Double, timeZone: TimeZone = .current) -> WatchReply {
        let summary = summary(snapshot, now: now) ?? WatchSummary(state: .unread)
        var outcome = WatchOutcome.notRead
        if case .content(nil) = snapshot.availability { outcome = .read }
        // A refusal is an answer: the state says which, and trying again would say the same.
        if case .blocked(let notice) = snapshot.availability, !notice.offersRetry { outcome = .read }
        return WatchReply(outcome: outcome, summary: summary, detail: Self.detail(snapshot, timeZone: timeZone))
    }

    private mutating func end(_ state: WatchState, now: Double = 0) -> WatchSummary {
        attentionAsOf = nil
        readAt = 0
        sentContent = state == .content
        return WatchSummary(state: state, waiting: nil, readAt: now)
    }

    static func state(_ notice: BlockedNotice) -> WatchState {
        switch notice {
        case .revoked: .unpaired
        case .denied: .denied
        case .identityMismatch: .wrongIdentity
        case .versionMismatch: .versionMismatch
        case .offlineEmpty, .readFailed: .unread
        }
    }

    /// Up to ten rows of each kind, in the phone's own words and order. Only what still waits is
    /// listed: an answered or expired item is not something to be told about on the wrist.
    static func detail(_ snapshot: CompanionSnapshot, timeZone: TimeZone) -> WatchDetail? {
        guard case .content = snapshot.availability else { return nil }
        let items = snapshot.attention?.data.items ?? []
        let pending = items.enumerated().filter { $0.element.state == .pending }
        let attention = pending.prefix(WatchLimits.rows).map { index, item in
            let row = AttentionRowModel(row: item, index: index, snapshot: snapshot, timeZone: timeZone)
            return WatchAttentionRow(
                subject: WatchLimits.clip(row.subject), kind: WatchLimits.clip(row.kind),
                runTitle: row.runTitle.map(WatchLimits.clip), opened: WatchLimits.clip(row.opened))
        }
        let runs = snapshot.runs?.data.items ?? []
        let rows = runs.prefix(WatchLimits.rows).map { run in
            let row = RunRowModel(run: run, timeZone: timeZone)
            return WatchRunRow(
                title: WatchLimits.clip(row.title), workflow: WatchLimits.clip(row.workflowId), status: row.status.design,
                updated: WatchLimits.clip(row.updated))
        }
        let attentionData = snapshot.attention?.data
        return WatchDetail(
            attention: attention,
            attentionPartial: pending.count > attention.count || attentionData?.truncated == true
                || attentionData?.nextCursor != nil,
            runs: rows,
            runsPartial: runs.count > rows.count || snapshot.runs?.data.truncated == true
                || snapshot.runs?.data.nextCursor != nil)
    }
}
