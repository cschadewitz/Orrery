// Registering this phone's push address with the daemon (`mobile.pushRegister` and
// `mobile.pushUnregister` in packages/protocol/src/mobile-push.ts), the APNs environment read from
// the signed `aps-environment`, and when the app explains and asks for alerts.

import Foundation
import OrreryPush
import OrreryTransport
import OrreryVault
import OrreryWire
import XCTest

final class StubHTTP: HTTPExchanging, @unchecked Sendable {
    typealias Handler = @Sendable (_ method: String, _ id: JSONValue) -> HTTPReply
    private let lock = NSLock()
    private var handler: Handler
    private var recorded: [(method: String, params: JSONValue?, bearer: String?)] = []

    init(_ handler: @escaping Handler) {
        self.handler = handler
    }

    var methods: [String] { lock.withLock { recorded.map(\.method) } }
    var params: [JSONValue?] { lock.withLock { recorded.map(\.params) } }
    var bearers: [String?] { lock.withLock { recorded.map(\.bearer) } }

    func answer(_ handler: @escaping Handler) {
        lock.withLock { self.handler = handler }
    }

    func exchange(_ request: HTTPRequest) async throws -> HTTPReply {
        guard case .success(let envelope) = MobileWire.decodeJSON(request.body),
            case .string(let method)? = envelope[member: "method"], let id = envelope[member: "id"]
        else { throw TransportFailure.malformedEnvelope }
        let handler = lock.withLock {
            recorded.append((method, envelope[member: "params"], request.headers["Authorization"]))
            return self.handler
        }
        return handler(method, id)
    }

    static func ok(_ id: JSONValue, _ result: JSONValue) -> HTTPReply {
        reply(.object([
            JSONMember("kind", .string("response")), JSONMember("id", id), JSONMember("ok", .bool(true)),
            JSONMember("result", result),
        ]))
    }

    static func error(_ id: JSONValue, _ code: String) -> HTTPReply {
        reply(.object([
            JSONMember("kind", .string("response")), JSONMember("id", id), JSONMember("ok", .bool(false)),
            JSONMember("error", .object([JSONMember("code", .string(code)), JSONMember("message", .string("fixed"))])),
        ]))
    }

    static func reply(_ envelope: JSONValue) -> HTTPReply {
        HTTPReply(status: 200, url: URL(string: "https://orrery-host.tail1234.ts.net/rpc"), body: write(envelope))
    }

    /// Enough of a JSON writer for these envelopes.
    static func write(_ value: JSONValue) -> [UInt8] {
        func text(_ value: JSONValue) -> String {
            switch value {
            case .null: "null"
            case .bool(let b): b ? "true" : "false"
            case .number(let n): String(Int(n))
            case .decimal(let d): d
            case .string(let s): "\"" + s + "\""
            case .array(let items): "[" + items.map(text).joined(separator: ",") + "]"
            case .object(let members): "{" + members.map { "\"\($0.key)\":" + text($0.value) }.joined(separator: ",") + "}"
            }
        }
        return Array(text(value).utf8)
    }

    /// Answers both push methods as the daemon does.
    static let daemon: Handler = { method, id in
        switch method {
        case "mobile.pushRegister": ok(id, .object([JSONMember("registered", .bool(true))]))
        case "mobile.pushUnregister": ok(id, .object([JSONMember("unregistered", .bool(true))]))
        default: error(id, "PROTOCOL_METHOD")
        }
    }
}

final class Wall: @unchecked Sendable {
    private let lock = NSLock()
    private var value: Double
    init(_ value: Double) { self.value = value }
    var now: Double { lock.withLock { value } }
    func advance(_ seconds: Double) { lock.withLock { value += seconds } }
}

final class PushRegistrarTests: XCTestCase {
    static let enrollment = StoredEnrollment(
        origin: "https://orrery-host.tail1234.ts.net", workspaceId: "11111111-1111-4111-8111-111111111111",
        principalId: "synthetic-human-a", enrollmentId: "synthetic-phone-a", credentialId: "cred_1", token: "token-1",
        policyRevision: "synthetic-policy-1", expiresAt: "2026-11-03T10:00:00.000Z", receivedAt: 1_791_000_000)
    static let topic = "com.schadewitz.orrery.companion"
    static let tokenBytes: [UInt8] = (0..<32).map { UInt8($0 * 7 & 0xFF) }

    func address(_ bytes: [UInt8] = tokenBytes, _ environment: PushEnvironment = .sandbox) -> PushAddress {
        PushAddress(deviceToken: bytes, environment: environment, topic: Self.topic)!
    }

