// The live session against a stubbed daemon: read order, watch before snapshot, invalidations,
// the cache's quarantine and purge, revocation, identity mismatch, capability and rate limits.

import Foundation
import OrreryFixtures
import OrrerySession
import OrreryTransport
import OrreryVault
@testable import OrreryWire
import XCTest

final class SessionDriverTests: XCTestCase {
    final class Terminals: @unchecked Sendable {
        private let lock = NSLock()
        private var seen: [SessionTerminal] = []
        var all: [SessionTerminal] { lock.withLock { seen } }
        func add(_ terminal: SessionTerminal) { lock.withLock { seen.append(terminal) } }
    }

    func makeDriver(
        http: StubHTTP, sockets: StubSockets? = nil, cache: InMemorySummaryCache = InMemorySummaryCache(),
        clock: TestClock = TestClock(wall: Packets.wallStart), enrollment: StoredEnrollment = Packets.enrollment,
        terminals: Terminals = Terminals()
    ) throws -> SessionDriver {
        try SessionDriver(
            enrollment: enrollment, http: http, sockets: sockets, cache: cache, clock: clock.clock,
            onTerminal: { terminals.add($0) })
    }

    func testReadsSessionThenCollectionsAndCaches() async throws {
        let http = StubHTTP(Packets.serve)
        let cache = InMemorySummaryCache()
        let driver = try makeDriver(http: http, cache: cache)
        await driver.start()
        XCTAssertEqual(http.methods, ["mobile.session", "mobile.runs", "mobile.attention"])
        XCTAssertTrue(http.calls.allSatisfy { $0.headers["Authorization"] == "Bearer token-1" })
        let view = await driver.view()
        XCTAssertNotNil(view.session)
        XCTAssertEqual(view.runs?.data.items.count, view.state.runs?.value.items.count)
        XCTAssertNotNil(view.attention)
        XCTAssertEqual(view.connection.state, .live)
        XCTAssertEqual(view.connection.freshness, .fresh)
        XCTAssertEqual(view.runs?.context.enrollmentId, "synthetic-phone-a")
        let saved = try XCTUnwrap(cache.load())
        XCTAssertEqual(saved.summaries.key.policyRevision, "synthetic-policy-1")
        XCTAssertEqual(saved.savedAt, Packets.wallStart)
        XCTAssertFalse(saved.summaries.runs.isEmpty)
    }

    func testWatchesBeforeItReadsAndFollowsInvalidations() async throws {
        let http = StubHTTP(Packets.serve)
        let sockets = StubSockets()
        let driver = try makeDriver(http: http, sockets: sockets)
        await driver.start()
        await eventually("a socket") { sockets.sockets.count == 1 }
        let socket = sockets.sockets[0]
        await eventually("the watch request") { !socket.sent.isEmpty }
        XCTAssertEqual(socket.sent.first?[member: "method"], .string("mobile.watch"))
        XCTAssertEqual(sockets.bearers, ["token-1"])
        XCTAssertTrue(http.calls.isEmpty, "nothing is read before the watch is attached")
        socket.answerWatch()
        await eventually("the snapshot") { http.methods == ["mobile.session", "mobile.runs", "mobile.attention"] }
        let live = await driver.view().connection.state
        XCTAssertEqual(live, .live)

        // A hint past the watermark of a known run: that run and attention are read again.
        let state = await driver.state
        let runId = try XCTUnwrap(state.runs?.value.items.first?.runId)
        let mark = try XCTUnwrap(state.watermarks[runId])
        socket.push(
            Packets.notification(
                .object([
                    JSONMember("collection", .string("runs")), JSONMember("runId", .string(runId)),
                    JSONMember("seq", .number(Double(mark + 5))), JSONMember("reason", .string("changed")),
                ])))
        await eventually("the run reread") { http.methods.count == 5 }
        XCTAssertEqual(Set(http.methods.suffix(2)), ["mobile.run", "mobile.attention"])
        XCTAssertEqual(http.calls.first { $0.method == "mobile.run" }?.params?[member: "runId"], .string(runId))

        // A covered hint reads nothing; an unreadable one rereads everything.
        socket.push(
            Packets.notification(
                .object([
                    JSONMember("collection", .string("runs")), JSONMember("runId", .string(runId)),
                    JSONMember("seq", .number(0)), JSONMember("reason", .string("changed")),
                ])))
        socket.push(Packets.notification(.object([JSONMember("collection", .string("everything"))])))
        await eventually("a full reread") { http.methods.count == 8 }
        XCTAssertEqual(Array(http.methods.suffix(3)), ["mobile.session", "mobile.runs", "mobile.attention"])
    }

