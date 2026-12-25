// The Watch link's payloads and what the Watch shows (#2480), on Linux: the views only draw these.

import Foundation
import OrreryDesign
import OrreryWatch
import XCTest

final class WatchTests: XCTestCase {
    let now = 1_800_000_000.0

    func content(_ waiting: Int?, ago: Double = 0) -> WatchSummary {
        WatchSummary(state: .content, waiting: waiting, readAt: now - ago)
    }

    var detail: WatchDetail {
        WatchDetail(
            attention: [WatchAttentionRow(subject: "Review", kind: "Gate", runTitle: "Run", opened: "Opened")],
            attentionPartial: false,
            runs: [WatchRunRow(title: "Run", workflow: "build", status: .waiting, updated: "Updated")], runsPartial: false)
    }

    // MARK: Payloads

    func testRoundTrips() {
        for state in WatchState.allCases {
            let summary = WatchSummary(state: state, waiting: 3, readAt: now)
            XCTAssertEqual(WatchCodec.summary(WatchCodec.encode(summary)), summary)
            XCTAssertEqual(summary.waiting, state == .content ? 3 : nil, "only content carries a count")
        }
        let reply = WatchReply(outcome: .read, summary: content(1), detail: detail)
        XCTAssertEqual(WatchCodec.reply(WatchCodec.encode(reply)), reply)
        XCTAssertNil(WatchReply(outcome: .read, summary: WatchSummary(state: .unpaired), detail: detail).detail)
    }

    /// watchOS writes the application context to disk, so it may hold these three members only.
    func testTheStoredSummaryHoldsNoWords() throws {
        let data = try XCTUnwrap(WatchCodec.encode(content(2)).values.first as? Data)
        let object = try XCTUnwrap(JSONSerialization.jsonObject(with: data) as? [String: Any])
        XCTAssertEqual(Set(object.keys), ["state", "waiting", "readAt"])
    }

    func testRefreshIsTheOnlyRequest() {
        XCTAssertTrue(WatchCodec.isRefresh(WatchCodec.refreshRequest))
        XCTAssertFalse(WatchCodec.isRefresh([:]))
        XCTAssertFalse(WatchCodec.isRefresh(["orrery.request.v1": "answer"]))
        var more = WatchCodec.refreshRequest
        more["option"] = "approve"
        XCTAssertFalse(WatchCodec.isRefresh(more))
    }

