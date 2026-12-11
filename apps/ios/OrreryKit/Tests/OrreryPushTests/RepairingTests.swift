// Re-pairing while push calls are still on the wire. The network here holds every call until the
// test answers it, so a late answer from the old pairing can be delivered after the new one began.

import Foundation
@testable import OrreryPush
import OrreryTransport
import OrreryVault
import OrreryWire
import XCTest

/// Holds each call until the test answers it.
final class DeferredHTTP: HTTPExchanging, @unchecked Sendable {
    struct Sent: Sendable {
        var method: String
        var bearer: String?
    }

    private struct Held {
        var index: Int
        var id: JSONValue
        var continuation: CheckedContinuation<HTTPReply, Never>
    }

    private let lock = NSLock()
    private var log: [Sent] = []
    private var held: [Held] = []

    var sent: [Sent] { lock.withLock { log } }
    var methods: [String] { sent.map(\.method) }

    func exchange(_ request: HTTPRequest) async throws -> HTTPReply {
        guard case .success(let envelope) = MobileWire.decodeJSON(request.body),
            case .string(let method)? = envelope[member: "method"], let id = envelope[member: "id"]
        else { throw TransportFailure.malformedEnvelope }
        return await withCheckedContinuation { continuation in
            lock.withLock {
                held.append(Held(index: log.count, id: id, continuation: continuation))
                log.append(Sent(method: method, bearer: request.headers["Authorization"]))
            }
        }
    }

    /// Wait until `count` calls have been sent.
    func waitForSent(_ count: Int, file: StaticString = #filePath, line: UInt = #line) async {
        for _ in 0..<2000 {
            if lock.withLock({ log.count }) >= count { return }
            try? await Task.sleep(nanoseconds: 1_000_000)
        }
        XCTFail("only \(sent.count) of \(count) calls were sent", file: file, line: line)
    }

    /// Give the system time to send anything else it was going to send.
    func settle() async {
        for _ in 0..<50 {
            await Task.yield()
            try? await Task.sleep(nanoseconds: 1_000_000)
        }
    }

    /// Answer the call sent `index`-th.
    func answer(_ index: Int, _ reply: @Sendable (JSONValue) -> HTTPReply) {
        let call = lock.withLock { () -> Held? in
            guard let at = held.firstIndex(where: { $0.index == index }) else { return nil }
            return held.remove(at: at)
        }
        guard let call else { return XCTFail("call \(index) is not waiting") }
        call.continuation.resume(returning: reply(call.id))
    }
}

final class RepairingTests: XCTestCase, @unchecked Sendable {
    static let old = PushRegistrarTests.enrollment
    static let new = StoredEnrollment(
        origin: "https://orrery-host.tail1234.ts.net", workspaceId: "11111111-1111-4111-8111-111111111111",
        principalId: "synthetic-human-a", enrollmentId: "synthetic-phone-b", credentialId: "cred_9", token: "token-9",
        policyRevision: "synthetic-policy-1", expiresAt: "2026-11-03T10:00:00.000Z", receivedAt: 1_791_000_100)
    static let address = PushAddress(
        deviceToken: PushRegistrarTests.tokenBytes, environment: .sandbox, topic: PushRegistrarTests.topic)!

    static func registered(_ id: JSONValue) -> HTTPReply { StubHTTP.ok(id, .object([JSONMember("registered", .bool(true))])) }
    static func unregistered(_ id: JSONValue) -> HTTPReply { StubHTTP.ok(id, .object([JSONMember("unregistered", .bool(true))])) }
    static func revoked(_ id: JSONValue) -> HTTPReply { StubHTTP.error(id, "AUTH_INVALID") }

    @MainActor func lifecycle(_ http: DeferredHTTP, _ store: InMemoryPushStateStore = InMemoryPushStateStore()) -> PushLifecycle {
        PushLifecycle(registrar: PushRegistrar(http: http, store: store, wall: { 1_791_108_000 }))
    }

    @MainActor func testALateRevokedFromTheOldPairingDoesNotEndTheNewSession() async {
        let http = DeferredHTTP()
        let push = lifecycle(http)
        push.adopt(Self.old)
        var ended = 0
        let late = Task { await push.register(Self.address) { ended += 1 } }
        await http.waitForSent(1)

        // A new pairing replaces the old one while its register is on the wire.
        let retiring = push.replace(Self.old)
        push.adopt(Self.new)
        // The old daemon refuses the old credential, after the new session began.
        http.answer(0, Self.revoked)
        let lateOutcome = await late.value
        XCTAssertEqual(lateOutcome, .stale)
        XCTAssertEqual(ended, 0, "the new session goes on")
        XCTAssertEqual(push.current?.enrollmentId, "synthetic-phone-b")

        await http.waitForSent(2)
        XCTAssertEqual(http.methods, ["mobile.pushRegister", "mobile.pushUnregister"])
        http.answer(1, Self.unregistered)
        await retiring?.value

        // The new pairing's own refusal still ends it.
        let current = Task { await push.register(Self.address) { ended += 1 } }
        await http.waitForSent(3)
        XCTAssertEqual(http.sent[2].bearer, "Bearer token-9")
        http.answer(2, Self.revoked)
        let currentOutcome = await current.value
        XCTAssertEqual(currentOutcome, .revoked)
        XCTAssertEqual(ended, 1)
    }

