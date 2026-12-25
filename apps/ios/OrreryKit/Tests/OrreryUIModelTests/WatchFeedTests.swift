// What the phone sends the Watch (#2480), from the shared fixtures: nothing the phone itself may
// not show, the daemon's own count, an age that only grows, and no identifier.

import Foundation
import OrreryFixtures
import OrrerySession
import OrreryUI
import OrreryWatch
import OrreryWire
import XCTest

final class WatchFeedTests: XCTestCase {
    /// Later than the fixtures' `asOf`.
    let now = Timestamps.parse("2026-10-04T23:59:59Z")!.timeIntervalSince1970

    func source() throws -> FixtureDataSource { try FixtureDataSource(directory: Fixtures.directory) }

    func testTheCountIsTheServersAndKeepsItsAge() throws {
        let source = try source()
        var feed = WatchFeed()
        let snapshot = source.snapshot(.connected)
        let read = try XCTUnwrap(Timestamps.parse(source.attention.asOf)).timeIntervalSince1970
        let first = try XCTUnwrap(feed.summary(snapshot, now: now))
        XCTAssertEqual(first, WatchSummary(state: .content, waiting: source.attention.data.waiting, readAt: read))
        XCTAssertEqual(feed.summary(snapshot, now: now + 600), first, "sending it again does not make it newer")
        var early = WatchFeed()
        XCTAssertEqual(early.summary(snapshot, now: read - 30)?.readAt, read - 30, "a fast server clock does not date it ahead")
    }

    func testABlockedPhoneSendsNoRows() throws {
        let source = try source()
        for (connection, state) in [(FixtureConnection.revoked, WatchState.unpaired), (.offlineEmpty, .unread)] {
            var feed = WatchFeed()
            let reply = feed.reply(source.snapshot(connection), now: now)
            XCTAssertEqual(reply.summary, WatchSummary(state: state))
            XCTAssertNil(reply.detail)
        }
        var denied = source.snapshot(.connected)
        denied.failure = ReadFailure(code: .denied, retryable: false)
        var feed = WatchFeed()
        XCTAssertEqual(feed.reply(denied, now: now), WatchReply(outcome: .read, summary: WatchSummary(state: .denied)))
        denied.failure = ReadFailure(code: .identityMismatch, retryable: false)
        XCTAssertEqual(feed.summary(denied, now: now)?.state, .wrongIdentity)
        XCTAssertEqual(feed.unpaired().state, .unpaired)
    }

    func testAnOfflinePhoneSaysItDidNotRead() throws {
        var feed = WatchFeed()
        let reply = feed.reply(try source().snapshot(.offline), now: now)
        XCTAssertEqual(reply.outcome, .notRead)
        XCTAssertEqual(reply.summary?.state, .content)
    }

    func testAFirstReadOnItsWaySendsNothingButAPurgeDoes() throws {
        var feed = WatchFeed()
        XCTAssertNil(feed.summary(CompanionSnapshot(), now: now))
        _ = feed.summary(try source().snapshot(.connected), now: now)
        XCTAssertEqual(feed.summary(CompanionSnapshot(), now: now), WatchSummary(state: .unread))
        XCTAssertNil(feed.summary(CompanionSnapshot(), now: now), "said once")
    }

    func testRowsAreWhatStillWaitsWithoutIds() throws {
        let source = try source()
        var feed = WatchFeed()
        let snapshot = source.snapshot(.connected)
        let reply = feed.reply(snapshot, now: now, timeZone: TimeZone(identifier: "UTC")!)
        XCTAssertEqual(reply.outcome, .read)
        let detail = try XCTUnwrap(reply.detail)
        let pending = source.attention.data.items.filter { $0.state == .pending }
        XCTAssertEqual(detail.attention.count, pending.count)
        XCTAssertEqual(detail.runs.count, 8)
        XCTAssertEqual(WatchCodec.reply(WatchCodec.encode(reply)), reply, "it fits a message")

        let sent = String(decoding: try JSONEncoder().encode(reply), as: UTF8.self)
        let context = source.session.context
        let ids =
            [context.workspaceId, context.instanceId, context.principalId, context.enrollmentId, context.policyRevision]
            + source.runs.data.items.map(\.runId) + source.attention.data.items.compactMap { $0.known?.requestId }
        for id in ids { XCTAssertFalse(sent.contains(id), id) }
    }

    func testLongTextAndLongListsAreBounded() throws {
        var snapshot = try source().snapshot(.connected)
        let run = try XCTUnwrap(snapshot.runs?.data.items.first)
        var long = run
        long.title = String(repeating: "t", count: 500)
        snapshot.runs?.data.items = Array(repeating: long, count: 25)
        var feed = WatchFeed()
        let reply = feed.reply(snapshot, now: now)
        XCTAssertEqual(reply.detail?.runs.count, WatchLimits.rows)
        XCTAssertEqual(reply.detail?.runsPartial, true)
        XCTAssertNotNil(WatchCodec.reply(WatchCodec.encode(reply)))
    }
}
