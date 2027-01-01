// The cache policy: bounded summaries keyed by enrollment and policy, no artifact text, refusal
// of a foreign or expired cache, restored data never fresh, and the retry backoff.

import Foundation
import OrreryFixtures
import OrrerySession
import OrreryWire
import XCTest

final class CachePolicyTests: XCTestCase {
    private func packet(_ id: String) throws -> AnyMobilePacket {
        try MobileWire.parsePacket(Fixtures.packet(id)).get()
    }

    /// Issues a read of the fixture's own resource, then delivers the fixture as its reply.
    private func read(_ id: String, into state: inout SessionState) throws {
        let resource: ReadResource =
            switch id {
            case "runs": .runs
            case "attention": .attention
            case "artifact": .artifact(runId: ScenarioTests.waiting, artifactId: "synthetic-artifact-review")
            default: .session
            }
        state.apply(.beginRead(ticket: id, resource: resource))
        state.apply(.deliver(ticket: id, generation: state.generation, .packet(try packet(id))))
    }

    private func loaded() throws -> SessionState {
        var state = SessionState(enrollment: ScenarioTests.enrollment)
        state.apply(.openArtifact(runId: ScenarioTests.waiting, artifactId: "synthetic-artifact-review"))
        for id in ["session", "runs", "attention", "artifact"] {
            try read(id, into: &state)
        }
        return state
    }

    func testASnapshotHoldsSummariesOnlyUnderItsKey() throws {
        let state = try loaded()
        let snapshot = try XCTUnwrap(state.cacheSnapshot())
        XCTAssertEqual(snapshot.key.policyRevision, "synthetic-policy-1")
        XCTAssertEqual(snapshot.runs.count, 8)
        XCTAssertEqual(snapshot.attention.count, 3)
        let text = String(decoding: try JSONEncoder().encode(snapshot), as: UTF8.self)
        XCTAssertFalse(text.contains("doNotExecute"), "artifact bodies stay in memory")
    }

    func testASnapshotStaysWithinItsByteBudget() throws {
        var state = try loaded()
        let policy = CachePolicy(
            maxRuns: 100, maxAttentionRows: 100, maxBytes: 2048, ttlSeconds: 900, staleAfterSeconds: 60,
            hintBufferLimit: 100, retryBackoffSeconds: [1, 2, 5])
        var small = SessionState(enrollment: ScenarioTests.enrollment, policy: policy)
        for id in ["session", "runs", "attention"] {
            try read(id, into: &small)
        }
        let snapshot = try XCTUnwrap(small.cacheSnapshot())
        XCTAssertLessThanOrEqual(try JSONEncoder().encode(snapshot).count, 2048)
        XCTAssertLessThan(snapshot.runs.count, 8)
        XCTAssertTrue(snapshot.runsTruncated, "a cut list is never called complete")
        state.apply(.background)
        XCTAssertNil(state.artifact)
    }

    func testRestoreRefusesAForeignExpiredOrUndatedCache() throws {
        let snapshot = try XCTUnwrap(try loaded().cacheSnapshot())
        var fresh = SessionState(enrollment: ScenarioTests.enrollment)
        XCTAssertFalse(fresh.restore(snapshot, ageSeconds: nil))
        XCTAssertFalse(fresh.restore(snapshot, ageSeconds: 901))
        var other = SessionState(
            enrollment: Enrollment(
                workspaceId: ScenarioTests.enrollment.workspaceId, principalId: "synthetic-human-b",
                enrollmentId: ScenarioTests.enrollment.enrollmentId))
        XCTAssertFalse(other.restore(snapshot, ageSeconds: 10))
        XCTAssertNil(other.runs)
        XCTAssertTrue(fresh.restore(snapshot, ageSeconds: 10))
        XCTAssertEqual(fresh.runs?.value.items.count, 8)
        XCTAssertEqual(fresh.freshness(of: .runs), .stale, "restored data is last observed, never fresh")
        // The TTL counts from the original receipt: 890 more seconds and it is gone.
        fresh.apply(.advance(seconds: 891))
        XCTAssertNil(fresh.runs)
    }

    func testRetryBacksOffThenHolds() {
        XCTAssertEqual((0..<5).map(CachePolicy.standard.retryDelay(attempt:)), [1, 2, 5, 5, 5])
    }
}
