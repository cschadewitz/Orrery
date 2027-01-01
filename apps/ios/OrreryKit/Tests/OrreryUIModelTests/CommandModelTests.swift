// What the phone may offer to do (#476) and the words it uses, over the shared fixtures.

import Foundation
import OrreryFixtures
import OrreryTransport
import OrreryUI
import OrreryVault
import OrreryWire
import XCTest

final class CommandModelTests: XCTestCase {
    func source() throws -> FixtureDataSource {
        try FixtureDataSource(directory: Fixtures.directory)
    }

    func service() throws -> FixtureCommandService {
        try FixtureCommandService(commands: Data(contentsOf: Fixtures.directory.appendingPathComponent("commands.json")))
    }

    func testCommandsNeedThePolicyTheCapabilityAndAKey() throws {
        let source = try source()
        let readOnly = source.snapshot(.connected).session?.data
        let on = source.snapshot(.connected, commands: .on).session?.data
        XCTAssertEqual(CommandAccess.of(session: readOnly, hasConfirmationKey: true), .readOnly)
        XCTAssertEqual(CommandAccess.of(session: on, hasConfirmationKey: true), .enabled)
        XCTAssertEqual(CommandAccess.of(session: on, hasConfirmationKey: false), .needsPairing)
        XCTAssertEqual(CommandAccess.of(session: nil, hasConfirmationKey: true), .readOnly)
        // The capability alone, or the policy alone, enables nothing.
        var policyOnly = try XCTUnwrap(on)
        policyOnly.capabilities.removeAll { $0 == "commands" }
        XCTAssertEqual(CommandAccess.of(session: policyOnly, hasConfirmationKey: true), .readOnly)
        var capabilityOnly = try XCTUnwrap(on)
        capabilityOnly.policy = MobileSessionPolicy(mode: "read-only")
        XCTAssertEqual(CommandAccess.of(session: capabilityOnly, hasConfirmationKey: true), .readOnly)
        // The session's mode stays read-only: commands are a capability, never a mode.
        XCTAssertEqual(on?.mode, .readOnly)
    }

    func testTheNoticeSaysHowToEnableCommands() {
        XCTAssertTrue(CommandAccess.readOnly.actionNote.contains("Allow commands for this phone in Orrery on your desktop"))
        XCTAssertTrue(CommandAccess.needsPairing.actionNote.contains("Pair this phone again"))
        XCTAssertTrue(CommandAccess.needsPairing.detail.contains("pair it again"))
        XCTAssertTrue(CommandAccess.enabled.title.contains("Face ID or your passcode"))
        XCTAssertTrue(CommandAccess.enabled.detail.contains("a notification never acts"))
    }

    func testEveryGateIsAnsweredOnTheDesktop() throws {
        let items = try source().attention.data.items
        // A pending durable gate with complete evidence, which a phone could name exactly: still
        // the desktop, since what its options mean is author text the phone never gets.
        XCTAssertEqual(AnswerOffer.of(items[0]), .desktopOnly(AnswerOffer.desktopText))
        XCTAssertEqual(AnswerOffer.desktopText, "Answer this one in Orrery on your desktop.")
        XCTAssertEqual(AnswerOffer.of(items[1]), .desktopOnly("Permission asks are answered on your desktop."))
        XCTAssertEqual(AnswerOffer.of(items[2]), .desktopOnly("A failed run is reviewed on your desktop."))
    }

    func testOnlyARunThatHasNotEndedCanBeCancelled() {
        XCTAssertEqual(
            MobileDisplayStatus.allCases.filter(CancelOffer.allows), [.running, .waiting, .blocked, .held, .stale])
    }

    func testNoAnswerIsConfirmableOnThePhone() async throws {
        let service = try service()
        // The old option probe, an id the gate declares and one it does not: the fixture service
        // presents every answer as the daemon does, not available, with no options and no nonce.
        let intents = ["orrery-phone-options", "approve", "roll-back"].map {
            CommandIntent.answer(
                runId: "synthetic-run-waiting", stepRunId: "synthetic-step-review", requestId: "synthetic-input-durable",
                optionId: $0)
        }
        for intent in intents {
            let presentation = try await service.prepare(intent).get()
            XCTAssertFalse(presentation.actionable)
            XCTAssertEqual(presentation.blocked, .notAvailable)
            XCTAssertNil(presentation.options)
            XCTAssertNil(presentation.nonce)
            XCTAssertFalse(CommandConfirmation(intent: intent, presentation: presentation, host: "h").canConfirm)
        }
        // Even a presentation that offered a nonce for an allowlisted-looking id is never
        // confirmable here, and the id is not shown as the answer.
        let offered = try MobileWire.parsePresentation(Fixtures.command("presentation")).get()
        XCTAssertTrue(offered.actionable)
        let intent = CommandIntent.answer(
            runId: "synthetic-run-1", stepRunId: "synthetic-step-1", requestId: "synthetic-request-1", optionId: "approve")
        let confirmation = CommandConfirmation(intent: intent, presentation: offered, host: "h")
        XCTAssertNil(confirmation.consequence)
        XCTAssertFalse(confirmation.canConfirm)
        XCTAssertEqual(confirmation.facts.map(\.label), ["Host", "Run", "Step", "Input"])
    }

