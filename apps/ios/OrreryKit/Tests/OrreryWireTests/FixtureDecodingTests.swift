// Holds the Swift decoder to the shared fixtures: every canonical packet and notification
// decodes, every case in cases.json is accepted or refused exactly as the TypeScript decoder
// does (same reason, same path), and an unknown attention source degrades one row only.

import Foundation
import OrreryFixtures
import OrreryWire
import XCTest

final class FixtureDecodingTests: XCTestCase {
    func testOneCanonicalPacketPerKind() {
        XCTAssertEqual(Set(Fixtures.packets.map(\.id)), Set(MobilePacketKind.allCases.map(\.rawValue)))
    }

    func testEveryCanonicalPacketDecodesFromBytesAsItsOwnKindOnly() throws {
        for (id, value) in Fixtures.packets {
            let kind = try XCTUnwrap(MobilePacketKind(rawValue: id))
            let decoded = try MobileWire.decodePacket(value.bytes, expecting: kind).get()
            XCTAssertEqual(decoded.kind, kind)
            for other in MobilePacketKind.allCases where other != kind {
                XCTAssertEqual(refusal(MobileWire.parsePacket(value, expecting: other)), MobileRefusal(.unexpectedKind), id)
            }
        }
    }

    func testCanonicalPacketsHoldOnlyAllowlistedFields() throws {
        // Re-encoding the decoded model gives back the fixture exactly: nothing was dropped.
        for (id, value) in Fixtures.packets {
            let decoded = try MobileWire.parsePacket(value).get()
            let encoded = try MobileWire.decodeJSON(JSONEncoder().encode(decoded)).get()
            XCTAssertTrue(encoded.sameContent(as: value), id)
        }
    }

    func testCanonicalPacketsCoverTheStatusesAndSources() throws {
        guard case .runs(let runs) = try MobileWire.parsePacket(Fixtures.packet("runs")).get(),
            case .attention(let attention) = try MobileWire.parsePacket(Fixtures.packet("attention")).get(),
            case .session(let session) = try MobileWire.parsePacket(Fixtures.packet("session")).get()
        else { return XCTFail("kinds") }
        XCTAssertEqual(runs.data.items.map(\.status), MobileDisplayStatus.allCases)
        XCTAssertEqual(attention.data.items.compactMap(\.known?.source), MobileAttentionSource.allCases)
        XCTAssertEqual(session.data.limits.maxPageSize, MobileContract.maxPageSize)
        XCTAssertEqual(session.data.limits.packetBytes, MobileContract.packetBytes)
    }

    func testTheArtifactTextStaysInertAndVerbatim() throws {
        guard case .artifact(let artifact) = try MobileWire.decodePacket(Fixtures.packet("artifact").bytes).get(),
            case .string(let expected)? = Fixtures.packet("artifact")[member: "data"]?[member: "text"]
        else { return XCTFail("artifact") }
        XCTAssertEqual(artifact.data.text, expected)
    }

    func testEveryNotificationDecodes() throws {
        for (id, value) in Fixtures.notifications {
            XCTAssertEqual(value[member: "method"], .string(MobileContract.invalidatedMethod))
            let params = try XCTUnwrap(value[member: "params"])
            let decoded = try MobileWire.parseInvalidated(params).get()
            let encoded = try MobileWire.decodeJSON(JSONEncoder().encode(decoded)).get()
            XCTAssertTrue(encoded.sameContent(as: params), id)
        }
    }

    func testAnInvalidationDropsWhatItCarriesBeyondWhatToReread() throws {
        let params = JSONValue.object([
            JSONMember("collection", .string("runs")), JSONMember("reason", .string("changed")),
            JSONMember("title", .string("not for display")),
        ])
        XCTAssertEqual(try MobileWire.parseInvalidated(params).get(), MobileInvalidatedParams(collection: .runs, reason: "changed"))
    }

    // MARK: - cases.json

