// Answering a waiting decision and cancelling a run from the phone (#476). The words and the
// rules are in Model/CommandModel.swift; this file draws them and holds the one flow:
// tap, prepare, confirm sheet, Face ID through the confirmation key's signature, then the outcome.
// A notification tap never reaches any of this.

#if canImport(SwiftUI)
import Foundation
import Observation
import OrreryDesign
import OrreryTransport
import OrreryWire
import SwiftUI

/// The command flow for one session. Owned by the app; the screens reach it through the
/// environment.
@MainActor
@Observable
public final class CommandController {
    public enum Sheet: Identifiable, Equatable {
        case confirm(CommandConfirmation)
        case working(String)
        case outcome(CommandOutcomeModel)

        /// One identity for every stage, so the sheet changes in place from working to confirm to
        /// outcome instead of being dismissed and presented again at each step.
        public var id: String { "command" }
    }

    /// A gate's options, as option discovery presents them, in the app's own words.
    public enum Options: Equatable {
        case loading
        case loaded([ReadableOption])
        case unavailable(String)
    }

    public private(set) var access: CommandAccess
    public private(set) var catalog: MobileCatalog?
    /// The daemon's protocol, as its session reports it: option discovery needs 2.172.
    public private(set) var daemonProtocol: MobileVersion?
    public private(set) var options: [String: Options] = [:]
    /// The last outcome of a command sent from this phone, by run.
    public private(set) var outcomes: [String: MobileCommandOutcome] = [:]
    public var sheet: Sheet?
    /// A sheet shows "Synthetic preview" and sends nothing.
    public let synthetic: Bool

    private let service: any CommandService
    private let host: String
    /// Whether this enrollment registered a confirmation key at pairing.
    private let hasConfirmationKey: Bool
    /// After a command settles: reread, so the screens show the daemon's state, not a guess.
    private let onSettled: @MainActor () -> Void

    public init(
        service: any CommandService, hasConfirmationKey: Bool, host: String, synthetic: Bool,
        onSettled: @escaping @MainActor () -> Void = {}
    ) {
        self.service = service
        self.hasConfirmationKey = hasConfirmationKey
        self.access = hasConfirmationKey ? .readOnly : .needsPairing
        self.host = host
        self.synthetic = synthetic
        self.onSettled = onSettled
    }

    /// What a session read says about commands, as a key that changes when that does.
    public static func sessionKey(_ snapshot: CompanionSnapshot) -> String {
        guard let session = snapshot.session else { return "" }
        return [
            session.context.policyRevision, session.data.policy?.mode ?? "", session.data.capabilities.joined(separator: ","),
            "\(session.data.protocol.major).\(session.data.protocol.minor)",
        ]
        .joined(separator: "|")
    }

    /// The session changed: commands may have been allowed or taken away.
    public func update(_ snapshot: CompanionSnapshot) async {
        let next = CommandAccess.of(session: snapshot.session?.data, hasConfirmationKey: hasConfirmationKey)
        let policyRevision = snapshot.session?.context.policyRevision
        let version = snapshot.session?.data.protocol
        let changed =
            next != access || catalog == nil || (policyRevision != nil && policyRevision != catalog?.policyRevision)
            || version != daemonProtocol
        access = next
        daemonProtocol = version
        guard changed else { return }
        options = [:]
        catalog = nil
        guard next == .enabled else { return }
        if case .success(let read) = await service.catalog() { catalog = read }
    }

    public func serves(_ kind: MobileCommandKind) -> Bool {
        access == .enabled && catalog?.serves(kind) == true
    }

    /// Discover a gate's options (protocol 2.172): ids only, shown in the app's own words, and
    /// only when it can word every one. Nothing here can be confirmed; a chosen option is
    /// prepared again. A daemon before 2.172 is not asked at all.
    public func loadOptions(runId: String, stepRunId: String, requestId: String) async {
        guard serves(.answer), options[requestId] == nil || options[requestId] == .unavailable("") else { return }
        if let early = AnswerChoices.before(daemon: daemonProtocol) {
            options[requestId] = Self.shown(early)
            return
        }
        options[requestId] = .loading
        let discovery = CommandIntent.answerOptions(runId: runId, stepRunId: stepRunId, requestId: requestId)
        switch await service.prepare(discovery) {
        case .success(let presentation):
            options[requestId] = Self.shown(AnswerChoices.of(presentation, for: discovery))
        case .failure(let failure):
            options[requestId] = Self.shown(AnswerChoices.of(failure))
        }
    }

