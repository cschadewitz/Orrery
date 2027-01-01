// The scanned payload, the claim, the code, the delivery proof, renewal and the return to
// Pairing, against a stubbed daemon and the daemon's own byte vectors.

import Foundation
import OrreryFixtures
import OrreryPairing
import OrreryTransport
import OrreryVault
@testable import OrreryWire
import XCTest

final class PairingPayloadTests: XCTestCase {
    /// 2026-12-11T10:00:00Z: before the vectors' payload expiry (10:10).
    let now: Double = ISOTime.seconds("2026-12-11T10:00:00Z")!

    func testPayloadsMatchTheDaemonSchema() {
        for vector in PairingVectors.list("payloads") {
            let name = PairingVectors.string(vector[member: "name"])
            guard case .bool(let valid)? = vector[member: "valid"] else { return XCTFail() }
            let parsed = PairingPayload.parse(PairingVectors.string(vector[member: "text"]), now: now)
            switch parsed {
            case .success: XCTAssertTrue(valid, "\(name) is accepted by the phone and refused by the daemon")
            case .failure: XCTAssertFalse(valid, "\(name) is accepted by the daemon and refused by the phone")
            }
        }
    }

    func testCanonicalPayload() throws {
        let text = PairingVectors.string(PairingVectors.list("payloads")[0][member: "text"])
        let payload = try PairingPayload.parse("  \(text)\n", now: now).get()
        XCTAssertEqual(payload.endpoint.value, "https://orrery-host.tail1234.ts.net")
        XCTAssertEqual(payload.pairingId, "pair_0123456789abcdef")
        XCTAssertFalse("\(payload)".contains(payload.pairingToken), "the token is never printed")
        XCTAssertEqual(PairingPayload.parse(text, now: payload.expiresAtSeconds), .failure(.expired))
    }

    func testRefusalReasons() {
        func parse(_ changes: [String: String]) -> Result<PairingPayload, PairingPayloadError> {
            var members = [
                "v": "1", "endpoint": "\"https://host.example\"", "workspaceId": "\"ws\"", "pairingId": "\"pair_0123456789\"",
                "pairingToken": "\"tok\"", "expiresAt": "\"2026-12-11T10:10:00.000Z\"",
            ]
            for (key, value) in changes { members[key] = value }
            let text = "{" + members.map { "\"\($0.key)\":\($0.value)" }.joined(separator: ",") + "}"
            return PairingPayload.parse(text, now: now)
        }
        XCTAssertNoThrow(try parse([:]).get())
        XCTAssertEqual(parse(["v": "2"]), .failure(.unsupportedVersion))
        XCTAssertEqual(parse(["endpoint": "\"http://127.0.0.1:7777\""]), .failure(.endpointNotHTTPS))
        XCTAssertEqual(parse(["expiresAt": "\"2026-12-11T09:59:59Z\""]), .failure(.expired))
        XCTAssertEqual(parse(["expiresAt": "\"tomorrow\""]), .failure(.notAPairingCode))
        XCTAssertEqual(PairingPayload.parse("orrery://pair?token=x", now: now), .failure(.notAPairingCode))
        XCTAssertEqual(PairingPayload.parse(String(repeating: " ", count: 10) + "{", now: now), .failure(.notAPairingCode))
    }

    /// The scanner hands over whatever QR code it read first, and it goes through the same reader
    /// as pasted text: another app's code is refused with the same words, and nothing in it is
    /// opened. The desktop's code, scanned with a trailing newline, reads like the pasted text.
    func testScannedTextGoesThroughTheSameReader() throws {
        let text = PairingVectors.string(PairingVectors.list("payloads")[0][member: "text"])
        XCTAssertEqual(try PairingPayload.parse(text + "\n", now: now).get(), try PairingPayload.parse(text, now: now).get())
        let foreign = [
            "https://orrery-host.tail1234.ts.net",
            "orrery://pair?payload=" + text,
            "WIFI:T:WPA;S:synthetic;P:synthetic;;",
            "BEGIN:VCARD\nVERSION:3.0\nFN:Synthetic\nEND:VCARD",
            "[" + text + "]",
            "\"" + text + "\"",
            "",
            String(repeating: "x", count: PairingPayload.maxBytes + 1),
        ]
        for scanned in foreign {
            XCTAssertEqual(PairingPayload.parse(scanned, now: now), .failure(.notAPairingCode), scanned)
        }
        XCTAssertEqual(PairingPayloadError.notAPairingCode.message, "This is not an Orrery pairing code.")
    }
}