    /// The paths the TypeScript decoder reports for each refusal (generated with its
    /// `decodeMobilePacket` and `parseMobileInvalidated`). The reason comes from cases.json.
    static let typeScriptPaths: [String: String] = [
        "unknown-status": "data.items.0.status",
        "fractional-seq": "data.items.0.observedSeq",
        "unsafe-seq": "data.items.0.observedSeq",
        "null-items": "data.items",
        "write-mode": "data.mode",
        "commands-mode": "data.mode",
        "nested-steps-omitted-with-rows": "data.items.1.steps",
        "nested-artifacts-omitted-with-rows": "data.items.1.artifacts",
        "missing-detail-completeness": "data.items.1.detailCompleteness",
        "missing-artifact-completeness": "data.items.1.detailCompleteness.artifacts",
        "schema-minor-unsafe": "schema.minor",
        "schema-minor-huge": "schema.minor",
        "schema-minor-with-fraction": "schema.minor",
        "protocol-minor-unsafe": "data.protocol.minor",
        "protocol-minor-huge": "data.protocol.minor",
        "wrong-limits": "data.limits.maxPageSize",
        "null-source": "data.items.1",
        "known-source-malformed": "data.items.0",
        "unknown-source-without-state": "data.items.1",
        "unknown-source-unknown-state": "data.items.1",
        "fractional-waiting": "data.waiting",
        "omitted-evidence-with-rows": "data.items.0",
        "artifact-available-without-text": "data.text",
        "artifact-redacted-with-text": "data.text",
        "seq-integer-with-fraction": "data.items.0.observedSeq",
        "seq-integer-with-exponent": "data.items.0.observedSeq",
        "seq-rounds-to-integer": "data.items.0.observedSeq",
        "seq-underflow": "data.items.0.observedSeq",
        "asof-microseconds": "asOf",
        "asof-offset": "asOf",
        "title-501-code-points": "data.items.0.title",
        "invalidation-unknown-collection": "collection",
        "invalidation-null-seq": "seq",
        "invalidation-seq-without-run": "seq",
        "invalidation-session-with-run": "runId",
    ]

    /// The case's bytes through the same entry points the TypeScript test uses.
    private func decode(_ entry: Case) -> MobileRefusal?? {
        if Fixtures.isPacket(entry.base) {
            return .some(refusal(MobileWire.decodePacket(entry.bytes)))
        }
        if Fixtures.isNotification(entry.base) {
            return .some(refusal(MobileWire.decodeJSON(entry.bytes).flatMap { MobileWire.parseInvalidated($0[member: "params"]!) }))
        }
        return nil
    }

    func testEveryRejectCaseIsRefusedWithTheTypeScriptReason() {
        var refused = 0
        for entry in Fixtures.cases where !entry.accepts {
            guard let result = decode(entry) else { continue }
            refused += 1
            let reason = try? XCTUnwrap(entry.reason, entry.id)
            XCTAssertEqual(result?.reason, reason, entry.id)
            if reason == .invalid {
                XCTAssertEqual(result?.path, Self.typeScriptPaths[entry.id], entry.id)
            } else {
                XCTAssertNil(result?.path, entry.id)
            }
        }
        XCTAssertGreaterThan(refused, 20)
        XCTAssertEqual(
            Set(Self.typeScriptPaths.keys),
            Set(Fixtures.cases.filter { !$0.accepts && $0.reason == .invalid }.map(\.id)))
    }

    func testEveryAcceptCaseDecodes() {
        for entry in Fixtures.cases where entry.accepts {
            guard let result = decode(entry) else { continue }
            XCTAssertNil(result, entry.id)
        }
    }

    func testAnAdditiveFieldDecodesAndIsDropped() throws {
        let entry = try XCTUnwrap(Fixtures.cases.first { $0.id == "unknown-field" })
        let decoded = try MobileWire.decodePacket(entry.bytes).get()
        XCTAssertEqual(decoded, try MobileWire.parsePacket(Fixtures.packet("runs")).get())
        XCTAssertFalse(String(decoding: try JSONEncoder().encode(decoded), as: UTF8.self).contains("synthetic-ignored"))
    }

