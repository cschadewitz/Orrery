// The fixed alert template (MobilePushPayloadSchema in packages/protocol/src/mobile-push.ts), read
// the way the phone reads a tapped notification: only that shape, extra members ignored, nothing
// from it shown. The simulator test's payload (apps/ios/Push/attention-waiting.apns) is read by
// relative path so the file CI pushes is the file tested here.

import Foundation
import OrreryPush
import OrreryWire
import XCTest

final class AttentionAlertTests: XCTestCase {
    static let hint = "c3ludGhldGljLWhpbnQtMQ"

    static var simulatorPayload: URL {
        URL(fileURLWithPath: #filePath)
            .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
            .appendingPathComponent("Push/attention-waiting.apns")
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
        let data = try Data(contentsOf: Self.simulatorPayload)
        let alert = try XCTUnwrap(AttentionAlert.read(bytes: [UInt8](data)))
        XCTAssertEqual(alert.waiting, 3)
        XCTAssertEqual(alert.badge, 3)
        XCTAssertEqual(alert.hint.value, Self.hint)
        XCTAssertEqual(NotificationTap.route(bytes: [UInt8](data)), .attention)
    }

    func testReadsTheTemplate() throws {
        let alert = try XCTUnwrap(read(template()))
        XCTAssertEqual(alert, AttentionAlert.read(bytes: try bytes(template())))
        XCTAssertEqual(alert.waiting, 2)
        XCTAssertEqual(alert.badge, 2)
        XCTAssertNotNil(try read(template("0", badge: .number(0))))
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
