// Holds the Swift reader of a run's files (#2548) to the shared fixtures: every entry of files.json
// reads, and every case in file-cases.json is accepted or refused exactly as zod refuses it in
// packages/protocol/test/mobile-files-contract.test.ts (same reason, same first path).

import Foundation
import OrreryFixtures
@testable import OrreryWire
import XCTest

final class FileDecodingTests: XCTestCase {
    private func read(_ schema: String, _ value: JSONValue) -> Result<Void, MobileRefusal> {
        switch schema {
        case "stat": return MobileWire.parseFileStat(value).map { _ in }
        case "piece": return MobileWire.parseFilePiece(value).map { _ in }
        case "runs": return MobileWire.parsePacket(value, expecting: .runs).map { _ in }
        case "attention": return MobileWire.parsePacket(value, expecting: .attention).map { _ in }
        default:
            XCTFail("schema \(schema)")
            return .success(())
        }
    }

    private func refusal(_ result: Result<Void, MobileRefusal>) -> MobileRefusal? {
        if case .failure(let refusal) = result { return refusal }
        return nil
    }

    func testAFileIsDescribedWithheldOmittedAndChanged() throws {
        let stat = try MobileWire.parseFileStat(Fixtures.file("stat")).get()
        XCTAssertEqual(stat.state, .available)
        XCTAssertEqual(stat.file, MobileFileDescription(name: "checkout.png", mediaType: "image/png", size: 73))
        XCTAssertEqual(stat.ref.json, Fixtures.file("stat-request")[member: "ref"])
        XCTAssertTrue(MobileFileContract.isContentHash(try XCTUnwrap(stat.contentHash)))

        let withheld = try MobileWire.parseFileStat(Fixtures.file("stat-withheld")).get()
        XCTAssertEqual(withheld.state, .withheld)
        XCTAssertEqual(withheld.file, stat.file)
        XCTAssertNil(withheld.contentHash)
        XCTAssertNil(try MobileWire.parseFileStat(Fixtures.file("stat-withheld-unnamed")).get().file)

        let omitted = try MobileWire.parseFileStat(Fixtures.file("stat-omitted")).get()
        XCTAssertEqual(omitted.state, .protected)
        XCTAssertNil(omitted.file)
        XCTAssertNil(omitted.contentHash)

        let changed = try MobileWire.parseFileStat(Fixtures.file("stat-changed")).get()
        XCTAssertEqual(changed.ref, stat.ref)
        XCTAssertNotEqual(changed.contentHash, stat.contentHash)
    }

    func testThePiecesJoinToTheFile() throws {
        let stat = try MobileWire.parseFileStat(Fixtures.file("stat")).get()
        let first = try MobileWire.parseFilePiece(Fixtures.file("piece")).get()
        let last = try MobileWire.parseFilePiece(Fixtures.file("piece-last")).get()
        XCTAssertEqual(first.offset, 0)
        XCTAssertEqual(last.offset, first.bytes.count)
        XCTAssertEqual((first.bytes + last.bytes).count, stat.file?.size)
        XCTAssertEqual((first.bytes + last.bytes).prefix(8), [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a])
        XCTAssertEqual([first.contentHash, last.contentHash], [stat.contentHash, stat.contentHash])
    }

    func testARunAndAnApprovalListTheirFiles() throws {
        guard case .runs(let runs) = try MobileWire.parsePacket(Fixtures.file("run")).get(),
            case .attention(let attention) = try MobileWire.parsePacket(Fixtures.file("attention")).get()
        else { return XCTFail("packets") }
        let files = try XCTUnwrap(runs.data.items.first?.files)
        XCTAssertEqual(files.completeness, .complete)
        XCTAssertEqual(files.items.map(\.name), ["review.md", "checkout.png", "walkthrough.mp4"])
        let gate = try XCTUnwrap(attention.data.items[0].known)
        XCTAssertEqual(gate.files?.items.map(\.name), ["review.md", "walkthrough.mp4"])
        XCTAssertEqual(attention.data.items[1].known?.files?.items.map(\.name), ["login-form.png"])
        XCTAssertNil(attention.data.items[2].known?.files)
        // What the phone keeps in its own storage reads back the same.
        for value in [Fixtures.file("run"), Fixtures.file("attention")] {
            let packet = try MobileWire.parsePacket(value).get()
            let kept = try JSONDecoder().decode(AnyMobilePacket.self, from: JSONEncoder().encode(packet))
            XCTAssertEqual(kept, packet)
        }
        // A packet without `files`, from a daemon with the flag off, reads as before.
        guard case .runs(let plain) = try MobileWire.parsePacket(Fixtures.packet("runs")).get() else { return XCTFail("runs") }
        XCTAssertTrue(plain.data.items.allSatisfy { $0.files == nil })
    }

    func testTheSessionSaysWhetherBytesMayCome() throws {
        for (id, bodies) in [("session", true), ("session-refused-device", false)] {
            guard case .session(let session) = try MobileWire.parsePacket(Fixtures.file(id)).get() else { return XCTFail(id) }
            XCTAssertTrue(session.data.capabilities.contains(MobileFileContract.filesCapability), id)
            XCTAssertEqual(session.data.capabilities.contains(MobileFileContract.bodiesCapability), bodies, id)
        }
    }

    func testEveryFileCaseMatchesTheTypeScriptReader() {
        XCTAssertFalse(Fixtures.fileCases.isEmpty)
        for entry in Fixtures.fileCases {
            let result = read(entry.schema, Fixtures.file(entry.base).applying(entry.changes))
            if entry.accepts {
                XCTAssertNil(refusal(result), "\(entry.id) is refused by the phone and accepted by the daemon")
            } else {
                XCTAssertEqual(refusal(result), MobileRefusal(entry.reason ?? .invalid, path: entry.path), entry.id)
            }
        }
    }

    func testAWholePieceNeedsItsOwnReplyCap() throws {
        let data = Data(repeating: 0xa5, count: MobileFileContract.pieceBytes).base64EncodedString()
        let reply = JSONValue.object([
            JSONMember("kind", .string("response")), JSONMember("id", .string("1")), JSONMember("ok", .bool(true)),
            JSONMember("result", Fixtures.file("piece").setting("data", to: .string(data))),
        ]).bytes
        XCTAssertEqual(refusal(MobileWire.decodeEnvelope(reply).map { _ in }), MobileRefusal(.tooLarge))
        let cap = MobileFileContract.pieceReplyBytes + MobileWire.envelopeAllowance
        let envelope = try MobileWire.decodeEnvelope(reply, maxBytes: cap).get()
        let piece = try MobileWire.parseFilePiece(try XCTUnwrap(envelope[member: "result"])).get()
        XCTAssertEqual(piece.bytes, [UInt8](repeating: 0xa5, count: MobileFileContract.pieceBytes))
        let longer = Data(repeating: 0, count: MobileFileContract.pieceBytes + 3).base64EncodedString()
        XCTAssertEqual(
            refusal(MobileWire.parseFilePiece(Fixtures.file("piece").setting("data", to: .string(longer))).map { _ in }),
            MobileRefusal(.invalid, path: "data"))
    }
}
