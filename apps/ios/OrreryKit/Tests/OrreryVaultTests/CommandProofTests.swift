// The bytes the confirmation key signs (#476) and the claim that registers it, against the
// daemon's own TypeScript: the vectors (generate-pairing-vectors.ts) and commands.json `signing`.

import Foundation
import OrreryFixtures
import OrreryVault
import OrreryWire
import XCTest

final class CommandProofTests: XCTestCase {
    private func fields(_ value: JSONValue?) -> [String: String] {
        guard case .object(let members)? = value else { return [:] }
        var out: [String: String] = [:]
        for member in members {
            if case .string(let text) = member.value { out[member.key] = text }
        }
        return out
    }

    private func command(_ vector: JSONValue, nonce: String? = nil) -> [UInt8]? {
        ProofMessage.command(
            workspaceId: PairingVectors.string(vector[member: "workspaceId"]),
            enrollmentId: PairingVectors.string(vector[member: "enrollmentId"]),
            commandId: PairingVectors.string(vector[member: "commandId"]),
            kind: PairingVectors.string(vector[member: "kind"]),
            presentationRevision: PairingVectors.string(vector[member: "presentationRevision"]),
            nonce: nonce ?? PairingVectors.string(vector[member: "nonce"]),
            target: fields(vector[member: "target"]), payload: fields(vector[member: "payload"]))
    }

    func testTheCommandBytesMatchTheDaemon() throws {
        let vector = try XCTUnwrap(PairingVectors.value[member: "messages"]?[member: "command"])
        XCTAssertEqual(command(vector), PairingVectors.hex(PairingVectors.string(vector[member: "hex"])))

        let signing = Fixtures.command("signing")
        let fixture = try XCTUnwrap(signing[member: "command"])
        guard case .string(let expected)? = signing[member: "message"] else { return XCTFail("signing.message") }
        XCTAssertEqual(command(fixture), Array(expected.utf8))
    }

    func testTheClaimCoversTheConfirmationKey() throws {
        let vector = try XCTUnwrap(PairingVectors.value[member: "messages"]?[member: "claimWithConfirmKey"])
        let message = ProofMessage.claim(
            pairingId: PairingVectors.string(vector[member: "pairingId"]),
            workspaceId: PairingVectors.string(vector[member: "workspaceId"]),
            endpoint: PairingVectors.string(vector[member: "endpoint"]),
            confirmKey: PairingVectors.string(vector[member: "confirmKey"]))
        XCTAssertEqual(message, PairingVectors.hex(PairingVectors.string(vector[member: "hex"])))
        // Without the key it is the four lines it always was: a different message.
        let plain = ProofMessage.claim(
            pairingId: PairingVectors.string(vector[member: "pairingId"]),
            workspaceId: PairingVectors.string(vector[member: "workspaceId"]),
            endpoint: PairingVectors.string(vector[member: "endpoint"]))
        XCTAssertNotEqual(message, plain)
    }

    func testNoValueCanAddALine() throws {
        let vector = try XCTUnwrap(PairingVectors.value[member: "messages"]?[member: "command"])
        XCTAssertNil(command(vector, nonce: "nonce\nkind launch"))
        XCTAssertNil(
            ProofMessage.command(
                workspaceId: "w", enrollmentId: "e", commandId: "c", kind: "cancel", presentationRevision: "r", nonce: "n",
                target: ["runId": "run\u{7f}"], payload: [:]))
        XCTAssertNil(
            ProofMessage.command(
                workspaceId: "w", enrollmentId: "e", commandId: "c", kind: "cancel", presentationRevision: "r", nonce: "n",
                target: ["run id": "run"], payload: [:]))
        // Members are ordered by their ASCII names: capitals before lower case, as JavaScript sorts.
        let ordered = try XCTUnwrap(
            ProofMessage.command(
                workspaceId: "w", enrollmentId: "e", commandId: "c", kind: "k", presentationRevision: "r", nonce: "n",
                target: ["b": "2", "a": "1", "Z": "0"], payload: [:]))
        XCTAssertEqual(
            String(decoding: ordered, as: UTF8.self),
            "orrery-mobile-command-v1\nworkspace w\nenrollment e\ncommand c\nkind k\nrevision r\nnonce n\ntarget.Z 0\ntarget.a 1\ntarget.b 2")
    }

    func testAPendingCommandRoundTripsAndOldEnrollmentsHaveNoKey() throws {
        let pending = PendingCommand(
            enrollmentId: "e", commandId: "cmd-0123456789abcdef", kind: "cancel", target: ["runId": "r"], payload: [:],
            presentationRevision: "p", nonce: String(repeating: "n", count: 40), signature: "c2ln", expiresAt: nil,
            signedAt: 1)
        let store = InMemoryPendingCommandStore()
        try store.save(pending)
        XCTAssertEqual(try store.load(), pending)
        store.failSaves = true
        XCTAssertThrowsError(try store.save(pending))
        try store.clear()
        XCTAssertNil(try store.load())

        // A credential stored before commands decodes, with no confirmation key.
        let old = Data(
            #"{"origin":"https://h","workspaceId":"w","principalId":"p","enrollmentId":"e","credentialId":"c","token":"t","policyRevision":"r","expiresAt":"2026-01-01T00:00:00Z","receivedAt":1}"#
                .utf8)
        let decoded = try JSONDecoder().decode(StoredEnrollment.self, from: old)
        XCTAssertNil(decoded.hasConfirmationKey)
    }

    /// The Keychain store's logic over injected bytes: a record that cannot be decoded is
    /// refused on every read and never deleted by one; only `clear` lets it go.
    func testAnUndecodableRecordIsRefusedOnEveryReadAndKept() throws {
        let garbled = Data(#"{"commandId":"cmd-0123456789abcdef","phase":"sent""#.utf8)
        let bytes = InMemoryPendingCommandBytes(garbled)
        let store = EncodedPendingCommandStore(bytes)
        for _ in 0..<3 {
            XCTAssertThrowsError(try store.load()) { XCTAssertEqual($0 as? VaultError, .undecodable) }
            XCTAssertEqual(bytes.stored, garbled, "a read never deletes the record")
        }
        try store.clear()
        XCTAssertNil(bytes.stored)
        XCTAssertNil(try store.load())

        let pending = PendingCommand(
            enrollmentId: "e", commandId: "cmd-0123456789abcdef", kind: "cancel", target: ["runId": "r"], payload: [:],
            presentationRevision: "p", nonce: String(repeating: "n", count: 40), signature: "c2ln", expiresAt: nil,
            signedAt: 1)
        try store.save(pending)
        XCTAssertEqual(try store.load(), pending)
    }

    func testTheInMemoryStoreKeepsAnUndecodableRecordAcrossReads() throws {
        let store = InMemoryPendingCommandStore()
        store.storeUndecodable()
        for _ in 0..<3 {
            XCTAssertThrowsError(try store.load()) { XCTAssertEqual($0 as? VaultError, .undecodable) }
        }
        XCTAssertTrue(store.holdsUndecodable)
        try store.clear()
        XCTAssertFalse(store.holdsUndecodable)
        XCTAssertNil(try store.load())
    }
}