final class PairingFlowTests: XCTestCase {
    let start: Double = ISOTime.seconds("2026-12-11T10:00:00Z")!

    var payload: PairingPayload {
        let text = PairingVectors.string(PairingVectors.list("payloads")[0][member: "text"])
        return try! PairingPayload.parse(text, now: start).get()
    }

    final class Phases: @unchecked Sendable {
        private let lock = NSLock()
        private var seen: [PairingPhase] = []
        var all: [PairingPhase] { lock.withLock { seen } }
        func add(_ phase: PairingPhase) { lock.withLock { seen.append(phase) } }
    }

    /// A daemon that is claimed, confirmed after two polls, and delivers once a valid proof arrives.
    final class Daemon: @unchecked Sendable {
        let lock = NSLock()
        var polls = 0
        var claims = 0
        var loseFirstClaimAnswer = false
        var credentialWorkspace = "ws-7f3a"
        var claimError: String?

        func handle(_ call: RecordedCall) throws -> HTTPReply {
            try lock.withLock {
                let pairingId = JSONValue.string(Vector.text("claim", "pairingId"))
                switch call.method {
                case "devices.pairClaim":
                    claims += 1
                    if let claimError { return StubHTTP.error(call, claimError, status: 401, id: .number(0)) }
                    if loseFirstClaimAnswer, claims == 1 { throw URLError(.networkConnectionLost) }
                    return StubHTTP.ok(
                        call,
                        .object([
                            JSONMember("pairingId", pairingId), JSONMember("state", .string("claimed")),
                            JSONMember("expiresAt", .string("2026-12-11T10:10:00.000Z")),
                        ]))
                case "devices.pairStatus":
                    if call.params?[member: "proof"] != nil {
                        return StubHTTP.ok(
                            call,
                            .object([
                                JSONMember("pairingId", pairingId), JSONMember("state", .string("paired")),
                                JSONMember(
                                    "credential",
                                    .object([
                                        JSONMember("token", .string("device-token")), JSONMember("credentialId", .string("cred_42")),
                                        JSONMember("enrollmentId", .string(Vector.text("delivery", "enrollmentId"))),
                                        JSONMember("workspaceId", .string(credentialWorkspace)),
                                        JSONMember("principalId", .string("human-a")),
                                        JSONMember("policyRevision", .string("rev-1")),
                                        JSONMember("expiresAt", .string("2027-01-10T10:00:00.000Z")),
                                    ])),
                            ]))
                    }
                    polls += 1
                    if claims == 0 || (loseFirstClaimAnswer && claims == 1) {
                        return StubHTTP.ok(
                            call,
                            .object([
                                JSONMember("pairingId", pairingId), JSONMember("state", .string("open")),
                                JSONMember("expiresAt", .string("2026-12-11T10:10:00.000Z")),
                            ]))
                    }
                    if polls < 3 {
                        return StubHTTP.ok(
                            call,
                            .object([
                                JSONMember("pairingId", pairingId), JSONMember("state", .string("claimed")),
                                JSONMember("expiresAt", .string("2026-12-11T10:10:00.000Z")),
                            ]))
                    }
                    return StubHTTP.ok(
                        call,
                        .object([
                            JSONMember("pairingId", pairingId), JSONMember("state", .string("confirmed")),
                            JSONMember("enrollmentId", .string(Vector.text("delivery", "enrollmentId"))),
                            JSONMember(
                                "challenge",
                                .object([
                                    JSONMember("nonce", .string(Vector.text("delivery", "nonce"))),
                                    JSONMember("expiresAt", .string("2026-12-11T10:01:00.000Z")),
                                ])),
                            JSONMember("expiresAt", .string("2026-12-11T10:10:00.000Z")),
                        ]))
                default:
                    return StubHTTP.error(call, "AUTH_FORBIDDEN")
                }
            }
        }
    }

