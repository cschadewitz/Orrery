// The Watch app's screens (#2480): the count, what waits and the latest runs. View only: the one
// control is Refresh, which is a read. watchOS draws on black, so colours are the dark theme's.

#if os(watchOS)
import OrreryDesign
import SwiftUI

public struct WatchRootView: View {
    @State private var model: WatchLinkModel
    @Environment(\.scenePhase) private var scenePhase

    public init(model: WatchLinkModel) {
        _model = State(initialValue: model)
    }

    public var body: some View {
        NavigationStack {
            // Redrawn each half minute, so an age or an expiry shows without a new read.
            TimelineView(.periodic(from: .now, by: 30)) { context in
                WatchBoardView(
                    board: model.board, now: context.date.timeIntervalSince1970, isSynthetic: model.isSynthetic,
                    onRefresh: { model.refresh() })
            }
            .navigationTitle("Orrery")
        }
        .onChange(of: scenePhase, initial: true) { _, phase in
            switch phase {
            case .active: model.cameToFront()
            case .background: model.leftFront()
            default: break
            }
        }
    }
}

struct WatchBoardView: View {
    let board: WatchBoard
    let now: Double
    let isSynthetic: Bool
    let onRefresh: () -> Void

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: OrrerySpacing.space3) {
                headline
                if let trouble = board.trouble {
                    Text(trouble.text)
                        .orreryText(.label)
                        .foregroundStyle(Color.orrery(.inkPrimary))
                        .accessibilityIdentifier("watch-trouble")
                }
                // Before Refresh: opening the app already reads, and what waits is why it was opened.
                if let rows = board.rows(now: now) {
                    if let age = board.rowsAge(now: now) {
                        Text(age)
                            .orreryText(.caption)
                            .foregroundStyle(Color.orrery(.inkSecondary))
                            .accessibilityIdentifier("watch-rows-age")
                    }
                    WatchRowsView(detail: rows)
                }
                Button(action: onRefresh) {
                    Text(board.isRefreshing ? "Reading" : "Refresh")
                        .orreryText(.bodyStrong)
                        .frame(maxWidth: .infinity)
                }
                .disabled(board.isRefreshing)
                .accessibilityIdentifier("watch-refresh")
                Text(WatchBoard.viewOnly)
                    .orreryText(.caption)
                    .foregroundStyle(Color.orrery(.inkSecondary))
                    .accessibilityIdentifier("watch-view-only")
                if isSynthetic {
                    Text("Synthetic preview")
                        .orreryText(.caption)
                        .foregroundStyle(Color.orrery(.inkSecondary))
                }
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityIdentifier("screen.watch")
    }

    @ViewBuilder
    private var headline: some View {
        switch board.content(now: now) {
        case .waiting(let count):
            VStack(alignment: .leading, spacing: OrrerySpacing.space1) {
                HStack(spacing: OrrerySpacing.space1) {
                    if count > 0 {
                        OrreryGlyph(OrreryRunStatus.waiting.glyph, style: .title, color: .statusWaiting)
                    }
                    Text(WatchBoard.waitingWords(count))
                        .orreryText(.title)
                        .foregroundStyle(Color.orrery(count > 0 ? .statusWaiting : .inkPrimary))
                }
                if let age = board.age(now: now) {
                    Text(age)
                        .orreryText(.caption)
                        .foregroundStyle(Color.orrery(.inkSecondary))
                }
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("watch-count")
        case .message(let title, let detail):
            VStack(alignment: .leading, spacing: OrrerySpacing.space1) {
                Text(title)
                    .orreryText(.heading)
                    .foregroundStyle(Color.orrery(.inkPrimary))
                Text(detail)
                    .orreryText(.label)
                    .foregroundStyle(Color.orrery(.inkSecondary))
            }
            .accessibilityElement(children: .combine)
            .accessibilityIdentifier("watch-message")
        }
    }
}

/// What waits, then the latest runs.
struct WatchRowsView: View {
    let detail: WatchDetail

