// The command flow against a stubbed daemon (#476): sign, store, then send; a lost answer is
// looked up by the same id and sent again only as the same signed command; a relaunch only looks
// up; a refusal before any effect lets the command go.

import Foundation
import OrreryFixtures
import OrreryTransport
import OrreryVault
@testable import OrreryWire
import XCTest

/// A confirmation key that "signs" by tagging the message, so a test can see exactly what was signed.
struct TaggingKey: DeviceKey {
    var publicKeyDER: [UInt8] { [0x30, 0x59] }
    func signature(for message: [UInt8]) throws -> [UInt8] { Array("signed:".utf8) + message }
}

/// A confirmation key whose prompt the person cancels.
struct DecliningKey: DeviceKey {
    struct Declined: Error {}
    var publicKeyDER: [UInt8] { [0x30, 0x59] }
    func signature(for message: [UInt8]) throws -> [UInt8] { throw Declined() }
}

/// A confirmation key whose prompt stays open until the test lets it go, as Face ID or the
/// passcode does while the person has not answered yet.
final class HeldKey: DeviceKey, @unchecked Sendable {
    struct NeverReleased: Error {}
    private let gate = DispatchSemaphore(value: 0)
    let entered = LockedFlag()
    let asks = LockedCount()
    var publicKeyDER: [UInt8] { [0x30, 0x59] }

    func signature(for message: [UInt8]) throws -> [UInt8] {
        _ = asks.next()
        entered.set()
        guard gate.wait(timeout: .now() + 10) == .success else { throw NeverReleased() }
        return Array("signed:".utf8) + message
    }

    func release() { gate.signal() }
}

final class CommandRunnerTests: XCTestCase {
    static let commandId = "cmd-0123456789abcdef"

    var enrollment: StoredEnrollment {
        var enrollment = Packets.enrollment
        enrollment.hasConfirmationKey = true
        return enrollment
    }

    var presentation: MobileCommandPresentation {
        try! MobileWire.parsePresentation(Fixtures.command("presentation")).get()
    }

    var intent: CommandIntent {
        .answer(runId: "synthetic-run-1", stepRunId: "synthetic-step-1", requestId: "synthetic-request-1", optionId: "approve")
    }

    static func absent(_ id: String = commandId) -> JSONValue {
        .object([
            JSONMember("state", .string("absent")), JSONMember("commandId", .string(id)),
            JSONMember("asOf", .string("2026-10-04T10:00:05Z")),
        ])
    }

    static func refused(_ call: RecordedCall, _ reason: String) -> HTTPReply {
        let envelope = JSONValue.object([
            JSONMember("kind", .string("response")), JSONMember("id", call.id ?? .null), JSONMember("ok", .bool(false)),
            JSONMember(
                "error",
                .object([
                    JSONMember("code", .string("MOBILE_COMMAND_REFUSED")), JSONMember("message", .string("the command was refused")),
                    JSONMember("details", .object([JSONMember("retryable", .bool(false)), JSONMember("reason", .string(reason))])),
                ])),
        ])
        return HTTPReply(status: 200, url: call.url, body: envelope.bytes)
    }

    func runner(
        _ http: StubHTTP, key: any DeviceKey = TaggingKey(), store: InMemoryPendingCommandStore,
        enrollment: StoredEnrollment? = nil, wall: Double = Packets.wallStart,
        makeCommandId: @escaping @Sendable () -> String = { CommandRunnerTests.commandId }
    ) throws -> CommandRunner {
        let keys = InMemoryKeyStore { key }
        _ = try keys.create()
        return try CommandRunner(
            enrollment: enrollment ?? self.enrollment, http: http, confirmKeys: keys, store: store,
            clock: TestClock(wall: wall).clock, makeCommandId: makeCommandId)
    }

    /// The exact bytes the confirmation key must sign for the fixture presentation.
    var signedBytes: [UInt8] {
        ProofMessage.command(
            workspaceId: enrollment.workspaceId, enrollmentId: enrollment.enrollmentId, commandId: Self.commandId,
            kind: "answer", presentationRevision: presentation.presentationRevision, nonce: presentation.nonce!,
            target: intent.target, payload: intent.payload)!
    }

