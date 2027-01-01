// The RPC envelope, the pinned origin, redirects and the mapping of every error to a local state.

import Foundation
import OrreryFixtures
import OrrerySession
import OrreryTransport
@testable import OrreryWire
import XCTest

final class RPCClientTests: XCTestCase {
    let origin = PinnedOrigin("https://orrery-host.tail1234.ts.net")!

    func testOriginsMatchTheDaemonSchema() {
        for vector in PairingVectors.list("endpoints") {
            let value = PairingVectors.string(vector[member: "value"])
            guard case .bool(let daemonAccepts)? = vector[member: "valid"] else { return XCTFail() }
            let phoneAccepts = PinnedOrigin(value) != nil
            if phoneAccepts { XCTAssertTrue(daemonAccepts, "the phone accepts \(value), which the daemon refuses") }
            // The phone refuses only what it is documented to: http, IPv6 literals.
            if daemonAccepts, value.hasPrefix("https://"), !value.contains("[") {
                XCTAssertTrue(phoneAccepts, "the daemon accepts \(value), which the phone refuses")
            }
        }
        XCTAssertNil(PinnedOrigin("http://127.0.0.1:7777"), "never plain http on a phone")
        XCTAssertNil(PinnedOrigin("https://010.0.0.7"))
        XCTAssertNil(PinnedOrigin("https://1.2.3"))
        XCTAssertNil(PinnedOrigin("https://a..b"))
    }

    func testOriginURLs() {
        let withPort = PinnedOrigin("https://host.example:8443")!
        XCTAssertEqual(withPort.rpcURL.absoluteString, "https://host.example:8443/rpc")
        XCTAssertEqual(withPort.socketURL.absoluteString, "wss://host.example:8443/socket")
        XCTAssertEqual(origin.socketURL.absoluteString, "wss://orrery-host.tail1234.ts.net/socket")
        XCTAssertTrue(origin.admits(URL(string: "https://orrery-host.tail1234.ts.net/rpc")))
        XCTAssertTrue(origin.admits(URL(string: "https://orrery-host.tail1234.ts.net:443/rpc")))
        XCTAssertFalse(origin.admits(URL(string: "https://evil.example/rpc")))
        XCTAssertFalse(origin.admits(URL(string: "http://orrery-host.tail1234.ts.net/rpc")))
        XCTAssertFalse(withPort.admits(URL(string: "https://host.example/rpc")))
    }

    func testRequestEnvelopeAndHeaders() async throws {
        let http = StubHTTP { StubHTTP.ok($0, .object([])) }
        let client = RPCClient(origin: origin, http: http, makeId: { "req-1" })
        _ = await client.call("mobile.run", params: .object([JSONMember("runId", .string("r\"1"))]), bearer: "tok")
        let call = try XCTUnwrap(http.calls.first)
        XCTAssertEqual(call.url.absoluteString, "https://orrery-host.tail1234.ts.net/rpc")
        XCTAssertEqual(call.headers["Authorization"], "Bearer tok")
        XCTAssertEqual(call.headers["Content-Type"], "application/json")
        XCTAssertEqual(call.envelope[member: "kind"], .string("request"))
        XCTAssertEqual(call.envelope[member: "id"], .string("req-1"))
        XCTAssertEqual(call.method, "mobile.run")
        XCTAssertEqual(call.params?[member: "runId"], .string("r\"1"))
        XCTAssertFalse(call.url.absoluteString.contains("tok"), "the credential never travels in a URL")
    }

