// The words, counts and times the screens print, as plain functions with plain tests. Statuses
// come from the generated semantics (OrreryDesign), so a status on the phone is the desktop's
// glyph and word. Nothing here invents a number the server did not send.

import Foundation
import OrreryDesign
import OrrerySession
import OrreryWire

extension MobileDisplayStatus {
    /// The design system's presentation of this status: glyph, word and colour tokens.
    public var design: OrreryRunStatus {
        switch self {
        case .running: .running
        case .waiting: .waiting
        case .succeeded: .succeeded
        case .failed: .failed
        case .cancelled: .cancelled
        case .blocked: .blocked
        case .held: .held
        case .stale: .stale
        }
    }
}

extension ConnectionState {
    public var design: OrreryConnectionState {
        switch self {
        case .live: .live
        case .reconnecting: .reconnecting
        case .disconnected: .disconnected
        case .mismatch: .mismatch
        }
    }
}

/// `counted(1, "run")` is "1 run"; `counted(3, "run")` is "3 runs". A no-break space holds the
/// number to its noun (RULES.md rule 15).
public func counted(_ count: Int, _ noun: String, plural: String? = nil) -> String {
    "\(count)\u{00A0}\(count == 1 ? noun : (plural ?? noun + "s"))"
}

public enum Words {
    /// A failed read's sanitized category. Never a raw server message.
    public static func failure(_ code: ReadFailureCode) -> String {
        switch code {
        case .denied: "access denied"
        case .revoked: "access revoked"
        case .identityMismatch: "wrong identity"
        case .unavailable: "server unavailable"
        case .capabilityMissing: "not provided by this server"
        case .malformed: "unreadable reply"
        case .tooLarge: "reply too large"
        case .protocolMismatch: "version mismatch"
        }
    }

    public static func source(_ source: MobileAttentionSource) -> String {
        switch source {
        case .gate: "Gate"
        case .permission: "Permission ask"
        case .failure: "Failed run"
        }
    }

    public static func lifetime(_ lifetime: MobileAttentionLifetime) -> String {
        switch lifetime {
        case .durable: "Durable. It stays open until it is answered on the desktop."
        case .live: "Live. It ends when the step that asked stops waiting."
        }
    }

    public static func state(_ state: MobileAttentionState) -> String {
        switch state {
        case .pending: "Pending"
        case .answered: "Answered"
        case .expired: "Expired"
        }
    }

    /// The one line a row of a source this build does not know can say. `state` is common to
    /// every source, so an answered or expired item never reads as waiting.
    public static func genericSubject(_ state: MobileAttentionState) -> String {
        switch state {
        case .pending: "Something needs attention. Open Orrery on your desktop."
        case .answered: "Something that needed attention was answered. Details are on your desktop."
        case .expired: "Something that needed attention expired. Details are on your desktop."
        }
    }

    public static func owner(_ owner: MobileAttentionOwner) -> String {
        switch owner {
        case .available: "Owner available on the desktop"
        case .unavailable: "Owner not available on the desktop"
        case .unknown: "Owner availability unknown"
        }
    }

    public static func evidence(_ completeness: MobileCompleteness) -> String? {
        switch completeness {
        case .complete: nil
        case .truncated: "Some evidence was left out; review on desktop."
        case .omitted: "Evidence unavailable; review on desktop."
        }
    }

    /// How complete a run's list of steps or artifacts is. An omitted empty list is never "none".
    public static func completeness(_ completeness: MobileCompleteness, noun: String, count: Int) -> String? {
        switch completeness {
        case .complete: count == 0 ? "No \(noun)s." : nil
        case .truncated: "Not every \(noun) is listed. Open the run on your desktop for the rest."
        case .omitted: "\(noun.prefix(1).uppercased() + noun.dropFirst())s are not included in this read."
        }
    }

    public static func artifactState(_ state: MobileArtifactState) -> String? {
        switch state {
        case .available: nil
        case .redacted: "Redacted. The server withheld this artifact's text."
        case .missing: "Missing. The artifact is no longer stored."
        case .binary: "Binary. This artifact has no text to show."
        case .tooLarge: "Too large to send to a phone. Open it on your desktop."
        }
    }

    public static func connectionReason(_ reason: ConnectionReason) -> String {
        switch reason {
        case .none: "Reads are current."
        case .offline: "This phone is offline."
        case .recovering: "Recovering the connection."
        case .expiredCache: "Saved data expired."
        case .protocol: "The server speaks another version."
        case .denied: "Access denied."
        case .unavailable: "The server is unavailable."
        }
    }

