// Test doubles: an HTTP exchange that answers each method from a script, a clock the test moves,
// and a device key that signs with signatures the daemon's TypeScript made (no ECDSA on Linux).

import Foundation
import OrreryFixtures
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


/// The vectors' device key. It "signs" by returning the signature the daemon's TypeScript made
/// over the same bytes, so a test proves the phone asked to sign exactly the daemon's message.
struct VectorDeviceKey: DeviceKey {
    let publicKeyDER: [UInt8]
    let signatures: [[UInt8]: [UInt8]]

    static let shared: VectorDeviceKey = {
        let messages = PairingVectors.value[member: "messages"]!
        var signatures: [[UInt8]: [UInt8]] = [:]
        for step in ["claim", "claimWithConfirmKey", "delivery", "renewal"] {
            let vector = messages[member: step]!
            signatures[PairingVectors.hex(PairingVectors.string(vector[member: "hex"]))] =
                [UInt8](Data(base64Encoded: PairingVectors.string(vector[member: "proof"]))!)
        }
        return VectorDeviceKey(
            publicKeyDER: [UInt8](Data(base64Encoded: PairingVectors.string(messages[member: "deviceKey"]))!),
            signatures: signatures)
    }()

    struct UnknownMessage: Error {}

    func signature(for message: [UInt8]) throws -> [UInt8] {
        guard let signature = signatures[message] else { throw UnknownMessage() }
        return signature
    }
}

final class VectorKeyStore: DeviceKeyStore, @unchecked Sendable {
    private let lock = NSLock()
    private var key: (any DeviceKey)?
    private(set) var created = 0
    private(set) var deleted = 0

    init(existing: Bool = false) {
        if existing { key = VectorDeviceKey.shared }
    }

    func load() throws -> (any DeviceKey)? { lock.withLock { key } }

    func create() throws -> any DeviceKey {
        lock.withLock {
            created += 1
            key = VectorDeviceKey.shared
            return VectorDeviceKey.shared
        }
    }

    func delete() throws {
        lock.withLock {
            deleted += 1
            key = nil
        }
    }
}

/// The vectors' confirmation key: its public half and the one command signature the daemon made.
struct VectorConfirmKey: DeviceKey {
    static let shared: VectorConfirmKey = {
        let messages = PairingVectors.value[member: "messages"]!
        let command = messages[member: "command"]!
        return VectorConfirmKey(
            publicKeyDER: [UInt8](Data(base64Encoded: PairingVectors.string(messages[member: "confirmKey"]))!),
            signatures: [
                PairingVectors.hex(PairingVectors.string(command[member: "hex"])):
                    [UInt8](Data(base64Encoded: PairingVectors.string(command[member: "signature"]))!)
            ])
    }()

    let publicKeyDER: [UInt8]
    let signatures: [[UInt8]: [UInt8]]

    func signature(for message: [UInt8]) throws -> [UInt8] {
        guard let signature = signatures[message] else { throw VectorDeviceKey.UnknownMessage() }
        return signature
    }
}

enum Vector {
    static let messages = PairingVectors.value[member: "messages"]!
    static func text(_ step: String, _ name: String) -> String { PairingVectors.string(messages[member: step]![member: name]) }
}
