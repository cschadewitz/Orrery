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

    func testOnlyAPendingDurableGateWithCompleteEvidenceIsAnswerable() throws {
        let items = try source().attention.data.items
        XCTAssertEqual(
            AnswerOffer.of(items[0]),
            .answerable(runId: "synthetic-run-waiting", stepRunId: "synthetic-step-review", requestId: "synthetic-input-durable"))
        guard case .desktopOnly = AnswerOffer.of(items[1]) else { return XCTFail("a live permission ask") }
        guard case .desktopOnly = AnswerOffer.of(items[2]) else { return XCTFail("a failed run") }
    }

    func testOnlyARunThatHasNotEndedCanBeCancelled() {
        XCTAssertEqual(
            MobileDisplayStatus.allCases.filter(CancelOffer.allows), [.running, .waiting, .blocked, .held, .stale])
    }

    func testTheFixtureServicePresentsTheGatesOptionsAndOnlyThose() async throws {
        let service = try service()
        let probe = CommandIntent.answer(
            runId: "synthetic-run-waiting", stepRunId: "synthetic-step-review", requestId: "synthetic-input-durable",
            optionId: OptionProbe.optionId)
        let probed = try await service.prepare(probe).get()
        XCTAssertFalse(probed.actionable)
        XCTAssertEqual(probed.blocked, .notAvailable)
        XCTAssertEqual(probed.options, ["approve", "reject"])

        var chosen = probe
        chosen.payload = ["optionId": "approve"]
        let presentation = try await service.prepare(chosen).get()
        XCTAssertTrue(presentation.actionable)
        let confirmation = CommandConfirmation(intent: chosen, presentation: presentation, host: "host.example.invalid")
        XCTAssertTrue(confirmation.canConfirm)
        XCTAssertEqual(confirmation.title, "Answer this decision?")
        XCTAssertEqual(
            confirmation.consequence,
            "Record option approve as the answer to the decision waiting in run synthetic-run-waiting.")
        XCTAssertEqual(
            confirmation.followUp, "This records the answer only. The run continues when it is resumed on your desktop.")
        XCTAssertEqual(
            confirmation.facts.map(\.label), ["Host", "Run", "Step", "Input", "Option"])

        guard case .resolved(_, let resolution) = await service.confirm(presentation, intent: chosen) else {
            return XCTFail("resolved")
        }
        XCTAssertEqual(CommandWords.outcome(resolution), "Answer recorded. The run continues when it is resumed on your desktop.")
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
        let value = Fixtures.command("presentation").setting("consequence", "key", to: .string("FUTURE_KEY"))
        let presentation = try MobileWire.parsePresentation(value).get()
        let intent = CommandIntent.answer(
            runId: "synthetic-run-1", stepRunId: "synthetic-step-1", requestId: "synthetic-request-1", optionId: "approve")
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

    func testLaunchArgumentsChooseTheCommandFixture() {
        XCTAssertNil(LaunchOptions(arguments: []).commands)
        XCTAssertTrue(LaunchOptions(arguments: []).hasConfirmationKey)
        XCTAssertEqual(LaunchOptions(arguments: ["-orrery-commands", "on"]).commands, .on)
        XCTAssertEqual(LaunchOptions(arguments: ["-orrery-commands", "read-only"]).commands, .readOnly)
        XCTAssertFalse(LaunchOptions(arguments: ["-orrery-commands", "no-key"]).hasConfirmationKey)
    }
}