    private static func shown(_ choices: AnswerChoices) -> Options {
        switch choices {
        case .options(let readable): .loaded(readable)
        case .desktopOnly(let why): .unavailable(why)
        }
    }

    /// The person tapped an option or Cancel run: present exactly that command.
    public func choose(_ intent: CommandIntent, notice: String? = nil) async {
        sheet = .working("Asking Orrery what this would do.")
        switch await service.prepare(intent) {
        case .success(let presentation):
            if presentation.actionable {
                sheet = .confirm(CommandConfirmation(intent: intent, presentation: presentation, host: host, notice: notice))
            } else {
                sheet = .outcome(CommandOutcomeModel(.failed(.refused(presentation.blocked ?? .notAvailable))))
            }
        case .failure(let failure):
            sheet = .outcome(CommandOutcomeModel(.failed(failure)))
        }
    }

    /// Confirm: the confirmation key signs (Face ID or the passcode), then the command is sent.
    public func confirm(_ confirmation: CommandConfirmation) async {
        guard confirmation.canConfirm else { return }
        sheet = .working(synthetic ? "Synthetic preview. Nothing is sent." : "Confirm with Face ID or your passcode.")
        let progress = await service.confirm(confirmation.presentation, intent: confirmation.intent)
        show(progress, intent: confirmation.intent)
    }

    /// Look the pending command up again. Never a send.
    public func check() async {
        if let progress = await service.refresh() { show(progress, intent: nil) } else { sheet = nil }
    }

    /// Send the very same signed command again, by the person's choice.
    public func sendAgain() async {
        sheet = .working("Sending the same command again.")
        show(await service.sendAgain(), intent: nil)
    }

    /// The person checked the earlier command on the desktop and chose to discard this phone's
    /// unreadable record of it. Then the slot is read again: a record still there is shown again.
    public func discardRecord() async {
        sheet = .working("Discarding this phone's record.")
        await service.discardUnreadableRecord()
        if let progress = await service.refresh() { show(progress, intent: nil) } else { sheet = nil }
    }

    /// At launch and on foreground: a command confirmed earlier and not yet seen settled.
    public func resumePending() async {
        guard sheet == nil, let progress = await service.refresh(), sheet == nil else { return }
        show(progress, intent: nil)
    }

    public func close() {
        if case .outcome = sheet { Task { await service.dismiss() } }
        sheet = nil
    }

    private func show(_ progress: CommandProgress, intent: CommandIntent?) {
        if case .resolved(let command, let resolution) = progress, let run = resolution.runId ?? command.target["runId"] {
            outcomes[run] = resolution.outcome
        }
        switch CommandStep.after(progress) {
        case .confirmAgain(let notice):
            if let intent {
                Task { await choose(intent, notice: notice) }
            } else {
                sheet = .outcome(CommandOutcomeModel(progress))
            }
        case .outcome(let model):
            sheet = .outcome(model)
        }
        if case .resolved = progress { onSettled() }
        if case .failed(.refused) = progress { onSettled() }
    }
}

extension EnvironmentValues {
    @Entry var commandController: CommandController? = nil
}

/// Where an answer would go on the approval summary: the options, or why there are none here.
struct AnswerCard: View {
    /// Where the card stands: under the question when this phone may answer, at the end of the
    /// screen when it only explains why not.
    enum Place { case options, note }

    let row: MobileAttentionRow
    let place: Place
    @Environment(\.commandController) private var controller

    private var enabled: Bool { controller?.access == .enabled }

    var body: some View {
        switch place {
        case .options: if enabled { card }
        // A generic item has no place for options: it says here why it is answered on the desktop.
        case .note: if !enabled || isGeneric { card }
        }
    }

    private var isGeneric: Bool {
        if case .generic = row { return true }
        return false
    }

    private var card: some View {
        let offer = AnswerOffer.of(row)
        return CardSection(header: "Answer") {
            if let controller, controller.access == .enabled {
                switch offer {
                case .desktopOnly(let why):
                    NoteText(why)
                case .answerable(let runId, let stepRunId, let requestId):
                    if controller.serves(.answer) {
                        options(controller, runId: runId, stepRunId: stepRunId, requestId: requestId)
                    } else {
                        NoteText("This server does not take answers from a phone.")
                    }
                }
            } else {
                NoteText((controller?.access ?? .readOnly).actionNote)
                    .accessibilityIdentifier("command-access-note")
            }
        }
    }

