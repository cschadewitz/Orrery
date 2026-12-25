// What the phone may offer to do (#476), and the words for every step of it. Foundation only, so
// the rules are tested on Linux; the SwiftUI views only draw them.
//
// - A phone offers commands only when its session lists the `commands` capability, its policy is
//   `commands`, it registered a confirmation key at pairing, and the catalog serves the kind.
// - `cancel` is offered on a run not yet ended.
// - Gate answers stay on the desktop, except a phone gate (protocol 2.172). A gate's question,
//   option ids and labels are its workflow author's text, and an id such as `approve` says
//   nothing about what the option does there, so the phone cannot show the decision the desktop
//   shows. A gate its workflow marks `phone: continue-or-stop` is different: the daemon verified
//   from the run's pinned graph that one option continues and the other stops the run, and sends
//   `phoneGate` with the ids only. The phone then words it itself ("Let <workflow> continue past
//   <step>?", Continue, Stop the run) and nothing the author wrote is shown. The feature is
//   detected by presence alone: an item or presentation without `phoneGate`, or with a shape
//   this build does not know, is answered on the desktop, whatever the protocol version.
// - Any other gate: the approval screen sends no answer preparation and says "Answer this one in
//   Orrery on your desktop.", and its answer presentation is never confirmable here. The daemon
//   refuses those answers anyway (`not-available`, no option ids, no nonce).
// - The consequence is worded here from the presentation's key and ids; nothing a run wrote is
//   shown as one, and a key this build does not know offers nothing.
// - A tapped notification never acts: it only opens Attention.

import Foundation
import OrreryTransport
import OrreryVault
import OrreryWire

/// Whether this phone may send commands, and if not, what would let it.
public enum CommandAccess: Sendable, Hashable {
    /// The owner allowed commands for this phone, and it has a confirmation key.
    case enabled
    /// View only. The owner can allow commands for this phone on the desktop.
    case readOnly
    /// Paired before commands, or without a confirmation key: it pairs again first.
    case needsPairing

    public static func of(session: MobileSessionData?, hasConfirmationKey: Bool) -> CommandAccess {
        guard hasConfirmationKey else { return .needsPairing }
        guard let session else { return .readOnly }
        let listed = session.capabilities.contains(MobileContract.commandsCapability)
        return listed && session.policy?.mode == "commands" ? .enabled : .readOnly
    }

    /// The notice that leads every screen.
    public var title: String {
        switch self {
        case .enabled: "Commands on. Each one asks for Face ID or your passcode."
        case .readOnly, .needsPairing: Words.viewOnly
        }
    }

    public var detail: String {
        switch self {
        case .enabled:
            "This phone can cancel a run, and answer Continue or Stop the run where a workflow marks a gate for the phone. You confirm each command, and it is sent once. Other decisions are answered on your desktop. Nothing is queued to send later, and a notification never acts."
        case .readOnly:
            "This phone reads runs and what waits on you. To cancel runs here, allow commands for this phone in Orrery on your desktop."
        case .needsPairing:
            "This phone reads runs and what waits on you. It was paired without a key to confirm commands. To cancel runs here, pair it again from Orrery on your desktop, then allow commands for it."
        }
    }

    /// The one line a screen shows where an action would be.
    public var actionNote: String {
        switch self {
        case .enabled: ""
        case .readOnly: "View only. Allow commands for this phone in Orrery on your desktop."
        case .needsPairing: "View only. Pair this phone again from Orrery on your desktop to cancel runs here."
        }
    }
}

/// What a person may do about one attention item from this phone: answer a phone gate with
/// Continue or Stop the run, or answer it on the desktop. The sentence says why.
public enum AnswerOffer: Sendable, Hashable {
    /// Not from a phone; the sentence says why.
    case desktopOnly(String)
    /// A gate the daemon verified as continue-or-stop (protocol 2.172), named exactly.
    case phoneGate(PhoneGateOffer)

    /// A gate a phone could otherwise name exactly: it is answered on the desktop, since its
    /// options' meaning is author text the phone never gets.
    public static let desktopText = "Answer this one in Orrery on your desktop."

    public static func of(_ row: MobileAttentionRow) -> AnswerOffer {
        guard case .known(let item) = row else { return .desktopOnly("This app does not answer this kind of item. Decide on your desktop.") }
        guard item.state == .pending else { return .desktopOnly("This is no longer waiting.") }
        switch item.source {
        case .permission: return .desktopOnly("Permission asks are answered on your desktop.")
        case .failure: return .desktopOnly("A failed run is reviewed on your desktop.")
        case .gate: break
        }
        guard item.lifetime == .durable else {
            return .desktopOnly("A live ask ends with the step that asked. Answer it on your desktop.")
        }
        guard item.evidence.completeness == .complete else {
            return .desktopOnly("Some of what this decision rests on was left out. Decide on your desktop.")
        }
        guard item.stepRunId != nil, item.requestId != nil else {
            return .desktopOnly("This decision cannot be named exactly from the phone. Decide on your desktop.")
        }
        // Presence alone: no marker, or a shape this build does not know, keeps the desktop.
        guard let gate = item.phoneGate, gate.isContinueOrStop, let step = item.stepRunId, let request = item.requestId else {
            return .desktopOnly(desktopText)
        }
        return .phoneGate(PhoneGateOffer(runId: item.runId, stepRunId: step, requestId: request, gate: gate))
    }
}