    func testWithoutAWatchReadsAnyway() async throws {
        let http = StubHTTP(Packets.serve)
        let sockets = StubSockets()
        let driver = try makeDriver(http: http, sockets: sockets)
        await driver.start()
        await eventually("the watch request") { sockets.sockets.first?.sent.isEmpty == false }
        sockets.sockets[0].answerWatch(ok: false)
        await eventually("the snapshot") { http.methods.count == 3 }
        XCTAssertTrue(sockets.sockets[0].closed)
    }

    // MARK: One read for the Watch (#2480)

    func testReadOnceReadsEverythingAndOpensNoSocket() async throws {
        let http = StubHTTP(Packets.serve)
        let sockets = StubSockets()
        let driver = try makeDriver(http: http, sockets: sockets)
        let view = await driver.readOnce()
        XCTAssertEqual(http.methods, ["mobile.session", "mobile.runs", "mobile.attention"])
        XCTAssertNotNil(view.attention)
        XCTAssertEqual(view.connection.state, .live)
        XCTAssertEqual(view.connection.freshness, .fresh)
        _ = await driver.readOnce()
        XCTAssertEqual(http.methods.count, 6, "each one rereads")
        XCTAssertTrue(sockets.sockets.isEmpty)
        // Coming to the front afterwards is an ordinary start.
        await driver.start()
        await eventually("a socket") { sockets.sockets.count == 1 }
    }

    func testReadOnceInTheFrontLeavesTheSessionFollowing() async throws {
        let http = StubHTTP(Packets.serve)
        let sockets = StubSockets()
        let driver = try makeDriver(http: http, sockets: sockets)
        await driver.start()
        await eventually("the watch request") { sockets.sockets.first?.sent.isEmpty == false }
        sockets.sockets[0].answerWatch()
        await eventually("the snapshot") { http.methods.count == 3 }
        let view = await driver.readOnce()
        XCTAssertNotNil(view.attention)
        XCTAssertEqual(http.methods.count, 3, "the live session is current already")
        XCTAssertFalse(sockets.sockets[0].closed)
    }

    func testReadOnceThatFailsLeavesNoRetryBehind() async throws {
        let http = StubHTTP { StubHTTP.error($0, "MOBILE_UNAVAILABLE", retryable: true) }
        let clock = TestClock(wall: Packets.wallStart)
        let driver = try makeDriver(http: http, clock: clock)
        let view = await driver.readOnce()
        XCTAssertNil(view.attention)
        let calls = http.calls.count
        http.answer(Packets.serve)
        let again = await driver.readOnce()
        XCTAssertNotNil(again.attention)
        XCTAssertEqual(http.calls.count, calls + 3)
    }

    /// A cache an earlier launch quarantined stays fenced when the Watch is what starts the app.
    func testReadOnceHonoursTheQuarantine() async throws {
        let cache = InMemorySummaryCache()
        cache.quarantine(.revoked, at: 0)
        let http = StubHTTP { StubHTTP.error($0, "MOBILE_UNAVAILABLE", retryable: true) }
        let driver = try makeDriver(http: http, cache: cache)
        let view = await driver.readOnce()
        XCTAssertNil(view.runs)
        XCTAssertNotNil(cache.quarantineMarker())
    }

    func testReadOnceEndsARevokedSession() async throws {
        let http = StubHTTP { StubHTTP.error($0, "AUTH_INVALID", status: 401, id: .number(0)) }
        let terminals = Terminals()
        let driver = try makeDriver(http: http, terminals: terminals)
        let view = await driver.readOnce()
        XCTAssertEqual(terminals.all, [.revoked])
        XCTAssertNil(view.attention)
    }

