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
            case .approvals(let approvals) = try MobileWire.parsePacket(Fixtures.packet("approvals")).get(),
            case .session(let session) = try MobileWire.parsePacket(Fixtures.packet("session")).get()
        else { return XCTFail("kinds") }
        XCTAssertEqual(runs.data.items.map(\.status), MobileDisplayStatus.allCases)
        XCTAssertEqual(approvals.data.items.compactMap(\.known?.source), MobileAttentionSource.allCases)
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
        "nested-steps-omitted-with-rows": "data.items.1.steps",
        "nested-artifacts-omitted-with-rows": "data.items.1.artifacts",
        "missing-detail-completeness": "data.items.1.detailCompleteness",
        "missing-artifact-completeness": "data.items.1.detailCompleteness.artifacts",
        "schema-minor-unsafe": "schema.minor",
        "schema-minor-huge": "schema.minor",
        "protocol-minor-unsafe": "data.protocol.minor",
        "protocol-minor-huge": "data.protocol.minor",
        "wrong-limits": "data.limits.maxPageSize",
        "null-source": "data.items.1",
        "known-source-malformed": "data.items.0.source",
        "fractional-waiting": "data.waiting",
        "omitted-evidence-with-rows": "data.items.0",
        "artifact-available-without-text": "data.text",
        "artifact-redacted-with-text": "data.text",
        "invalidation-unknown-collection": "collection",
        "invalidation-null-seq": "seq",
    ]

    private func decode(_ entry: Case) -> MobileRefusal?? {
        let value = entry.materialize()
        if Fixtures.isPacket(entry.base) {
            return .some(refusal(MobileWire.decodePacket(value.bytes)))
        }
        if Fixtures.isNotification(entry.base) {
            return .some(refusal(MobileWire.parseInvalidated(value[member: "params"]!)))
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
        let decoded = try MobileWire.decodePacket(entry.materialize().bytes).get()
        XCTAssertEqual(decoded, try MobileWire.parsePacket(Fixtures.packet("runs")).get())
        XCTAssertFalse(String(decoding: try JSONEncoder().encode(decoded), as: UTF8.self).contains("synthetic-ignored"))
    }

    // MARK: - Unknown attention source

    private func approvals(source index: Int, _ source: JSONValue) -> JSONValue {
        Fixtures.packet("approvals").setting("data", "items", String(index), "source", to: source)
    }

    func testAnUnknownSourceDegradesThatOneItemAndLeavesTheRestAlone() throws {
        guard case .approvals(let original) = try MobileWire.parsePacket(Fixtures.packet("approvals")).get(),
            case .approvals(let degraded) = try MobileWire.parsePacket(
                approvals(source: 1, .string("coordinator-question")), expecting: .approvals
            ).get()
        else { return XCTFail("approvals") }
        XCTAssertEqual(degraded.data.waiting, original.data.waiting)
        XCTAssertEqual(degraded.data.items.count, original.data.items.count)
        XCTAssertEqual(degraded.data.items[0], original.data.items[0])
        XCTAssertEqual(degraded.data.items[2], original.data.items[2])
        XCTAssertEqual(
            degraded.data.items[1],
            .generic(
                MobileGenericAttentionItem(
                    source: "coordinator-question", runId: original.data.items[1].runId,
                    openedAt: original.data.items[1].openedAt)))
        XCTAssertEqual(degraded.data.items.map { $0.known != nil }, [true, false, true])
    }

    func testANewShapeKeepsOnlySourceRunAndTime() throws {
        let entry = try XCTUnwrap(Fixtures.cases.first { $0.id == "unknown-source-new-shape" })
        let decoded = try MobileWire.decodePacket(entry.materialize().bytes, expecting: .approvals).get()
        XCTAssertFalse(String(decoding: try JSONEncoder().encode(decoded), as: UTF8.self).contains("thread"))
    }

    func testAKnownSourceWithABrokenShapeNeverPassesAsGeneric() {
        for source in MobileAttentionSource.allCases {
            let value = approvals(source: 0, .string(source.rawValue)).setting("data", "items", "0", "owner", to: nil)
            XCTAssertEqual(refusal(MobileWire.parsePacket(value))?.reason, .invalid, source.rawValue)
        }
    }

    func testAnItemThatCannotBePlacedIsStillRefused() {
        for source: JSONValue in [.null, .number(7), .string(""), .string(String(repeating: "x", count: 81))] {
            XCTAssertEqual(refusal(MobileWire.parsePacket(approvals(source: 1, source)))?.reason, .invalid)
        }
        let noRun = approvals(source: 1, .string("coordinator-question")).setting("data", "items", "1", "runId", to: nil)
        XCTAssertEqual(refusal(MobileWire.parsePacket(noRun))?.reason, .invalid)
    }
}

func refusal<T>(_ result: Result<T, MobileRefusal>) -> MobileRefusal? {
    if case .failure(let refusal) = result { return refusal }
    return nil
}