    func testRefusesWhatIsOutOfBounds() throws {
        func summary(_ json: String) -> WatchSummary? { WatchCodec.summary(["orrery.summary.v1": Data(json.utf8)]) }
        XCTAssertNotNil(summary(#"{"state":"content","waiting":1,"readAt":5}"#))
        XCTAssertNil(summary(#"{"state":"content","waiting":-1,"readAt":5}"#))
        XCTAssertNil(summary(#"{"state":"unpaired","waiting":1,"readAt":0}"#))
        XCTAssertNil(summary(#"{"state":"later","readAt":0}"#))
        XCTAssertNil(WatchCodec.summary(["other": Data()]))
        var long = detail
        long.attention[0].subject = String(repeating: "x", count: WatchLimits.text + 1)
        XCTAssertNil(WatchCodec.reply(WatchCodec.encode(WatchReply(outcome: .read, summary: content(1), detail: long))))
        var many = detail
        many.runs = Array(repeating: detail.runs[0], count: WatchLimits.rows + 1)
        XCTAssertNil(WatchCodec.reply(WatchCodec.encode(WatchReply(outcome: .read, summary: content(1), detail: many))))
    }

    func testAReplyTooLargeKeepsItsCount() {
        var huge = detail
        huge.runs[0].title = String(repeating: "x", count: WatchLimits.bytes)
        let reply = WatchCodec.reply(WatchCodec.encode(WatchReply(outcome: .read, summary: content(4), detail: huge)))
        XCTAssertEqual(reply?.summary?.waiting, 4)
        XCTAssertNil(reply?.detail)
    }

    func testClipCutsAtTheEnd() {
        XCTAssertEqual(WatchLimits.clip("short"), "short")
        let cut = WatchLimits.clip(String(repeating: "a", count: 500))
        XCTAssertEqual(cut.count, WatchLimits.text)
        XCTAssertTrue(cut.hasSuffix("\u{2026}"))
    }

    // MARK: What is shown

    func testACountIsShownWithItsAgeUntilItExpires() {
        var board = WatchBoard()
        board.refresh(WatchReply(outcome: .read, summary: content(2), detail: detail))
        XCTAssertEqual(board.content(now: now), .waiting(2))
        XCTAssertEqual(board.age(now: now + 30), "Read just now")
        XCTAssertEqual(board.age(now: now + 200), "Read 3\u{00A0}min ago")
        XCTAssertNotNil(board.rows(now: now + 900))
        XCTAssertEqual(
            board.content(now: now + 901),
            .message(title: "Out of date", detail: "The last read is over 15 minutes old. Refresh to read again."))
        XCTAssertNil(board.rows(now: now + 901))
        XCTAssertNil(board.age(now: now + 901))
        XCTAssertNil(board.rows(now: now - 3600), "a read from the future has no known age")
    }

    func testEveryStateWithoutContentSaysSoAndDropsTheRows() {
        for state in WatchState.allCases where state != .content {
            var board = WatchBoard()
            board.refresh(WatchReply(outcome: .read, summary: content(2), detail: detail))
            board.received(WatchSummary(state: state))
            guard case .message(let title, let words) = board.content(now: now) else { return XCTFail(state.rawValue) }
            XCTAssertFalse(title.isEmpty || words.isEmpty || words.contains("!"))
            XCTAssertNil(board.rows(now: now), state.rawValue)
            XCTAssertNil(board.detail, state.rawValue)
        }
    }

    func testAFailedRefreshKeepsTheCountAndSaysWhy() {
        for (reply, trouble) in [
            (nil, WatchBoard.Trouble.phoneUnreachable), (WatchReply(outcome: .locked, summary: nil), .phoneLocked),
            (WatchReply(outcome: .notRead, summary: content(2, ago: 300)), .daemonUnreachable),
        ] as [(WatchReply?, WatchBoard.Trouble)] {
            var board = WatchBoard(summary: content(2, ago: 300))
            let refresh = board.refreshStarted()
            XCTAssertTrue(board.isRefreshing)
            board.refreshEnded(refresh, reply)
            XCTAssertFalse(board.isRefreshing)
            XCTAssertEqual(board.trouble, trouble)
            XCTAssertEqual(board.content(now: now), .waiting(2))
            XCTAssertEqual(board.age(now: now), "Read 5\u{00A0}min ago")
        }
    }

    func testRowsGoWhenTheCountMovesOnOrTheAppLeavesTheFront() {
        var board = WatchBoard()
        board.refresh(WatchReply(outcome: .read, summary: content(1), detail: detail))
        board.received(WatchSummary(state: .content, waiting: 1, readAt: now + 5))
        XCTAssertNotNil(board.detail)
        board.received(WatchSummary(state: .content, waiting: 2, readAt: now + 6))
        XCTAssertNil(board.detail)
        board.received(content(9, ago: 60))
        XCTAssertEqual(board.summary?.waiting, 2, "an older read does not replace a newer one")
        board.refresh(WatchReply(outcome: .read, summary: content(1, ago: -7), detail: detail))
        board.leftFront()
        XCTAssertNil(board.detail)
        XCTAssertEqual(board.summary?.waiting, 1)
    }

    /// A newer count with the same number must not lend its age to rows from an earlier read.
    func testRowsAgeByTheReadThatSuppliedThem() {
        var board = WatchBoard()
        board.refresh(WatchReply(outcome: .read, summary: content(1), detail: detail))
        XCTAssertNil(board.rowsAge(now: now), "one read, one age")
        board.received(content(1, ago: -600))
        XCTAssertEqual(board.age(now: now + 600), "Read just now")
        XCTAssertNotNil(board.rows(now: now + 600))
        XCTAssertEqual(board.rowsAge(now: now + 600), "List read 10\u{00A0}min ago")
        XCTAssertNil(board.rows(now: now + 901), "the rows expire by their own read")
        XCTAssertNil(board.rowsAge(now: now + 901))
        XCTAssertEqual(board.content(now: now + 901), .waiting(1), "the newer count is still shown")
    }

    func testAReplyOlderThanTheCountHeldDoesNotReplaceIt() {
        for (waiting, keepsRows) in [(1, true), (2, false)] {
            var board = WatchBoard()
            let refresh = board.refreshStarted()
            board.received(content(waiting))
            board.refreshEnded(refresh, WatchReply(outcome: .read, summary: content(1, ago: 60), detail: detail))
            XCTAssertEqual(board.summary, content(waiting))
            XCTAssertEqual(board.rows(now: now) != nil, keepsRows)
            XCTAssertEqual(board.rowsAge(now: now), keepsRows ? "List read 1\u{00A0}min ago" : nil)
        }
    }

    func testAccessLostDuringARefreshOutlivesItsReply() {
        for state in WatchState.allCases where state != .content {
            var board = WatchBoard(summary: content(1, ago: 60))
            let refresh = board.refreshStarted()
            board.received(WatchSummary(state: state))
            board.refreshEnded(refresh, WatchReply(outcome: .read, summary: content(1), detail: detail))
            XCTAssertEqual(board.summary, WatchSummary(state: state), state.rawValue)
            XCTAssertNil(board.detail, state.rawValue)
            XCTAssertFalse(board.isRefreshing)
            // Access given back is seen by the next refresh.
            board.refresh(WatchReply(outcome: .read, summary: content(1), detail: detail))
            XCTAssertNotNil(board.rows(now: now), state.rawValue)
        }
    }

    func testAReplyAfterLeavingTheFrontChangesNothing() {
        var board = WatchBoard(summary: content(2, ago: 60))
        let left = board.refreshStarted()
        board.leftFront()
        XCTAssertFalse(board.isRefreshing, "coming back may ask again")
        let reply = WatchReply(outcome: .read, summary: content(1), detail: detail)
        board.refreshEnded(left, reply)
        XCTAssertNil(board.detail)
        XCTAssertEqual(board.summary, content(2, ago: 60))
        // Back in front, the old answer does not stand in for the new one.
        let next = board.refreshStarted()
        board.refreshEnded(left, reply)
        XCTAssertNil(board.detail)
        XCTAssertTrue(board.isRefreshing)
        board.refreshEnded(next, reply)
        XCTAssertNotNil(board.rows(now: now))
    }

    func testFixturesOpenByName() {
        XCTAssertNil(WatchFixture.named(in: ["app"]))
        XCTAssertNil(WatchFixture.named(in: ["app", "-orrery-watch"]))
        XCTAssertEqual(WatchFixture.named(in: ["app", "-orrery-watch", "locked"]), .locked)
        XCTAssertNotNil(WatchFixture.waiting.board(now: now).rows(now: now))
        XCTAssertNotNil(WatchCodec.reply(WatchCodec.encode(
            WatchReply(outcome: .read, summary: content(2), detail: WatchFixture.waiting.board(now: now).detail))))
    }
}

extension WatchBoard {
    /// A refresh and its answer, with nothing in between.
    fileprivate mutating func refresh(_ reply: WatchReply?) {
        let number = refreshStarted()
        refreshEnded(number, reply)
    }
}