    func testAuthInvalidClearsTheCacheAndEndsTheSession() async throws {
        let http = StubHTTP(Packets.serve)
        let cache = InMemorySummaryCache()
        let terminals = Terminals()
        let driver = try makeDriver(http: http, cache: cache, terminals: terminals)
        await driver.start()
        XCTAssertNotNil(cache.load())
        http.answer { StubHTTP.error($0, "AUTH_INVALID", status: 401, id: .number(0)) }
        await driver.retry()
        XCTAssertNil(cache.load())
        XCTAssertEqual(terminals.all, [.revoked])
        let view = await driver.view()
        XCTAssertNil(view.runs)
        XCTAssertNil(view.session)
        XCTAssertEqual(view.state.block, .revoked)
        let before = http.calls.count
        await driver.retry()
        XCTAssertEqual(http.calls.count, before, "a revoked session reads nothing more")
    }

    func testIdentityMismatchQuarantines() async throws {
        let http = StubHTTP(Packets.serve)
        let cache = InMemorySummaryCache()
        let terminals = Terminals()
        let driver = try makeDriver(http: http, cache: cache, terminals: terminals)
        await driver.start()
        http.answer { call in
            StubHTTP.ok(call, Packets.packet(for: call.method).setting("context", "enrollmentId", to: .string("someone-else")))
        }
        await driver.retry()
        XCTAssertEqual(terminals.all, [.identityMismatch])
        XCTAssertNil(cache.load())
        let view = await driver.view()
        XCTAssertNil(view.runs)
        XCTAssertNil(view.attention)
    }

    /// Cal's case: an identity mismatch whose purge fails, then the app is relaunched. The second
    /// driver, over the same storage and the same kept credential, must not show the cache the
    /// first one quarantined, offline or online, until a live session read verifies the
    /// enrollment and the purge is confirmed.
    func testAQuarantineWithAFailedPurgeHoldsAcrossRelaunch() async throws {
        let disk = InMemorySummaryCache()
        let http = StubHTTP(Packets.serve)
        let terminals = Terminals()
        let first = try makeDriver(http: http, cache: disk, terminals: terminals)
        await first.start()
        XCTAssertNotNil(disk.load())

        disk.fail(.purge)
        http.answer { call in
            StubHTTP.ok(call, Packets.packet(for: call.method).setting("context", "enrollmentId", to: .string("someone-else")))
        }
        await first.retry()
        XCTAssertEqual(terminals.all, [.identityMismatch])
        XCTAssertNotNil(disk.load(), "the synthetic storage error left the summaries on disk")
        XCTAssertEqual(disk.quarantineMarker()?.reason, .identityMismatch)
        XCTAssertEqual(Array(disk.log.suffix(2)), ["quarantine", "purge failed"], "the marker is written before the purge")

        // Relaunch, offline, one minute later: the summaries match this enrollment and are young
        // enough, but the marker withholds them. The purge is tried again and fails again.
        let offline = StubHTTP { _ in throw URLError(.notConnectedToInternet) }
        let relaunched = try makeDriver(http: offline, cache: disk, clock: TestClock(wall: Packets.wallStart + 60))
        await relaunched.start()
        var view = await relaunched.view()
        XCTAssertNil(view.session)
        XCTAssertNil(view.runs)
        XCTAssertNil(view.attention)
        XCTAssertEqual(disk.log.last, "purge failed")
        XCTAssertNotNil(disk.quarantineMarker())

        // Online and verified live, but the purge still fails: shown live, never saved, still fenced.
        let live = try makeDriver(http: StubHTTP(Packets.serve), cache: disk, clock: TestClock(wall: Packets.wallStart + 120))
        await live.start()
        view = await live.view()
        XCTAssertNotNil(view.runs)
        XCTAssertEqual(disk.load()?.savedAt, Packets.wallStart, "nothing saved over an unconfirmed purge")
        XCTAssertNotNil(disk.quarantineMarker())
        XCTAssertFalse(disk.log.contains("unquarantine"))

        // Storage recovers: the next launch purges, verifies live, lifts the marker, caches again.
        disk.heal(.purge)
        let healed = try makeDriver(http: StubHTTP(Packets.serve), cache: disk, clock: TestClock(wall: Packets.wallStart + 180))
        await healed.start()
        XCTAssertNil(disk.quarantineMarker())
        XCTAssertEqual(disk.load()?.savedAt, Packets.wallStart + 180)
    }

