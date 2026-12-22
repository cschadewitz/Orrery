// Test doubles for the network: an HTTP exchange that answers each method from a script, a socket
// the test feeds frames into, and a clock the test moves.

import Foundation
import OrreryFixtures
import OrrerySession
import OrreryTransport
import OrreryVault
@testable import OrreryWire
import XCTest

/// One recorded call: what went over the wire.
struct RecordedCall: Sendable {
    var url: URL
    var headers: [String: String]
    var envelope: JSONValue
    var method: String { envelope[member: "method"].flatMap { if case .string(let m) = $0 { m } else { nil } } ?? "" }
    var params: JSONValue? { envelope[member: "params"] }
    var id: JSONValue? { envelope[member: "id"] }
}

final class StubHTTP: HTTPExchanging, @unchecked Sendable {
    typealias Handler = @Sendable (RecordedCall) throws -> HTTPReply
    private let lock = NSLock()
    private var handler: Handler
    private var recorded: [RecordedCall] = []

    init(_ handler: @escaping Handler) {
        self.handler = handler
    }

    var calls: [RecordedCall] { lock.withLock { recorded } }
    var methods: [String] { calls.map(\.method) }

    func answer(_ handler: @escaping Handler) {
        lock.withLock { self.handler = handler }
    }

    func exchange(_ request: HTTPRequest) async throws -> HTTPReply {
        guard case .success(let envelope) = MobileWire.decodeJSON(request.body) else {
            XCTFail("the client sent a body the strict reader refuses")
            throw TransportFailure.malformedEnvelope
        }
        let call = RecordedCall(url: request.url, headers: request.headers, envelope: envelope)
        let handler = lock.withLock {
            recorded.append(call)
            return self.handler
        }
        return try handler(call)
    }

    /// `{ kind: "response", id, ok: true, result }` for the call.
    static func ok(_ call: RecordedCall, _ result: JSONValue, url: URL? = nil) -> HTTPReply {
        let envelope = JSONValue.object([
            JSONMember("kind", .string("response")), JSONMember("id", call.id ?? .null), JSONMember("ok", .bool(true)),
            JSONMember("result", result),
        ])
        return HTTPReply(status: 200, url: url ?? call.url, body: envelope.bytes)
    }

    /// The daemon's error envelope, with `details.retryable` when given.
    static func error(_ call: RecordedCall, _ code: String, retryable: Bool? = nil, status: Int = 200, id: JSONValue? = nil) -> HTTPReply {
        var error = [JSONMember("code", .string(code)), JSONMember("message", .string("fixed words"))]
        if let retryable { error.append(JSONMember("details", .object([JSONMember("retryable", .bool(retryable))]))) }
        let envelope = JSONValue.object([
            JSONMember("kind", .string("response")), JSONMember("id", id ?? call.id ?? .null), JSONMember("ok", .bool(false)),
            JSONMember("error", .object(error)),
        ])
        return HTTPReply(status: status, url: call.url, body: envelope.bytes)
    }
}

/// A socket the test drives: frames pushed by the test come out of `receive`.
final class StubSocket: SocketConnection, @unchecked Sendable {
    private let lock = NSLock()
    private var buffer: [Result<[UInt8], SocketClosed>] = []
    private var waiter: CheckedContinuation<[UInt8], any Error>?
    private var sentFrames: [JSONValue] = []
    private(set) var closed = false

    var sent: [JSONValue] { lock.withLock { sentFrames } }

    func send(_ text: [UInt8]) async throws {
        guard case .success(let value) = MobileWire.decodeJSON(text) else { throw SocketClosed(code: nil) }
        lock.withLock { sentFrames.append(value) }
    }

    func receive() async throws -> [UInt8] {
        try await withCheckedThrowingContinuation { continuation in
            lock.lock()
            if !buffer.isEmpty {
                let next = buffer.removeFirst()
                lock.unlock()
                continuation.resume(with: next.mapError { $0 as any Error })
            } else {
                waiter = continuation
                lock.unlock()
            }
        }
    }

    func push(_ frame: [UInt8]) { deliver(.success(frame)) }
    func end(code: Int?) { deliver(.failure(SocketClosed(code: code))) }

    func close() {
        lock.withLock { closed = true }
        deliver(.failure(SocketClosed(code: 1000)))
    }

    private func deliver(_ result: Result<[UInt8], SocketClosed>) {
        lock.lock()
        if let waiter {
            self.waiter = nil
            lock.unlock()
            waiter.resume(with: result.mapError { $0 as any Error })
        } else {
            buffer.append(result)
            lock.unlock()
        }
    }