/// A phone gate's two answers, worded by Orrery from its ids: never the gate's own question or
/// labels.
public struct PhoneGateOffer: Sendable, Hashable {
    public let runId: String
    public let stepRunId: String
    public let requestId: String
    public let gate: MobilePhoneGate

    public init(runId: String, stepRunId: String, requestId: String, gate: MobilePhoneGate) {
        self.runId = runId
        self.stepRunId = stepRunId
        self.requestId = requestId
        self.gate = gate
    }

    /// "Let <workflow> continue past <step>?"
    public var question: String { gate.question }
    public static let continueLabel = MobilePhoneGate.continueWords
    public static let stopLabel = MobilePhoneGate.stopWords
    /// Under the question: what either answer does, and when.
    public static let note =
        "Your answer is recorded now. It takes effect when the run is resumed in Orrery on your desktop."

    public var continueIntent: CommandIntent {
        .answer(runId: runId, stepRunId: stepRunId, requestId: requestId, optionId: gate.continueOptionId)
    }

    public var stopIntent: CommandIntent {
        .answer(runId: runId, stepRunId: stepRunId, requestId: requestId, optionId: gate.stopOptionId)
    }
}

public enum CancelOffer {
    /// A run that has not ended may be cancelled. One that ended has nothing to cancel.
    public static func allows(_ status: MobileDisplayStatus) -> Bool {
        switch status {
        case .succeeded, .failed, .cancelled: false
        case .running, .waiting, .blocked, .held, .stale: true
        }
    }
}

/// The confirm sheet: what the command is, where it goes and what it does.
public struct CommandConfirmation: Sendable, Hashable, Identifiable {
    public var id: String { presentation.presentationRevision }
    public let intent: CommandIntent
    public let presentation: MobileCommandPresentation
    public let host: String
    /// Above the facts, when the sheet came back after a refusal (stale, nonce, not confirmed).
    public let notice: String?

    public init(intent: CommandIntent, presentation: MobileCommandPresentation, host: String, notice: String? = nil) {
        self.intent = intent
        self.presentation = presentation
        self.host = host
        self.notice = notice
    }

    /// The phone gate this answer confirms: an answer whose presentation carries a marker of a
    /// shape this build knows. Nil for anything else, and then no answer is confirmable.
    public var phoneGate: MobilePhoneGate? {
        guard intent.kind == .answer, let gate = presentation.phoneGate, gate.isContinueOrStop else { return nil }
        return gate
    }

    /// Which of the phone gate's two answers this is: "Continue" or "Stop the run".
    public var phoneGateAnswer: String? {
        switch phoneGate?.answer(for: intent.optionId) {
        case .proceed?: return MobilePhoneGate.continueWords
        case .stop?: return MobilePhoneGate.stopWords
        case nil: return nil
        }
    }

    /// Whether this confirms Stop the run, which cannot be taken back once the run resumes.
    public var stopsTheRun: Bool {
        phoneGate?.answer(for: intent.optionId) == .stop
    }

    public var title: String {
        switch intent.kind {
        case .answer: phoneGate?.question ?? "Answer this decision?"
        case .cancel: "Cancel this run?"
        case .launch: "Not available"
        }
    }

    public var facts: [FactRow] {
        var rows = [FactRow("Host", host, machine: true)]
        if let run = intent.target["runId"] { rows.append(FactRow("Run", run, machine: true)) }
        if let step = intent.target["stepRunId"] { rows.append(FactRow("Step", step, machine: true)) }
        if let request = intent.target["requestId"] { rows.append(FactRow("Input", request, machine: true)) }
        if let answer = phoneGateAnswer { rows.append(FactRow("Answer", answer)) }
        return rows
    }

