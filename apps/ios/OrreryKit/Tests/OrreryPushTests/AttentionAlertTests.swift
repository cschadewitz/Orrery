// The fixed alert templates (MobilePushPayloadSchema in packages/protocol/src/mobile-push.ts), read
// the way the phone reads a tapped notification: only those shapes, extra members ignored, nothing
// from them shown. The simulator tests' payloads (apps/ios/Push/attention-waiting.apns and
// attention-failed.apns) are read by relative path so the files CI pushes are the files tested here.

import Foundation
import OrreryPush
import OrreryWire
import XCTest

final class AttentionAlertTests: XCTestCase {
    static let hint = "c3ludGhldGljLWhpbnQtMQ"

    static func simulatorPayload(_ name: String = "attention-waiting") -> URL {
        URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Push/\(name).apns")
    }

    /// The daemon's template, as `mobilePushPayload(waiting, hint)` writes it.
    func template(_ waiting: String = "2", badge: JSONValue = .number(2), hint: String = hint) -> [String: Any] {
        [
            "aps": [
                "alert": ["loc-key": "ATTENTION_WAITING", "loc-args": [waiting]],
                "badge": badge.foundation, "thread-id": "attention", "category": "ORRERY_ATTENTION",
            ] as [String: Any],
            "h": hint,
        ]
    }

    func bytes(_ object: Any) throws -> [UInt8] {
        [UInt8](try JSONSerialization.data(withJSONObject: object))
    }

    func read(_ object: Any) throws -> AttentionAlert? {
        AttentionAlert.read(bytes: try bytes(object))
    }

    func testTheSimulatorPayloadIsTheTemplate() throws {
        let data = try Data(contentsOf: Self.simulatorPayload())
        let alert = try XCTUnwrap(AttentionAlert.read(bytes: [UInt8](data)))
        XCTAssertEqual(alert.kind, .waiting(3))
        XCTAssertEqual(alert.badge, 3)
        XCTAssertEqual(alert.hint.value, Self.hint)
        XCTAssertEqual(NotificationTap.route(bytes: [UInt8](data)), .attention)
    }

    func testReadsTheTemplate() throws {
        let alert = try XCTUnwrap(read(template()))
        XCTAssertEqual(alert, AttentionAlert.read(bytes: try bytes(template())))
        XCTAssertEqual(alert.kind, .waiting(2))
        XCTAssertEqual(alert.waiting, 2)
        XCTAssertEqual(alert.badge, 2)
        XCTAssertNotNil(try read(template("1", badge: .number(1))))
        XCTAssertEqual(try read(template("999999", badge: .number(999_999)))?.waiting, 999_999)
    }

    func testReadsAUserInfoDictionary() throws {
        var userInfo: [AnyHashable: Any] = [:]
        for (key, value) in template() { userInfo[AnyHashable(key)] = value }
        // A key that is not a string, as userInfo may hold, is not part of the template.
        userInfo[AnyHashable(7)] = "ignored"
        XCTAssertEqual(AttentionAlert.read(userInfo: userInfo)?.waiting, 2)
        XCTAssertEqual(NotificationTap.route(userInfo: userInfo), .attention)
        XCTAssertEqual(NotificationTap.route(userInfo: ["aps": ["alert": "Hello"]]), .ignore)
        XCTAssertEqual(NotificationTap.route(userInfo: [:]), .ignore)
    }

    func testIgnoresMembersTheTemplateDoesNotName() throws {
        var payload = template()
        var aps = payload["aps"] as! [String: Any]
        aps["sound"] = "default"
        aps["mutable-content"] = 1
        var alert = aps["alert"] as! [String: Any]
        alert["title"] = "Deploy to production waits"
        aps["alert"] = alert
        payload["aps"] = aps
        payload["runId"] = "run-secret"
        let read = try XCTUnwrap(try read(payload))
        XCTAssertEqual(read.waiting, 2)
        // Nothing but the count and an opaque hint comes out of it.
        let mirror = String(describing: read) + String(reflecting: read)
        XCTAssertFalse(mirror.contains("Deploy"))
        XCTAssertFalse(mirror.contains("run-secret"))
        XCTAssertFalse(mirror.contains(Self.hint), "the hint is never printed")
    }