    func testACancelIsWordedAsRequestedUntilTheRunConfirms() async throws {
        let service = try service()
        let intent = CommandIntent.cancel(runId: "synthetic-run-waiting")
        let presentation = try await service.prepare(intent).get()
        let confirmation = CommandConfirmation(intent: intent, presentation: presentation, host: "host.example.invalid")
        XCTAssertEqual(confirmation.title, "Cancel this run?")
        XCTAssertEqual(confirmation.confirmLabel, "Confirm cancel")
        guard case .resolved(_, let resolution) = await service.confirm(presentation, intent: intent) else {
            return XCTFail("resolved")
        }
        XCTAssertEqual(resolution.outcome, .requested)
        XCTAssertEqual(CommandWords.cancelState(outcome: .requested, runStatus: .running),
            "Cancel requested from this phone. The run has not confirmed it yet.")
        XCTAssertEqual(CommandWords.cancelState(outcome: .requested, runStatus: .cancelled), "Run cancelled.")
    }

    func testAnUnknownConsequenceOffersNothing() throws {
        let cancel = try MobileWire.parsePresentation(Fixtures.command("presentation-cancel")).get()
        let intent = CommandIntent.cancel(runId: try XCTUnwrap(cancel.target["runId"]))
        XCTAssertTrue(CommandConfirmation(intent: intent, presentation: cancel, host: "h").canConfirm)
        let value = Fixtures.command("presentation-cancel").setting("consequence", "key", to: .string("FUTURE_KEY"))
        let presentation = try MobileWire.parsePresentation(value).get()
        let confirmation = CommandConfirmation(intent: intent, presentation: presentation, host: "h")
        XCTAssertNil(confirmation.consequence)
        XCTAssertFalse(confirmation.canConfirm)
    }

    func testStaleAndLapsedConfirmationsAskAgain() {
        XCTAssertEqual(CommandStep.after(.failed(.refused(.stale))), .confirmAgain(CommandWords.refusal(.stale)))
        XCTAssertEqual(CommandStep.after(.failed(.refused(.nonce))), .confirmAgain(CommandWords.refusal(.nonce)))
        XCTAssertEqual(CommandStep.after(.failed(.notConfirmed)), .confirmAgain("Not confirmed. Nothing was sent."))
        guard case .outcome(let model) = CommandStep.after(.failed(.refused(.notAvailable))) else { return XCTFail() }
        XCTAssertEqual(model.tone, .failed)
    }

    func testEveryRefusalAndFailureHasPlainWords() {
        for reason in MobileCommandRefusal.allCases {
            let text = CommandWords.refusal(reason)
            XCTAssertFalse(text.isEmpty)
            XCTAssertFalse(text.contains(reason.rawValue), "\(reason) is worded, not named")
        }
        let failures: [CommandFailure] = [
            .forbidden, .revoked, .rateLimited, .unavailable, .unreadable, .noConfirmationKey, .notConfirmed, .notStored, .busy,
            .recordUnreadable, .recordUndecodable,
        ]
        for failure in failures { XCTAssertFalse(CommandWords.failure(failure).isEmpty) }
        XCTAssertTrue(CommandWords.failure(.forbidden).contains("Allow commands"))
    }

    func testAnUnknownOutcomeOffersACheckAndNeverANewCommand() {
        let command = PendingCommand(
            enrollmentId: "e", commandId: "cmd-0123456789abcdef", kind: "cancel", target: ["runId": "r"], payload: [:],
            presentationRevision: "p", nonce: String(repeating: "n", count: 40), signature: "s", expiresAt: nil, signedAt: 0)
        let unknown = CommandOutcomeModel(.unknown(command, canSendAgain: false))
        XCTAssertTrue(unknown.offersCheck)
        XCTAssertFalse(unknown.offersSendAgain)
        XCTAssertEqual(unknown.text, CommandWords.unknown)
        let resendable = CommandOutcomeModel(.unknown(command, canSendAgain: true))
        XCTAssertTrue(resendable.offersSendAgain)
        let notSent = CommandOutcomeModel(.notSent(command))
        XCTAssertFalse(notSent.offersSendAgain)
        XCTAssertFalse(notSent.offersCheck)
    }

