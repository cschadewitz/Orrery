// The screens' models over the shared fixtures: what each screen may show under each connection
// fixture, and the words and counts it prints. The SwiftUI views only draw these.

import Foundation
import OrreryDesign
import OrreryFixtures
import OrreryPush
import OrrerySession
import OrreryUI
import OrreryWire
import XCTest

final class ScreenModelTests: XCTestCase {
    let utc = TimeZone(identifier: "UTC")!

    func source() throws -> FixtureDataSource {
        try FixtureDataSource(directory: Fixtures.directory)
    }

    /// The app badge is the daemon's waiting count, never a tally and never a push's number.
    func testTheBadgeIsTheServersCount() throws {
        let source = try source()
        let snapshot = source.snapshot(.connected)
        XCTAssertEqual(AlertsModel.badge(snapshot), source.attention.data.waiting)
        XCTAssertNil(AlertsModel.badge(CompanionSnapshot()))
    }

    func testTheAlertWordsArePlain() {
        let words = AlertsModel.explanation + [AlertsModel.explanationTitle, AlertsModel.allow, AlertsModel.notNow]
            + [AlertAuthorization.undecided, .allowed, .quiet, .refused].map(AlertsModel.status)
        for line in words {
            XCTAssertFalse(line.contains("!"), line)
            XCTAssertEqual(line.first.map { String($0) }, line.first.map { String($0).uppercased() }, line)
        }
        XCTAssertTrue(AlertsModel.explanation.joined().contains("only how many things wait"))
    }

    func testTheFixturesLoadThroughTheStrictDecoder() throws {
        let source = try source()
        XCTAssertEqual(source.runs.data.items.count, 8)
        XCTAssertEqual(source.attention.data.items.count, 3)
        XCTAssertNotNil(source.artifacts["synthetic-artifact-review"])
        XCTAssertEqual(source.enrollment.enrollmentId, "synthetic-phone-a")
    }

    func testAPacketForAnotherEnrollmentIsRefused() throws {
        let packets = try Fixtures.load("packets")
        let changed = packets.setting("runs", "context", "enrollmentId", to: .string("someone-else"))
        let local = try Data(contentsOf: Fixtures.directory.appendingPathComponent("local.json"))
        XCTAssertThrowsError(try FixtureDataSource(packets: Data(changed.bytes), local: local)) { error in
            XCTAssertEqual(error as? FixtureDataSourceError, .wrongIdentity("runs"))
        }
    }

    func testEveryFixtureSnapshotIsSynthetic() throws {
        let source = try source()
        for connection in FixtureConnection.allCases {
            XCTAssertTrue(source.snapshot(connection).isSynthetic, connection.rawValue)
        }
    }

    func testConnectedShowsContentWithNoNotice() throws {
        XCTAssertEqual(try source().snapshot(.connected).availability, .content(nil))
    }

    func testOfflineWithCacheSaysWhenItWasLastObserved() throws {
        guard case .content(let notice?) = try source().snapshot(.offline).availability else {
            return XCTFail("offline with a cache shows content and a notice")
        }
        XCTAssertEqual(notice.kind, .offline)
        XCTAssertTrue(notice.text.hasPrefix("Offline. Last observed 2026-10-04"), notice.text)
    }

    func testOfflineWithoutCacheShowsNoRows() throws {
        let snapshot = try source().snapshot(.offlineEmpty)
        XCTAssertEqual(snapshot.availability, .blocked(.offlineEmpty))
        XCTAssertEqual(BlockedNotice.offlineEmpty.title, "Offline. No saved data available.")
        XCTAssertTrue(AttentionModel.rows(snapshot).isEmpty)
        XCTAssertTrue(RunsModel.filtered(snapshot, text: "").rows.isEmpty)
    }

    func testRevokedRemovesProtectedContent() throws {
        let snapshot = try source().snapshot(.revoked)
        XCTAssertEqual(snapshot.availability, .blocked(.revoked))
        XCTAssertNil(snapshot.runs)
        XCTAssertNil(snapshot.attention)
        XCTAssertTrue(snapshot.artifacts.isEmpty)
        XCTAssertFalse(BlockedNotice.revoked.offersRetry)
    }

    func testUnavailableKeepsThePriorSnapshotAndOffersRetry() throws {
        guard case .content(let notice?) = try source().snapshot(.unavailable).availability else {
            return XCTFail("a retryable failure keeps the eligible prior snapshot")
        }
        XCTAssertEqual(notice.kind, .readFailed)
        XCTAssertTrue(notice.offersRetry)
        XCTAssertTrue(notice.text.contains("server unavailable"))
    }

    func testReconnectingMarksTheDataStale() throws {
        guard case .content(let notice?) = try source().snapshot(.reconnecting).availability else {
            return XCTFail("reconnecting shows content with a notice")
        }
        XCTAssertEqual(notice.kind, .reconnecting)
    }

    func testAttentionRowsReadSubjectKindStatusAndAge() throws {
        let rows = AttentionModel.rows(try source().snapshot(), timeZone: utc)
        XCTAssertEqual(rows.count, 3)
        XCTAssertEqual(rows[0].subject, "Review the synthetic test report on desktop.")
        XCTAssertEqual(rows[0].kind, "Gate, durable")
        XCTAssertEqual(rows[0].runStatus, .waiting)
        XCTAssertNil(rows[0].missingContext)
        XCTAssertEqual(rows[1].kind, "Permission ask, live")
        XCTAssertEqual(rows[1].missingContext, "Evidence unavailable; review on desktop.")
        XCTAssertEqual(
            rows[0].accessibilityLabel,
            "Review the synthetic test report on desktop., Gate, durable, Pending, run waiting, Opened 2026-10-04 09:58 UTC")
        XCTAssertEqual(Set(rows.map(\.id)).count, rows.count, "row ids are unique")
    }

