// A run's files on the screens (#2548): the rows under a step and on an approval, and the screen a
// row opens. What may be shown, asked for and said is decided in Model/FileModel.swift; the system
// viewers are in FileViewers.swift. The work belongs to the screen: leaving it cancels the fetch,
// and what arrived is where the next one goes on.

#if canImport(SwiftUI)
import OrreryDesign
import OrreryTransport
import OrreryWire
import SwiftUI

/// The files of the session in use. Owned by the app; the screens reach it through the environment.
public struct FileAccess: Sendable {
    let service: any FileService
    /// The daemon refused the credential: the session finds out by reading again.
    let onRevoked: @MainActor @Sendable () -> Void

    public init(service: any FileService, onRevoked: @escaping @MainActor @Sendable () -> Void = {}) {
        self.service = service
        self.onRevoked = onRevoked
    }
}

extension EnvironmentValues {
    @Entry var fileAccess: FileAccess? = nil
}

/// One file of a list: its name, its kind and its size.
struct FileLinkRow: View {
    let row: FileRowModel
    let runId: String

    var body: some View {
        LinkRow(route: .file(runId: runId, ref: row.ref)) {
            VStack(alignment: .leading, spacing: OrrerySpacing.space0_5) {
                Text(verbatim: row.name)
                    .orreryText(.body)
                    .foregroundStyle(Color.orrery(.inkPrimary))
                    .wrapsFully()
                Text(row.detail)
                    .orreryText(.caption)
                    .foregroundStyle(Color.orrery(.inkSecondary))
                    .wrapsFully()
            }
            .accessibilityElement(children: .combine)
            .accessibilityLabel(row.accessibilityLabel)
        }
        .accessibilityIdentifier("file-row-\(row.name)")
    }
}

/// The files an approval is about, or nothing when the daemon names none for it.
struct ApprovalFilesCard: View {
    let item: MobileAttentionItem

    var body: some View {
        let rows = FileModel.rows(item)
        let note = FileModel.note(item.files)
        if !rows.isEmpty || note != nil {
            CardSection(header: "Files") {
                if let note { NoteText(note) }
                ForEach(rows) { FileLinkRow(row: $0, runId: item.runId) }
            }
        }
    }
}

/// One file: a preview when it is here and this phone may have it, and until then or otherwise a
/// card with its name, kind and size.
struct FileScreen: View {
    let snapshot: CompanionSnapshot
    let runId: String
    let ref: MobileFileRef
    @Environment(\.fileAccess) private var access
    @Environment(\.scenePhase) private var scenePhase
    @State private var stage = FileStage()
    /// The bytes the person said yes to over a network that costs.
    @State private var allowed = 0
    @State private var attempt = 0
    #if os(iOS)
    @State private var sharing = false
    #endif

    private var question: FileQuestion {
        FileQuestion(
            item: snapshot.file(ref, runId: runId), rights: FileRights.of(snapshot.session?.data),
            authority: snapshot.session?.context, allowed: allowed, attempt: attempt, inFront: scenePhase != .background)
    }

    var body: some View {
        let question = self.question
        Group {
            if let item = question.item {
                // One view whichever of the two it shows, so that the work is not begun again when
                // the card gives way to the preview. An answer to another question is not shown.
                ZStack { content(stage.preview(for: question) ?? FilePreview(listed: item), question.rights) }
                    .accessibilityElement(children: .contain)
                    .task(id: question) { await open(question) }
            } else {
                // The data that listed it is gone, and so is what was shown of it.
                ScreenColumn {
                    CardSection { NoteText(FileWords.unlisted, strong: true) }
                }
            }
        }
        // At once, and also when it changes back before the work for it began.
        .onChange(of: question) { _, next in
            stage.turn(to: next)
            #if os(iOS)
            sharing = false
            #endif
        }
        .navigationTitle("File")
        .accessibilityIdentifier("screen.file")
    }

