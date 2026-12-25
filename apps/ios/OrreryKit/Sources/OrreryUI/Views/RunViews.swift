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
        // More runs exist past the held page: a read the transport performs; fixtures have none.
        let footer = RunsModel.hasNextPage(snapshot) ? "More runs exist. Load the next page when connected." : nil
        return ScreenColumn {
            FilterField(text: $filter, prompt: "Filter loaded runs")
            if let notice {
                CardSection { FreshnessNoticeView(notice: notice, onRetry: onRetry) }
            }
            CardSection(header: result.count, footer: footer) {
                if held == 0 {
                    EmptyStateRow(kind: .empty, text: "No runs in this scope.")
                } else if result.rows.isEmpty {
                    EmptyStateRow(kind: .noResults, text: "No loaded run matches.")
                    Button("Clear filter") { filter = "" }
                        .orreryButton()
                }
                ForEach(result.rows) { row in
                    LinkRow(route: .run(runId: row.runId)) {
                        RunRowView(row: row)
                    }
                    .accessibilityIdentifier("run-row-\(row.runId)")
                }
            }
        }
    }
}

/// The local text filter over the held page. A text field in the screen's own type and ink,
/// which wraps rather than clipping its prompt at the largest text sizes.
struct FilterField: View {
    @Binding var text: String
    let prompt: String

    var body: some View {
        HStack(alignment: .top, spacing: OrrerySpacing.space2) {
            Image(systemName: "magnifyingglass")
                .orreryText(.body)
                .foregroundStyle(Color.orrery(.inkSecondary))
                .accessibilityHidden(true)
            TextField(
                prompt, text: $text,
                prompt: Text(prompt).foregroundStyle(Color.orrery(.inkSecondary)),
                axis: .vertical
            )
            .orreryText(.body)
            .foregroundStyle(Color.orrery(.inkPrimary))
            .autocorrectionDisabled()
            #if os(iOS)
            .textInputAutocapitalization(.never)
            #endif
            .accessibilityIdentifier("runs-filter")
        }
        .padding(.horizontal, OrrerySpacing.space3)
        .padding(.vertical, OrrerySpacing.space2)
        .background(Color.orrery(.surfaceRaised), in: RoundedRectangle(cornerRadius: OrreryRadius.radiusLg))
        .overlay(
            RoundedRectangle(cornerRadius: OrreryRadius.radiusLg)
                .stroke(Color.orrery(.borderControl), lineWidth: 1)
        )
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
        let files = FileModel.byStep(run)
        return ScreenColumn {
            CardSection {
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
            CancelCard(run: run)
            CardSection(header: "Steps") {
                if let note = Words.completeness(run.detailCompleteness.steps, noun: "step", count: run.steps.count) {
                    Text(note).orreryText(.label).wrapsFully()
                }
                ForEach(run.steps, id: \.stepRunId) { step in
                    AdaptiveStatusRow(status: step.status) {
                        Text(verbatim: step.nodeId).orreryText(.monoBody).wrapsFully()
                    }
                    .accessibilityElement(children: .combine)
                    // The files this step made (#2548), when the daemon names them.
                    ForEach(files.steps[step.stepRunId] ?? []) { FileLinkRow(row: $0, runId: run.runId) }
                }
                ForEach(files.other) { FileLinkRow(row: $0, runId: run.runId) }
                if let note = FileModel.note(run.files) { NoteText(note) }
            }
            CardSection(header: "Artifacts") {
                if let note = Words.completeness(run.detailCompleteness.artifacts, noun: "artifact", count: run.artifacts.count) {
                    Text(note).orreryText(.label).wrapsFully()
                }
                ForEach(run.artifacts, id: \.artifactId) { reference in
                    LinkRow(route: .artifact(runId: run.runId, artifactId: reference.artifactId)) {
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
            }
        }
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
        ScreenColumn {
            if let reference {
                CardSection {
                    FactRowView(fact: FactRow("Run", runId, machine: true))
                    FactRowView(fact: FactRow("Step", reference.stepRunId, machine: true))
                    FactRowView(fact: FactRow("Artifact", reference.artifactId, machine: true))
                    FactRowView(fact: FactRow("Revision", reference.revision, machine: true))
                    FactRowView(fact: FactRow("Media type", reference.mediaType, machine: true))
                }
            }
            CardSection {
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
                            .padding(OrrerySpacing.space3)
                            .background(
                                Color.orrery(.surfaceSunken), in: RoundedRectangle(cornerRadius: OrreryRadius.radiusMd))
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
        .navigationTitle("Artifact")
        .accessibilityIdentifier("screen.artifact")
    }
}
#endif