    /// The consequence, worded from the key and the ids. Nil when this build does not know the
    /// key, and then nothing may be confirmed.
    public var consequence: String? {
        let run = intent.target["runId"] ?? ""
        switch presentation.consequence {
        case .cancelRun?:
            return "Cancel run \(run) and the runs it is waiting on. Work in progress stops."
        case .answerContinue?:
            // The key, the marker and the chosen id must agree, or nothing is worded.
            guard let gate = phoneGate, gate.answer(for: intent.optionId) == .proceed else { return nil }
            return "Answer Continue for \(gate.stepName) in run \(run) of \(gate.workflowId). When the run is resumed in Orrery on your desktop, it continues past \(gate.stepName)."
        case .answerStop?:
            guard let gate = phoneGate, gate.answer(for: intent.optionId) == .stop else { return nil }
            return "Answer Stop the run for \(gate.stepName) in run \(run) of \(gate.workflowId). When the run is resumed in Orrery on your desktop, it stops at \(gate.stepName) and does not finish."
        case .answerRecordOnly?, .launchWorkflow?, nil:
            // Any other gate answer stays on the desktop: an option id alone does not say what
            // the person would be choosing. A launch is never sent.
            return nil
        }
    }

    /// Whether the run continues by itself after this command: the contract says so per key.
    public var followUp: String? {
        switch presentation.consequence {
        case .answerRecordOnly?: "This records the answer only. The run continues when it is resumed on your desktop."
        case .answerContinue?, .answerStop?:
            "This records the answer only. Nothing moves until the run is resumed on your desktop."
        case .cancelRun?: "The run shows Cancel requested until it confirms the cancel."
        default: nil
        }
    }

    public var evidenceNote: String? {
        Words.evidence(presentation.evidence.completeness)
    }

    /// A cancel, or a phone gate's Continue or Stop the run; never any other answer.
    public var canConfirm: Bool {
        guard presentation.actionable, consequence != nil, intent.matches(presentation) else { return false }
        switch intent.kind {
        case .cancel: return true
        case .answer: return phoneGateAnswer != nil
        case .launch: return false
        }
    }

    public var confirmLabel: String {
        switch intent.kind {
        case .answer: phoneGateAnswer.map { "Confirm \($0)" } ?? "Confirm answer"
        case .cancel: "Confirm cancel"
        case .launch: "Confirm"
        }
    }

    public static let confirmHint = "Asks for Face ID or your passcode, then sends this command once."
}

/// Words for refusals, failures and outcomes. Fixed sentences: never a server's text.
public enum CommandWords {
    public static func refusal(_ reason: MobileCommandRefusal) -> String {
        switch reason {
        case .stale: "This changed since you looked. Review it again."
        case .nonce: "The confirmation took too long. Review it and confirm again."
        case .notAvailable:
            "This can no longer be done from the phone. It may already be answered or ended, or it needs your desktop."
        case .evidenceIncomplete: "Some of what this decision rests on could not be sent to the phone. Decide on your desktop."
        case .signature: "This phone's confirmation could not be verified. Nothing was done. Pair this phone again if it keeps happening."
        case .conflict: "This phone already used that command for something else. Nothing was done. Try again."
        case .kindUnknown, .kindReserved, .notInCatalog: "This server does not take that command from a phone."
        }
    }

    public static func failure(_ failure: CommandFailure) -> String {
        switch failure {
        case .refused(let reason): refusal(reason)
        case .forbidden: "Commands are off for this phone. Allow commands for it in Orrery on your desktop."
        case .revoked: "This phone's access was revoked. Pair it again from Orrery on your desktop."
        case .rateLimited: "Too many commands in a minute. Nothing was sent. Wait, then try again."
        case .unavailable: "Orrery could not be reached. Nothing was sent. Try again when connected."
        case .unreadable: "The answer could not be read, so nothing was sent."
        case .noConfirmationKey: AccessWords.needsPairing
        case .notConfirmed: "Not confirmed. Nothing was sent."
        case .notStored: "This phone could not keep a record of the command, so it was not sent."
        case .busy: "An earlier command has not settled yet. Check it before sending another."
        case .recordUnreadable:
            "This phone could not read its record of an earlier command, so nothing was sent. Unlock the phone and try again."
        case .recordUndecodable: undecodableRecord
        }
    }

    /// A resolved outcome, as the person reads it.
    public static func outcome(_ resolution: MobileCommandResolution) -> String {
        switch resolution.outcome {
        case .recorded: "Answer recorded. It takes effect when the run is resumed in Orrery on your desktop."
        case .cancelled: "Run cancelled."
        case .requested: "Cancel requested. The run has not confirmed it yet."
        case .ended: "The run had already ended. Nothing was cancelled."
        case .unknown: "The run ended. This phone cannot tell whether this cancel did it."
        case .admitted, .notAdmitted: "Done. Check the run on your desktop."
        }
    }

    /// The record of an earlier command is there but cannot be read. Nothing is sent until the
    /// person checks on the desktop and discards it.
    public static let undecodableRecord =
        "This phone cannot read its record of an earlier answer or cancel. Check that command in Orrery on your desktop before you discard this record. Nothing new is sent until then."
    public static let undecodableTitle = "Check an earlier command"
    public static let discardRecord = "Discard record"
    public static let discardHint =
        "Deletes this phone's unreadable record of the earlier command. It does not undo or cancel that command."