    func testAnUnknownSourceIsAGenericRowThatKeepsItsState() throws {
        func generic(_ id: String) throws -> AttentionRowModel {
            let entry = try XCTUnwrap(Fixtures.cases.first { $0.id == id })
            guard case .attention(let packet) = try MobileWire.decodePacket(entry.bytes, expecting: .attention).get()
            else { throw MobileRefusal(.unexpectedKind) }
            var snapshot = try source().snapshot()
            snapshot.attention = packet
            let rows = AttentionModel.rows(snapshot).filter(\.isGeneric)
            XCTAssertEqual(rows.count, 1, id)
            return try XCTUnwrap(rows.first)
        }
        let pending = try generic("unknown-source")
        XCTAssertEqual(pending.subject, "Something needs attention. Open Orrery on your desktop.")
        XCTAssertEqual(pending.state, "Pending")
        let answered = try generic("unknown-source-answered")
        XCTAssertEqual(answered.subject, "Something that needed attention was answered. Details are on your desktop.")
        XCTAssertEqual(answered.state, "Answered")
    }

    func testTheWaitingCountIsTheDaemonsNotATally() throws {
        let snapshot = try source().snapshot()
        XCTAssertEqual(AttentionModel.waiting(snapshot), 2)
        XCTAssertEqual(AttentionModel.footer(snapshot), "3\u{00A0}items loaded.")
    }

    func testRunsFilterIsLocalAndSaysSo() throws {
        let snapshot = try source().snapshot()
        let all = RunsModel.filtered(snapshot, text: "")
        XCTAssertEqual(all.rows.count, 8)
        XCTAssertEqual(all.count, "8\u{00A0}runs loaded")
        let some = RunsModel.filtered(snapshot, text: "FAILED")
        XCTAssertEqual(some.rows.map(\.runId), ["synthetic-run-failed"])
        XCTAssertEqual(some.count, "1 of 8\u{00A0}runs loaded")
        XCTAssertFalse(RunsModel.hasNextPage(snapshot))
    }

    func testEveryRunStatusRendersItsGlyphAndWord() throws {
        let rows = RunsModel.filtered(try source().snapshot(), text: "").rows
        XCTAssertEqual(Set(rows.map(\.status)), Set(MobileDisplayStatus.allCases))
        for row in rows {
            XCTAssertEqual(row.status.design.word, row.status.rawValue)
            XCTAssertTrue(row.accessibilityLabel.contains(row.status.design.word))
        }
    }

    func testAnArtifactIsShownOnlyForItsOwnBinding() throws {
        let snapshot = try source().snapshot()
        let run = try XCTUnwrap(snapshot.run("synthetic-run-waiting"))
        let reference = try XCTUnwrap(run.artifacts.first)
        XCTAssertNotNil(snapshot.artifact(for: reference, runId: run.runId))
        XCTAssertNil(snapshot.artifact(for: reference, runId: "synthetic-run-failed"))
        var moved = reference
        moved.revision = "another-revision"
        XCTAssertNil(snapshot.artifact(for: moved, runId: run.runId))
    }

    func testCompletenessNeverCallsAnOmittedListEmpty() {
        XCTAssertEqual(Words.completeness(.complete, noun: "artifact", count: 0), "No artifacts.")
        XCTAssertNil(Words.completeness(.complete, noun: "step", count: 2))
        XCTAssertEqual(Words.completeness(.omitted, noun: "step", count: 0), "Steps are not included in this read.")
        XCTAssertNotNil(Words.completeness(.truncated, noun: "step", count: 3))
    }

    func testLaunchArgumentsOpenEachScreen() throws {
        let snapshot = try source().snapshot()
        for screen in FixtureScreen.allCases {
            let options = LaunchOptions(arguments: ["app", "-orrery-screen", screen.rawValue, "-orrery-connection", "offline"])
            XCTAssertEqual(options.screen, screen)
            XCTAssertEqual(options.connection, .offline)
            let destination = options.destination(in: snapshot)
            switch screen {
            case .attention: XCTAssertEqual(destination.tab, .attention)
            case .approval: XCTAssertEqual(destination.path, [.approval(index: 0)])
            case .runs: XCTAssertEqual(destination.tab, .runs)
            case .runDetail: XCTAssertEqual(destination.path, [.run(runId: "synthetic-run-waiting")])
            case .artifact:
                XCTAssertEqual(destination.path.last, .artifact(runId: "synthetic-run-waiting", artifactId: "synthetic-artifact-review"))
            case .connection: XCTAssertEqual(destination.tab, .connection)
            }
        }
        XCTAssertEqual(LaunchOptions(arguments: []), LaunchOptions())
    }

    func testConnectionFactsUseAbsoluteTimesAndMonoIds() throws {
        let snapshot = try source().snapshot(.offline)
        let facts = ConnectionModel.connectionFacts(snapshot, timeZone: utc)
        XCTAssertEqual(facts.first { $0.label == "Last successful read" }?.value, "2026-10-04 10:00 UTC")
        let session = ConnectionModel.sessionFacts(snapshot, timeZone: utc)
        XCTAssertEqual(session.first { $0.label == "Enrollment" }, FactRow("Enrollment", "synthetic-phone-a", machine: true))
        XCTAssertEqual(session.first { $0.label == "Commands" }?.value, "Off. View only")
    }

    func testCountsAgreeWithTheirNoun() {
        XCTAssertEqual(counted(1, "run"), "1\u{00A0}run")
        XCTAssertEqual(counted(2, "run"), "2\u{00A0}runs")
    }
}
