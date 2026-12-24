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
        enrollment: StoredEnrollment? = nil, wall: Double = Packets.wallStart
    ) throws -> CommandRunner {
        let keys = InMemoryKeyStore { key }
        _ = try keys.create()
        return try CommandRunner(
            enrollment: enrollment ?? self.enrollment, http: http, confirmKeys: keys, store: store,
            clock: TestClock(wall: wall).clock, makeCommandId: { CommandRunnerTests.commandId })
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
    func next() -> Int { lock.withLock { count += 1; return count } }
}
