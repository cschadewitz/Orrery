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
        // A ticket a begin-read step names is issued only there. Any other ticket models a read
        // the client issued just before its reply, in the generation the step names.
        let explicit = Set(scenario.steps.filter { $0.event == "begin-read" }.compactMap(\.ticket))
        var states: [SessionState] = []
        for step in scenario.steps {
            switch step.event {
            case "deliver":
                let id = try XCTUnwrap(step.fixture)
                let value = try XCTUnwrap(Fixtures.fixture(id), id).applying(step.changes)
                let ticket = try XCTUnwrap(step.ticket)
                let generation = try XCTUnwrap(step.generation)
                let kind = value[member: "kind"]
                if kind != .string("notification"), kind != .string("connection"), !explicit.contains(ticket),
                    generation == state.generation, state.outstanding[ticket] == nil
                {
                    state.apply(.beginRead(ticket: ticket, resource: resource(answeredBy: value, in: state)))
                }
                switch kind {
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
                let ticket = try XCTUnwrap(step.ticket)
                let named: ReadResource? =
                    switch step.resource {
                    case "session"?: .session
                    case "runs"?: .runs
                    case "attention"?: .attention
                    case nil: nil
                    case let other?: throw ScenarioError.unknownResource(other)
                    }
                let reply = try XCTUnwrap(
                    scenario.steps.first { $0.event == "deliver" && $0.ticket == ticket }?.fixture.flatMap(Fixtures.fixture),
                    "\(scenario.id): no reply on \(ticket)")
                state.apply(.beginRead(ticket: ticket, resource: named ?? resource(answeredBy: reply, in: state)))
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

    enum ScenarioError: Error { case unknownResource(String) }

    /// The resource a client reads to receive `value`: the open artifact for an artifact, and
    /// the session for a failure, which carries no resource of its own.
    static func resource(answeredBy value: JSONValue, in state: SessionState) -> ReadResource {
        switch value[member: "kind"] {
        case .string("runs")?: return .runs
        case .string("attention")?: return .attention
        case .string("artifact")?:
            if let open = state.openArtifact { return open }
            if case .string(let runId)? = value[member: "data"]?[member: "runId"],
                case .string(let artifactId)? = value[member: "data"]?[member: "artifactId"]
            {
                return .artifact(runId: runId, artifactId: artifactId)
            }
            return .session
        default: return .session
        }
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
        "duplicate-and-wrong-resource-reply": { states in
            XCTAssertEqual(states[2].lastOutcome, .applied)
            XCTAssertTrue(states[2].outstanding.isEmpty)
            // The duplicate on the answered ticket changes nothing.
            XCTAssertEqual(states[3].lastOutcome, .dropped(.unmatchedTicket))
            XCTAssertEqual(states[3].runs, states[2].runs)
            XCTAssertEqual(states[3].watermarks, states[2].watermarks)
            XCTAssertEqual(states[3].needsRead, states[2].needsRead)
            XCTAssertEqual(states[3].runs?.value.items.first { $0.runId == waiting }?.status, .waiting)
            // A runs reply on an attention ticket changes nothing and leaves the read open.
            XCTAssertEqual(states[5].lastOutcome, .dropped(.resourceMismatch))
            XCTAssertEqual(states[5].runs, states[4].runs)
            XCTAssertNil(states[5].attention)
            XCTAssertEqual(states[5].outstanding, states[4].outstanding)
            XCTAssertEqual(states[5].generation, states[4].generation)
            let state = states.last!
            XCTAssertEqual(state.lastOutcome, .applied)
            XCTAssertEqual(state.attention?.value.items.count, 3)
            XCTAssertTrue(state.outstanding.isEmpty)
        },
        "policy-change-before-rediscovery": { states in
            XCTAssertNotNil(states[3].runs)
            XCTAssertNotNil(states[3].attention)
            // The first verified reply under the new revision purges before rediscovery.
            let changed = states[4]
            XCTAssertEqual(changed.lastOutcome, .dropped(.policyMismatch))
            XCTAssertNil(changed.runs)
            XCTAssertNil(changed.attention)
            XCTAssertNil(changed.artifact)
            XCTAssertTrue(changed.watermarks.isEmpty)
            XCTAssertNil(changed.cacheSnapshot())
            XCTAssertEqual(changed.generation, 2)
            XCTAssertTrue(changed.outstanding.isEmpty)
            XCTAssertEqual(changed.policyRevision, "synthetic-policy-1")
            XCTAssertEqual(changed.pendingPolicyRevision, "synthetic-policy-2")
            XCTAssertTrue(changed.needsRead.isSuperset(of: [.session, .runs, .attention]))
            XCTAssertEqual(changed.freshness(of: .session), .stale)
            // Rediscovery confirms the revision without purging or cancelling again.
            let rediscovered = states[5]
            XCTAssertEqual(rediscovered.lastOutcome, .applied)
            XCTAssertEqual(rediscovered.policyRevision, "synthetic-policy-2")
            XCTAssertNil(rediscovered.pendingPolicyRevision)
            XCTAssertEqual(rediscovered.generation, 2)
            XCTAssertFalse(rediscovered.needsRead.contains(.session))
            XCTAssertTrue(rediscovered.needsRead.isSuperset(of: [.runs, .attention]))
            let state = states.last!
            XCTAssertEqual(state.lastOutcome, .applied)
            XCTAssertEqual(state.runs?.value.items.count, 8)
            XCTAssertEqual(state.cacheSnapshot()?.key.policyRevision, "synthetic-policy-2")
        },
    ]

    func testAReplyOnANeverIssuedTicketChangesNothing() throws {
        var state = SessionState(enrollment: Self.enrollment)
        let runs = try MobileWire.parsePacket(Fixtures.packet("runs")).get()
        state.apply(.deliver(ticket: "never-issued", generation: 1, .packet(runs)))
        XCTAssertEqual(state.lastOutcome, .dropped(.unmatchedTicket))
        XCTAssertNil(state.runs)
        XCTAssertNil(state.policyRevision)
        // Failures need a ticket too: an unmatched revocation does not purge or block.
        state.apply(.deliver(ticket: "never-issued", generation: 1, .failure(ReadFailure(code: .revoked, retryable: false))))
        XCTAssertEqual(state.lastOutcome, .dropped(.unmatchedTicket))
        XCTAssertNil(state.block)
        // A wrong-identity reply on no ticket blocks nothing either.
        let foreign = try MobileWire.parsePacket(try XCTUnwrap(Fixtures.fixture("wrong-host"))).get()
        state.apply(.deliver(ticket: "never-issued", generation: 1, .packet(foreign)))
        XCTAssertEqual(state.lastOutcome, .dropped(.unmatchedTicket))
        XCTAssertNil(state.block)
    }

    func testAOneRunReplyMustNameItsRunAndUpdatesOnlyThatRow() throws {
        var state = SessionState(enrollment: Self.enrollment)
        state.apply(.beginRead(ticket: "page", resource: .runs))
        state.apply(.deliver(ticket: "page", generation: 1, .packet(try MobileWire.parsePacket(Fixtures.packet("runs")).get())))
        let page = try XCTUnwrap(state.runs)
        // A whole page is not an answer to `mobile.run`.
        state.apply(.beginRead(ticket: "one", resource: .run(Self.waiting)))
        let whole = try MobileWire.parsePacket(try XCTUnwrap(Fixtures.fixture("newer-run"))).get()
        state.apply(.deliver(ticket: "one", generation: 1, .packet(whole)))
        XCTAssertEqual(state.lastOutcome, .dropped(.resourceMismatch))
        XCTAssertEqual(state.runs, page)
        // One item for the run asked about updates that row and keeps the rest of the list.
        guard case .runs(var single) = whole else { return XCTFail("runs") }
        single.data.items = single.data.items.filter { $0.runId == Self.waiting }
        XCTAssertEqual(single.data.items.count, 1)
        state.apply(.deliver(ticket: "one", generation: 1, .packet(.runs(single))))
        XCTAssertEqual(state.lastOutcome, .applied)
        XCTAssertEqual(state.runs?.value.items.count, page.value.items.count)
        XCTAssertEqual(state.runs?.value.items.first { $0.runId == Self.waiting }?.observedSeq, 20)
        XCTAssertEqual(state.watermarks[Self.waiting], 20)
    }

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
