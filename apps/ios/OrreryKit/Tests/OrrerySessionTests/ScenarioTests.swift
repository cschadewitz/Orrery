// Plays every scenario in packages/protocol/fixtures/mobile-v1/scenarios.json through the
// session reducer and checks what its `expected` lines say a client must do. A scenario with no
// check here fails the suite, so a new scenario cannot pass unnoticed.

import Foundation
import OrreryFixtures
import OrrerySession
import OrreryWire
import XCTest

final class ScenarioTests: XCTestCase {
    static let enrollment = Enrollment(
        workspaceId: "11111111-1111-4111-8111-111111111111", principalId: "synthetic-human-a",
        enrollmentId: "synthetic-phone-a")
    static let waiting = "synthetic-run-waiting"
    static let running = "synthetic-run-running"

    /// Plays one scenario, returning the state after each step.
    static func play(_ scenario: Scenario, file: StaticString = #filePath, line: UInt = #line) throws -> [SessionState] {
        var state = SessionState(enrollment: enrollment)
        // The artifact screen the person opened: the canonical artifact on the waiting run.
        if scenario.steps.contains(where: { $0.fixture.map(isArtifact) ?? false }) {
            state.apply(.openArtifact(runId: waiting, artifactId: "synthetic-artifact-review"))
        }
        var states: [SessionState] = []
        for step in scenario.steps {
            switch step.event {
            case "deliver":
                let id = try XCTUnwrap(step.fixture)
                let value = try XCTUnwrap(Fixtures.fixture(id), id)
                let ticket = try XCTUnwrap(step.ticket)
                let generation = try XCTUnwrap(step.generation)
                switch value[member: "kind"] {
                case .string("notification")?:
                    switch MobileWire.parseInvalidated(try XCTUnwrap(value[member: "params"])) {
                    case .success(let params): state.apply(.invalidated(params))
                    case .failure: state.apply(.invalidationRefused)
                    }
                case .string("connection")?:
                    state.apply(.connection(try decodeLocal(ConnectionStatus.self, value)))
                case .string("error")?:
                    state.apply(.deliver(ticket: ticket, generation: generation, .failure(try decodeLocal(ReadFailure.self, value))))
                default:
                    let delivery: Delivery =
                        switch MobileWire.decodePacket(value.bytes) {
                        case .success(let packet): .packet(packet)
                        case .failure(let refusal): .refused(refusal)
                        }
                    state.apply(.deliver(ticket: ticket, generation: generation, delivery))
                }
            case "begin-read":
                state.apply(.beginRead(ticket: try XCTUnwrap(step.ticket), resource: nil))
                XCTAssertEqual(state.generation, step.generation, "\(scenario.id): begin-read generation", file: file, line: line)
            case "background":
                state.apply(.background)
            case "foreground":
                state.apply(.foreground)
                XCTAssertEqual(state.generation, step.generation, "\(scenario.id): foreground generation", file: file, line: line)
            case "advance-monotonic-seconds":
                state.apply(.advance(seconds: try XCTUnwrap(step.seconds)))
            case "notification-hint":
                state.apply(.notificationHint(route: try XCTUnwrap(step.route)))
            case "invalidation-burst":
                let count = try XCTUnwrap(step.count)
                state.apply(
                    .invalidationBurst(
                        (0..<count).map { MobileInvalidatedParams(collection: .runs, runId: waiting, seq: 12 + $0, reason: "changed") }))
            default:
                XCTFail("\(scenario.id): unknown event \(step.event)", file: file, line: line)
            }
            states.append(state)
        }
        return states
    }

    static func isArtifact(_ id: String) -> Bool {
        Fixtures.fixture(id)?[member: "kind"] == .string("artifact")
    }

    static func decodeLocal<T: Decodable>(_: T.Type, _ value: JSONValue) throws -> T {
        try JSONDecoder().decode(T.self, from: Data(try XCTUnwrap(value[member: "data"]).bytes))
    }

    // MARK: - The checks, one per scenario id

    typealias Check = @Sendable (_ states: [SessionState]) throws -> Void