    /// The same for a policy change and for a revocation, each with a failed purge.
    func testPolicyAndRevocationQuarantinesHoldAcrossRelaunch() async throws {
        let offline = StubHTTP { _ in throw URLError(.notConnectedToInternet) }
        for failure in ["policy", "revoked"] {
            let disk = InMemorySummaryCache()
            let http = StubHTTP(Packets.serve)
            let first = try makeDriver(http: http, cache: disk)
            await first.start()
            disk.fail(.purge)
            if failure == "policy" {
                http.answer { call in
                    call.method == "mobile.session"
                        ? StubHTTP.error(call, "MOBILE_UNAVAILABLE", retryable: true)
                        : StubHTTP.ok(
                            call, Packets.packet(for: call.method).setting("context", "policyRevision", to: .string("policy-2")))
                }
                await first.notificationHint(route: "attention")
                XCTAssertEqual(disk.quarantineMarker()?.reason, .policyChanged)
            } else {
                http.answer { StubHTTP.error($0, "AUTH_INVALID", status: 401, id: .number(0)) }
                await first.retry()
                XCTAssertEqual(disk.quarantineMarker()?.reason, .revoked)
            }
            XCTAssertNotNil(disk.load(), "\(failure): the purge failed")
            let relaunched = try makeDriver(http: offline, cache: disk, clock: TestClock(wall: Packets.wallStart + 60))
            await relaunched.start()
            let runs = await relaunched.view().runs
            XCTAssertNil(runs, "\(failure): nothing quarantined is restored")
        }
    }

    /// Cal's case: a revocation or policy change whose marker and purge both fail leaves
    /// summaries on disk that nothing marks. A relaunch, offline or online, shows none of them:
    /// the cache is held back until a live session verifies the enrollment and policy, and the
    /// live session refuses it (still revoked, or under the new policy).
    func testNeitherMarkerNorPurgeRestoresNothingAcrossRelaunch() async throws {
        let offline = StubHTTP { _ in throw URLError(.notConnectedToInternet) }
        for failure in ["policy", "revoked"] {
            let disk = InMemorySummaryCache()
            let http = StubHTTP(Packets.serve)
            let first = try makeDriver(http: http, cache: disk)
            await first.start()
            disk.fail(.purge)
            disk.fail(.writeQuarantine)
            let daemon: StubHTTP.Handler
            if failure == "policy" {
                http.answer { call in
                    call.method == "mobile.session"
                        ? StubHTTP.error(call, "MOBILE_UNAVAILABLE", retryable: true)
                        : StubHTTP.ok(
                            call, Packets.packet(for: call.method).setting("context", "policyRevision", to: .string("policy-2")))
                }
                await first.notificationHint(route: "attention")
                // The daemon after the change: the session names the new policy; the collections
                // are not answered, so only a restore could put runs on screen.
                daemon = { call in
                    call.method == "mobile.session"
                        ? StubHTTP.ok(
                            call, Packets.packet(for: call.method).setting("context", "policyRevision", to: .string("policy-2")))
                        : StubHTTP.error(call, "MOBILE_UNAVAILABLE", retryable: true)
                }
            } else {
                http.answer { StubHTTP.error($0, "AUTH_INVALID", status: 401, id: .number(0)) }
                await first.retry()
                daemon = { StubHTTP.error($0, "AUTH_INVALID", status: 401, id: .number(0)) }
            }
            XCTAssertTrue(disk.log.contains("quarantine failed"), "\(failure): no marker was written")
            XCTAssertTrue(disk.log.contains("purge failed"), "\(failure): no purge succeeded")
            XCTAssertNil(disk.quarantineMarker(), "\(failure): no marker")
            let left = try XCTUnwrap(disk.load(), "\(failure): the summaries are still on disk")
            XCTAssertEqual(left.summaries.key.policyRevision, "synthetic-policy-1")

            // Relaunched offline a minute later, well inside the cache's fifteen minutes.
            let away = try makeDriver(http: offline, cache: disk, clock: TestClock(wall: Packets.wallStart + 60))
            await away.start()
            var view = await away.view()
            XCTAssertNil(view.runs, "\(failure): nothing restored offline")
            XCTAssertNil(view.attention, "\(failure): nothing restored offline")

            // Relaunched online: the live session refuses the cache.
            let terminals = Terminals()
            let back = try makeDriver(
                http: StubHTTP(daemon), cache: disk, clock: TestClock(wall: Packets.wallStart + 120), terminals: terminals)
            await back.start()
            view = await back.view()
            XCTAssertNil(view.runs, "\(failure): nothing restored after the live session")
            XCTAssertNil(view.attention, "\(failure): nothing restored after the live session")
            if failure == "revoked" {
                XCTAssertEqual(terminals.all, [.revoked])
            } else {
                XCTAssertEqual(view.state.policyRevision, "policy-2")
            }
        }
    }