    func testAnUndecodableRecordAsksForTheDesktopAndOffersOnlyADiscard() {
        let model = CommandOutcomeModel(.failed(.recordUndecodable))
        XCTAssertEqual(
            model.text,
            "This phone cannot read its record of an earlier answer or cancel. Check that command in Orrery on your desktop before you discard this record. Nothing new is sent until then.")
        XCTAssertEqual(model.title, CommandWords.undecodableTitle)
        XCTAssertTrue(model.offersDiscard)
        XCTAssertFalse(model.offersSendAgain)
        XCTAssertFalse(model.offersCheck)
        XCTAssertEqual(model.tone, .failed)
        // Nothing else offers a discard: a record that only failed to load is kept and retried.
        XCTAssertFalse(CommandOutcomeModel(.failed(.recordUnreadable)).offersDiscard)
        XCTAssertFalse(CommandOutcomeModel(.failed(.busy)).offersDiscard)
        XCTAssertEqual(CommandWords.discardRecord, "Discard record")
    }

    // MARK: - Phone gates (protocol 2.172)

    func phoneGates() throws -> Data {
        try Data(contentsOf: Fixtures.directory.appendingPathComponent("phone-gates.json"))
    }

    func phoneGateService() throws -> FixtureCommandService {
        try FixtureCommandService(
            commands: Data(contentsOf: Fixtures.directory.appendingPathComponent("commands.json")), phoneGates: phoneGates())
    }

    func phoneGateOffer() throws -> PhoneGateOffer {
        let items = try source().withPhoneGates(phoneGates()).attention.data.items
        guard case .phoneGate(let offer) = AnswerOffer.of(items[0]) else { throw XCTSkip("no phone gate offer") }
        return offer
    }

    func testAPhoneGateIsOfferedContinueAndStopTheRun() throws {
        let items = try source().withPhoneGates(phoneGates()).attention.data.items
        let offer = try phoneGateOffer()
        XCTAssertEqual(offer.question, "Let synthetic-release continue past deploy?")
        XCTAssertEqual(PhoneGateOffer.continueLabel, "Continue")
        XCTAssertEqual(PhoneGateOffer.stopLabel, "Stop the run")
        XCTAssertEqual(
            offer.continueIntent,
            .answer(runId: "synthetic-run-release", stepRunId: "synthetic-step-deploy", requestId: "synthetic-input-deploy", optionId: "ship"))
        XCTAssertEqual(offer.stopIntent.optionId, "halt")
        // The unmarked gate after it is still answered on the desktop.
        XCTAssertEqual(AnswerOffer.of(items[1]), .desktopOnly(AnswerOffer.desktopText))
    }

    func testAPhoneGateOfAShapeThisBuildDoesNotKnowStaysOnTheDesktop() throws {
        let items = try source().withPhoneGates(phoneGates()).attention.data.items
        guard case .known(var item) = items[0] else { return XCTFail("known") }
        item.phoneGate?.shape = "approve-or-reject"
        XCTAssertEqual(AnswerOffer.of(.known(item)), .desktopOnly(AnswerOffer.desktopText))
        // No marker at all: the desktop, whatever the protocol version says.
        item.phoneGate = nil
        XCTAssertEqual(AnswerOffer.of(.known(item)), .desktopOnly(AnswerOffer.desktopText))
        // A marker on a gate that is no longer waiting offers nothing.
        guard case .known(var answered) = items[0] else { return XCTFail("known") }
        answered.state = .answered
        XCTAssertEqual(AnswerOffer.of(.known(answered)), .desktopOnly("This is no longer waiting."))
    }

    func testContinueIsConfirmedInOrrerysWords() async throws {
        let offer = try phoneGateOffer()
        let intent = offer.continueIntent
        let service = try phoneGateService()
        let presentation = try await service.prepare(intent).get()
        let confirmation = CommandConfirmation(intent: intent, presentation: presentation, host: "h")
        XCTAssertEqual(confirmation.title, "Let synthetic-release continue past deploy?")
        XCTAssertEqual(
            confirmation.consequence,
            "Answer Continue for deploy in run synthetic-run-release of synthetic-release. When the run is resumed in Orrery on your desktop, it continues past deploy.")
        // The phone's words match the daemon's sentence for the same key and ids.
        XCTAssertEqual(confirmation.consequence, presentation.consequenceText)
        XCTAssertTrue(confirmation.canConfirm)
        XCTAssertFalse(confirmation.stopsTheRun)
        XCTAssertEqual(confirmation.confirmLabel, "Confirm Continue")
        // The answer is named by the title, the consequence and the confirm label: no extra row.
        XCTAssertEqual(confirmation.facts.map(\.label), ["Host", "Run", "Step", "Input"])
        XCTAssertNil(confirmation.followUp)
        guard case .resolved(_, let resolution) = await service.confirm(presentation, intent: intent) else {
            return XCTFail("resolved")
        }
        XCTAssertEqual(resolution.outcome, .recorded)
        XCTAssertEqual(
            CommandWords.outcome(resolution), "Answer recorded. It takes effect when the run is resumed in Orrery on your desktop.")
    }