    @ViewBuilder
    private func options(_ controller: CommandController, runId: String, stepRunId: String, requestId: String) -> some View {
        switch controller.options[requestId] {
        case nil, .loading?:
            NoteText("Loading the options this decision offers.")
                .task { await controller.loadOptions(runId: runId, stepRunId: stepRunId, requestId: requestId) }
        case .unavailable(let why)?:
            NoteText(why)
        case .loaded(let choices)?:
            NoteText("Choose an answer. You review it and confirm before anything is sent.")
            ForEach(choices) { option in
                Button {
                    Task {
                        await controller.choose(
                            .answer(runId: runId, stepRunId: stepRunId, requestId: requestId, optionId: option.id))
                    }
                } label: {
                    Text(option.label)
                        .wrapsFully()
                        .frame(maxWidth: .infinity, alignment: .leading)
                }
                .orreryButton()
                .accessibilityLabel("Answer \(option.label)")
                .accessibilityHint("Shows what this answer does before you confirm it")
                .accessibilityIdentifier("answer-option-\(option.id)")
            }
        }
    }
}

/// Cancel run on the run detail, and what became of a cancel sent from this phone.
struct CancelCard: View {
    let run: MobileRun
    @Environment(\.commandController) private var controller

    var body: some View {
        if let controller {
            CardSection(header: "Cancel") {
                if let outcome = controller.outcomes[run.runId] {
                    NoteText(CommandWords.cancelState(outcome: outcome, runStatus: run.status))
                        .accessibilityIdentifier("cancel-state")
                } else if controller.access != .enabled {
                    NoteText(controller.access.actionNote)
                        .accessibilityIdentifier("command-access-note")
                } else if !CancelOffer.allows(run.status) {
                    NoteText("This run has ended. There is nothing to cancel.")
                } else if !controller.serves(.cancel) {
                    NoteText("This server does not take a cancel from a phone.")
                } else {
                    Button {
                        Task { await controller.choose(.cancel(runId: run.runId)) }
                    } label: {
                        Text("Cancel run")
                            .wrapsFully()
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    // A resting control: the danger tone is only on the confirm that commits it.
                    .orreryButton()
                    .accessibilityHint("Shows what cancelling does before you confirm it")
                    .accessibilityIdentifier("cancel-run")
                }
            }
        }
    }
}

/// The sheet over every screen while a command is presented, confirmed or settled.
struct CommandSheetView: View {
    let sheet: CommandController.Sheet
    let controller: CommandController

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: OrrerySpacing.space6) {
                if controller.synthetic {
                    NoteText(Words.syntheticPreview + ". Nothing here is sent to a daemon.")
                }
                content
                // While a command is being signed or sent there is nothing to call off: it is
                // shown to its end. The close is in the content, not the toolbar, so it follows
                // Dynamic Type and the tokens' contrast like every other control.
                if !isWorking {
                    Button(closeLabel) { controller.close() }
                        .orreryButton()
                        .accessibilityIdentifier("command-close")
                }
            }
            .padding(OrrerySpacing.space4)
        }
        .background(Color.orrery(.surfaceBase))
        // On the scroll view, a container, so the screen's identifier does not replace its
        // controls' own.
        .accessibilityIdentifier(screenId)
        .interactiveDismissDisabled(isWorking)
    }

    private var screenId: String {
        switch sheet {
        case .confirm: "screen.command-confirm"
        case .working: "screen.command-working"
        case .outcome: "screen.command-outcome"
        }
    }

    private var isWorking: Bool {
        if case .working = sheet { return true }
        return false
    }

    private var closeLabel: String {
        if case .outcome = sheet { return "Done" }
        return "Don't send"
    }

    @ViewBuilder
    private var content: some View {
        switch sheet {
        case .confirm(let confirmation): ConfirmView(confirmation: confirmation, controller: controller)
        case .working(let text): WorkingView(text: text)
        case .outcome(let model): OutcomeView(model: model, controller: controller)
        }
    }
}

private struct ConfirmView: View {
    let confirmation: CommandConfirmation
    let controller: CommandController