    func flow(
        _ daemon: Daemon, keys: VectorKeyStore, vault: InMemoryCredentialVault, clock: TestClock,
        confirmKeys: (any DeviceKeyStore)? = nil
    ) -> (PairingFlow, StubHTTP) {
        let http = StubHTTP { try daemon.handle($0) }
        var instant = clock.clock
        // Polling sleeps return at once here; the clock still records them.
        let record = instant.sleep
        instant.sleep = { seconds in
            Task { await record(seconds) }
        }
        let flow = PairingFlow(
            payload: payload, http: http, keys: keys, vault: vault,
            device: DeviceDescription(name: "  Test iPhone  ", appVersion: "0.1.0"), clock: instant,
            confirmKeys: confirmKeys)
        return (flow, http)
    }

    /// Commands (#476): the claim registers the confirmation key, and its proof covers it with a
    /// fifth line, exactly as the daemon builds `pairingProofMessage`.
    func testPairingRegistersTheConfirmationKey() async throws {
        let daemon = Daemon()
        let keys = VectorKeyStore()
        let confirmKeys = InMemoryKeyStore { VectorConfirmKey.shared }
        let vault = InMemoryCredentialVault()
        let (flow, http) = self.flow(daemon, keys: keys, vault: vault, clock: TestClock(wall: start), confirmKeys: confirmKeys)
        guard case .paired(let stored) = await flow.run() else { return XCTFail("not paired") }
        XCTAssertEqual(stored.hasConfirmationKey, true)
        XCTAssertNotNil(try confirmKeys.load())

        let claim = try XCTUnwrap(http.calls.first?.params)
        guard case .object(let members) = claim else { return XCTFail() }
        XCTAssertEqual(
            members.map(\.key), ["pairingId", "workspaceId", "deviceKey", "deviceName", "platform", "appVersion", "proof", "confirmKey"])
        XCTAssertEqual(claim[member: "confirmKey"], .string(PairingVectors.string(Vector.messages[member: "confirmKey"])))
        XCTAssertEqual(claim[member: "proof"], .string(Vector.text("claimWithConfirmKey", "proof")))
        // The code is still the device key's: the owner compares the same six digits.
        XCTAssertNotEqual(claim[member: "confirmKey"], claim[member: "deviceKey"])
    }

    /// A phone that cannot make a confirmation key still pairs, as a reader, and says so.
    func testPairingWithoutAConfirmationKeyIsReadOnly() async throws {
        let (flow, http) = self.flow(Daemon(), keys: VectorKeyStore(), vault: InMemoryCredentialVault(), clock: TestClock(wall: start))
        guard case .paired(let stored) = await flow.run() else { return XCTFail("not paired") }
        XCTAssertEqual(stored.hasConfirmationKey, false)
        XCTAssertNil(http.calls.first?.params?[member: "confirmKey"])
        XCTAssertEqual(http.calls.first?.params?[member: "proof"], .string(Vector.text("claim", "proof")))
    }

    /// A failed pairing forgets the confirmation key with the device key.
    func testAFailedPairingForgetsTheConfirmationKey() async throws {
        let daemon = Daemon()
        daemon.claimError = "AUTH_INVALID"
        let confirmKeys = InMemoryKeyStore { VectorConfirmKey.shared }
        let (flow, _) = self.flow(daemon, keys: VectorKeyStore(), vault: InMemoryCredentialVault(), clock: TestClock(wall: start), confirmKeys: confirmKeys)
        guard case .failed = await flow.run() else { return XCTFail("paired") }
        XCTAssertNil(try confirmKeys.load())
    }