    func testStopTheRunIsConfirmedInOrrerysWords() async throws {
        let offer = try phoneGateOffer()
        let intent = offer.stopIntent
        let presentation = try await phoneGateService().prepare(intent).get()
        let confirmation = CommandConfirmation(intent: intent, presentation: presentation, host: "h")
        XCTAssertEqual(confirmation.title, "Let synthetic-release continue past deploy?")
        XCTAssertEqual(
            confirmation.consequence,
            "Answer Stop the run for deploy in run synthetic-run-release of synthetic-release. When the run is resumed in Orrery on your desktop, it stops at deploy and does not finish.")
        XCTAssertEqual(confirmation.consequence, presentation.consequenceText)
        XCTAssertTrue(confirmation.canConfirm)
        XCTAssertTrue(confirmation.stopsTheRun)
        XCTAssertEqual(confirmation.confirmLabel, "Confirm Stop the run")
    }

    func testAPhoneGateAnswerIsConfirmableOnlyWithItsMarkerAndItsKey() async throws {
        let offer = try phoneGateOffer()
        let intent = offer.continueIntent
        let presentation = try await phoneGateService().prepare(intent).get()
        // No marker: like any other answer, never confirmable here.
        var unmarked = presentation
        unmarked.phoneGate = nil
        XCTAssertFalse(CommandConfirmation(intent: intent, presentation: unmarked, host: "h").canConfirm)
        XCTAssertEqual(CommandConfirmation(intent: intent, presentation: unmarked, host: "h").title, "Answer this decision?")
        // A shape this build does not know.
        var unknown = presentation
        unknown.phoneGate?.shape = "approve-or-reject"
        XCTAssertFalse(CommandConfirmation(intent: intent, presentation: unknown, host: "h").canConfirm)
        // The key says stop, the option continues: nothing is worded, nothing confirmed.
        var crossed = presentation
        crossed.consequenceKey = MobileConsequenceKey.answerStop.rawValue
        let mixed = CommandConfirmation(intent: intent, presentation: crossed, host: "h")
        XCTAssertNil(mixed.consequence)
        XCTAssertFalse(mixed.canConfirm)
        // The record-only key, even with a marker.
        var recordOnly = presentation
        recordOnly.consequenceKey = MobileConsequenceKey.answerRecordOnly.rawValue
        XCTAssertFalse(CommandConfirmation(intent: intent, presentation: recordOnly, host: "h").canConfirm)
        // Not actionable.
        var blocked = presentation
        blocked.actionable = false
        XCTAssertFalse(CommandConfirmation(intent: intent, presentation: blocked, host: "h").canConfirm)
        // Another gate's answer on the same phone is still refused by the fixture daemon.
        let other = CommandIntent.answer(
            runId: "synthetic-run-waiting", stepRunId: "synthetic-step-review", requestId: "synthetic-input-durable",
            optionId: "approve")
        let refused = try await phoneGateService().prepare(other).get()
        XCTAssertFalse(refused.actionable)
        XCTAssertNil(refused.phoneGate)
    }

    func testCommandsOnSaysWhichDecisionsThePhoneAnswers() {
        XCTAssertTrue(CommandAccess.enabled.detail.contains("Continue or Stop the run"))
        XCTAssertTrue(CommandAccess.enabled.detail.contains("Other decisions are answered on your desktop"))
    }

    func testLaunchArgumentsChooseTheCommandFixture() {
        XCTAssertNil(LaunchOptions(arguments: []).commands)
        XCTAssertTrue(LaunchOptions(arguments: []).hasConfirmationKey)
        XCTAssertEqual(LaunchOptions(arguments: ["-orrery-commands", "on"]).commands, .on)
        XCTAssertEqual(LaunchOptions(arguments: ["-orrery-commands", "read-only"]).commands, .readOnly)
        XCTAssertFalse(LaunchOptions(arguments: ["-orrery-commands", "no-key"]).hasConfirmationKey)
        XCTAssertFalse(LaunchOptions(arguments: []).phoneGate)
        XCTAssertTrue(LaunchOptions(arguments: ["-orrery-commands", "on", "-orrery-phone-gate"]).phoneGate)
    }
}