    var body: some View {
        VStack(alignment: .leading, spacing: OrrerySpacing.space6) {
            Text(confirmation.title)
                .orreryText(.title)
                .foregroundStyle(Color.orrery(.inkPrimary))
                .wrapsFully()
                .accessibilityAddTraits(.isHeader)
            if let notice = confirmation.notice {
                CardSection { NoteText(notice, strong: true).accessibilityIdentifier("confirm-notice") }
            }
            CardSection(header: "What") {
                ForEach(confirmation.facts) { FactRowView(fact: $0) }
            }
            CardSection(header: "What it does") {
                if let consequence = confirmation.consequence {
                    NoteText(consequence, strong: true)
                } else {
                    NoteText("This app cannot say what this command would do, so it cannot send it. Use your desktop.")
                }
                if let followUp = confirmation.followUp { NoteText(followUp) }
                if let evidence = confirmation.evidenceNote { NoteText(evidence) }
            }
            if confirmation.canConfirm {
                Button {
                    Task { await controller.confirm(confirmation) }
                } label: {
                    HStack(alignment: .firstTextBaseline, spacing: OrrerySpacing.space1) {
                        // A cancel cannot be taken back: its confirm is the danger tone, led by ✕.
                        if confirmation.intent.kind == .cancel {
                            OrreryGlyph("✕", style: .labelStrong, color: .onAccent)
                        }
                        Text(confirmation.confirmLabel)
                            .wrapsFully()
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                .buttonStyle(.borderedProminent)
                .controlSize(.large)
                .orreryText(.labelStrong)
                .tint(confirmation.intent.kind == .cancel ? Color.orrery(.statusFailed) : Color.orrery(.accent))
                .accessibilityHint(CommandConfirmation.confirmHint)
                .accessibilityIdentifier("command-confirm")
                NoteText(CommandConfirmation.confirmHint)
            }
        }
    }
}

private struct WorkingView: View {
    let text: String

    var body: some View {
        VStack(alignment: .leading, spacing: OrrerySpacing.space3) {
            ProgressView()
                .accessibilityHidden(true)
            NoteText(text, strong: true)
        }
        .accessibilityElement(children: .combine)
    }
}

private struct OutcomeView: View {
    let model: CommandOutcomeModel
    let controller: CommandController

    var body: some View {
        VStack(alignment: .leading, spacing: OrrerySpacing.space6) {
            HStack(alignment: .firstTextBaseline, spacing: OrrerySpacing.space2) {
                // The glyph repeats the title's meaning; the title carries it in words.
                OrreryGlyph(glyph, style: .title, color: tone)
                Text(model.title)
                    .orreryText(.title)
                    .foregroundStyle(Color.orrery(.inkPrimary))
                    .wrapsFully()
                    .accessibilityAddTraits(.isHeader)
            }
            CardSection {
                NoteText(model.text, strong: true)
                    .accessibilityIdentifier("command-outcome-text")
            }
            if model.offersSendAgain {
                Button("Send the same command again") { Task { await controller.sendAgain() } }
                    .orreryButton()
                    .accessibilityHint("Sends the command you already confirmed, under the same id. It is never applied twice.")
                    .accessibilityIdentifier("command-send-again")
            }
            if model.offersDiscard {
                Button(CommandWords.discardRecord, role: .destructive) { Task { await controller.discardRecord() } }
                    .orreryButton()
                    .accessibilityHint(CommandWords.discardHint)
                    .accessibilityIdentifier("command-discard-record")
            }
            if model.offersCheck {
                Button("Check again") { Task { await controller.check() } }
                    .orreryButton()
                    .accessibilityHint("Asks Orrery what became of the command. Sends nothing.")
                    .accessibilityIdentifier("command-check")
            }
        }
    }

    /// The run statuses' own glyphs, from the bundled semantics.
    private var glyph: String {
        switch model.tone {
        case .done: OrreryRunStatus.succeeded.glyph
        case .pending: OrreryRunStatus.waiting.glyph
        case .failed: OrreryRunStatus.failed.glyph
        }
    }

    private var tone: OrreryColorToken {
        switch model.tone {
        case .done: .statusSucceeded
        case .pending: .statusWaiting
        case .failed: .statusFailed
        }
    }
}

/// A sentence in a card: label type, secondary ink unless it carries the point.
struct NoteText: View {
    let text: String
    let strong: Bool

    init(_ text: String, strong: Bool = false) {
        self.text = text
        self.strong = strong
    }

    var body: some View {
        Text(text)
            .orreryText(strong ? .body : .label)
            .foregroundStyle(Color.orrery(strong ? .inkPrimary : .inkSecondary))
            .wrapsFully()
    }
}
#endif