    static let checks: [String: Check] = [
        "happy-read": { states in
            let state = states.last!
            XCTAssertEqual(state.runs?.value.items.count, 8)
            XCTAssertEqual(state.attention?.value.items.count, 3)
            XCTAssertEqual(state.artifact?.value.text?.contains("<script>doNotExecute()</script>"), true)
            for collection in SessionCollection.allCases { XCTAssertEqual(state.freshness(of: collection), .fresh, "\(collection)") }
            XCTAssertTrue(state.needsRead.isEmpty)
            XCTAssertFalse(state.canMutate)
        },
        "cold-offline": { states in
            let state = states.last!
            XCTAssertEqual(state.runsPresence, .noData)
            XCTAssertEqual(state.attentionPresence, .noData)
            XCTAssertEqual(state.freshness(of: .runs), .none)
            XCTAssertTrue(state.retryAvailable)
        },
        "cached-offline": { states in
            let state = states.last!
            XCTAssertEqual(state.runs?.value.items.map(\.status), MobileDisplayStatus.allCases)
            XCTAssertEqual(state.runs?.asOf, "2026-10-04T10:00:00Z")
            XCTAssertEqual(state.connection?.lastSuccessAt, "2026-10-04T10:00:00Z")
            XCTAssertEqual(state.freshness(of: .runs), .stale)
            XCTAssertEqual(state.freshness(of: .attention), .stale)
            XCTAssertFalse(state.canMutate)
        },
        "empty-and-error": { states in
            XCTAssertEqual(states[0].runsPresence, .empty)
            XCTAssertEqual(states[1].attentionPresence, .empty)
            let state = states.last!
            XCTAssertEqual(state.lastFailure, .read(ReadFailure(code: .unavailable, retryable: true)))
            XCTAssertEqual(state.runsPresence, .empty)
            XCTAssertEqual(state.attentionPresence, .empty)
            XCTAssertTrue(state.retryAvailable)
        },
        "gap-and-old-response": { states in
            let state = states.last!
            XCTAssertEqual(state.lastOutcome, .dropped(.staleGeneration))
            let run = state.runs?.value.items.first { $0.runId == waiting }
            XCTAssertEqual(run?.status, .succeeded)
            XCTAssertEqual(run?.observedSeq, 20)
            XCTAssertEqual(state.watermarks[waiting], 20)
            XCTAssertTrue(state.needsRead.contains(.attention))
            XCTAssertNotEqual(state.freshness(of: .attention), .fresh)
        },
        "duplicate-and-independent-run": { states in
            XCTAssertEqual(states[1].lastInvalidation, .covered)
            XCTAssertFalse(states[1].needsRead.contains(.run(waiting)))
            let state = states.last!
            XCTAssertTrue(state.needsRead.contains(.run(running)))
            XCTAssertFalse(state.needsRead.contains(.run(waiting)))
            XCTAssertEqual(state.watermarks[waiting], 11)
            XCTAssertEqual(state.watermarks[running], 10)
        },
        "suspension-and-new-boot": { states in
            let state = states.last!
            XCTAssertEqual(state.lastOutcome, .dropped(.staleGeneration))
            XCTAssertEqual(state.instanceId, "44444444-4444-4444-8444-444444444444")
            XCTAssertFalse(state.attention?.value.items.contains { $0.known?.lifetime == .live } ?? false)
            XCTAssertTrue(state.needsRead.isSuperset(of: [.runs, .attention]))
            XCTAssertNotEqual(state.freshness(of: .attention), .fresh)
        },
        "revocation-during-read": { states in
            let state = states.last!
            XCTAssertEqual(state.block, .revoked)
            XCTAssertEqual(state.generation, 2)
            XCTAssertNil(state.runs)
            XCTAssertNil(state.session)
            XCTAssertTrue(state.outstanding.isEmpty)
            XCTAssertEqual(state.lastOutcome, .dropped(.blocked))
            XCTAssertFalse(state.retryAvailable)
        },
        "wrong-identity": { states in
            XCTAssertEqual(states[1].lastOutcome, .dropped(.identityMismatch))
            for state in states.dropFirst() {
                XCTAssertEqual(state.block, .identityMismatch)
                XCTAssertNil(state.session)
                XCTAssertNil(state.runs)
                XCTAssertNil(state.attention)
                XCTAssertNil(state.cacheSnapshot())
            }
            XCTAssertEqual(states.last!.lastOutcome, .dropped(.blocked))
        },
        "policy-and-pagination": { states in
            XCTAssertEqual(states[1].runs?.value.nextCursor, "synthetic-page-2")
            XCTAssertEqual(states[1].runs?.value.truncated, true)
            XCTAssertNil(states[2].runs)
            XCTAssertEqual(states[2].policyRevision, "synthetic-policy-2")
            let state = states.last!
            XCTAssertNil(state.runs)
            XCTAssertNotEqual(state.lastOutcome, .applied)
            XCTAssertTrue(state.needsRead.contains(.runs))
        },
        "ephemeral-invalidation": { states in
            XCTAssertTrue(states[1].needsRead.contains(.attention))
            XCTAssertNil(states[1].watermarks[running])
            XCTAssertNil(states[1].hinted[running])
            XCTAssertEqual(states[1].freshness(of: .attention), .stale)
            let state = states.last!
            let live = state.attention?.value.items.compactMap(\.known).filter { $0.lifetime == .live }
            XCTAssertEqual(live?.map(\.state), [.expired])
            XCTAssertEqual(live?.map(\.owner), [.unavailable])
            XCTAssertEqual(state.freshness(of: .attention), .fresh)
            XCTAssertFalse(state.canMutate)
        },
        "evidence-omission": { states in
            XCTAssertEqual(states[0].attention?.value.items[0].known?.evidence.completeness.notice, .notIncluded)
            XCTAssertEqual(states[1].artifact?.value.state, .missing)
            XCTAssertNil(states[1].artifact?.value.text)
            XCTAssertEqual(states[2].artifact?.value.state, .redacted)
            XCTAssertNil(states[2].artifact?.value.text)
            XCTAssertEqual(states[3].artifact?.value.truncated, true)
            let state = states.last!
            XCTAssertEqual(state.lastOutcome, .dropped(.artifactMismatch))
            XCTAssertEqual(state.artifact, states[3].artifact)
            XCTAssertEqual(state.artifact?.value.runId, waiting)
        },
        "cache-expiry": { states in
            XCTAssertNotNil(states[1].runs)
            let state = states.last!
            XCTAssertNil(state.runs)
            XCTAssertEqual(state.runsPresence, .noData)
            XCTAssertEqual(state.freshness(of: .runs), .none)
        },
        "capability-and-version": { states in
            XCTAssertEqual(states[0].availableSurfaces, [.runs])
            XCTAssertEqual(states[1].availableSurfaces, [.runs])
            XCTAssertFalse(states[1].canMutate)
            let state = states.last!
            XCTAssertEqual(state.block, .versionMismatch)
            XCTAssertFalse(state.canBeginRead)
        },
        "untrusted-notification": { states in
            XCTAssertEqual(states[0].needsRead, [.attention])
            XCTAssertNil(states[0].session)
            let state = states.last!
            XCTAssertEqual(state.lastFailure, .read(ReadFailure(code: .denied, retryable: false)))
            XCTAssertNil(state.attention)
            XCTAssertNil(state.runs)
            XCTAssertFalse(state.retryAvailable)
            XCTAssertFalse(state.canMutate)
        },
        "buffer-overflow": { states in
            let state = states.last!
            XCTAssertEqual(state.lastInvalidation, .overflow)
            XCTAssertEqual(state.generation, 2)
            XCTAssertTrue(state.outstanding.isEmpty)
            XCTAssertEqual(state.needsRead, [.session, .runs, .attention])
        },
        "quiet-data-is-stale": { states in
            XCTAssertEqual(states[1].freshness(of: .runs), .fresh)
            let state = states.last!
            XCTAssertEqual(state.connection?.state, .live)
            XCTAssertEqual(state.freshness(of: .runs), .stale)
            XCTAssertTrue(state.needsRead.isEmpty, "no polling")
            XCTAssertEqual(state.runs?.value.items.map(\.status), MobileDisplayStatus.allCases)
        },
        "incomplete-nested-detail": { states in
            let expected: [(DetailNotice?, DetailNotice?)] = [
                (.incomplete, nil), (nil, .incomplete), (.notIncluded, nil), (nil, .notIncluded),
            ]
            for (state, (steps, artifacts)) in zip(states, expected) {
                XCTAssertEqual(state.lastOutcome, .applied)
                XCTAssertEqual(state.runs?.value.truncated, false)
                let run = state.runs?.value.items[1]
                XCTAssertEqual(run?.detailCompleteness.steps.notice, steps)
                XCTAssertEqual(run?.detailCompleteness.artifacts.notice, artifacts)
            }
        },
    ]

    func testEveryScenarioHasACheck() {
        XCTAssertEqual(Set(Fixtures.scenarios.map(\.id)), Set(Self.checks.keys))
    }

    func testEveryScenarioPasses() throws {
        XCTAssertFalse(Fixtures.scenarios.isEmpty)
        for scenario in Fixtures.scenarios {
            let check = try XCTUnwrap(Self.checks[scenario.id], scenario.id)
            let states = try Self.play(scenario)
            XCTAssertEqual(states.count, scenario.steps.count)
            // Failures below name their line; this names the scenario they belong to.
            print("scenario \(scenario.id)")
            try check(states)
        }
    }
}