    /// Even with the marker unwritable, a failed purge keeps this driver from saving again.
    func testNoMarkerAndNoPurgeStillSavesNothing() async throws {
        let disk = InMemorySummaryCache()
        let http = StubHTTP(Packets.serve)
        let driver = try makeDriver(http: http, cache: disk)
        await driver.start()
        disk.fail(.purge)
        disk.fail(.writeQuarantine)
        http.answer { call in
            call.method == "mobile.session"
                ? StubHTTP.error(call, "MOBILE_UNAVAILABLE", retryable: true)
                : StubHTTP.ok(call, Packets.packet(for: call.method).setting("context", "policyRevision", to: .string("policy-2")))
        }
        await driver.notificationHint(route: "attention")
        XCTAssertTrue(disk.log.contains("quarantine failed"))
        let saves = disk.log.filter { $0 == "save" }.count
        await driver.retry()
        XCTAssertEqual(disk.log.filter { $0 == "save" }.count, saves)
    }

    func testANewPolicyPurgesTheCacheUntilTheSessionConfirmsIt() async throws {
        let http = StubHTTP(Packets.serve)
        let cache = InMemorySummaryCache()
        let driver = try makeDriver(http: http, cache: cache)
        await driver.start()
        // The next runs page arrives under a new revision before any session does.
        http.answer { call in
            StubHTTP.ok(call, Packets.packet(for: call.method).setting("context", "policyRevision", to: .string("policy-2")))
        }
        await driver.notificationHint(route: "attention")
        XCTAssertTrue(cache.log.contains("purge"))
        // Then the session confirms it, everything is reread and cached under the new key.
        await eventually("cached under the new policy") { cache.load()?.summaries.key.policyRevision == "policy-2" }
        XCTAssertNil(cache.quarantineMarker(), "the live session lifted the marker")
        let state = await driver.state
        XCTAssertNil(state.pendingPolicyRevision)
        XCTAssertEqual(state.policyRevision, "policy-2")
    }

    /// A tapped alert (#475): its hint is never sent; at most one scoped `mobile.attention` read.
    func testATappedAlertMakesOneAttentionReadAndNothingElse() async throws {
        let http = StubHTTP(Packets.serve)
        let clock = TestClock(wall: Packets.wallStart)
        let driver = try makeDriver(http: http, clock: clock)
        await driver.start()
        XCTAssertEqual(http.methods, ["mobile.session", "mobile.runs", "mobile.attention"])

        // Right after the launch's own read: that read is the answer, nothing more is asked.
        let coalesced = await driver.attentionAlertTapped()
        XCTAssertFalse(coalesced)
        XCTAssertEqual(http.methods.count, 3)

        // Later, whatever hint the alert carried: one attention read with no parameters.
        clock.advance(30)
        let read = await driver.attentionAlertTapped()
        XCTAssertTrue(read)
        XCTAssertEqual(http.methods, ["mobile.session", "mobile.runs", "mobile.attention", "mobile.attention"])
        XCTAssertEqual(http.calls.last?.params, .object([]))
        XCTAssertTrue(http.calls.allSatisfy { $0.headers["Authorization"] == "Bearer token-1" })
        let view = await driver.view()
        XCTAssertNotNil(view.attention)
    }