    /// Answer the watch request this socket was sent.
    func answerWatch(ok: Bool = true) {
        guard let request = sent.first(where: { $0[member: "method"] == .string("mobile.watch") }) else {
            XCTFail("no watch was asked for")
            return
        }
        let reply: JSONValue =
            ok
            ? .object([
                JSONMember("kind", .string("response")), JSONMember("id", request[member: "id"]!), JSONMember("ok", .bool(true)),
                JSONMember("result", .object([JSONMember("instanceId", .string("22222222-2222-4222-8222-222222222222"))])),
            ])
            : .object([
                JSONMember("kind", .string("response")), JSONMember("id", request[member: "id"]!), JSONMember("ok", .bool(false)),
                JSONMember("error", .object([JSONMember("code", .string("PROTOCOL_METHOD")), JSONMember("message", .string("x"))])),
            ])
        push(reply.bytes)
    }
}

final class StubSockets: SocketConnecting, @unchecked Sendable {
    private let lock = NSLock()
    private var opened: [StubSocket] = []
    private(set) var bearers: [String] = []

    var sockets: [StubSocket] { lock.withLock { opened } }

    func connect(origin: PinnedOrigin, bearer: String) async throws -> any SocketConnection {
        let socket = StubSocket()
        lock.withLock {
            opened.append(socket)
            bearers.append(bearer)
        }
        return socket
    }
}

/// A clock the test moves. `sleep` records the delay and never returns, so a scheduled retry is
/// observable and never runs by itself.
final class TestClock: @unchecked Sendable {
    private let lock = NSLock()
    private var wallNow: Double
    private var monotonicNow: Double = 0
    private var slept: [Double] = []

    init(wall: Double) {
        wallNow = wall
    }

    var sleeps: [Double] { lock.withLock { slept } }

    func advance(_ seconds: Double) {
        lock.withLock {
            wallNow += seconds
            monotonicNow += seconds
        }
    }

    var clock: TransportClock {
        TransportClock(
            wall: { [self] in lock.withLock { wallNow } },
            monotonic: { [self] in lock.withLock { monotonicNow } },
            sleep: { [self] seconds in
                lock.withLock { slept.append(seconds) }
                try? await Task.sleep(nanoseconds: 3_600_000_000_000)
            })
    }
}

/// Wait until `condition` holds, for work the driver does on its own tasks.
func eventually(
    _ message: String = "condition", timeout: Double = 5, file: StaticString = #filePath, line: UInt = #line,
    _ condition: @Sendable () async -> Bool
) async {
    let deadline = Date().addingTimeInterval(timeout)
    while Date() < deadline {
        if await condition() { return }
        try? await Task.sleep(nanoseconds: 5_000_000)
    }
    XCTFail("timed out waiting for \(message)", file: file, line: line)
}

enum Packets {
    static let context = Fixtures.packet("session")[member: "context"]!
    static let enrollment = StoredEnrollment(
        origin: "https://orrery-host.tail1234.ts.net",
        workspaceId: "11111111-1111-4111-8111-111111111111", principalId: "synthetic-human-a",
        enrollmentId: "synthetic-phone-a", credentialId: "cred_1", token: "token-1", policyRevision: "synthetic-policy-1",
        expiresAt: "2026-11-03T10:00:00.000Z", receivedAt: wallStart - 3_600)
    /// 2026-10-04T10:00:00Z, the fixtures' `asOf`.
    static let wallStart: Double = 1_791_108_000

    static func packet(for method: String) -> JSONValue {
        switch method {
        case "mobile.session": Fixtures.packet("session")
        case "mobile.runs": Fixtures.packet("runs")
        case "mobile.attention": Fixtures.packet("attention")
        case "mobile.artifact": Fixtures.packet("artifact")
        default: .null
        }
    }

    /// Answers every read with its fixture packet; `mobile.run` with the runs packet cut to that run.
    static func serve(_ call: RecordedCall) -> HTTPReply {
        if call.method == "mobile.run" {
            let runId = call.params?[member: "runId"]
            guard case .array(let items)? = Fixtures.packet("runs")[member: "data"]?[member: "items"] else { fatalError() }
            let one = items.filter { $0[member: "runId"] == runId }
            return StubHTTP.ok(call, Fixtures.packet("runs").setting("data", "items", to: .array(one)))
        }
        return StubHTTP.ok(call, packet(for: call.method))
    }

    static func notification(_ params: JSONValue) -> [UInt8] {
        JSONValue.object([
            JSONMember("kind", .string("notification")), JSONMember("method", .string("mobile.invalidated")),
            JSONMember("params", params),
        ]).bytes
    }
}