    func testRefusesAnythingElse() throws {
        func changed(_ change: (inout [String: Any], inout [String: Any], inout [String: Any]) -> Void) -> [String: Any] {
            var payload = template()
            var aps = payload["aps"] as! [String: Any]
            var alert = aps["alert"] as! [String: Any]
            change(&payload, &aps, &alert)
            aps["alert"] = alert
            payload["aps"] = aps
            return payload
        }
        let refused: [(String, [String: Any])] = [
            ("another key", changed { _, _, alert in alert["loc-key"] = "SOMETHING_ELSE" }),
            ("no key", changed { _, _, alert in alert.removeValue(forKey: "loc-key") }),
            ("two args", changed { _, _, alert in alert["loc-args"] = ["2", "3"] }),
            ("no args", changed { _, _, alert in alert["loc-args"] = [String]() }),
            ("a number arg", changed { _, _, alert in alert["loc-args"] = [2] }),
            ("a word arg", changed { _, _, alert in alert["loc-args"] = ["two"] }),
            ("a leading zero", changed { _, _, alert in alert["loc-args"] = ["02"] }),
            ("a zero count", changed { _, aps, alert in alert["loc-args"] = ["0"]; aps["badge"] = 0 }),
            ("a badge that is not the count", changed { _, aps, _ in aps["badge"] = 3 }),
            ("a failure key with a count", changed { _, _, alert in alert["loc-key"] = "ATTENTION_FAILED" }),
            ("a negative count", changed { _, _, alert in alert["loc-args"] = ["-1"] }),
            ("too large a count", changed { _, _, alert in alert["loc-args"] = ["1000000"] }),
            ("a string badge", changed { _, aps, _ in aps["badge"] = "2" }),
            ("a boolean badge", changed { _, aps, _ in aps["badge"] = true }),
            ("a negative badge", changed { _, aps, _ in aps["badge"] = -1 }),
            ("a fractional badge", changed { _, aps, _ in aps["badge"] = 1.5 }),
            ("too large a badge", changed { _, aps, _ in aps["badge"] = 1_000_000 }),
            ("no badge", changed { _, aps, _ in aps.removeValue(forKey: "badge") }),
            ("another thread", changed { _, aps, _ in aps["thread-id"] = "runs" }),
            ("another category", changed { _, aps, _ in aps["category"] = "OTHER" }),
            ("no category", changed { _, aps, _ in aps.removeValue(forKey: "category") }),
            ("no hint", changed { payload, _, _ in payload.removeValue(forKey: "h") }),
            ("a short hint", changed { payload, _, _ in payload["h"] = "abc" }),
            ("a long hint", changed { payload, _, _ in payload["h"] = Self.hint + "A" }),
            ("a hint with padding", changed { payload, _, _ in payload["h"] = "c3ludGhldGljLWhpbnQtM=" }),
            ("a hint with a slash", changed { payload, _, _ in payload["h"] = "c3ludGhldGljLWhpbnQtM/" }),
            ("a number hint", changed { payload, _, _ in payload["h"] = 5 }),
        ]
        for (name, payload) in refused {
            XCTAssertNil(try read(payload), name)
            XCTAssertEqual(NotificationTap.route(bytes: try bytes(payload)), .ignore, name)
        }
        var textAlert = template()
        var aps = textAlert["aps"] as! [String: Any]
        aps["alert"] = "Deploy waits"
        textAlert["aps"] = aps
        XCTAssertNil(try read(textAlert), "a text alert")
        XCTAssertNil(try read(["aps": "x", "h": Self.hint]))
        XCTAssertNil(try read(["h": Self.hint]))
        XCTAssertNil(AttentionAlert.read(bytes: Array("[]".utf8)))
        XCTAssertNil(AttentionAlert.read(bytes: Array("not json".utf8)))
    }

    func testRefusesDuplicateMembersAndOversizedPayloads() throws {
        let duplicate = """
            {"aps":{"alert":{"loc-key":"ATTENTION_WAITING","loc-args":["2"]},"badge":2,"badge":3,\
            "thread-id":"attention","category":"ORRERY_ATTENTION"},"h":"\(Self.hint)"}
            """
        XCTAssertNil(AttentionAlert.read(bytes: Array(duplicate.utf8)))
        var large = template()
        large["padding"] = String(repeating: "x", count: AttentionAlertTemplate.maxPayloadBytes)
        XCTAssertNil(try read(large))
    }

    // MARK: ATTENTION_FAILED

    /// The daemon's failure-only template, member for member as `mobilePushPayload({ kind:
    /// "attention-failed", hint })` writes it and as packages/daemon/test/mobile-outbox.test.ts
    /// checks it (`failedGood`, hint "A" x 22): no `loc-args`, badge 0.
    static let daemonFailedHint = String(repeating: "A", count: 22)
    func failedTemplate(hint: String = daemonFailedHint) -> [String: Any] {
        [
            "aps": [
                "alert": ["loc-key": "ATTENTION_FAILED"],
                "badge": 0, "thread-id": "attention", "category": "ORRERY_ATTENTION",
            ] as [String: Any],
            "h": hint,
        ]
    }

    /// The daemon's bytes, as JSON.stringify writes them, so the order and spacing are its own.
    static let daemonFailedBytes = Array(
        #"{"aps":{"alert":{"loc-key":"ATTENTION_FAILED"},"badge":0,"thread-id":"attention","category":"ORRERY_ATTENTION"},"h":"AAAAAAAAAAAAAAAAAAAAAA"}"#
            .utf8)

    func testReadsTheDaemonFailureTemplate() throws {
        for alert in [
            try XCTUnwrap(AttentionAlert.read(bytes: Self.daemonFailedBytes)),
            try XCTUnwrap(try read(failedTemplate())),
        ] {
            XCTAssertEqual(alert.kind, .failed)
            XCTAssertNil(alert.waiting, "a failure alert carries no count")
            XCTAssertEqual(alert.badge, 0)
            XCTAssertEqual(alert.hint.value, Self.daemonFailedHint)
        }
        XCTAssertEqual(NotificationTap.route(bytes: Self.daemonFailedBytes), .attention)
    }