    func testSignsStoresThenSendsOnce() async throws {
        let store = InMemoryPendingCommandStore()
        let storedBeforeSending = LockedFlag()
        let http = StubHTTP { call in
            XCTAssertEqual(call.method, "mobile.commandSubmit")
            if (try? store.load()) != nil { storedBeforeSending.set() }
            return StubHTTP.ok(call, Fixtures.command("receipt-resolved"))
        }
        let progress = try await runner(http, store: store).confirm(presentation, intent: intent)
        guard case .resolved(let command, let resolution) = progress else { return XCTFail("\(progress)") }
        XCTAssertEqual(resolution.outcome, .recorded)
        XCTAssertEqual(command.phase, .resolved)
        XCTAssertTrue(storedBeforeSending.value, "the pending command is stored before it is sent")
        XCTAssertEqual(http.methods, ["mobile.commandSubmit"])

        let params = try XCTUnwrap(http.calls.first?.params)
        XCTAssertEqual(params[member: "commandId"], .string(Self.commandId))
        XCTAssertEqual(params[member: "kind"], .string("answer"))
        XCTAssertEqual(params[member: "presentationRevision"], .string(presentation.presentationRevision))
        XCTAssertEqual(params[member: "signature"], .string(Data(Array("signed:".utf8) + signedBytes).base64EncodedString()))
        XCTAssertEqual(params[member: "target"]?[member: "requestId"], .string("synthetic-request-1"))
        XCTAssertEqual(params[member: "payload"]?[member: "optionId"], .string("approve"))
        XCTAssertNil(params[member: "nonce"], "the nonce is signed, never sent")
    }

    func testNothingIsSentWhenTheSignedCommandCannotBeStored() async throws {
        let store = InMemoryPendingCommandStore()
        store.failSaves = true
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let progress = try await runner(http, store: store).confirm(presentation, intent: intent)
        XCTAssertEqual(progress, .failed(.notStored))
        XCTAssertTrue(http.calls.isEmpty)
    }

    func testNothingIsSentWhenThePersonDoesNotConfirm() async throws {
        let store = InMemoryPendingCommandStore()
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let progress = try await runner(http, key: DecliningKey(), store: store).confirm(presentation, intent: intent)
        XCTAssertEqual(progress, .failed(.notConfirmed))
        XCTAssertTrue(http.calls.isEmpty)
        XCTAssertNil(try store.load())
    }

    func testAPhoneWithoutAConfirmationKeySendsNothing() async throws {
        var old = enrollment
        old.hasConfirmationKey = nil
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let progress = try await runner(http, store: InMemoryPendingCommandStore(), enrollment: old).confirm(presentation, intent: intent)
        XCTAssertEqual(progress, .failed(.noConfirmationKey))
        XCTAssertTrue(http.calls.isEmpty)
    }

    func testAPresentationOfAnotherCommandIsNotSigned() async throws {
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let other = CommandIntent.answer(
            runId: "synthetic-run-1", stepRunId: "synthetic-step-1", requestId: "synthetic-request-1", optionId: "reject")
        let progress = try await runner(http, store: InMemoryPendingCommandStore()).confirm(presentation, intent: other)
        XCTAssertEqual(progress, .failed(.unreadable))
        XCTAssertTrue(http.calls.isEmpty)
    }