    @MainActor func testALateRevokedForTheOldCredentialDoesNotEndTheRenewedSession() async {
        let http = DeferredHTTP()
        let push = lifecycle(http)
        push.adopt(Self.old)
        var ended = 0
        let late = Task { await push.register(Self.address) { ended += 1 } }
        await http.waitForSent(1)
        var renewed = Self.old
        renewed.credentialId = "cred_2"
        renewed.token = "token-2"
        push.renewed(renewed)
        http.answer(0, Self.revoked)
        let outcome = await late.value
        XCTAssertEqual(outcome, .stale)
        XCTAssertEqual(ended, 0)
    }

    @MainActor func testARegisterRacingTheUnregisterCannotLeaveTheOldEnrollmentRegistered() async {
        let http = DeferredHTTP()
        let store = InMemoryPushStateStore()
        let push = lifecycle(http, store)
        push.adopt(Self.old)
        let racing = Task { await push.register(Self.address) {} }
        await http.waitForSent(1)

        let retiring = push.replace(Self.old)
        push.adopt(Self.new)
        // The unregister waits for the register already on the wire.
        await http.settle()
        XCTAssertEqual(http.methods, ["mobile.pushRegister"])

        // The old daemon accepts the register late; only then is the unregister sent.
        http.answer(0, Self.registered)
        let racingOutcome = await racing.value
        XCTAssertEqual(racingOutcome, .stale)
        await http.waitForSent(2)
        XCTAssertEqual(http.methods, ["mobile.pushRegister", "mobile.pushUnregister"])
        XCTAssertEqual(http.sent.map(\.bearer), ["Bearer token-1", "Bearer token-1"])
        http.answer(1, Self.unregistered)
        await retiring?.value
        XCTAssertNil(store.load().registration, "the old enrollment's late register is kept nowhere")

        // No register for the retired enrollment is ever sent again.
        let again = await push.registrar.register(Self.address, for: Self.old)
        XCTAssertEqual(again, .stale)
        let retired = await push.registrar.isRetired(Self.old)
        XCTAssertTrue(retired)
        await http.settle()
        XCTAssertEqual(http.methods.count, 2, "the daemon saw the unregister last")

        // The new pairing registers normally.
        let fresh = Task { await push.register(Self.address) {} }
        await http.waitForSent(3)
        XCTAssertEqual(http.sent[2].bearer, "Bearer token-9")
        http.answer(2, Self.registered)
        let freshOutcome = await fresh.value
        XCTAssertEqual(freshOutcome, .registered)
        XCTAssertEqual(store.load().registration?.enrollmentId, "synthetic-phone-b")
    }

    @MainActor func testARegisterArrivingAfterTheUnregisterIsNeverSent() async {
        let http = DeferredHTTP()
        let registrar = PushRegistrar(http: http, store: InMemoryPushStateStore(), wall: { 1_791_108_000 })
        let unregistering = Task { await registrar.unregister(Self.old) }
        await http.waitForSent(1)
        let late = await registrar.register(Self.address, for: Self.old)
        XCTAssertEqual(late, .stale)
        http.answer(0, Self.unregistered)
        let answered = await unregistering.value
        XCTAssertTrue(answered)
        XCTAssertEqual(http.methods, ["mobile.pushUnregister"])
    }

    @MainActor func testAnUnregisterRunningLateKeepsTheNewPairingsRecord() async {
        let http = DeferredHTTP()
        let store = InMemoryPushStateStore()
        let registrar = PushRegistrar(http: http, store: store, wall: { 1_791_108_000 })
        let fresh = Task { await registrar.register(Self.address, for: Self.new) }
        await http.waitForSent(1)
        http.answer(0, Self.registered)
        _ = await fresh.value
        let unregistering = Task { await registrar.unregister(Self.old) }
        await http.waitForSent(2)
        http.answer(1, Self.unregistered)
        _ = await unregistering.value
        XCTAssertEqual(store.load().registration?.enrollmentId, "synthetic-phone-b")
    }

    @MainActor func testARevokedSessionRetiresItsEnrollment() async {
        let http = DeferredHTTP()
        let push = lifecycle(http)
        push.adopt(Self.old)
        await push.ended().value
        XCTAssertNil(push.current)
        let outcome = await push.register(Self.address) { XCTFail("no session to end") }
        XCTAssertEqual(outcome, .stale)
        let direct = await push.registrar.register(Self.address, for: Self.old)
        XCTAssertEqual(direct, .stale)
        XCTAssertEqual(http.methods, [])
    }
}