    private func open(_ question: FileQuestion) async {
        guard question.inFront, let item = question.item else { return }
        let turn = stage.begin(question)
        // No place to keep a file on this phone.
        guard let access else {
            return show(FilePreview(listed: item, phase: .card(.noBytes(question.rights == .contents ? .notStored : .withheld))), turn)
        }
        await FileOpening.open(item, rights: question.rights, service: access.service, allowed: question.allowed) { next in
            await show(next, turn)
        }
    }

    private func show(_ next: FilePreview, _ turn: Int) {
        guard stage.show(next, turn: turn) else { return }
        if next.phase == .card(.noBytes(.revoked)) { access?.onRevoked() }
    }

    @ViewBuilder
    private func content(_ preview: FilePreview, _ rights: FileRights) -> some View {
        if let file = preview.shared(rights) {
            shown(file)
        } else {
            ScreenColumn {
                CardSection {
                    Text(verbatim: preview.file.name)
                        .orreryText(.title)
                        .foregroundStyle(Color.orrery(.inkPrimary))
                        .wrapsFully()
                        // A bare file name is no label a person can follow by ear.
                        .accessibilityLabel("File named \(preview.file.name)")
                        .accessibilityAddTraits(.isHeader)
                    FactRowView(fact: FactRow("Kind", FileWords.kind(preview.file.mediaType)))
                    FactRowView(fact: FactRow("Size", FileWords.size(preview.file.size)))
                    FactRowView(fact: FactRow("Media type", preview.file.mediaType, machine: true))
                }
                CardSection { state(preview.phase) }
            }
        }
    }

    @ViewBuilder
    private func state(_ phase: FilePreview.Phase) -> some View {
        switch phase {
        case .asking, .shown:
            ProgressView(FileWords.asking).orreryText(.body)
        case .fetching(let received, let size):
            ProgressView(value: Double(received), total: Double(max(size, 1))) {
                Text("Fetching").orreryText(.body)
            } currentValueLabel: {
                Text(FileWords.progress(received, of: size)).orreryText(.label)
            }
            .tint(Color.orrery(.accent))
        case .waitsForTap(let remaining):
            NoteText(FileWords.costs(remaining), strong: true)
            Button(FileWords.fetchButton(remaining)) {
                allowed = remaining
                attempt += 1
            }
            .orreryButton()
            .accessibilityIdentifier("file-fetch")
        case .card(let reason):
            NoteText(FileWords.reason(reason), strong: true)
                .accessibilityIdentifier("file-note")
            if reason.offersRetry {
                Button("Try again") { attempt += 1 }
                    .orreryButton()
                    .accessibilityIdentifier("file-retry")
            }
        }
    }

    /// The viewer takes the screen, with the name above it. No scrolling column here: a document
    /// scrolls and a picture is moved and zoomed inside its own viewer.
    private func shown(_ file: FetchedFile) -> some View {
        VStack(alignment: .leading, spacing: 0) {
            VStack(alignment: .leading, spacing: OrrerySpacing.space0_5) {
                Text(verbatim: file.description.name)
                    .orreryText(.bodyStrong)
                    .foregroundStyle(Color.orrery(.inkPrimary))
                    .lineLimit(2)
                    .truncationMode(.middle)
                Text("\(FileWords.kind(file.description.mediaType)), \(FileWords.size(file.description.size))")
                    .orreryText(.caption)
                    .foregroundStyle(Color.orrery(.inkSecondary))
            }
            // The viewer below is named with both.
            .accessibilityHidden(true)
            .padding(.horizontal, OrrerySpacing.space4)
            .padding(.vertical, OrrerySpacing.space3)
            FileViewerView(file: file)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .background(Color.orrery(.surfaceBase))
        #if os(iOS)
        .toolbar {
            ToolbarItem(placement: .primaryAction) {
                Button("Share", systemImage: "square.and.arrow.up") { sharing = true }
                    .accessibilityIdentifier("file-share")
            }
        }
        .sheet(isPresented: $sharing) { ShareSheet(file: file).presentationDetents([.medium, .large]) }
        #endif
    }
}
#endif