    func testPairsEndToEnd() async throws {
        let daemon = Daemon()
        let keys = VectorKeyStore()
        let vault = InMemoryCredentialVault()
        let (flow, http) = self.flow(daemon, keys: keys, vault: vault, clock: TestClock(wall: start))
        let phases = Phases()
        let outcome = await flow.run { phases.add($0) }

        let code = PairingCode.derive(deviceKey: VectorDeviceKey.shared.publicKeyDER, pairingId: Vector.text("claim", "pairingId"))
        XCTAssertEqual(phases.all.prefix(3), [.claiming, .awaitingConfirmation(code: code), .delivering])
        guard case .paired(let stored) = outcome else { return XCTFail("\(outcome)") }
        XCTAssertEqual(stored.origin, "https://orrery-host.tail1234.ts.net")
        XCTAssertEqual(stored.token, "device-token")
        XCTAssertEqual(stored.enrollmentId, Vector.text("delivery", "enrollmentId"))
        XCTAssertEqual(stored.receivedAt, start)
        XCTAssertEqual(try vault.load(), stored)
        XCTAssertEqual(keys.deleted, 0)

        // Every call used the pairing token and the pinned origin.
        let pairingToken = payload.pairingToken
        XCTAssertTrue(http.calls.allSatisfy { $0.headers["Authorization"] == "Bearer \(pairingToken)" })
        XCTAssertTrue(http.calls.allSatisfy { $0.url.absoluteString == "https://orrery-host.tail1234.ts.net/rpc" })
        XCTAssertEqual(http.methods, ["devices.pairClaim", "devices.pairStatus", "devices.pairStatus", "devices.pairStatus", "devices.pairStatus"])

        // The claim carries the key and a signature over exactly the daemon's claim message.
        let claim = try XCTUnwrap(http.calls.first?.params)
        guard case .object(let claimMembers) = claim else { return XCTFail() }
        XCTAssertEqual(claimMembers.map(\.key), ["pairingId", "workspaceId", "deviceKey", "deviceName", "platform", "appVersion", "proof"])
        XCTAssertEqual(claim[member: "deviceKey"], .string(PairingVectors.string(Vector.messages[member: "deviceKey"])))
        XCTAssertEqual(claim[member: "proof"], .string(Vector.text("claim", "proof")))
        XCTAssertEqual(claim[member: "deviceName"], .string("Test iPhone"))
        XCTAssertEqual(claim[member: "platform"], .string("ios"))
        // The delivery proof is over exactly the daemon's delivery message.
        XCTAssertEqual(http.calls.last?.params?[member: "proof"], .string(Vector.text("delivery", "proof")))
        XCTAssertNil(http.calls[1].params?[member: "proof"], "a poll carries no proof")
    }

    func testALostClaimAnswerIsCheckedBeforeClaimingAgain() async throws {
        let daemon = Daemon()
        daemon.loseFirstClaimAnswer = true
        let (flow, http) = self.flow(daemon, keys: VectorKeyStore(), vault: InMemoryCredentialVault(), clock: TestClock(wall: start))
        let outcome = await flow.run()
        guard case .paired = outcome else { return XCTFail("\(outcome)") }
        XCTAssertEqual(Array(http.methods.prefix(3)), ["devices.pairClaim", "devices.pairStatus", "devices.pairClaim"])
        XCTAssertEqual(daemon.claims, 2, "claimed again only because the pairing was still open")
    }

    func testARefusedPairingKeepsNothing() async throws {
        let daemon = Daemon()
        daemon.claimError = "AUTH_INVALID"
        let keys = VectorKeyStore()
        let vault = InMemoryCredentialVault()
        let (flow, _) = self.flow(daemon, keys: keys, vault: vault, clock: TestClock(wall: start))
        let outcome = await flow.run()
        XCTAssertEqual(outcome, .failed(.refused))
        XCTAssertNil(try vault.load())
        XCTAssertEqual(keys.deleted, 1)
        XCTAssertNil(try keys.load())
    }

