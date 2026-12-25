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

    func testTheFixtureServiceDiscoversTheGatesOptionsThenPreparesTheChoice() async throws {
        let service = try service()
        let discovery = CommandIntent.answerOptions(
            runId: "synthetic-run-waiting", stepRunId: "synthetic-step-review", requestId: "synthetic-input-durable")
        XCTAssertTrue(discovery.isOptionDiscovery)
        XCTAssertEqual(discovery.payload, [:])
        let discovered = try await service.prepare(discovery).get()
        XCTAssertFalse(discovered.actionable)
        XCTAssertNil(discovered.nonce)
        XCTAssertEqual(discovered.blocked, .optionRequired)
        XCTAssertEqual(discovered.consequence, .answerChooseOption)
        XCTAssertEqual(discovered.options, ["approve", "reject"])
        // Discovery is never confirmable, whatever it says.
        XCTAssertFalse(CommandConfirmation(intent: discovery, presentation: discovered, host: "h").canConfirm)
        guard case .options(let choices) = AnswerChoices.of(discovered, for: discovery) else {
            return XCTFail("the fixture gate's options are readable")
        }
        XCTAssertEqual(choices.map(\.id), ["approve", "reject"])
        XCTAssertEqual(choices.map(\.label), ["Approve", "Reject"])

        // The chosen option is prepared again; only that is confirmed, and it lists no options.
        let chosen = CommandIntent.answer(
            runId: "synthetic-run-waiting", stepRunId: "synthetic-step-review", requestId: "synthetic-input-durable",
            optionId: choices[0].id)
        let presentation = try await service.prepare(chosen).get()
        XCTAssertTrue(presentation.actionable)
        XCTAssertNil(presentation.options)
        let confirmation = CommandConfirmation(intent: chosen, presentation: presentation, host: "host.example.invalid")
        XCTAssertTrue(confirmation.canConfirm)
        XCTAssertEqual(confirmation.title, "Answer this decision?")
        XCTAssertEqual(
            confirmation.consequence, "Record the answer Approve for the decision waiting in run synthetic-run-waiting.")
        XCTAssertEqual(
            confirmation.followUp, "This records the answer only. The run continues when it is resumed on your desktop.")
        XCTAssertEqual(confirmation.facts.map(\.label), ["Host", "Run", "Step", "Input", "Answer"])
        XCTAssertEqual(confirmation.facts.last?.value, "Approve")
        XCTAssertEqual(confirmation.facts.last?.machine, false)

        // An option the gate does not declare is blocked, and lists nothing either.
        let undeclared = CommandIntent.answer(
            runId: "synthetic-run-waiting", stepRunId: "synthetic-step-review", requestId: "synthetic-input-durable",
            optionId: "skip")
        let blocked = try await service.prepare(undeclared).get()
        XCTAssertFalse(blocked.actionable)
        XCTAssertEqual(blocked.blocked, .notAvailable)
        XCTAssertNil(blocked.options)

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

    func testOnlyReadableOptionsAreOfferedAndInTheAppsOwnWords() throws {
        XCTAssertEqual(ReadableOption.all.map(\.id), MobileCommandContract.readableOptionIds)
        XCTAssertEqual(
            ReadableOption.all.map(\.label), ["Approve", "Reject", "Yes", "No", "Continue", "Stop", "Retry", "Skip"])
        XCTAssertNil(ReadableOption(id: "Approve"))
        XCTAssertNil(ReadableOption(id: "ship-to-prod"))
        XCTAssertNil(ReadableOption(id: " approve"))

        let discovery = CommandIntent.answerOptions(
            runId: "synthetic-run-1", stepRunId: "synthetic-step-1", requestId: "synthetic-request-1")
        let base = Fixtures.command("presentation-options")
        // One id the app cannot word keeps the whole decision on the desktop: no subset is offered.
        for ids in [["approve", "ship-to-prod"], ["approve", "approve"], ["Approve", "Reject"]] {
            let value = base.setting("options", to: .array(ids.map(JSONValue.string)))
            let presentation = try MobileWire.parsePresentation(value).get()
            XCTAssertEqual(AnswerChoices.of(presentation, for: discovery), .desktopOnly(AnswerChoices.desktopText), "\(ids)")
        }
        XCTAssertEqual(AnswerChoices.desktopText, "Answer this one in Orrery on your desktop.")
        // A gate the daemon keeps on the desktop, and one whose evidence was cut, say so.
        let notAvailable = base.setting("blocked", to: .string("not-available")).setting("options", to: nil)
        XCTAssertEqual(
            AnswerChoices.of(try MobileWire.parsePresentation(notAvailable).get(), for: discovery),
            .desktopOnly(AnswerChoices.desktopText))
        let cut = base.setting("blocked", to: .string("evidence-incomplete")).setting("options", to: nil)
            .setting("evidence", "completeness", to: .string("truncated"))
        XCTAssertEqual(
            AnswerChoices.of(try MobileWire.parsePresentation(cut).get(), for: discovery),
            .desktopOnly(CommandWords.refusal(.evidenceIncomplete)))
        // A presentation for another command, or an actionable one, offers nothing.
        let other = CommandIntent.answerOptions(runId: "synthetic-run-2", stepRunId: "synthetic-step-1", requestId: "synthetic-request-1")
        let discovered = try MobileWire.parsePresentation(base).get()
        XCTAssertEqual(AnswerChoices.of(discovered, for: other), .desktopOnly(AnswerChoices.desktopText))
        let actionable = try MobileWire.parsePresentation(Fixtures.command("presentation")).get()
        XCTAssertEqual(AnswerChoices.of(actionable, for: discovery), .desktopOnly(AnswerChoices.desktopText))
        // An option the app cannot word is never confirmable, even if a daemon offered a nonce.
        let opaque = CommandIntent.answer(
            runId: "synthetic-run-1", stepRunId: "synthetic-step-1", requestId: "synthetic-request-1", optionId: "ship-to-prod")
        let offered = try MobileWire.parsePresentation(
            Fixtures.command("presentation").setting("payload", "optionId", to: .string("ship-to-prod"))
        ).get()
        let confirmation = CommandConfirmation(intent: opaque, presentation: offered, host: "h")
        XCTAssertNil(confirmation.consequence)
        XCTAssertFalse(confirmation.canConfirm)
        XCTAssertFalse(confirmation.facts.contains { $0.value == "ship-to-prod" })
    }

    func testAnOlderDaemonIsNotAskedForOptions() {
        XCTAssertEqual(
            AnswerChoices.before(daemon: MobileVersion(major: 2, minor: 171)), .desktopOnly(AnswerChoices.desktopText))
        XCTAssertEqual(AnswerChoices.before(daemon: nil), .desktopOnly(AnswerChoices.desktopText))
        XCTAssertEqual(
            AnswerChoices.before(daemon: MobileVersion(major: 3, minor: 200)), .desktopOnly(AnswerChoices.desktopText))
        XCTAssertNil(AnswerChoices.before(daemon: MobileVersion(major: 2, minor: 172)))
        XCTAssertNil(AnswerChoices.before(daemon: MobileVersion(major: 2, minor: 180)))
    }

    func testTheCommandsFixtureSessionServesOptionDiscovery() throws {
        let source = try source()
        let on = try XCTUnwrap(source.snapshot(.connected, commands: .on).session?.data)
        XCTAssertTrue(MobileCommandContract.discoversOptions(on.protocol))
        let readOnly = try XCTUnwrap(source.snapshot(.connected).session?.data)
        XCTAssertEqual(readOnly.protocol, MobileVersion(major: 2, minor: 0))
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