    func testTheAddressIsLowercaseHexAndNeverPrinted() {
        let address = address([0xAB, 0x01] + Array(repeating: 0xFF, count: 30))
        XCTAssertEqual(address.token, "ab01" + String(repeating: "ff", count: 30))
        XCTAssertFalse(String(describing: address).contains(address.token))
        XCTAssertNil(PushAddress(deviceToken: Array(repeating: 1, count: 31), environment: .sandbox, topic: Self.topic))
        XCTAssertNil(PushAddress(deviceToken: Array(repeating: 1, count: 101), environment: .sandbox, topic: Self.topic))
        XCTAssertNotNil(PushAddress(deviceToken: Array(repeating: 1, count: 100), environment: .sandbox, topic: Self.topic))
        for topic in ["", "companion", "com..orrery", "com.orrery.", "com.orrery companion", "com.örrery.app"] {
            XCTAssertNil(PushAddress(deviceToken: Self.tokenBytes, environment: .sandbox, topic: topic), topic)
        }
    }

    func testRegistersWithTheDeviceCredential() async {
        let http = StubHTTP(StubHTTP.daemon)
        let store = InMemoryPushStateStore()
        let registrar = PushRegistrar(http: http, store: store, wall: { 1_791_108_000 })
        let outcome = await registrar.register(address(), for: Self.enrollment)
        XCTAssertEqual(outcome, .registered)
        XCTAssertEqual(http.methods, ["mobile.pushRegister"])
        XCTAssertEqual(http.bearers, ["Bearer token-1"])
        // Exactly the three members the strict schema takes.
        XCTAssertEqual(
            http.params.first!,
            .object([
                JSONMember("token", .string(address().token)), JSONMember("environment", .string("sandbox")),
                JSONMember("topic", .string(Self.topic)),
            ]))
        let saved = store.load().registration
        XCTAssertEqual(saved?.enrollmentId, "synthetic-phone-a")
        XCTAssertEqual(saved?.credentialId, "cred_1")
        // The token is not kept, only its digest.
        XCTAssertNotEqual(saved?.tokenDigest, address().token)
        XCTAssertFalse(String(describing: store.load()).contains(address().token))
    }

    func testReregistersOnANewTokenARenewalAndOnceADay() async {
        let http = StubHTTP(StubHTTP.daemon)
        let wall = Wall(1_791_108_000)
        let registrar = PushRegistrar(http: http, store: InMemoryPushStateStore(), wall: { wall.now })
        let enrollmentOutcome = await registrar.register(address(), for: Self.enrollment)
        XCTAssertEqual(enrollmentOutcome, .registered)
        // The same token at the next launch: nothing is sent.
        let again = await registrar.register(address(), for: Self.enrollment)
        XCTAssertEqual(again, .unchanged)
        XCTAssertEqual(http.methods.count, 1)

        // iOS hands over a different token.
        let changed = await registrar.register(address(Array(repeating: 9, count: 32)), for: Self.enrollment)
        XCTAssertEqual(changed, .registered)
        XCTAssertEqual(http.methods.count, 2)

        // The credential is renewed: a new credential id, and its own bearer.
        var renewed = Self.enrollment
        renewed.credentialId = "cred_2"
        renewed.token = "token-2"
        let afterRenewal = await registrar.register(address(Array(repeating: 9, count: 32)), for: renewed)
        XCTAssertEqual(afterRenewal, .registered)
        XCTAssertEqual(http.bearers.last, "Bearer token-2")

        // Another environment is another address.
        let production = await registrar.register(address(Array(repeating: 9, count: 32), .production), for: renewed)
        XCTAssertEqual(production, .registered)
        XCTAssertEqual(http.methods.count, 4)

        wall.advance(PushRegistrar.refreshSeconds - 1)
        let sameDay = await registrar.register(address(Array(repeating: 9, count: 32), .production), for: renewed)
        XCTAssertEqual(sameDay, .unchanged)
        wall.advance(2)
        let nextDay = await registrar.register(address(Array(repeating: 9, count: 32), .production), for: renewed)
        XCTAssertEqual(nextDay, .registered)
        XCTAssertEqual(http.methods.count, 5)
    }

