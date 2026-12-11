// Runs, run detail and the safe artifact view. The text filter is local over the held page and
// says so; the artifact body is inert text, never rendered, linked or fetched.

#if canImport(SwiftUI)
import OrreryDesign
import OrrerySession
import OrreryWire
import SwiftUI

struct RunsScreen: View {
    let snapshot: CompanionSnapshot
    let onRetry: @MainActor () -> Void
    @State var filter = ""

    var body: some View {
        Group {
            switch snapshot.availability {
            case .loading: LoadingStateView()
            case .blocked(let notice): BlockedStateView(notice: notice, onRetry: onRetry)
            case .content(let notice): list(notice)
            }
        }
        .navigationTitle(CompanionTab.runs.title)
        .accessibilityIdentifier("screen.runs")
    }

    private func list(_ notice: FreshnessNotice?) -> some View {
        let result = RunsModel.filtered(snapshot, text: filter)
        let held = snapshot.runs?.data.items.count ?? 0
        return List {
            if let notice {
                Section { FreshnessNoticeView(notice: notice, onRetry: onRetry) }
            }
            Section {
                if held == 0 {
                    EmptyStateRow(kind: .empty, text: "No runs in this scope.")
                } else if result.rows.isEmpty {
                    EmptyStateRow(kind: .noResults, text: "No loaded run matches.")
                    Button("Clear filter") { filter = "" }
                        .tint(Color.orrery(.accent))
                }
                ForEach(result.rows) { row in
                    NavigationLink(value: CompanionRoute.run(runId: row.runId)) {
                        RunRowView(row: row)
                    }
                    .accessibilityIdentifier("run-row-\(row.runId)")
                }
            } header: {
                SectionCaption(result.count)
            } footer: {
                if RunsModel.hasNextPage(snapshot) {
                    // Loading the next page is a read the transport performs; fixtures have none.
                    SectionCaption("More runs exist. Load the next page when connected.")
                }
            }
        }
        .searchable(text: $filter, prompt: "Filter loaded runs")
        .orreryScreenBackground()
    }
}

struct RunRowView: View {
    let row: RunRowModel

    var body: some View {
        VStack(alignment: .leading, spacing: OrrerySpacing.space1) {
            AdaptiveStatusRow(status: row.status) {
                Text(row.title)
                    .orreryText(.bodyStrong)
                    .foregroundStyle(Color.orrery(.inkPrimary))
                    .wrapsFully()
            }
            Text(verbatim: row.workflowId)
                .orreryText(.monoId)
                .foregroundStyle(Color.orrery(.inkSecondary))
                .wrapsFully()
            Text(row.updated)
                .orreryText(.caption)
                .foregroundStyle(Color.orrery(.inkSecondary))
                .wrapsFully()
        }
        .padding(.vertical, OrrerySpacing.space1)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(row.accessibilityLabel)
    }
}

struct RunDetailScreen: View {
    let snapshot: CompanionSnapshot
    let runId: String

    var body: some View {
        Group {
            if let run = snapshot.run(runId) {
                content(run)
            } else {
                BlockedStateView(notice: .readFailed(retryable: false), onRetry: {})
            }
        }
        .navigationTitle("Run")
        .accessibilityIdentifier("screen.run-detail")
    }

    private func content(_ run: MobileRun) -> some View {
        List {
            Section {
                Text(run.title)
                    .orreryText(.title)
                    .foregroundStyle(Color.orrery(.inkPrimary))
                    .wrapsFully()
                    .accessibilityAddTraits(.isHeader)
                StatusLabel(run.status)
                FactRowView(fact: FactRow("Run", run.runId, machine: true))
                FactRowView(fact: FactRow("Workflow", run.workflowId, machine: true))
                FactRowView(fact: FactRow("Updated", Timestamps.absolute(run.updatedAt)))
            }
            Section {
                if let note = Words.completeness(run.detailCompleteness.steps, noun: "step", count: run.steps.count) {
                    Text(note).orreryText(.label).wrapsFully()
                }
                ForEach(run.steps, id: \.stepRunId) { step in
                    AdaptiveStatusRow(status: step.status) {
                        Text(verbatim: step.nodeId).orreryText(.monoBody).wrapsFully()
                    }
                    .accessibilityElement(children: .combine)
                }
            } header: {
                SectionCaption("Steps", isHeader: true)
            }
            Section {
                if let note = Words.completeness(run.detailCompleteness.artifacts, noun: "artifact", count: run.artifacts.count) {
                    Text(note).orreryText(.label).wrapsFully()
                }
                ForEach(run.artifacts, id: \.artifactId) { reference in
                    NavigationLink(value: CompanionRoute.artifact(runId: run.runId, artifactId: reference.artifactId)) {
                        VStack(alignment: .leading, spacing: OrrerySpacing.space0_5) {
                            Text(verbatim: reference.artifactId).orreryText(.monoBody).wrapsFully()
                            Text(verbatim: reference.mediaType)
                                .orreryText(.monoId)
                                .foregroundStyle(Color.orrery(.inkSecondary))
                                .wrapsFully()
                        }
                    }
                    .accessibilityIdentifier("artifact-row-\(reference.artifactId)")
                }
            } header: {
                SectionCaption("Artifacts", isHeader: true)
            }
        }
        .orreryScreenBackground()
    }
}

/// One artifact: provenance, then its text exactly as written. `Text(verbatim:)` parses no
/// Markdown and detects no links, so nothing in the body is rendered, followed or fetched.
struct ArtifactScreen: View {
    let snapshot: CompanionSnapshot
    let runId: String
    let artifactId: String

    var body: some View {
        let reference = snapshot.run(runId)?.artifacts.first { $0.artifactId == artifactId }
        let packet = reference.flatMap { snapshot.artifact(for: $0, runId: runId) }
        // A list, like every other screen: rows past the visible area are not laid out, so none
        // sits behind the notice or the tab bar.
        List {
            if let reference {
                Section {
                    FactRowView(fact: FactRow("Run", runId, machine: true))
                    FactRowView(fact: FactRow("Step", reference.stepRunId, machine: true))
                    FactRowView(fact: FactRow("Artifact", reference.artifactId, machine: true))
                    FactRowView(fact: FactRow("Revision", reference.revision, machine: true))
                    FactRowView(fact: FactRow("Media type", reference.mediaType, machine: true))
                }
            }
            Section {
                if let data = packet?.data {
                    if let omission = Words.artifactState(data.state) {
                        Text(omission).orreryText(.body).wrapsFully()
                    }
                    if let text = data.text {
                        Text(verbatim: text)
                            .orreryText(.monoBody)
                            .foregroundStyle(Color.orrery(.inkPrimary))
                            .wrapsFully()
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .listRowBackground(Color.orrery(.surfaceSunken))
                            .accessibilityIdentifier("artifact-text")
                    }
                    if data.truncated {
                        Text("Cut at the phone's limit. Open it on your desktop for the rest.")
                            .orreryText(.label)
                            .wrapsFully()
                    }
                } else {
                    Text("This artifact is not held. Open it on your desktop.").orreryText(.body).wrapsFully()
                }
            }
        }
        .orreryScreenBackground()
        .navigationTitle("Artifact")
        .accessibilityIdentifier("screen.artifact")
    }
}
#endif