    func testOptionDiscoveryNamesNoOptionAndIsNeverSigned() async throws {
        let discovery = CommandIntent(
            kind: .answer, target: ["runId": "synthetic-run-1", "stepRunId": "synthetic-step-1", "requestId": "synthetic-request-1"],
            payload: [:])
        XCTAssertTrue(discovery.isOptionDiscovery)
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("presentation-options")) }
        let client = CommandClient(origin: PinnedOrigin(enrollment.origin)!, http: http)
        let discovered = try await client.prepare(discovery, bearer: "t").get()
        XCTAssertEqual(discovered.blocked, .optionRequired)
        XCTAssertEqual(discovered.options, ["approve", "reject"])
        XCTAssertEqual(http.calls.first?.params?[member: "kind"], .string("answer"))
        XCTAssertEqual(http.calls.first?.params?[member: "payload"], .object([]))
        // Even a presentation that claimed to be actionable is never signed for discovery.
        let claimed = try MobileWire.parsePresentation(Fixtures.command("presentation").setting("payload", to: .object([]))).get()
        let store = InMemoryPendingCommandStore()
        let quiet = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let progress = try await runner(quiet, store: store).confirm(claimed, intent: discovery)
        XCTAssertEqual(progress, .failed(.unreadable))
        XCTAssertTrue(quiet.calls.isEmpty)
        XCTAssertNil(try store.load())
    }

    func testALostAnswerIsLookedUpAndNeverResentUnderANewId() async throws {
        let store = InMemoryPendingCommandStore()
        let http = StubHTTP { call in
            switch call.method {
            case "mobile.commandSubmit": throw URLError(.networkConnectionLost)
            default: return StubHTTP.ok(call, Fixtures.command("receipt-in-progress"))
            }
        }
        let progress = try await runner(http, store: store).confirm(presentation, intent: intent)
        guard case .unknown(let command, let canSendAgain) = progress else { return XCTFail("\(progress)") }
        XCTAssertFalse(canSendAgain)
        XCTAssertEqual(command.commandId, Self.commandId)
        XCTAssertEqual(http.methods, ["mobile.commandSubmit", "mobile.commandGet"])
        XCTAssertEqual(http.calls[1].params?[member: "commandId"], .string(Self.commandId))
        XCTAssertEqual(try store.load()?.phase, .inProgress, "kept until it settles")
    }

    func testALostSubmissionTheDaemonNeverSawIsSentAgainAsTheSameCommand() async throws {
        let store = InMemoryPendingCommandStore()
        let submits = LockedCount()
        let http = StubHTTP { call in
            switch call.method {
            case "mobile.commandSubmit":
                if submits.next() == 1 { throw URLError(.timedOut) }
                return StubHTTP.ok(call, Fixtures.command("receipt-resolved"))
            default:
                return StubHTTP.ok(call, CommandRunnerTests.absent())
            }
        }
        let progress = try await runner(http, store: store).confirm(presentation, intent: intent)
        guard case .resolved = progress else { return XCTFail("\(progress)") }
        XCTAssertEqual(http.methods, ["mobile.commandSubmit", "mobile.commandGet", "mobile.commandSubmit"])
        XCTAssertEqual(http.calls[0].params, http.calls[2].params, "the same id and the same signature")
    }

    func testARefusalBeforeAnyEffectLetsTheCommandGo() async throws {
        let store = InMemoryPendingCommandStore()
        let http = StubHTTP { call in CommandRunnerTests.refused(call, "stale") }
        let progress = try await runner(http, store: store).confirm(presentation, intent: intent)
        XCTAssertEqual(progress, .failed(.refused(.stale)))
        XCTAssertNil(try store.load())
        XCTAssertEqual(http.methods, ["mobile.commandSubmit"])
    }

    func testAnUnknownRefusalReasonIsNotGuessed() async throws {
        let store = InMemoryPendingCommandStore()
        let http = StubHTTP { call in
            call.method == "mobile.commandSubmit"
                ? CommandRunnerTests.refused(call, "future-reason") : StubHTTP.ok(call, Fixtures.command("receipt-in-progress"))
        }
        let progress = try await runner(http, store: store).confirm(presentation, intent: intent)
        // Not a refusal this build knows: what became of it is looked up, never assumed.
        guard case .unknown = progress else { return XCTFail("\(progress)") }
        XCTAssertEqual(http.methods, ["mobile.commandSubmit", "mobile.commandGet"])
        XCTAssertNotNil(try store.load())
    }

    func testAnotherCommandWaitsWhileOneIsUnsettled() async throws {
        let store = InMemoryPendingCommandStore(pending(phase: .inProgress))
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let progress = try await runner(http, store: store).confirm(presentation, intent: intent)
        XCTAssertEqual(progress, .failed(.busy))
        XCTAssertTrue(http.calls.isEmpty)
    }

    func testASecondConfirmationWhileTheFirstWaitsForThePersonIsBusy() async throws {
        let store = InMemoryPendingCommandStore()
        let key = HeldKey()
        let ids = LockedCount()
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-in-progress")) }
        let runner = try runner(
            http, key: key, store: store,
            makeCommandId: { ids.next() == 1 ? CommandRunnerTests.commandId : "cmd-1123456789abcdef" })
        let presentation = self.presentation
        let intent = self.intent
        let first = Task { await runner.confirm(presentation, intent: intent) }
        await eventually("the first confirmation waits for the person") { key.entered.value }

        // The slot is still empty here: only the reservation turns the second one away.
        XCTAssertNil(try store.load())
        let second = await runner.confirm(presentation, intent: intent)
        XCTAssertEqual(second, .failed(.busy))
        XCTAssertEqual(key.asks.value, 1, "the second confirmation never asks the person")
        let again = await runner.sendAgain()
        XCTAssertEqual(again, .failed(.busy))
        XCTAssertTrue(http.calls.isEmpty)

        key.release()
        let progress = await first.value
        guard case .unknown(let command, _) = progress else { return XCTFail("\(progress)") }
        XCTAssertEqual(command.commandId, Self.commandId)
        XCTAssertEqual(try store.load()?.commandId, Self.commandId, "the first command's recovery record survives")
        XCTAssertEqual(try store.load()?.phase, .inProgress)
        XCTAssertEqual(http.methods, ["mobile.commandSubmit"])
        XCTAssertEqual(ids.value, 1, "one command id was made")
    }

    func testAFailedConfirmationReleasesTheReservation() async throws {
        let store = InMemoryPendingCommandStore()
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let runner = try runner(http, key: DecliningKey(), store: store)
        let first = await runner.confirm(presentation, intent: intent)
        let second = await runner.confirm(presentation, intent: intent)
        XCTAssertEqual(first, .failed(.notConfirmed))
        XCTAssertEqual(second, .failed(.notConfirmed), "not busy: the first confirmation let its reservation go")
        XCTAssertTrue(http.calls.isEmpty)
    }

    func testALateReceiptNeverWritesOverAnotherCommand() async throws {
        let store = InMemoryPendingCommandStore()
        var newer = pending(phase: .sent)
        newer.commandId = "cmd-9123456789abcdef"
        let other = newer
        let http = StubHTTP { call in
            // Another command takes the slot while this submission's answer is on its way.
            try store.save(other)
            return StubHTTP.ok(call, Fixtures.command("receipt-resolved"))
        }
        let progress = try await runner(http, store: store).confirm(presentation, intent: intent)
        guard case .resolved(let command, _) = progress else { return XCTFail("\(progress)") }
        XCTAssertEqual(command.commandId, Self.commandId)
        XCTAssertEqual(try store.load(), other, "the receipt settles only its own command")
    }

    func testALateRefusalNeverClearsAnotherCommand() async throws {
        let store = InMemoryPendingCommandStore()
        var newer = pending(phase: .sent)
        newer.commandId = "cmd-9123456789abcdef"
        let other = newer
        let http = StubHTTP { call in
            try store.save(other)
            return CommandRunnerTests.refused(call, "stale")
        }
        let progress = try await runner(http, store: store).confirm(presentation, intent: intent)
        XCTAssertEqual(progress, .failed(.refused(.stale)))
        XCTAssertEqual(try store.load(), other, "a refusal lets go only its own command")
    }

    func testAnUnreadableRecordIsNotTakenForAnEmptyOne() async throws {
        let store = InMemoryPendingCommandStore(pending(phase: .inProgress))
        store.failLoads = true
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let key = HeldKey()
        key.release()
        let runner = try runner(http, key: key, store: store)
        let confirmed = await runner.confirm(presentation, intent: intent)
        XCTAssertEqual(confirmed, .failed(.recordUnreadable))
        let again = await runner.sendAgain()
        XCTAssertEqual(again, .failed(.recordUnreadable))
        XCTAssertEqual(key.asks.value, 0, "nothing is signed")
        XCTAssertTrue(http.calls.isEmpty, "nothing is sent")
        store.failLoads = false
        XCTAssertEqual(try store.load()?.phase, .inProgress, "the record is kept")
    }

    func testAnUndecodableRecordStaysRefusedUntilThePersonDiscardsIt() async throws {
        let store = InMemoryPendingCommandStore()
        store.storeUndecodable()
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let key = HeldKey()
        // One signature is let through: only the confirmation after the discard may take it.
        key.release()
        let runner = try runner(http, key: key, store: store)
        for _ in 0..<3 {
            let confirmed = await runner.confirm(presentation, intent: intent)
            XCTAssertEqual(confirmed, .failed(.recordUndecodable))
            let again = await runner.sendAgain()
            XCTAssertEqual(again, .failed(.recordUndecodable))
            // A pending refresh, as at launch or on foreground, reports it and keeps it.
            let refreshed = await runner.refresh()
            XCTAssertEqual(refreshed, .failed(.recordUndecodable))
            await runner.dismiss()
            let held = await runner.pending()
            XCTAssertNil(held)
            XCTAssertTrue(store.holdsUndecodable, "no read, refresh or dismiss deletes the record")
        }
        XCTAssertEqual(key.asks.value, 0, "the signer is never asked")
        XCTAssertTrue(http.calls.isEmpty, "nothing is looked up or submitted")
        XCTAssertEqual(store.clearCount, 0)

        let discarded = await runner.discardUnreadableRecord()
        XCTAssertTrue(discarded)
        XCTAssertFalse(store.holdsUndecodable)
        XCTAssertEqual(store.clearCount, 1)

        let progress = await runner.confirm(presentation, intent: intent)
        guard case .resolved(let command, _) = progress else { return XCTFail("\(progress)") }
        XCTAssertEqual(command.commandId, Self.commandId)
        XCTAssertEqual(key.asks.value, 1)
        XCTAssertEqual(http.methods, ["mobile.commandSubmit"])
    }

    func testOnlyAnUndecodableRecordCanBeDiscarded() async throws {
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let held = InMemoryPendingCommandStore(pending(phase: .sent))
        let heldRunner = try runner(http, store: held)
        let keptHeld = await heldRunner.discardUnreadableRecord()
        XCTAssertFalse(keptHeld)
        XCTAssertEqual(try held.load()?.phase, .sent, "a readable record settles through its receipt")

        let locked = InMemoryPendingCommandStore(pending(phase: .inProgress))
        locked.failLoads = true
        let lockedRunner = try runner(http, store: locked)
        let keptLocked = await lockedRunner.discardUnreadableRecord()
        XCTAssertFalse(keptLocked)
        locked.failLoads = false
        XCTAssertEqual(try locked.load()?.phase, .inProgress, "a record that only failed to load is kept")
        XCTAssertEqual(held.clearCount + locked.clearCount, 0)
        XCTAssertTrue(http.calls.isEmpty)
    }

    func pending(phase: PendingCommand.Phase, expiresAt: String = "2026-10-04T10:02:00Z") -> PendingCommand {
        PendingCommand(
            enrollmentId: enrollment.enrollmentId, commandId: Self.commandId, kind: "answer", target: intent.target,
            payload: intent.payload, presentationRevision: presentation.presentationRevision, nonce: presentation.nonce!,
            signature: "c2lnbmVk", expiresAt: expiresAt, signedAt: Packets.wallStart, phase: phase)
    }

    func testARelaunchOnlyLooksUp() async throws {
        let store = InMemoryPendingCommandStore(pending(phase: .sent))
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let progress = try await runner(http, store: store).refresh()
        guard case .resolved? = progress else { return XCTFail("\(String(describing: progress))") }
        XCTAssertEqual(http.methods, ["mobile.commandGet"])
    }

    func testAnAbsentCommandPastItsNonceIsReportedNotSent() async throws {
        let store = InMemoryPendingCommandStore(pending(phase: .sent))
        let http = StubHTTP { call in StubHTTP.ok(call, CommandRunnerTests.absent()) }
        let progress = try await runner(http, store: store, wall: Packets.wallStart + 600).refresh()
        guard case .notSent? = progress else { return XCTFail("\(String(describing: progress))") }
        XCTAssertEqual(http.methods, ["mobile.commandGet"])
        XCTAssertNil(try store.load())
    }

    func testAnAbsentCommandWithALiveNonceIsSentAgainOnlyWhenAsked() async throws {
        let store = InMemoryPendingCommandStore(pending(phase: .sent))
        let http = StubHTTP { call in
            call.method == "mobile.commandGet"
                ? StubHTTP.ok(call, CommandRunnerTests.absent()) : StubHTTP.ok(call, Fixtures.command("receipt-resolved"))
        }
        let runner = try runner(http, store: store)
        let looked = await runner.refresh()
        guard case .unknown(_, let canSendAgain)? = looked else { return XCTFail("\(String(describing: looked))") }
        XCTAssertTrue(canSendAgain)
        XCTAssertEqual(http.methods, ["mobile.commandGet"], "a relaunch sends nothing by itself")

        let sent = await runner.sendAgain()
        guard case .resolved = sent else { return XCTFail("\(sent)") }
        XCTAssertEqual(http.methods, ["mobile.commandGet", "mobile.commandGet", "mobile.commandSubmit"])
        let params = try XCTUnwrap(http.calls.last?.params)
        XCTAssertEqual(params[member: "commandId"], .string(Self.commandId))
        XCTAssertEqual(params[member: "signature"], .string("c2lnbmVk"), "the stored signature, never a new one")
    }

    func testAPendingCommandOfAnotherEnrollmentIsForgotten() async throws {
        var other = pending(phase: .sent)
        other.enrollmentId = "another-phone"
        let store = InMemoryPendingCommandStore(other)
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("receipt-resolved")) }
        let progress = try await runner(http, store: store).refresh()
        XCTAssertNil(progress)
        XCTAssertTrue(http.calls.isEmpty)
        XCTAssertNil(try store.load())
    }

    func testCommandIdsFitTheContract() {
        for _ in 0..<50 {
            XCTAssertTrue(MobileCommandContract.isCommandId(CommandRunner.newCommandId()))
        }
        XCTAssertNotEqual(CommandRunner.newCommandId(), CommandRunner.newCommandId())
    }

    func testTheClientReadsTheRefusalReason() async throws {
        let http = StubHTTP { call in CommandRunnerTests.refused(call, "not-available") }
        let client = CommandClient(origin: PinnedOrigin(enrollment.origin)!, http: http)
        let result = await client.prepare(.cancel(runId: "r"), bearer: "t")
        XCTAssertEqual(result.failure, .refused(.notAvailable))
        XCTAssertEqual(http.calls.first?.params?[member: "kind"], .string("cancel"))
        XCTAssertEqual(http.calls.first?.params?[member: "payload"], .object([]))
    }

    func testAPresentationForAnotherCommandIsRefused() async throws {
        let http = StubHTTP { call in StubHTTP.ok(call, Fixtures.command("presentation")) }
        let client = CommandClient(origin: PinnedOrigin(enrollment.origin)!, http: http)
        let result = await client.prepare(.cancel(runId: "synthetic-run-1"), bearer: "t")
        XCTAssertEqual(result.failure, .unreadable)
    }
}

final class LockedFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var flag = false
    var value: Bool { lock.withLock { flag } }
    func set() { lock.withLock { flag = true } }
}

final class LockedCount: @unchecked Sendable {
    private let lock = NSLock()
    private var count = 0
    var value: Int { lock.withLock { count } }
    func next() -> Int { lock.withLock { count += 1; return count } }
}