    func testAnswersThatAreNotRead() async {
        let cases: [(StubHTTP.Handler, TransportFailure)] = [
            ({ HTTPReply(status: 302, url: $0.url, body: []) }, .redirectRefused),
            ({ StubHTTP.ok($0, .object([]), url: URL(string: "https://elsewhere.example/rpc")) }, .originMismatch),
            ({ HTTPReply(status: 200, url: $0.url, body: [UInt8](repeating: 0x20, count: 300_000)) }, .tooLarge),
            ({ HTTPReply(status: 200, url: $0.url, body: Array(#"{"kind":"response","kind":"response"}"#.utf8)) },
             .refused(MobileRefusal(.duplicateKey))),
            ({ HTTPReply(status: 200, url: $0.url, body: Array(#"{"kind":"notification","method":"x"}"#.utf8)) }, .malformedEnvelope),
            ({ StubHTTP.ok($0, .null).with(id: "someone-else") }, .malformedEnvelope),
            ({ HTTPReply(status: 502, url: $0.url, body: Array("<html>".utf8)) }, .http(status: 502)),
            ({ _ in throw URLError(.notConnectedToInternet) }, .offline),
            ({ StubHTTP.error($0, "AUTH_INVALID", status: 401, id: .number(0)) }, .server(code: "AUTH_INVALID", retryable: false)),
            ({ StubHTTP.error($0, "MOBILE_RATE_LIMITED", retryable: true) }, .server(code: "MOBILE_RATE_LIMITED", retryable: true)),
        ]
        for (handler, expected) in cases {
            let client = RPCClient(origin: origin, http: StubHTTP(handler))
            let result = await client.call("mobile.session", params: .object([]), bearer: "t")
            XCTAssertEqual(result.failure, expected)
        }
    }

    /// Every daemon code lands on the client-local state mobile.ts and local.json give it.
    func testErrorMappingToLocalStates() throws {
        func mapped(_ code: String, _ retryable: Bool = false) -> ReadFailure {
            TransportFailure.server(code: code, retryable: retryable).readFailure
        }
        let local = Dictionary(uniqueKeysWithValues: Fixtures.local.map { ($0.id, $0.value) })
        let revoked = try XCTUnwrap(local["revoked"]?[member: "data"])
        let unavailable = try XCTUnwrap(local["unavailable"]?[member: "data"])
        func fixture(_ value: JSONValue) -> ReadFailure {
            guard case .string(let code)? = value[member: "code"], case .bool(let retryable)? = value[member: "retryable"] else {
                fatalError()
            }
            return ReadFailure(code: ReadFailureCode(rawValue: code)!, retryable: retryable)
        }
        XCTAssertEqual(mapped("AUTH_INVALID"), fixture(revoked))
        XCTAssertEqual(mapped("AUTH_REQUIRED"), fixture(revoked))
        XCTAssertEqual(mapped("MOBILE_UNAVAILABLE", true), fixture(unavailable))
        XCTAssertEqual(mapped("MOBILE_RATE_LIMITED", true), fixture(unavailable))
        XCTAssertEqual(mapped("AUTH_FORBIDDEN"), ReadFailure(code: .denied, retryable: false))
        XCTAssertEqual(mapped("RUN_NOT_FOUND"), ReadFailure(code: .denied, retryable: false))
        XCTAssertEqual(mapped("ARTIFACT_MISSING"), ReadFailure(code: .denied, retryable: false))
        XCTAssertEqual(mapped("PROTOCOL_METHOD"), ReadFailure(code: .capabilityMissing, retryable: false))
        XCTAssertEqual(mapped("PROTOCOL_MESSAGE"), ReadFailure(code: .malformed, retryable: false))
        XCTAssertEqual(mapped("SOMETHING_NEW", true), ReadFailure(code: .unavailable, retryable: true))
        XCTAssertEqual(TransportFailure.offline.readFailure, fixture(unavailable))
        XCTAssertEqual(TransportFailure.http(status: 401).readFailure, fixture(revoked))
        XCTAssertEqual(TransportFailure.redirectRefused.readFailure, ReadFailure(code: .unavailable, retryable: false))
        XCTAssertEqual(TransportFailure.tooLarge.readFailure, ReadFailure(code: .tooLarge, retryable: false))
        XCTAssertTrue(TransportFailure.server(code: "MOBILE_RATE_LIMITED", retryable: true).isRateLimited)
    }

    func testCloseCodes() {
        XCTAssertEqual(SocketCloseMeaning(code: 4401), .credentialInvalid)
        XCTAssertEqual(SocketCloseMeaning(code: 4403), .forbidden)
        XCTAssertEqual(SocketCloseMeaning(code: 4409), .superseded)
        XCTAssertEqual(SocketCloseMeaning(code: 1011), .ended)
        XCTAssertEqual(SocketCloseMeaning(code: nil), .ended)
    }

    func testAPacketAtTheDepthLimitSurvivesItsEnvelope() async {
        // A value 16 deep inside the packet is 17 deep in the envelope; the packet's own limit holds.
        var deep = JSONValue.object([])
        for _ in 0..<14 { deep = .object([JSONMember("x", deep)]) }
        let packet = Fixtures.packet("session").setting("data", "extra", to: deep)
        let client = RPCClient(origin: origin, http: StubHTTP { StubHTTP.ok($0, packet) })
        let result = await client.call("mobile.session", params: .object([]), bearer: "t")
        guard case .success(let value) = result else { return XCTFail("\(result)") }
        if case .failure(let refusal) = MobileWire.parsePacket(value, expecting: .session) { XCTFail("\(refusal)") }
    }
}

extension Result {
    var failure: Failure? {
        if case .failure(let failure) = self { return failure }
        return nil
    }
}

extension HTTPReply {
    func with(id: String) -> HTTPReply {
        guard case .success(let value) = MobileWire.decodeJSON(body) else { return self }
        return HTTPReply(status: status, url: url, body: value.setting("id", to: .string(id)).bytes)
    }
}