    public static func freshness(_ freshness: Freshness) -> String {
        switch freshness {
        case .fresh: "Fresh"
        case .stale: "Stale"
        case .none: "Nothing held"
        }
    }

    public static let viewOnly = "View only. Use Orrery on your desktop to act."
    public static let viewOnlyDetail =
        "This phone reads runs and what waits on you. It cannot approve, reject, launch, cancel or resume anything, and it keeps no queue of actions to send later."
    public static let syntheticPreview = "Synthetic preview"
}

public enum Timestamps {
    /// An absolute time with its zone, for "as of" and "last observed" labels. A client clock
    /// never decides anything here; this only formats what the server sent.
    public static func absolute(_ iso: String, timeZone: TimeZone = .current) -> String {
        guard let date = parse(iso) else { return iso }
        let formatter = DateFormatter()
        formatter.locale = Locale(identifier: "en_US_POSIX")
        formatter.timeZone = timeZone
        formatter.dateFormat = "yyyy-MM-dd HH:mm"
        return formatter.string(from: date) + " " + zone(timeZone.secondsFromGMT(for: date))
    }

    /// "UTC" or "UTC+02:00": the same on every platform, unlike a zone abbreviation.
    static func zone(_ seconds: Int) -> String {
        if seconds == 0 { return "UTC" }
        let minutes = abs(seconds) / 60
        let hh = minutes / 60, mm = minutes % 60
        return "UTC" + (seconds < 0 ? "-" : "+") + (hh < 10 ? "0" : "") + String(hh) + ":" + (mm < 10 ? "0" : "") + String(mm)
    }

    public static func parse(_ iso: String) -> Date? {
        let formatter = ISO8601DateFormatter()
        if let date = formatter.date(from: iso) { return date }
        formatter.formatOptions = [.withInternetDateTime, .withFractionalSeconds]
        return formatter.date(from: iso)
    }
}

/// One row of Attention.
public struct AttentionRowModel: Sendable, Hashable, Identifiable {
    public let id: String
    public let index: Int
    /// The safe summary, or the generic open-on-desktop sentence for an unknown source.
    public let subject: String
    public let kind: String
    public let state: String?
    public let runStatus: MobileDisplayStatus?
    public let runTitle: String?
    public let opened: String
    public let missingContext: String?
    public let isGeneric: Bool

    public init(row: MobileAttentionRow, index: Int, snapshot: CompanionSnapshot, timeZone: TimeZone = .current) {
        self.index = index
        let run = snapshot.run(row.runId)
        runStatus = run?.status
        runTitle = run?.title
        opened = "Opened " + Timestamps.absolute(row.openedAt, timeZone: timeZone)
        switch row {
        case .known(let item):
            id = "\(item.source.rawValue):\(item.runId):\(item.requestId ?? item.stepRunId ?? String(index))"
            subject = item.summary
            kind = Words.source(item.source) + (item.lifetime == .live ? ", live" : ", durable")
            state = Words.state(item.state)
            missingContext = Words.evidence(item.evidence.completeness)
            isGeneric = false
        case .generic(let item):
            id = "generic:\(item.runId):\(index)"
            subject = Words.genericSubject(item.state)
            kind = item.source + (item.lifetime == .live ? ", live" : ", durable")
            state = Words.state(item.state)
            missingContext = "This app does not show this kind of item."
            isGeneric = true
        }
    }

    /// What VoiceOver reads: subject, kind, status, age and missing context, in that order.
    public var accessibilityLabel: String {
        [
            subject, kind, state, runStatus.map { "run \($0.design.word)" }, opened, missingContext,
        ].compactMap { $0 }.joined(separator: ", ")
    }
}

public enum AttentionModel {
    public static func rows(_ snapshot: CompanionSnapshot, timeZone: TimeZone = .current) -> [AttentionRowModel] {
        guard let attention = snapshot.attention else { return [] }
        return attention.data.items.enumerated().map {
            AttentionRowModel(row: $0.element, index: $0.offset, snapshot: snapshot, timeZone: timeZone)
        }
    }

    /// The daemon's own count of what waits on a person, never tallied from the rows.
    public static func waiting(_ snapshot: CompanionSnapshot) -> Int? {
        snapshot.attention?.data.waiting
    }