    func testACredentialForAnotherWorkspaceIsRefused() async throws {
        let daemon = Daemon()
        daemon.credentialWorkspace = "another-workspace"
        let vault = InMemoryCredentialVault()
        let (flow, _) = self.flow(daemon, keys: VectorKeyStore(), vault: vault, clock: TestClock(wall: start))
        let outcome = await flow.run()
        XCTAssertEqual(outcome, .failed(.mismatch))
        XCTAssertNil(try vault.load())
    }

    func testAnExpiredPairingStops() async throws {
        let (flow, http) = self.flow(
            Daemon(), keys: VectorKeyStore(), vault: InMemoryCredentialVault(), clock: TestClock(wall: payload.expiresAtSeconds))
        let outcome = await flow.run()
        XCTAssertEqual(outcome, .failed(.expired))
        XCTAssertTrue(http.calls.isEmpty)
    }
}

final class RenewalTests: XCTestCase {
    static let enrollment = StoredEnrollment(
        origin: "https://orrery-host.tail1234.ts.net", workspaceId: Vector.text("renewal", "workspaceId"),
        principalId: "human-a", enrollmentId: Vector.text("renewal", "enrollmentId"),
        credentialId: Vector.text("renewal", "credentialId"), token: "old-token", policyRevision: "rev-1",
        expiresAt: "2027-01-10T10:00:00.000Z", receivedAt: ISOTime.seconds("2026-12-11T10:00:00.000Z")!)

    var enrollment: StoredEnrollment { Self.enrollment }

    func testHalfLife() {
        let half = enrollment.receivedAt + 15 * 86_400
        XCTAssertFalse(RenewalSchedule.isDue(enrollment, now: half - 1))
        XCTAssertTrue(RenewalSchedule.isDue(enrollment, now: half))
        XCTAssertFalse(RenewalSchedule.isExpired(enrollment, now: half))
        XCTAssertTrue(RenewalSchedule.isExpired(enrollment, now: ISOTime.seconds(enrollment.expiresAt)!))
        var unreadable = enrollment
        unreadable.expiresAt = "soon"
        XCTAssertTrue(RenewalSchedule.isDue(unreadable, now: 0))
    }

    func renewer(_ handler: @escaping StubHTTP.Handler, vault: InMemoryCredentialVault, clock: TestClock) -> (CredentialRenewer, StubHTTP) {
        let http = StubHTTP(handler)
        return (
            CredentialRenewer(
                origin: PinnedOrigin(enrollment.origin)!, http: http, keys: VectorKeyStore(existing: true), vault: vault,
                clock: clock.clock),
            http
        )
    }

    static func challenge(_ call: RecordedCall, credentialId: String? = nil) -> HTTPReply {
        StubHTTP.ok(
            call,
            .object([
                JSONMember("state", .string("challenge")), JSONMember("enrollmentId", .string(enrollment.enrollmentId)),
                JSONMember("credentialId", .string(credentialId ?? enrollment.credentialId)),
                JSONMember(
                    "challenge",
                    .object([
                        JSONMember("nonce", .string(Vector.text("renewal", "nonce"))),
                        JSONMember("expiresAt", .string("2026-12-26T10:01:00.000Z")),
                    ])),
            ]))
    }

