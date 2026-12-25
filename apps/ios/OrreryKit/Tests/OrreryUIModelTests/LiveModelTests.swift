// The live session as the screens see it, and the Pairing screen's steps and words.

import Foundation
import OrreryFixtures
import OrreryPairing
import OrrerySession
import OrreryTransport
@testable import OrreryUI
import OrreryVault
@testable import OrreryWire
import XCTest

/// Answers each read with its fixture packet, or with `error` when set.
final class FixtureDaemon: HTTPExchanging, @unchecked Sendable {
    let lock = NSLock()
    var error: String?

    func exchange(_ request: HTTPRequest) async throws -> HTTPReply {
        guard case .success(let envelope) = MobileWire.decodeJSON(request.body),
            case .string(let method)? = envelope[member: "method"]
        else { throw TransportFailure.malformedEnvelope }
        let id = envelope[member: "id"] ?? .null
        if let error = lock.withLock({ self.error }) {
            let body = JSONValue.object([
                JSONMember("kind", .string("response")), JSONMember("id", id), JSONMember("ok", .bool(false)),
                JSONMember("error", .object([JSONMember("code", .string(error)), JSONMember("message", .string("x"))])),
            ])
            return HTTPReply(status: 200, url: request.url, body: body.bytes)
        }
        let packet: JSONValue =
            switch method {
            case "mobile.session": Fixtures.packet("session")
            case "mobile.runs": Fixtures.packet("runs")
            case "mobile.attention": Fixtures.packet("attention")
            default: Fixtures.packet("artifact")
            }
        let body = JSONValue.object([
            JSONMember("kind", .string("response")), JSONMember("id", id), JSONMember("ok", .bool(true)), JSONMember("result", packet),
        ])
        return HTTPReply(status: 200, url: request.url, body: body.bytes)
    }
}

final class LiveModelTests: XCTestCase {
    let enrollment = StoredEnrollment(
        origin: "https://orrery-host.tail1234.ts.net", workspaceId: "11111111-1111-4111-8111-111111111111",
        principalId: "synthetic-human-a", enrollmentId: "synthetic-phone-a", credentialId: "c", token: "t",
        policyRevision: "synthetic-policy-1", expiresAt: "2026-11-03T10:00:00.000Z", receivedAt: 0)

    func driver(_ daemon: FixtureDaemon) throws -> SessionDriver {
        let wall = ISOTime.seconds("2026-10-04T10:00:00Z")!
        return try SessionDriver(
            enrollment: enrollment, http: daemon, sockets: nil, cache: InMemorySummaryCache(),
            clock: TransportClock(
                wall: { wall }, monotonic: { 0 },
                // A scheduled retry waits longer than any test: each test drives its own reads.
                sleep: { _ in try? await Task.sleep(nanoseconds: 3_600_000_000_000) }))
    }

    func testALiveSessionShowsContent() async throws {
        let daemon = FixtureDaemon()
        let driver = try driver(daemon)
        await driver.start()
        let snapshot = CompanionSnapshot(view: await driver.view())
        XCTAssertFalse(snapshot.isSynthetic, "a live session is never labelled synthetic")
        XCTAssertEqual(snapshot.availability, .content(nil))
        XCTAssertEqual(snapshot.connection?.state, .live)
        XCTAssertNotNil(snapshot.runs)
        XCTAssertEqual(AttentionModel.waiting(snapshot), snapshot.attention?.data.waiting)
    }

    func testRevocationBlocksTheScreens() async throws {
        let daemon = FixtureDaemon()
        let driver = try driver(daemon)
        await driver.start()
        daemon.lock.withLock { daemon.error = "AUTH_INVALID" }
        await driver.retry()
        let snapshot = CompanionSnapshot(view: await driver.view())
        XCTAssertEqual(snapshot.availability, .blocked(.revoked))
        XCTAssertNil(snapshot.runs)
        XCTAssertNil(snapshot.attention)
    }

    func testADenialBlocksAndAnUnavailableReadKeepsContent() async throws {
        let daemon = FixtureDaemon()
        let driver = try driver(daemon)
        await driver.start()
        daemon.lock.withLock { daemon.error = "MOBILE_UNAVAILABLE" }
        await driver.retry()
        let unavailable = CompanionSnapshot(view: await driver.view())
        guard case .content(let notice?) = unavailable.availability else { return XCTFail("\(unavailable.availability)") }
        XCTAssertEqual(notice.kind, .readFailed)
        daemon.lock.withLock { daemon.error = "AUTH_FORBIDDEN" }
        await driver.retry()
        let denied = CompanionSnapshot(view: await driver.view())
        XCTAssertEqual(denied.availability, .blocked(.denied))
    }

    func testPairingSteps() {
        XCTAssertEqual(PairingStep.start(nil), .scan(notice: nil))
        XCTAssertEqual(PairingStep.start(.revoked), .scan(notice: PairingReason.revoked.message))
        XCTAssertEqual(PairingStep(.awaitingConfirmation(code: "012345")), .confirm(code: "012345"))
        XCTAssertEqual(PairingStep(.failed(.expired)), .failed(PairingFailure.expired.message))
        XCTAssertTrue(PairingStep.scan(notice: nil).acceptsCode)
        XCTAssertTrue(PairingStep.failed("x").acceptsCode)
        XCTAssertFalse(PairingStep.confirm(code: "012345").acceptsCode)
        XCTAssertFalse(PairingStep.working("x").acceptsCode)
        XCTAssertEqual(PairingCodeText.grouped("012345"), "012 345")
        XCTAssertEqual(PairingCodeText.spoken("012345"), "Pairing code 0 1 2 3 4 5")
        for step in [PairingStep.scan(notice: nil), .working("w"), .confirm(code: "123456"), .failed("f")] {
            XCTAssertFalse(step.title.isEmpty)
            XCTAssertFalse(step.instructions.isEmpty)
            XCTAssertFalse(step.instructions.contains("\u{2014}"), "no em dashes in the words")
        }
    }

    /// Scan pairing code is enabled only where the scanner can open, and says why when it cannot.
    func testScannerAccess() {
        XCTAssertEqual(ScannerAccess(supported: true, permission: .allowed, available: true), .ready)
        XCTAssertEqual(ScannerAccess(supported: true, permission: .notAsked, available: false), .askFirst)
        XCTAssertEqual(ScannerAccess(supported: true, permission: .refused, available: false), .refused)
        XCTAssertEqual(ScannerAccess(supported: true, permission: .allowed, available: false), .unavailable)
        // The simulator: no camera scanner, whatever the permission says.
        for permission in [CameraPermission.notAsked, .allowed, .refused] {
            XCTAssertEqual(ScannerAccess(supported: false, permission: permission, available: false), .unavailable)
        }
        XCTAssertTrue(ScannerAccess.ready.canScan)
        XCTAssertTrue(ScannerAccess.askFirst.canScan)
        XCTAssertFalse(ScannerAccess.refused.canScan)
        XCTAssertFalse(ScannerAccess.unavailable.canScan)
        XCTAssertNil(ScannerAccess.ready.notice)
        XCTAssertNil(ScannerAccess.askFirst.notice)
        for access in [ScannerAccess.refused, .unavailable] {
            let notice = access.notice ?? ""
            XCTAssertTrue(notice.contains("paste the pairing text") || notice.contains("Paste the pairing text"), notice)
            XCTAssertFalse(notice.contains("\u{2014}"), "no em dashes in the words")
        }
        XCTAssertTrue(ScannerAccess.refused.notice?.contains("Settings") == true)
    }
}