    func testFailuresAreNotRemembered() async {
        let http = StubHTTP { _, id in StubHTTP.error(id, "AUTH_INVALID") }
        let store = InMemoryPushStateStore()
        let registrar = PushRegistrar(http: http, store: store, wall: { 1_791_108_000 })
        let revoked = await registrar.register(address(), for: Self.enrollment)
        XCTAssertEqual(revoked, .revoked)
        XCTAssertNil(store.load().registration)

        http.answer { _, id in StubHTTP.error(id, "PROTOCOL_METHOD") }
        let older = await registrar.register(address(), for: Self.enrollment)
        XCTAssertEqual(older, .unsupported)

        http.answer { _, id in StubHTTP.error(id, "AUTH_FORBIDDEN") }
        let forbidden = await registrar.register(address(), for: Self.enrollment)
        XCTAssertEqual(forbidden, .unsupported)

        http.answer { _, id in StubHTTP.ok(id, .object([JSONMember("registered", .bool(false))])) }
        let odd = await registrar.register(address(), for: Self.enrollment)
        XCTAssertEqual(odd, .failed(retryable: false))
        XCTAssertNil(store.load().registration)

        http.answer(StubHTTP.daemon)
        let finally = await registrar.register(address(), for: Self.enrollment)
        XCTAssertEqual(finally, .registered)
    }

    func testUnregistersBeforeANewPairingAndForgetsARevokedOne() async {
        let http = StubHTTP(StubHTTP.daemon)
        let store = InMemoryPushStateStore(PushLocalState(askedForAlerts: true))
        let registrar = PushRegistrar(http: http, store: store, wall: { 1_791_108_000 })
        _ = await registrar.register(address(), for: Self.enrollment)
        let answered = await registrar.unregister(Self.enrollment)
        XCTAssertTrue(answered)
        XCTAssertEqual(http.methods, ["mobile.pushRegister", "mobile.pushUnregister"])
        XCTAssertEqual(http.params.last!, .object([]))
        XCTAssertEqual(http.bearers.last, "Bearer token-1")
        XCTAssertNil(store.load().registration)
        XCTAssertTrue(store.load().askedForAlerts, "unpairing does not ask again")

        // A refused unregister still clears what the phone remembers.
        let second = Self.pairing("synthetic-phone-c")
        _ = await registrar.register(address(), for: second)
        http.answer { _, id in StubHTTP.error(id, "AUTH_INVALID") }
        let refused = await registrar.unregister(second)
        XCTAssertFalse(refused)
        XCTAssertNil(store.load().registration)

        // Revoked: nothing is called, the record is dropped and the enrollment retired.
        http.answer(StubHTTP.daemon)
        let third = Self.pairing("synthetic-phone-d")
        _ = await registrar.register(address(), for: third)
        let calls = http.methods.count
        await registrar.forget(third)
        XCTAssertEqual(http.methods.count, calls)
        XCTAssertNil(store.load().registration)
        let revoked = await registrar.register(address(), for: third)
        XCTAssertEqual(revoked, .stale)
        XCTAssertEqual(http.methods.count, calls)
        // So the next pairing registers again.
        let next = await registrar.register(address(), for: Self.pairing("synthetic-phone-e"))
        XCTAssertEqual(next, .registered)
    }

    /// Another pairing of the same phone: every pairing has its own enrollment id.
    static func pairing(_ enrollmentId: String) -> StoredEnrollment {
        var enrollment = Self.enrollment
        enrollment.enrollmentId = enrollmentId
        return enrollment
    }

    func testTheStateSurvivesInDefaults() throws {
        let suite = "orrery.push.tests.\(UUID().uuidString)"
        let defaults = try XCTUnwrap(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        let store = DefaultsPushStateStore(defaults: defaults)
        XCTAssertEqual(store.load(), PushLocalState())
        let state = PushLocalState(
            registration: .init(
                enrollmentId: "e", credentialId: "c", tokenDigest: "d", environment: "sandbox", topic: Self.topic, registeredAt: 1),
            askedForAlerts: true)
        store.save(state)
        XCTAssertEqual(DefaultsPushStateStore(defaults: defaults).load(), state)
    }
}

final class PushEnvironmentTests: XCTestCase {
    /// A provisioning profile as it sits in the app: signed CMS bytes around an XML plist.
    func profile(_ aps: String?) -> [UInt8] {
        let entitlement = aps.map { "<key>aps-environment</key><string>\($0)</string>" } ?? ""
        let xml = """
            <?xml version="1.0" encoding="UTF-8"?>
            <!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
            <plist version="1.0"><dict><key>Name</key><string>Synthetic</string>\
            <key>Entitlements</key><dict>\(entitlement)<key>get-task-allow</key><true/></dict></dict></plist>
            """
        return [0x30, 0x82, 0x1F, 0x00, 0x06, 0x09] + Array("signed-header".utf8) + Array(xml.utf8) + [0xA0, 0x82, 0x00, 0x01]
    }