    func testEveryRuleANativeConsumerMatchesHasItsCase() {
        let expected: [String: String] = [
            "commands-mode": "invalid", "seq-integer-with-fraction": "invalid", "seq-integer-with-exponent": "invalid",
            "seq-rounds-to-integer": "invalid", "seq-underflow": "invalid", "seq-negative-zero": "accept",
            "decimal-in-unknown-field": "accept", "asof-milliseconds": "accept", "asof-microseconds": "invalid",
            "title-500-code-points": "accept", "title-501-code-points": "invalid", "lone-surrogate": "invalid-json",
            "lone-surrogate-key": "invalid-json", "paired-surrogate-escape": "accept", "byte-order-mark": "invalid-json",
            "depth-16-empty-container": "accept", "depth-17-empty-container": "too-deep",
            "invalidation-seq-without-run": "invalid", "invalidation-session-with-run": "invalid",
            "unknown-source-answered": "accept", "commands-session": "accept", "future-policy-mode": "accept",
            "session-without-policy": "accept",
        ]
        for (id, outcome) in expected {
            let entry = Fixtures.cases.first { $0.id == id }
            XCTAssertEqual(entry.map { $0.accepts ? "accept" : $0.reason?.rawValue ?? "?" }, outcome, id)
        }
    }

    func testNegativeZeroReadsAsZeroAndAGenericRowKeepsItsState() throws {
        let zero = try XCTUnwrap(Fixtures.cases.first { $0.id == "seq-negative-zero" })
        guard case .runs(let runs) = try MobileWire.decodePacket(zero.bytes).get() else { return XCTFail("runs") }
        XCTAssertEqual(runs.data.items[0].observedSeq, 0)
        let answered = try XCTUnwrap(Fixtures.cases.first { $0.id == "unknown-source-answered" })
        guard case .attention(let attention) = try MobileWire.decodePacket(answered.bytes).get(),
            case .generic(let row) = attention.data.items[1]
        else { return XCTFail("attention") }
        XCTAssertEqual(row.source, "coordinator-question")
        XCTAssertEqual(row.state, .answered)
    }

    func testCapabilitiesMapToTheMethodsTheyEnable() {
        XCTAssertEqual(
            MobileContract.capabilities,
            [
                "runs": ["mobile.runs", "mobile.run"], "attention": ["mobile.attention"],
                "artifact": ["mobile.artifact"], "watch": ["mobile.invalidated"],
            ])
        XCTAssertEqual(MobileCapability.required(for: "mobile.run"), .runs)
        XCTAssertNil(MobileCapability.required(for: "mobile.session"))
    }

    func testTheCommandsCapabilityIsKeptApartFromTheReadCapabilities() {
        XCTAssertEqual(MobileContract.schemaMinor, 1)
        XCTAssertEqual(MobileContract.commandsCapability, "commands")
        XCTAssertNil(MobileContract.capabilities[MobileContract.commandsCapability])
        XCTAssertEqual(
            MobileContract.commandMethods, ["mobile.catalog", "mobile.commandPrepare", "mobile.commandSubmit", "mobile.commandGet"])
        for method in MobileContract.commandMethods { XCTAssertNil(MobileCapability.required(for: method), method) }
    }

    // MARK: - Session policy (schema minor 1)

    private func session(_ id: String) throws -> MobilePacket<MobileSessionData> {
        let entry = try XCTUnwrap(Fixtures.cases.first { $0.id == id }, id)
        guard case .session(let packet) = try MobileWire.decodePacket(entry.bytes, expecting: .session).get() else {
            throw MobileRefusal(.unexpectedKind)
        }
        return packet
    }

    func testTheCanonicalSessionCarriesItsPolicyAndStaysReadOnly() throws {
        guard case .session(let packet) = try MobileWire.parsePacket(Fixtures.packet("session")).get() else {
            return XCTFail("session")
        }
        XCTAssertEqual([packet.schema.major, packet.schema.minor], [MobileContract.schemaMajor, MobileContract.schemaMinor])
        XCTAssertEqual(packet.data.mode, .readOnly)
        XCTAssertEqual(packet.data.policy, MobileSessionPolicy(mode: "read-only"))
        XCTAssertFalse(packet.data.capabilities.contains(MobileContract.commandsCapability))
    }

