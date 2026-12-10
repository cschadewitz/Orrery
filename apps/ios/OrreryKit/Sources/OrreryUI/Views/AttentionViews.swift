// Attention and the approval summary pushed from it. Nothing here answers anything: a pending
// item is shown with what is known about it and points to the desktop.

#if canImport(SwiftUI)
import OrreryDesign
import OrrerySession
import OrreryWire
import SwiftUI

struct AttentionScreen: View {
    let snapshot: CompanionSnapshot
    let onRetry: @MainActor () -> Void

    var body: some View {
        Group {
            switch snapshot.availability {
            case .loading: LoadingStateView()
            case .blocked(let notice): BlockedStateView(notice: notice, onRetry: onRetry)
            case .content(let notice): list(notice)
            }
        }
        .navigationTitle(CompanionTab.attention.title)
        .accessibilityIdentifier("screen.attention")
    }

    private func list(_ notice: FreshnessNotice?) -> some View {
        let rows = AttentionModel.rows(snapshot)
        return List {
            if let notice {
                Section { FreshnessNoticeView(notice: notice, onRetry: onRetry) }
            }
            Section {
                if rows.isEmpty {
                    EmptyStateRow(kind: .empty, text: "No pending decisions.")
                }
                ForEach(rows) { row in
                    NavigationLink(value: CompanionRoute.approval(index: row.index)) {
                        AttentionRowView(row: row)
                    }
                    .accessibilityIdentifier("attention-row-\(row.index)")
                }
            } footer: {
                if let footer = AttentionModel.footer(snapshot) {
                    Text(footer).orreryText(.caption)
                }
            }
        }
        .orreryScreenBackground()
    }
}

struct AttentionRowView: View {
    let row: AttentionRowModel

    var body: some View {
        VStack(alignment: .leading, spacing: OrrerySpacing.space1) {
            AdaptiveStatusRow(status: row.runStatus) {
                Text(row.subject)
                    .orreryText(.bodyStrong)
                    .foregroundStyle(Color.orrery(.inkPrimary))
            }
            Text(row.isGeneric ? row.kind : [row.kind, row.state].compactMap { $0 }.joined(separator: " · "))
                .orreryText(row.isGeneric ? .monoId : .label)
                .foregroundStyle(Color.orrery(.inkSecondary))
            Text(row.opened)
                .orreryText(.caption)
                .foregroundStyle(Color.orrery(.inkSecondary))
            if let missing = row.missingContext {
                Text(missing)
                    .orreryText(.caption)
                    .foregroundStyle(Color.orrery(.inkSecondary))
            }
        }
        .padding(.vertical, OrrerySpacing.space1)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(row.accessibilityLabel)
    }
}

/// The approval summary: exact identity, the safe summary, lifetime, state, evidence and what is
/// omitted. No option controls and no answer values, ever.
struct ApprovalSummaryScreen: View {
    let snapshot: CompanionSnapshot
    let index: Int

    var body: some View {
        let rows = snapshot.attention?.data.items ?? []
        Group {
            if rows.indices.contains(index) {
                content(rows[index])
            } else {
                BlockedStateView(notice: .readFailed(retryable: false), onRetry: {})
            }
        }
        .navigationTitle("Approval summary")
        .accessibilityIdentifier("screen.approval")
    }

    @ViewBuilder
    private func content(_ row: MobileAttentionRow) -> some View {
        List {
            switch row {
            case .known(let item):
                Section {
                    Text(item.summary)
                        .orreryText(.bodyStrong)
                        .foregroundStyle(Color.orrery(.inkPrimary))
                    if let run = snapshot.run(item.runId) {
                        AdaptiveStatusRow(status: run.status) {
                            Text(run.title).orreryText(.body)
                        }
                    }
                }
                Section("Where") {
                    FactRowView(fact: FactRow("Run", item.runId, machine: true))
                    if let step = item.stepRunId {
                        FactRowView(fact: FactRow("Step", step, machine: true))
                    }
                    if let request = item.requestId {
                        FactRowView(fact: FactRow("Input", request, machine: true))
                    }
                }
                Section("State") {
                    FactRowView(fact: FactRow("Kind", Words.source(item.source)))
                    FactRowView(fact: FactRow("Observed", Words.state(item.state)))
                    FactRowView(fact: FactRow("Opened", Timestamps.absolute(item.openedAt)))
                    FactRowView(fact: FactRow("Owner", Words.owner(item.owner)))
                    Text(Words.lifetime(item.lifetime))
                        .orreryText(.label)
                        .foregroundStyle(Color.orrery(.inkSecondary))
                }
                Section("Evidence") {
                    if let missing = Words.evidence(item.evidence.completeness) {
                        Text(missing).orreryText(.body)
                    }
                    ForEach(item.evidence.artifactIds, id: \.self) { id in
                        Text(verbatim: id).orreryText(.monoId)
                    }
                }
            case .generic(let item):
                Section {
                    Text(Words.genericSubject(item.state))
                        .orreryText(.bodyStrong)
                    FactRowView(fact: FactRow("Source", item.source, machine: true))
                    FactRowView(fact: FactRow("Run", item.runId, machine: true))
                    FactRowView(fact: FactRow("Observed", Words.state(item.state)))
                    FactRowView(fact: FactRow("Opened", Timestamps.absolute(item.openedAt)))
                    Text(Words.lifetime(item.lifetime))
                        .orreryText(.label)
                        .foregroundStyle(Color.orrery(.inkSecondary))
                }
            }
            Section {
                Text("This phone cannot answer. Decide on your desktop.")
                    .orreryText(.label)
                    .foregroundStyle(Color.orrery(.inkSecondary))
            }
        }
        .orreryScreenBackground()
    }
}
#endif
