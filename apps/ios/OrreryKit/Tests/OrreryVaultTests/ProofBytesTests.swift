// The bytes the phone hashes and signs, against vectors the daemon's TypeScript produced.

import Foundation
import OrreryFixtures
import OrreryVault
import OrreryWire
import XCTest

final class ProofBytesTests: XCTestCase {
    func testSHA256KnownAnswers() {
        XCTAssertEqual(OrrerySHA256.hex([UInt8]()), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
        XCTAssertEqual(OrrerySHA256.hex(Array("abc".utf8)), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
        XCTAssertEqual(
            OrrerySHA256.hex(Array("abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq".utf8)),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1")
        XCTAssertEqual(
            OrrerySHA256.hex([UInt8](repeating: UInt8(ascii: "a"), count: 1_000_000)),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0")
        // Lengths around the padding boundary.
        for length in [55, 56, 63, 64, 65] {
            XCTAssertEqual(OrrerySHA256.digest([UInt8](repeating: 1, count: length)).count, 32)
        }
    }

    func testPairingCodesMatchTheDaemon() {
        let codes = PairingVectors.list("codes")
        XCTAssertGreaterThan(codes.count, 5)
        for vector in codes {
            let spki = [UInt8](Data(base64Encoded: PairingVectors.string(vector[member: "deviceKey"]))!)
            let pairingId = PairingVectors.string(vector[member: "pairingId"])
            XCTAssertEqual(spki.count, 91, "a P-256 SPKI")
            XCTAssertEqual(PairingCode.derive(deviceKey: spki, pairingId: pairingId), PairingVectors.string(vector[member: "code"]))
            XCTAssertEqual(PairingCode.fingerprint(deviceKey: spki), PairingVectors.string(vector[member: "fingerprint"]))
        }
    }

    func testCodeIsSixDigitsWithLeadingZeros() {
        // Search for a key whose code starts with zero, so the padding is exercised.
        var found = false
        for seed in 0..<2_000 {
            let code = PairingCode.derive(deviceKey: [UInt8(seed & 0xff), UInt8(seed >> 8)], pairingId: "pair_0123456789")
            XCTAssertEqual(code.count, 6)
            XCTAssertTrue(code.allSatisfy(\.isNumber))
            if code.hasPrefix("0") { found = true }
        }
        XCTAssertTrue(found)
    }

    func testProofMessagesMatchTheDaemon() {
        let messages = PairingVectors.value[member: "messages"]!
        let claim = messages[member: "claim"]!
        XCTAssertEqual(
            ProofMessage.claim(
                pairingId: PairingVectors.string(claim[member: "pairingId"]),
                workspaceId: PairingVectors.string(claim[member: "workspaceId"]),
                endpoint: PairingVectors.string(claim[member: "endpoint"])),
            PairingVectors.hex(PairingVectors.string(claim[member: "hex"])))
        let delivery = messages[member: "delivery"]!
        XCTAssertEqual(
            ProofMessage.delivery(
                pairingId: PairingVectors.string(delivery[member: "pairingId"]),
                enrollmentId: PairingVectors.string(delivery[member: "enrollmentId"]),
                workspaceId: PairingVectors.string(delivery[member: "workspaceId"]),
                nonce: PairingVectors.string(delivery[member: "nonce"])),
            PairingVectors.hex(PairingVectors.string(delivery[member: "hex"])))
        let renewal = messages[member: "renewal"]!
        XCTAssertEqual(
            ProofMessage.renewal(
                enrollmentId: PairingVectors.string(renewal[member: "enrollmentId"]),
                workspaceId: PairingVectors.string(renewal[member: "workspaceId"]),
                credentialId: PairingVectors.string(renewal[member: "credentialId"]),
                nonce: PairingVectors.string(renewal[member: "nonce"])),
            PairingVectors.hex(PairingVectors.string(renewal[member: "hex"])))
    }

    func testEachStepSignsADifferentFirstLine() {
        let claim = ProofMessage.claim(pairingId: "a", workspaceId: "b", endpoint: "c")!
        let delivery = ProofMessage.delivery(pairingId: "a", enrollmentId: "b", workspaceId: "c", nonce: "d")!
        let renewal = ProofMessage.renewal(enrollmentId: "a", workspaceId: "b", credentialId: "c", nonce: "d")!
        XCTAssertEqual(String(decoding: claim, as: UTF8.self), "orrery-pairing-v1\na\nb\nc")
        XCTAssertEqual(String(decoding: delivery, as: UTF8.self), "orrery-pairing-delivery-v1\na\nb\nc\nd")
        XCTAssertEqual(String(decoding: renewal, as: UTF8.self), "orrery-mobile-renew-v1\na\nb\nc\nd")
    }

    func testRefusesAValueThatAddsALine() {
        XCTAssertNil(ProofMessage.claim(pairingId: "a\nb", workspaceId: "w", endpoint: "e"))
        XCTAssertNil(ProofMessage.delivery(pairingId: "a", enrollmentId: "b", workspaceId: "w", nonce: "n\r"))
        XCTAssertNil(ProofMessage.renewal(enrollmentId: "a", workspaceId: "w\n", credentialId: "c", nonce: "n"))
    }

    func testISOTime() {
        XCTAssertEqual(ISOTime.seconds("1970-01-01T00:00:00Z"), 0)
        XCTAssertEqual(ISOTime.seconds("2026-12-11T10:10:00.250Z"), 1_796_983_800.25)
        XCTAssertEqual(ISOTime.seconds("2024-02-29T00:00:00Z"), 1_709_164_800)
        XCTAssertNil(ISOTime.seconds("2023-02-29T00:00:00Z"))
        XCTAssertNil(ISOTime.seconds("2026-12-11T10:10:00+00:00"))
        XCTAssertNil(ISOTime.seconds("2026-12-11T10:10:00.25Z"))
        XCTAssertNil(ISOTime.seconds("2026-12-11 10:10:00Z"))
        XCTAssertNil(ISOTime.seconds("2026-13-11T10:10:00Z"))
        XCTAssertEqual(ISOTime.string(1_796_983_800.25), "2026-12-11T10:10:00.250Z")
        for seconds in [0.0, 951_782_400, 1_709_164_800.999, 4_102_444_800] {
            XCTAssertEqual(ISOTime.seconds(ISOTime.string(seconds))!, seconds, accuracy: 0.0005)
        }
    }
}