    func testATapWhileTheForegroundRereadsAddsNoRead() async throws {
        let http = StubHTTP(Packets.serve)
        let clock = TestClock(wall: Packets.wallStart)
        let driver = try makeDriver(http: http, clock: clock)
        await driver.start()
        clock.advance(30)
        await driver.background()
        // The tap brings the app back: the foreground already rereads attention.
        async let tapped = driver.attentionAlertTapped()
        await driver.foreground()
        _ = await tapped
        XCTAssertEqual(http.methods.filter { $0 == "mobile.attention" }.count, 2, "one read at launch, one at foreground")
    }

    func testATapAfterRevocationReadsNothing() async throws {
        let http = StubHTTP(Packets.serve)
        let clock = TestClock(wall: Packets.wallStart)
        let driver = try makeDriver(http: http, clock: clock)
        await driver.start()
        http.answer { StubHTTP.error($0, DaemonErrorCode.authInvalid) }
        clock.advance(30)
        await driver.retry()
        let calls = http.calls.count
        clock.advance(30)
        let read = await driver.attentionAlertTapped()
        XCTAssertFalse(read)
        XCTAssertEqual(http.calls.count, calls)
    }

    func testRestoresAMatchingCacheAndPurgesAnother() async throws {
        let first = InMemorySummaryCache()
        let seeded = try makeDriver(http: StubHTTP(Packets.serve), cache: first)
        await seeded.start()
        let stored = try XCTUnwrap(first.load())

        // Offline, one minute later: the cached summaries are held back, not shown, and kept.
        let clock = TestClock(wall: Packets.wallStart + 60)
        let cache = InMemorySummaryCache()
        try cache.save(stored.summaries, savedAt: stored.savedAt, maxBytes: 1 << 20)
        let offline = StubHTTP { _ in throw URLError(.notConnectedToInternet) }
        let driver = try makeDriver(http: offline, cache: cache, clock: clock)
        await driver.start()
        let view = await driver.view()
        XCTAssertNil(view.runs, "nothing cached is shown before a live session verifies it")
        XCTAssertNil(view.attention)
        XCTAssertEqual(view.connection.state, .disconnected)
        XCTAssertNotNil(cache.load())
        await eventually("one retry after the first backoff step") { clock.sleeps == [1] }

        // Online, the session verified live but the collections not yet read: the held cache is
        // shown, marked stale, and not saved again (it keeps the age it was cached at).
        let sessionOnly = StubHTTP { call in
            call.method == "mobile.session"
                ? StubHTTP.ok(call, Packets.packet(for: call.method)) : StubHTTP.error(call, "MOBILE_UNAVAILABLE", retryable: true)
        }
        let verified = try makeDriver(http: sessionOnly, cache: cache, clock: TestClock(wall: Packets.wallStart + 60))
        await verified.start()
        let verifiedView = await verified.view()
        XCTAssertNotNil(verifiedView.session)
        XCTAssertNotNil(verifiedView.runs)
        XCTAssertNotNil(verifiedView.attention)
        XCTAssertEqual(verifiedView.connection.freshness, .stale)
        XCTAssertEqual(verifiedView.runs?.context.enrollmentId, "synthetic-phone-a")
        XCTAssertEqual(cache.load()?.savedAt, stored.savedAt)

        // Under another enrollment's key the cache is never shown, and is removed.
        let other = InMemorySummaryCache()
        var foreign = stored.summaries
        foreign.key.enrollmentId = "another-phone"
        try other.save(foreign, savedAt: stored.savedAt, maxBytes: 1 << 20)
        let refused = try makeDriver(http: offline, cache: other, clock: clock)
        await refused.start()
        let refusedRuns = await refused.view().runs
        XCTAssertNil(refusedRuns)
        XCTAssertNil(other.load())

        // Past fifteen minutes it is not shown either.
        let late = TestClock(wall: stored.savedAt + 16 * 60)
        let old = InMemorySummaryCache()
        try old.save(stored.summaries, savedAt: stored.savedAt, maxBytes: 1 << 20)
        let expired = try makeDriver(http: offline, cache: old, clock: late)
        await expired.start()
        let expiredRuns = await expired.view().runs
        XCTAssertNil(expiredRuns)
    }