    func testTheSignedEntitlementDecides() {
        XCTAssertEqual(PushEnvironment.resolve(profile: profile("development"), simulator: false), .sandbox)
        XCTAssertEqual(PushEnvironment.resolve(profile: profile("production"), simulator: false), .production)
        // A profile wins over the simulator flag: it is what the app was signed with.
        XCTAssertEqual(PushEnvironment.resolve(profile: profile("production"), simulator: true), .production)
    }

    func testNoProfileIsTheAppStoreOrTheSimulator() {
        XCTAssertEqual(PushEnvironment.resolve(profile: nil, simulator: false), .production)
        XCTAssertEqual(PushEnvironment.resolve(profile: nil, simulator: true), .sandbox)
    }

    func testAProfileWithoutPushRegistersNothing() {
        XCTAssertNil(PushEnvironment.resolve(profile: profile(nil), simulator: false))
        XCTAssertNil(PushEnvironment.resolve(profile: profile("staging"), simulator: false))
        XCTAssertNil(PushEnvironment.resolve(profile: Array("no plist here".utf8), simulator: false))
        XCTAssertNil(PushEnvironment.resolve(profile: [], simulator: false))
    }

    func testTheEntitlementsFileIsDevelopment() throws {
        let url = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("App/OrreryCompanion.entitlements")
        let plist = try XCTUnwrap(
            PropertyListSerialization.propertyList(from: Data(contentsOf: url), options: [], format: nil) as? [String: Any])
        let value = try XCTUnwrap(plist["aps-environment"] as? String)
        XCTAssertEqual(PushEnvironment(apsEnvironment: value), .sandbox)
    }
}

final class AlertsStepTests: XCTestCase {
    func testExplainsOnceThenLeavesItToSettings() {
        XCTAssertEqual(AlertsStep.next(.undecided, askedBefore: false), .explain)
        XCTAssertEqual(AlertsStep.next(.undecided, askedBefore: true), .nothing)
        XCTAssertEqual(AlertsStep.next(.allowed, askedBefore: false), .register)
        XCTAssertEqual(AlertsStep.next(.allowed, askedBefore: true), .register)
        XCTAssertEqual(AlertsStep.next(.quiet, askedBefore: true), .register)
        XCTAssertEqual(AlertsStep.next(.refused, askedBefore: false), .nothing)
    }

    /// iOS draws a remote alert from Localizable.strings, filling loc-args into `%@` only: it applies
    /// no .stringsdict plural rules (a plural entry was drawn as "@things@"). So both keys live in
    /// Localizable.strings, the waiting words suit any count, the failure words take no argument at
    /// all (the daemon sends none), and no .stringsdict shadows either.
    func testTheAlertWordsArePlainAndTakeOnlyTheCount() throws {
        let root = URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        let lproj = root.appendingPathComponent("App/en.lproj")
        let plist = try XCTUnwrap(
            PropertyListSerialization.propertyList(
                from: Data(contentsOf: lproj.appendingPathComponent("Localizable.strings")), options: [], format: nil)
                as? [String: String])
        XCTAssertEqual(Set(plist.keys), Set(AttentionAlertTemplate.locKeys))
        let words = try XCTUnwrap(plist[AttentionAlertTemplate.locKey])
        XCTAssertEqual(words, "Waiting in Orrery: %@")
        XCTAssertEqual(words.components(separatedBy: "%").count, 2, "exactly one placeholder")
        for count in ["1", "3", "999999"] {
            XCTAssertEqual(words.replacingOccurrences(of: "%@", with: count), "Waiting in Orrery: \(count)")
        }
        XCTAssertFalse(words.contains("!"))
        let failed = try XCTUnwrap(plist[AttentionAlertTemplate.failedLocKey])
        XCTAssertEqual(failed, "A run failed in Orrery")
        XCTAssertFalse(failed.contains("%"), "the failure alert has no argument to fill")
        XCTAssertFalse(failed.contains("@"))
        XCTAssertFalse(failed.contains("!"))
        XCTAssertFalse(failed.contains(where: \.isNumber), "a failure never announces a count")
        let stringsdicts = try FileManager.default.contentsOfDirectory(atPath: lproj.path).filter { $0.hasSuffix(".stringsdict") }
        for name in stringsdicts {
            let dict = try XCTUnwrap(
                PropertyListSerialization.propertyList(
                    from: Data(contentsOf: lproj.appendingPathComponent(name)), options: [], format: nil) as? [String: Any])
            for key in AttentionAlertTemplate.locKeys {
                XCTAssertNil(dict[key], "\(name) would shadow the \(key) words with rules iOS does not apply")
            }
        }
    }
}