    func testACommandsSessionListsTheCapabilityAndKeepsItsMode() throws {
        let packet = try session("commands-session")
        XCTAssertEqual(packet.data.mode, .readOnly)
        XCTAssertEqual(packet.data.policy, MobileSessionPolicy(mode: "commands"))
        XCTAssertTrue(packet.data.capabilities.contains(MobileContract.commandsCapability))
        XCTAssertEqual(try session("future-policy-mode").data.policy, MobileSessionPolicy(mode: "synthetic-future-mode"))
    }

    func testAMinorZeroSessionHasNoPolicyAndEncodesNone() throws {
        let packet = try session("session-without-policy")
        XCTAssertEqual(packet.schema.minor, 0)
        XCTAssertNil(packet.data.policy)
        XCTAssertFalse(String(decoding: try JSONEncoder().encode(packet), as: UTF8.self).contains(#""policy""#))
    }

    func testABrokenPolicyIsRefusedAtItsPath() {
        let base = Fixtures.packet("session")
        for (policy, path) in [
            (JSONValue.null, "data.policy"), (.string("commands"), "data.policy"),
            (.object([]), "data.policy.mode"), (.object([JSONMember("mode", .string(""))]), "data.policy.mode"),
            (.object([JSONMember("mode", .string(String(repeating: "x", count: 81)))]), "data.policy.mode"),
        ] {
            XCTAssertEqual(
                refusal(MobileWire.parsePacket(base.setting("data", "policy", to: policy))), MobileRefusal(.invalid, path: path),
                path)
        }
    }

    // MARK: - Unknown attention source

    private func attention(source index: Int, _ source: JSONValue) -> JSONValue {
        Fixtures.packet("attention").setting("data", "items", String(index), "source", to: source)
    }

    func testAnUnknownSourceDegradesThatOneItemAndLeavesTheRestAlone() throws {
        guard case .attention(let original) = try MobileWire.parsePacket(Fixtures.packet("attention")).get(),
            case .attention(let degraded) = try MobileWire.parsePacket(
                attention(source: 1, .string("coordinator-question")), expecting: .attention
            ).get()
        else { return XCTFail("attention") }
        XCTAssertEqual(degraded.data.waiting, original.data.waiting)
        XCTAssertEqual(degraded.data.items.count, original.data.items.count)
        XCTAssertEqual(degraded.data.items[0], original.data.items[0])
        XCTAssertEqual(degraded.data.items[2], original.data.items[2])
        let item = original.data.items[1]
        XCTAssertEqual(
            degraded.data.items[1],
            .generic(
                MobileGenericAttentionItem(
                    source: "coordinator-question", runId: item.runId, lifetime: item.lifetime, state: item.state,
                    openedAt: item.openedAt)))
        XCTAssertEqual(degraded.data.items.map { $0.known != nil }, [true, false, true])
    }

    func testANewShapeKeepsOnlySourceRunLifetimeStateAndTime() throws {
        let entry = try XCTUnwrap(Fixtures.cases.first { $0.id == "unknown-source-new-shape" })
        let decoded = try MobileWire.decodePacket(entry.bytes, expecting: .attention).get()
        XCTAssertFalse(String(decoding: try JSONEncoder().encode(decoded), as: UTF8.self).contains("thread"))
    }

    func testAKnownSourceWithABrokenShapeNeverPassesAsGeneric() {
        for source in MobileAttentionSource.allCases {
            let value = attention(source: 0, .string(source.rawValue)).setting("data", "items", "0", "owner", to: nil)
            XCTAssertEqual(refusal(MobileWire.parsePacket(value))?.reason, .invalid, source.rawValue)
        }
    }

    func testAnItemThatCannotBePlacedIsStillRefused() {
        for source: JSONValue in [.null, .number(7), .string(""), .string(String(repeating: "x", count: 81))] {
            XCTAssertEqual(refusal(MobileWire.parsePacket(attention(source: 1, source)))?.reason, .invalid)
        }
        let noRun = attention(source: 1, .string("coordinator-question")).setting("data", "items", "1", "runId", to: nil)
        XCTAssertEqual(refusal(MobileWire.parsePacket(noRun))?.reason, .invalid)
    }
}

func refusal<T>(_ result: Result<T, MobileRefusal>) -> MobileRefusal? {
    if case .failure(let refusal) = result { return refusal }
    return nil
}