    func testAMissingCapabilityIsNeverCalled() async throws {
        let http = StubHTTP { call in
            if call.method == "mobile.session" {
                return StubHTTP.ok(call, Fixtures.packet("session").setting("data", "capabilities", to: .array([.string("attention")])))
            }
            return Packets.serve(call)
        }
        let driver = try makeDriver(http: http)
        await driver.start()
        XCTAssertEqual(http.methods, ["mobile.session", "mobile.attention"], "mobile.runs is never called")
        let runs = await driver.view().runs
        XCTAssertNil(runs)
    }

    func testRateLimitWaitsTheLongestStep() async throws {
        let clock = TestClock(wall: Packets.wallStart)
        let http = StubHTTP { call in
            call.method == "mobile.session" ? Packets.serve(call) : StubHTTP.error(call, "MOBILE_RATE_LIMITED", retryable: true)
        }
        let driver = try makeDriver(http: http, clock: clock)
        await driver.start()
        XCTAssertEqual(http.methods, ["mobile.session", "mobile.runs", "mobile.attention"], "each read once, then a pause")
        await eventually("a retry scheduled") { !clock.sleeps.isEmpty }
        XCTAssertEqual(clock.sleeps, [5])
        let failure = await driver.state.lastFailure
        XCTAssertEqual(failure, .read(ReadFailure(code: .unavailable, retryable: true)))
    }

    func testSocketCloseCodes() async throws {
        let http = StubHTTP(Packets.serve)
        let sockets = StubSockets()
        let clock = TestClock(wall: Packets.wallStart)
        let terminals = Terminals()
        let driver = try makeDriver(http: http, sockets: sockets, clock: clock, terminals: terminals)
        await driver.start()
        await eventually("the watch request") { sockets.sockets.first?.sent.isEmpty == false }
        sockets.sockets[0].answerWatch()
        await eventually("the snapshot") { http.methods.count == 3 }

        // 4409: a newer socket of this enrollment won. Not fought over.
        sockets.sockets[0].end(code: 4409)
        await eventually("parked") { await driver.view().connection.state == .disconnected }
        XCTAssertEqual(sockets.sockets.count, 1)
        XCTAssertEqual(http.methods.count, 3)

        // Foregrounding reconnects; 4401 then asks a read, and AUTH_INVALID ends the session.
        await driver.foreground()
        await eventually("a second socket") { sockets.sockets.count == 2 && !sockets.sockets[1].sent.isEmpty }
        sockets.sockets[1].answerWatch()
        await eventually("the reread") { http.methods.count == 6 }
        http.answer { StubHTTP.error($0, "AUTH_INVALID", status: 401, id: .number(0)) }
        sockets.sockets[1].end(code: 4401)
        await eventually("revoked") { terminals.all == [.revoked] }
    }

    func testADroppedFeedReconnectsAfterTheBackoff() async throws {
        let http = StubHTTP(Packets.serve)
        let sockets = StubSockets()
        let clock = TestClock(wall: Packets.wallStart)
        let driver = try makeDriver(http: http, sockets: sockets, clock: clock)
        await driver.start()
        await eventually("the watch request") { sockets.sockets.first?.sent.isEmpty == false }
        sockets.sockets[0].answerWatch()
        await eventually("the snapshot") { http.methods.count == 3 }
        sockets.sockets[0].end(code: 1011)
        await eventually("a reconnect scheduled") { clock.sleeps == [1] }
        let state = await driver.view().connection
        XCTAssertEqual(state.state, .disconnected)
        XCTAssertEqual(state.reason, .offline)
    }