    func testRenewsWithTheEnrolledKey() async throws {
        let vault = InMemoryCredentialVault(enrollment)
        let clock = TestClock(wall: enrollment.receivedAt + 16 * 86_400)
        let (renewer, http) = renewer(
            { call in
                if call.params?[member: "proof"] == nil { return Self.challenge(call) }
                return StubHTTP.ok(
                    call,
                    .object([
                        JSONMember("state", .string("renewed")),
                        JSONMember(
                            "credential",
                            .object([
                                JSONMember("token", .string("new-token")), JSONMember("credentialId", .string("cred_43")),
                                JSONMember("enrollmentId", .string(Self.enrollment.enrollmentId)),
                                JSONMember("workspaceId", .string(Self.enrollment.workspaceId)),
                                JSONMember("principalId", .string("human-a")), JSONMember("policyRevision", .string("rev-1")),
                                JSONMember("expiresAt", .string("2027-01-26T10:00:00.000Z")),
                            ])),
                    ]))
            }, vault: vault, clock: clock)
        let outcome = await renewer.renew(enrollment)
        guard case .renewed(let next) = outcome else { return XCTFail("\(outcome)") }
        XCTAssertEqual(next.token, "new-token")
        XCTAssertEqual(next.credentialId, "cred_43")
        XCTAssertEqual(next.receivedAt, enrollment.receivedAt + 16 * 86_400)
        XCTAssertEqual(try vault.load(), next)
        XCTAssertEqual(http.methods, ["mobile.renew", "mobile.renew"])
        XCTAssertEqual(http.calls[0].params, .object([]))
        XCTAssertEqual(http.calls[1].params?[member: "proof"], .string(Vector.text("renewal", "proof")))
        XCTAssertTrue(http.calls.allSatisfy { $0.headers["Authorization"] == "Bearer old-token" })
    }

    func testRenewalOutcomes() async {
        let clock = TestClock(wall: 0)
        let revoked = await renewer({ StubHTTP.error($0, "AUTH_INVALID", status: 401, id: .number(0)) }, vault: .init(enrollment), clock: clock)
            .0.renew(enrollment)
        XCTAssertEqual(revoked, .revoked)
        let limited = await renewer({ StubHTTP.error($0, "MOBILE_RATE_LIMITED", retryable: true) }, vault: .init(enrollment), clock: clock)
            .0.renew(enrollment)
        XCTAssertEqual(limited, .notRenewed(retryable: true))
        let vault = InMemoryCredentialVault(enrollment)
        let (other, http) = renewer({ Self.challenge($0, credentialId: "someone-else") }, vault: vault, clock: clock)
        let refused = await other.renew(enrollment)
        XCTAssertEqual(refused, .notRenewed(retryable: false))
        XCTAssertEqual(http.calls.count, 1, "a challenge for another credential is never signed")
        XCTAssertEqual(try vault.load(), enrollment)
    }
}

final class LifecycleTests: XCTestCase {
    let enrollment = StoredEnrollment(
        origin: "https://host.example", workspaceId: "ws", principalId: "p", enrollmentId: "enr_0123456789",
        credentialId: "c", token: "t", policyRevision: "r", expiresAt: "2027-01-10T00:00:00.000Z", receivedAt: 0)

    func testPhases() throws {
        let cache = InMemorySummaryCache()
        let keys = VectorKeyStore(existing: true)
        let vault = InMemoryCredentialVault()
        let lifecycle = CompanionLifecycle(vault: vault, keys: keys, cache: cache)
        XCTAssertEqual(lifecycle.phase(now: 0), .needsPairing(nil))
        try vault.save(enrollment)
        XCTAssertEqual(lifecycle.phase(now: 0), .paired(enrollment))
        XCTAssertEqual(lifecycle.phase(now: ISOTime.seconds(enrollment.expiresAt)!), .needsPairing(.expired))
        XCTAssertNil(try vault.load(), "an expired credential is forgotten")
        XCTAssertEqual(keys.deleted, 1)
    }