    public static let unknown = "Sent. The outcome is not known yet. Check again; it will not be sent twice."
    public static let unknownCanSend =
        "Orrery has no record of this command yet. You can send the same confirmed command again, or check again."
    public static let notSent = "Not sent. Orrery has no record of it, and its confirmation has expired. Review it again to answer."

    /// The run detail's line while a cancel from this phone waits for the run to confirm it.
    public static func cancelState(outcome: MobileCommandOutcome, runStatus: MobileDisplayStatus?) -> String {
        switch (outcome, runStatus) {
        case (_, .cancelled?): "Run cancelled."
        case (_, .succeeded?), (_, .failed?): "The run ended before it was cancelled."
        case (.requested, _): "Cancel requested from this phone. The run has not confirmed it yet."
        default: outcome == .cancelled ? "Run cancelled." : "Cancel sent from this phone."
        }
    }
}

enum AccessWords {
    static let needsPairing =
        "This phone has no key to confirm commands. Pair it again from Orrery on your desktop, then allow commands for it."
}

/// What the screens ask of the command layer. The live app hands it a `CommandRunner`; the
/// fixtures a synthetic one that sends nothing.
public protocol CommandService: Sendable {
    func catalog() async -> Result<MobileCatalog, CommandFailure>
    func prepare(_ intent: CommandIntent) async -> Result<MobileCommandPresentation, CommandFailure>
    func confirm(_ presentation: MobileCommandPresentation, intent: CommandIntent) async -> CommandProgress
    func refresh() async -> CommandProgress?
    func sendAgain() async -> CommandProgress
    func dismiss() async
    /// The person chose to discard a record of an earlier command that cannot be read.
    @discardableResult func discardUnreadableRecord() async -> Bool
}

extension CommandRunner: CommandService {}

/// The step a sheet shows after a confirmation, decided from its progress.
public enum CommandStep: Sendable, Hashable {
    /// Show the confirm sheet again for a fresh confirmation, with this notice.
    case confirmAgain(String)
    /// Show this outcome.
    case outcome(CommandOutcomeModel)

    public static func after(_ progress: CommandProgress) -> CommandStep {
        switch progress {
        case .failed(.refused(.stale)): .confirmAgain(CommandWords.refusal(.stale))
        case .failed(.refused(.nonce)): .confirmAgain(CommandWords.refusal(.nonce))
        case .failed(.notConfirmed): .confirmAgain(CommandWords.failure(.notConfirmed))
        default: .outcome(CommandOutcomeModel(progress))
        }
    }
}

/// The outcome sheet.
public struct CommandOutcomeModel: Sendable, Hashable {
    public enum Tone: Sendable, Hashable { case done, pending, failed }
    public let title: String
    public let text: String
    public let tone: Tone
    /// Ask the daemon again; never a send.
    public let offersCheck: Bool
    /// Send the very same signed command again, by the person's choice.
    public let offersSendAgain: Bool
    /// Discard an earlier command's record that cannot be read, by the person's choice.
    public let offersDiscard: Bool
    public let runId: String?
    public let outcome: MobileCommandOutcome?

    public init(_ progress: CommandProgress) {
        switch progress {
        case .resolved(let command, let resolution):
            title = command.kind == "cancel" ? "Cancel" : "Answer"
            text = CommandWords.outcome(resolution)
            tone = resolution.outcome == .requested ? .pending : .done
            offersCheck = false
            offersSendAgain = false
            offersDiscard = false
            runId = resolution.runId ?? command.target["runId"]
            outcome = resolution.outcome
        case .unknown(let command, let canSendAgain):
            title = "Outcome not known yet"
            text = canSendAgain ? CommandWords.unknownCanSend : CommandWords.unknown
            tone = .pending
            offersCheck = true
            offersSendAgain = canSendAgain
            offersDiscard = false
            runId = command.target["runId"]
            outcome = nil
        case .notSent(let command):
            title = "Not sent"
            text = CommandWords.notSent
            tone = .failed
            offersCheck = false
            offersSendAgain = false
            offersDiscard = false
            runId = command.target["runId"]
            outcome = nil
        case .failed(let failure):
            title = failure == .recordUndecodable ? CommandWords.undecodableTitle : "Not done"
            text = CommandWords.failure(failure)
            tone = .failed
            offersCheck = failure == .busy
            offersSendAgain = false
            offersDiscard = failure == .recordUndecodable
            runId = nil
            outcome = nil
        }
    }

    /// What VoiceOver reads first: the state in words, never a colour.
    public var accessibilityLabel: String { "\(title). \(text)" }
}