    func testAnExpiredCredentialReadsNothing() async throws {
        let http = StubHTTP(Packets.serve)
        let terminals = Terminals()
        let clock = TestClock(wall: ISOTime.seconds(Packets.enrollment.expiresAt)! + 1)
        let driver = try makeDriver(http: http, clock: clock, terminals: terminals)
        await driver.start()
        XCTAssertTrue(http.calls.isEmpty)
        XCTAssertEqual(terminals.all, [.expired])
    }

    func testArtifactAndNextPageAreReadOnRequest() async throws {
        let http = StubHTTP(Packets.serve)
        let driver = try makeDriver(http: http)
        await driver.start()
        let artifact = Fixtures.packet("artifact")[member: "data"]!
        guard case .string(let runId)? = artifact[member: "runId"], case .string(let artifactId)? = artifact[member: "artifactId"]
        else { return XCTFail() }
        await driver.openArtifact(runId: runId, artifactId: artifactId)
        XCTAssertEqual(http.methods.last, "mobile.artifact")
        XCTAssertEqual(http.calls.last?.params?[member: "artifactId"], .string(artifactId))
        let held = await driver.view().artifact
        XCTAssertNotNil(held)
        await driver.background()
        let dropped = await driver.view().artifact
        XCTAssertNil(dropped, "artifact bodies are memory only and dropped on background")
        let cached = await driver.state.cacheSnapshot()
        XCTAssertNotNil(cached)
        // The fixture runs page has no next cursor: nothing is read for a next page.
        let count = http.calls.count
        await driver.loadMoreRuns()
        XCTAssertEqual(http.calls.count, count)
    }

    /// `files.json`'s session and one-run answer, and a runs page that names no files.
    private static func serveFiles(_ call: RecordedCall) -> HTTPReply {
        switch call.method {
        case "mobile.session": StubHTTP.ok(call, Fixtures.file("session"))
        case "mobile.run": StubHTTP.ok(call, Fixtures.file("run"))
        default: Packets.serve(call)
        }
    }

    func testAnOpenedRunIsReadForItsFilesAndKeepsThemUntilReadAgain() async throws {
        let http = StubHTTP(Self.serveFiles)
        let driver = try makeDriver(http: http)
        await driver.start()
        let runId = "synthetic-run-waiting"
        func files() async -> [String]? { await driver.view().runs?.data.items.first { $0.runId == runId }?.files?.items.map(\.name) }
        let listed = await files()
        XCTAssertNil(listed, "a page of runs names no files")
        await driver.openRun(runId)
        XCTAssertEqual(http.methods, ["mobile.session", "mobile.runs", "mobile.attention", "mobile.run"])
        let named = await files()
        XCTAssertEqual(named, ["review.md", "checkout.png", "walkthrough.mp4"])

        // A page that arrives while the run is open does not take them off the screen, and the run
        // is read again after it.
        http.answer { call in call.method == "mobile.run" ? StubHTTP.error(call, "MOBILE_UNAVAILABLE", retryable: true) : Self.serveFiles(call) }
        await driver.foreground()
        XCTAssertEqual(http.methods.suffix(4), ["mobile.session", "mobile.runs", "mobile.attention", "mobile.run"])
        let kept = await files()
        XCTAssertEqual(kept, named)
    }

    func testARunIsReadOnItsOwnOnlyForFilesAndOnlyWhenItIsHeld() async throws {
        // Without the `files` capability a run on screen costs no read, as before.
        let without = StubHTTP(Packets.serve)
        let before = try makeDriver(http: without)
        await before.start()
        await before.openRun("synthetic-run-waiting")
        XCTAssertEqual(without.methods, ["mobile.session", "mobile.runs", "mobile.attention"])

        // A run the phone does not hold is not asked for: the refusal would clear everything.
        let http = StubHTTP(Self.serveFiles)
        let driver = try makeDriver(http: http)
        await driver.start()
        await driver.openRun("no-such-run")
        XCTAssertEqual(http.methods, ["mobile.session", "mobile.runs", "mobile.attention"])
    }
}