    /// The line under the list: how much is loaded, and whether more exists.
    public static func footer(_ snapshot: CompanionSnapshot) -> String? {
        guard let data = snapshot.attention?.data else { return nil }
        if data.items.isEmpty { return nil }
        let loaded = counted(data.items.count, "item") + " loaded"
        return data.truncated || data.nextCursor != nil ? loaded + ". The list is partial." : loaded + "."
    }
}

/// One row of Runs.
public struct RunRowModel: Sendable, Hashable, Identifiable {
    public var id: String { runId }
    public let runId: String
    public let title: String
    public let workflowId: String
    public let status: MobileDisplayStatus
    public let updated: String

    public init(run: MobileRun, timeZone: TimeZone = .current) {
        runId = run.runId
        title = run.title
        workflowId = run.workflowId
        status = run.status
        updated = "Updated " + Timestamps.absolute(run.updatedAt, timeZone: timeZone)
    }

    public var accessibilityLabel: String {
        "\(title), \(status.design.word), workflow \(workflowId), \(updated)"
    }
}

public enum RunsModel {
    /// The held runs that match `text` (title, workflow or id), and the count line that says
    /// the filter is over what is loaded, never the whole store ("3 of 8 runs loaded").
    public static func filtered(
        _ snapshot: CompanionSnapshot, text: String, timeZone: TimeZone = .current
    ) -> (rows: [RunRowModel], count: String) {
        let all = snapshot.runs?.data.items ?? []
        let needle = text.trimmingCharacters(in: .whitespacesAndNewlines)
        let matching =
            needle.isEmpty
            ? all
            : all.filter { run in
                [run.title, run.workflowId, run.runId].contains { $0.range(of: needle, options: .caseInsensitive) != nil }
            }
        let count =
            needle.isEmpty
            ? counted(all.count, "run") + " loaded"
            : "\(matching.count) of " + counted(all.count, "run") + " loaded"
        return (matching.map { RunRowModel(run: $0, timeZone: timeZone) }, count)
    }

    /// Whether the server has another page. Loading it is an explicit action.
    public static func hasNextPage(_ snapshot: CompanionSnapshot) -> Bool {
        snapshot.runs?.data.nextCursor != nil
    }
}

/// One key and value on the Connection screen. `machine` values are mono (rule 8).
public struct FactRow: Sendable, Hashable, Identifiable {
    public var id: String { label }
    public let label: String
    public let value: String
    public let machine: Bool

    public init(_ label: String, _ value: String, machine: Bool = false) {
        self.label = label
        self.value = value
        self.machine = machine
    }
}

public enum ConnectionModel {
    public static func connectionFacts(_ snapshot: CompanionSnapshot, timeZone: TimeZone = .current) -> [FactRow] {
        var rows: [FactRow] = []
        if let connection = snapshot.connection {
            rows.append(FactRow("Data", Words.freshness(connection.freshness)))
            rows.append(
                FactRow(
                    "Last successful read",
                    connection.lastSuccessAt.map { Timestamps.absolute($0, timeZone: timeZone) } ?? "None"))
            rows.append(FactRow("Reason", Words.connectionReason(connection.reason)))
        }
        if let failure = snapshot.failure {
            rows.append(FactRow("Last read", "Failed: " + Words.failure(failure.code)))
        }
        if let asOf = snapshot.latestAsOf {
            rows.append(FactRow("Server as of", Timestamps.absolute(asOf, timeZone: timeZone)))
        }
        rows.append(FactRow("Notifications", "Not requested by this build"))
        return rows
    }

    public static func sessionFacts(_ snapshot: CompanionSnapshot, timeZone: TimeZone = .current) -> [FactRow] {
        guard let session = snapshot.session else { return [] }
        let data = session.data
        return [
            FactRow("Workspace", session.context.workspaceId, machine: true),
            FactRow("Principal", session.context.principalId, machine: true),
            FactRow("Enrollment", session.context.enrollmentId, machine: true),
            FactRow(
                "Commands",
                data.capabilities.contains(MobileContract.commandsCapability) && data.policy?.mode == "commands"
                    ? "Allowed by the owner" : "Off. View only"),
            FactRow("Protocol", "\(data.protocol.major).\(data.protocol.minor)", machine: true),
            FactRow("Schema", "\(session.schema.major).\(session.schema.minor)", machine: true),
            FactRow("Capabilities", data.capabilities.joined(separator: ", "), machine: true),
            FactRow("Credential expires", Timestamps.absolute(data.credentialExpiresAt, timeZone: timeZone)),
        ]
    }
}