    func testTheFailureSimulatorPayloadIsTheDaemonTemplate() throws {
        let data = try Data(contentsOf: Self.simulatorPayload("attention-failed"))
        let alert = try XCTUnwrap(AttentionAlert.read(bytes: [UInt8](data)))
        XCTAssertEqual(alert.kind, .failed)
        XCTAssertEqual(alert.badge, 0)
        XCTAssertEqual(alert.hint.value, "c3ludGhldGljLWhpbnQtMg")
        XCTAssertEqual(NotificationTap.route(bytes: [UInt8](data)), .attention)
        // The same members as the daemon's payload, differing only in the hint id.
        let file = try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? NSDictionary)
        XCTAssertEqual(file, failedTemplate(hint: "c3ludGhldGljLWhpbnQtMg") as NSDictionary)
    }

    /// A tap on a failure-only alert opens Attention, whether it comes as userInfo or bytes.
    func testAFailureTapOpensAttention() throws {
        var userInfo: [AnyHashable: Any] = [:]
        for (key, value) in failedTemplate() { userInfo[AnyHashable(key)] = value }
        XCTAssertEqual(AttentionAlert.read(userInfo: userInfo)?.kind, .failed)
        XCTAssertEqual(NotificationTap.route(userInfo: userInfo), .attention)
        XCTAssertEqual(NotificationTap.route(bytes: try bytes(failedTemplate())), .attention)
    }

    func testIgnoresMembersTheFailureTemplateDoesNotName() throws {
        var payload = failedTemplate()
        var aps = payload["aps"] as! [String: Any]
        aps["sound"] = "default"
        var alert = aps["alert"] as! [String: Any]
        alert["title"] = "Deploy to production failed"
        aps["alert"] = alert
        payload["aps"] = aps
        payload["runId"] = "run-secret"
        let read = try XCTUnwrap(try read(payload))
        XCTAssertEqual(read.kind, .failed)
        let mirror = String(describing: read) + String(reflecting: read)
        XCTAssertFalse(mirror.contains("Deploy"))
        XCTAssertFalse(mirror.contains("run-secret"))
        XCTAssertFalse(mirror.contains(Self.daemonFailedHint), "the hint is never printed")
    }

    /// The daemon's own refusals for the failure template (mobile-outbox.test.ts), and the rest of
    /// the shape: a failure alert never carries a count and never sets a badge.
    func testRefusesAFailureAlertThatIsNotTheTemplate() throws {
        func changed(_ change: (inout [String: Any], inout [String: Any], inout [String: Any]) -> Void) -> [String: Any] {
            var payload = failedTemplate()
            var aps = payload["aps"] as! [String: Any]
            var alert = aps["alert"] as! [String: Any]
            change(&payload, &aps, &alert)
            aps["alert"] = alert
            payload["aps"] = aps
            return payload
        }
        let refused: [(String, [String: Any])] = [
            ("a count", changed { _, _, alert in alert["loc-args"] = ["1"] }),
            ("an empty args list", changed { _, _, alert in alert["loc-args"] = [String]() }),
            ("a badge", changed { _, aps, _ in aps["badge"] = 1 }),
            ("no badge", changed { _, aps, _ in aps.removeValue(forKey: "badge") }),
            ("a string badge", changed { _, aps, _ in aps["badge"] = "0" }),
            ("the waiting key with no count", changed { _, _, alert in alert["loc-key"] = "ATTENTION_WAITING" }),
            ("a lowercase key", changed { _, _, alert in alert["loc-key"] = "attention_failed" }),
            ("another thread", changed { _, aps, _ in aps["thread-id"] = "runs" }),
            ("another category", changed { _, aps, _ in aps["category"] = "OTHER" }),
            ("no hint", changed { payload, _, _ in payload.removeValue(forKey: "h") }),
            ("a hint that is not one", changed { payload, _, _ in payload["h"] = "not a hint" }),
        ]
        for (name, payload) in refused {
            XCTAssertNil(try read(payload), name)
            XCTAssertEqual(NotificationTap.route(bytes: try bytes(payload)), .ignore, name)
        }
    }

    func testHintShape() {
        XCTAssertNotNil(PushHint(Self.hint))
        XCTAssertNotNil(PushHint("-_0123456789abcdefABCD"))
        XCTAssertNil(PushHint(""))
        XCTAssertNil(PushHint("é" + String(Self.hint.dropFirst())))
        XCTAssertEqual(String(describing: PushHint(Self.hint)!), "PushHint(<opaque>)")
    }
}

extension JSONValue {
    /// A Foundation value for JSONSerialization.
    var foundation: Any {
        switch self {
        case .null: NSNull()
        case .bool(let value): value
        case .number(let value): value == value.rounded() ? Int(value) as Any : value as Any
        case .decimal(let text): Double(text) ?? 0
        case .string(let value): value
        case .array(let values): values.map(\.foundation)
        case .object(let members): Dictionary(members.map { ($0.key, $0.value.foundation) }, uniquingKeysWith: { a, _ in a })
        }
    }
}