    var body: some View {
        if !detail.attention.isEmpty {
            section("Waiting on you")
            ForEach(Array(detail.attention.enumerated()), id: \.offset) { _, row in
                NavigationLink {
                    WatchAttentionDetail(row: row)
                } label: {
                    WatchRowLabel(title: row.subject, note: row.kind, status: nil)
                }
            }
        }
        if detail.attentionPartial { more }
        if !detail.runs.isEmpty {
            section("Latest runs")
            ForEach(Array(detail.runs.enumerated()), id: \.offset) { _, row in
                NavigationLink {
                    WatchRunDetail(row: row)
                } label: {
                    WatchRowLabel(title: row.title, note: nil, status: row.design)
                }
            }
        }
        if detail.runsPartial { more }
    }

    private func section(_ title: String) -> some View {
        Text(title)
            .orreryText(.labelStrong)
            .foregroundStyle(Color.orrery(.inkSecondary))
            .accessibilityAddTraits(.isHeader)
    }

    private var more: some View {
        Text("Not everything is listed. See your iPhone.")
            .orreryText(.caption)
            .foregroundStyle(Color.orrery(.inkSecondary))
    }
}

struct WatchRowLabel: View {
    let title: String
    let note: String?
    let status: OrreryRunStatus?

    var body: some View {
        VStack(alignment: .leading, spacing: OrrerySpacing.space0_5) {
            Text(verbatim: title)
                .orreryText(.bodyStrong)
                .foregroundStyle(Color.orrery(.inkPrimary))
            if let note {
                Text(note)
                    .orreryText(.caption)
                    .foregroundStyle(Color.orrery(.inkSecondary))
            }
            if let status { WatchStatusLabel(status: status) }
        }
        .multilineTextAlignment(.leading)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(.vertical, OrrerySpacing.space1)
        .accessibilityElement(children: .combine)
    }
}

/// A run status: always its glyph and its word (RULES.md rule 4).
struct WatchStatusLabel: View {
    let status: OrreryRunStatus

    var body: some View {
        HStack(spacing: OrrerySpacing.space1) {
            OrreryGlyph(status.glyph, style: .labelStrong, color: status.foreground)
            Text(status.word)
                .strikethrough(status == .cancelled)
                .orreryText(.labelStrong)
                .foregroundStyle(Color.orrery(status.foreground))
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("Status \(status.word)")
    }
}

struct WatchAttentionDetail: View {
    let row: WatchAttentionRow

    var body: some View {
        WatchDetailColumn(identifier: "screen.watch-attention", title: row.subject) {
            WatchFact(row.kind)
            if let run = row.runTitle { WatchFact(run) }
            WatchFact(row.opened)
            WatchFact(WatchBoard.viewOnly)
        }
    }
}

struct WatchRunDetail: View {
    let row: WatchRunRow

    var body: some View {
        WatchDetailColumn(identifier: "screen.watch-run", title: row.title) {
            if let status = row.design { WatchStatusLabel(status: status) }
            Text(verbatim: row.workflow)
                .orreryText(.monoBody)
                .foregroundStyle(Color.orrery(.inkSecondary))
            WatchFact(row.updated)
        }
    }
}

struct WatchDetailColumn<Facts: View>: View {
    let identifier: String
    let title: String
    @ViewBuilder let facts: Facts

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: OrrerySpacing.space2) {
                Text(verbatim: title)
                    .orreryText(.heading)
                    .foregroundStyle(Color.orrery(.inkPrimary))
                facts
            }
            .frame(maxWidth: .infinity, alignment: .leading)
            .fixedSize(horizontal: false, vertical: true)
        }
        .accessibilityIdentifier(identifier)
    }
}

struct WatchFact: View {
    let text: String

    init(_ text: String) { self.text = text }

    var body: some View {
        Text(verbatim: text)
            .orreryText(.label)
            .foregroundStyle(Color.orrery(.inkSecondary))
    }
}
#endif
