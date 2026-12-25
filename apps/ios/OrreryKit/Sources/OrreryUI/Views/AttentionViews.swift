// Attention and the approval summary pushed from it. A pending durable gate can be answered from
// here only when this phone may send commands (#476), with the gate's declared options, through a
// confirm sheet; everything else is shown with what is known about it and points to the desktop.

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
        return ScreenColumn {
            if let notice {
                CardSection { FreshnessNoticeView(notice: notice, onRetry: onRetry) }
            }
            CardSection(footer: AttentionModel.footer(snapshot)) {
                if rows.isEmpty {
                    EmptyStateRow(kind: .empty, text: "No pending decisions.")
                }
                ForEach(rows) { row in
                    LinkRow(route: .approval(index: row.index)) {
                        AttentionRowView(row: row)
                    }
                    .accessibilityIdentifier("attention-row-\(row.index)")
                }
            }
        }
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
                    .wrapsFully()
            }
            Text(row.isGeneric ? row.kind : [row.kind, row.state].compactMap { $0 }.joined(separator: " · "))
                .orreryText(row.isGeneric ? .monoId : .label)
                .foregroundStyle(Color.orrery(.inkSecondary))
                .wrapsFully()
            Text(row.opened)
                .orreryText(.caption)
                .foregroundStyle(Color.orrery(.inkSecondary))
                .wrapsFully()
            if let missing = row.missingContext {
                Text(missing)
                    .orreryText(.caption)
                    .foregroundStyle(Color.orrery(.inkSecondary))
                    .wrapsFully()
            }
        }
        .padding(.vertical, OrrerySpacing.space1)
        // Combined, not ignored: the row keeps its text, so its type stays visible to Dynamic
        // Type, and VoiceOver reads the one sentence the model wrote for it.
        .accessibilityElement(children: .combine)
        .accessibilityLabel(row.accessibilityLabel)
    }
}

/// The approval summary: exact identity, the safe summary, lifetime, state, evidence and what is
/// omitted, then the answer card: the gate's option ids when commands are on, never a free answer.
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
        .navigationTitle("Approval")
        .accessibilityIdentifier("screen.approval")
    }

    @ViewBuilder
    private func content(_ row: MobileAttentionRow) -> some View {
        ScreenColumn {
            switch row {
            case .known(let item):
                CardSection {
                    Text(item.summary)
                        .orreryText(.bodyStrong)
                        .foregroundStyle(Color.orrery(.inkPrimary))
                        .wrapsFully()
                    if let run = snapshot.run(item.runId) {
                        AdaptiveStatusRow(status: run.status) {
                            Text(run.title).orreryText(.body).wrapsFully()
                        }
                    }
                }
                // The gate's own options, right under the question, when this phone may answer.
                AnswerCard(row: row, place: .options)
                // What the question is about, to look at before it is answered (#2548).
                ApprovalFilesCard(item: item)
                CardSection(header: "Where") {
                    FactRowView(fact: FactRow("Run", item.runId, machine: true))
                    if let step = item.stepRunId {
                        FactRowView(fact: FactRow("Step", step, machine: true))
                    }
                    if let request = item.requestId {
                        FactRowView(fact: FactRow("Input", request, machine: true))
                    }
                }
                CardSection(header: "State") {
                    FactRowView(fact: FactRow("Kind", Words.source(item.source)))
                    FactRowView(fact: FactRow("Observed", Words.state(item.state)))
                    FactRowView(fact: FactRow("Opened", Timestamps.absolute(item.openedAt)))
                    FactRowView(fact: FactRow("Owner", Words.owner(item.owner)))
                    Text(Words.lifetime(item.lifetime))
                        .orreryText(.label)
                        .foregroundStyle(Color.orrery(.inkSecondary))
                        .wrapsFully()
                }
                CardSection(header: "Evidence") {
                    if let missing = Words.evidence(item.evidence.completeness) {
                        Text(missing).orreryText(.body).wrapsFully()
                    }
                    ForEach(item.evidence.artifactIds, id: \.self) { id in
                        Text(verbatim: id).orreryText(.monoId).wrapsFully()
                    }
                }
            case .generic(let item):
                CardSection {
                    Text(Words.genericSubject(item.state))
                        .orreryText(.bodyStrong)
                        .wrapsFully()
                    FactRowView(fact: FactRow("Source", item.source, machine: true))
                    FactRowView(fact: FactRow("Run", item.runId, machine: true))
                    FactRowView(fact: FactRow("Observed", Words.state(item.state)))
                    FactRowView(fact: FactRow("Opened", Timestamps.absolute(item.openedAt)))
                    Text(Words.lifetime(item.lifetime))
                        .orreryText(.label)
                        .foregroundStyle(Color.orrery(.inkSecondary))
                        .wrapsFully()
                }
            }
            // Otherwise, last, why not and how to allow it.
            AnswerCard(row: row, place: .note)
        }
    }
}
#endif