    func testRevocationReturnsToPairingAndForgetsEverything() throws {
        let cache = InMemorySummaryCache()
        let keys = VectorKeyStore(existing: true)
        let vault = InMemoryCredentialVault(enrollment)
        let lifecycle = CompanionLifecycle(vault: vault, keys: keys, cache: cache)
        XCTAssertEqual(lifecycle.phase(after: .revoked), .needsPairing(.revoked))
        XCTAssertNil(try vault.load())
        XCTAssertNil(try keys.load())
        XCTAssertEqual(cache.log, ["quarantine", "purge"], "the marker goes down before the purge")
        // An identity mismatch quarantines but keeps the credential for review.
        try vault.save(enrollment)
        XCTAssertNil(lifecycle.phase(after: .identityMismatch))
        XCTAssertNotNil(try vault.load())
        XCTAssertEqual(cache.quarantineMarker()?.reason, .identityMismatch)
    }

    /// Every way an enrollment ends removes the files this phone fetched with it (#2548).
    func testFetchedFilesGoWithTheEnrollment() throws {
        let root = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let vault = InMemoryCredentialVault()
        let files = FileCache(root: root)
        let lifecycle = CompanionLifecycle(
            vault: vault, keys: VectorKeyStore(existing: true), cache: InMemorySummaryCache(), files: files)
        let endings: [(String, () -> Void)] = [
            ("signed out or paired anew", { lifecycle.forget() }),
            ("revoked", { _ = lifecycle.phase(after: .revoked) }),
            ("expired in a session", { _ = lifecycle.phase(after: .expired) }),
            ("another identity answered", { _ = lifecycle.phase(after: .identityMismatch) }),
            ("expired at launch", { _ = lifecycle.phase(now: ISOTime.seconds(self.enrollment.expiresAt)!) }),
            ("left behind with no credential", {
                try? vault.clear()
                _ = lifecycle.phase(now: 0)
            }),
        ]
        for (ending, end) in endings {
            try vault.save(enrollment)
            try files.open(enrollmentId: enrollment.enrollmentId)
            let bytes = Array("a picture".utf8)
            let lease = try XCTUnwrap(files.lease(enrollmentId: enrollment.enrollmentId))
            let draft = try files.draft(contentHash: OrrerySHA256.hex(bytes), size: bytes.count, lease: lease)
            try draft.append(bytes)
            _ = try draft.finish(type: XCTUnwrap(FileType(mediaType: "image/png")))
            _ = lifecycle.phase(after: .versionMismatch)
            XCTAssertTrue(FileManager.default.fileExists(atPath: root.path), "an old daemon ends nothing")
            end()
            XCTAssertFalse(FileManager.default.fileExists(atPath: root.path), ending)
            XCTAssertThrowsError(try files.draft(contentHash: OrrerySHA256.hex(bytes), size: bytes.count, lease: lease), ending)
        }
    }

    /// The Watch can start the app while the phone is locked (#2480): the credential cannot be read
    /// then, and must not be taken for a broken one.
    func testALockedPhoneForgetsNothing() throws {
        struct LockedVault: CredentialVault {
            func load() throws -> StoredEnrollment? { throw VaultError.locked }
            func save(_ enrollment: StoredEnrollment) throws { XCTFail("saved") }
            func clear() throws { XCTFail("the credential was forgotten") }
        }
        let cache = InMemorySummaryCache()
        let keys = VectorKeyStore(existing: true)
        let lifecycle = CompanionLifecycle(vault: LockedVault(), keys: keys, cache: cache)
        XCTAssertEqual(lifecycle.phase(now: 0), .locked)
        XCTAssertEqual(keys.deleted, 0)
        XCTAssertEqual(cache.log, [])
        XCTAssertNil(cache.quarantineMarker())
    }

    func testAFailedPurgeStillLeavesTheMarker() throws {
        let cache = InMemorySummaryCache()
        cache.fail(.purge)
        let lifecycle = CompanionLifecycle(
            vault: InMemoryCredentialVault(enrollment), keys: VectorKeyStore(existing: true), cache: cache)
        XCTAssertEqual(lifecycle.phase(after: .revoked), .needsPairing(.revoked))
        XCTAssertEqual(cache.log, ["quarantine", "purge failed"])
        XCTAssertEqual(cache.quarantineMarker()?.reason, .forgotten)
    }
}
