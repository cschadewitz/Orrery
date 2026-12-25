// The session reducer: a pure function from (state, event) to state that implements the
// archived recovery algorithm (docs/archive/preparation/swiftui-readonly-pilot/contract.md,
// "Recovery and cache algorithm"): generations and tickets so an old reply never wins, per-run
// sequence watermarks, identity, boot and policy checks before anything is held, and the cache
// TTL. scenarios.json in packages/protocol/fixtures/mobile-v1/ is its test.

import OrreryWire

extension SessionState {
    /// Apply one event. Deterministic and free of I/O: the caller performs the reads that
    /// `needsRead` asks for and feeds the replies back as events.
    public mutating func apply(_ event: SessionEvent) {
        switch event {
        case .beginRead(let ticket, let resource):
            guard canBeginRead else { return }
            outstanding[ticket] = Ticket(id: ticket, generation: generation, resource: resource)
        case .deliver(let ticket, let issuedIn, let delivery):
            lastOutcome = deliver(ticket: ticket, generation: issuedIn, delivery)
        case .invalidated(let params):
            guard block == nil else { return }
            lastInvalidation = invalidate(params)
        case .invalidationRefused:
            guard block == nil else { return }
            requireFullRecovery()
            lastInvalidation = .reread([.session, .runs, .attention])
        case .invalidationBurst(let hints):
            guard block == nil else { return }
            if hints.count > policy.hintBufferLimit {
                requireFullRecovery()
                lastInvalidation = .overflow
            } else {
                for hint in hints { lastInvalidation = invalidate(hint) }
            }
        case .connection(let status):
            // Connection and data freshness are independent: this never refreshes a snapshot.
            connection = status
        case .openArtifact(let runId, let artifactId):
            if openArtifact != .artifact(runId: runId, artifactId: artifactId) { artifact = nil }
            openArtifact = .artifact(runId: runId, artifactId: artifactId)
        case .closeArtifact:
            openArtifact = nil
            artifact = nil
        case .openRun(let runId):
            openRun = runId
            readFilesOfOpenRun()
        case .background:
            // Stop work and drop what is memory only. Nothing held is current any more.
            outstanding.removeAll()
            artifact = nil
        case .foreground:
            // Rediscover, then reread before claiming anything is current.
            advanceGeneration()
            needsRead.formUnion([.session, .runs, .attention])
        case .advance(let seconds):
            now += max(0, seconds)
            expire()
        case .notificationHint:
            // The route is untrusted: it selects no endpoint, principal or resource. It can only
            // ask for the authenticated read that shows what is actually waiting.
            guard block == nil else { return }
            needsRead.insert(.attention)
        }
    }

    /// The same, returning the new state.
    public func applying(_ event: SessionEvent) -> SessionState {
        var next = self
        next.apply(event)
        return next
    }

    // MARK: - Replies

    private mutating func deliver(ticket id: String, generation issuedIn: Int, _ delivery: Delivery) -> DeliveryOutcome {
        if block != nil { return .dropped(.blocked) }
        guard issuedIn == generation else { return .dropped(.staleGeneration) }
        // Every reply answers one outstanding read: never issued, cancelled and already answered
        // tickets are all unmatched, and an unmatched reply changes nothing.
        guard let ticket = outstanding[id] else { return .dropped(.unmatchedTicket) }
        guard ticket.generation == generation else { return .dropped(.staleGeneration) }
        if case .packet(let packet) = delivery, let mismatch = mismatch(packet, ticket.resource) {
            // Not what this ticket asked for. The read stays open for its own reply.
            return .dropped(mismatch)
        }
        outstanding.removeValue(forKey: id)
        switch delivery {
        case .packet(let packet): return accept(packet, resource: ticket.resource)
        case .refused(let refusal): return refuse(refusal)
        case .failure(let failure): return fail(failure)
        }
    }

    /// Why `packet` cannot answer a read of `resource`, or nil when it can. A failure or refusal
    /// carries no resource, so only packets are checked.
    private func mismatch(_ packet: AnyMobilePacket, _ resource: ReadResource) -> DropReason? {
        switch (packet, resource) {
        case (.session, .session), (.attention, .attention), (.runs, .runs), (.runs, .runsNextPage):
            return nil
        case (.runs(let packet), .run(let runId)):
            // `mobile.run` answers with one item, and only for the run it was asked about.
            let items = packet.data.items
            return items.count <= 1 && items.allSatisfy({ $0.runId == runId }) ? nil : .resourceMismatch
        case (.artifact(let packet), .artifact(let runId, let artifactId)):
            return packet.data.runId == runId && packet.data.artifactId == artifactId ? nil : .artifactMismatch
        default:
            return .resourceMismatch
        }
    }

    private mutating func accept(_ packet: AnyMobilePacket, resource: ReadResource) -> DeliveryOutcome {
        let context = packet.context
        guard context.workspaceId == enrollment.workspaceId, context.principalId == enrollment.principalId,
            context.enrollmentId == enrollment.enrollmentId
        else {
            // Block before display or cache; never follow another identity automatically.
            purge(includingSession: true)
            advanceGeneration()
            block = .identityMismatch
            return .dropped(.identityMismatch)
        }
        if let known = instanceId, known != context.instanceId {
            guard packet.kind == .session else {
                needsRead.insert(.session)
                return .dropped(.bootMismatch)
            }
            // Same workspace, new boot: cursors and live asks from the old boot cannot survive.
            advanceGeneration()
            watermarks.removeAll()
            hinted.removeAll()
            runs?.value.nextCursor = nil
            attention?.value.items.removeAll { $0.known?.lifetime == .live }
            attention?.value.nextCursor = nil
            artifact = nil
            needsRead.formUnion([.runs, .attention])
        }
        instanceId = context.instanceId
        let revision = context.policyRevision
        if let known = policyRevision, known != revision, pendingPolicyRevision != revision {
            // A verified reply shows a new policy: what the old one allowed may no longer be
            // visible. Purge now, before the session is read again, and cancel reads issued under
            // the old policy. This happens once per revision seen, not again on rediscovery.
            purge(includingSession: false)
            advanceGeneration()
            pendingPolicyRevision = revision
            needsRead.formUnion([.session, .runs, .attention])
        }
        if pendingPolicyRevision != nil {
            // Until a session confirms the policy, nothing protected is held, under either revision.
            guard packet.kind == .session else {
                needsRead.insert(.session)
                return .dropped(.policyMismatch)
            }
            pendingPolicyRevision = nil
        }
        policyRevision = revision

        switch packet {
        case .session(let packet):
            session = Held(value: packet.data, asOf: packet.asOf, receivedAt: now)
            needsRead.remove(.session)
        case .runs(let packet):
            if let outcome = acceptRuns(packet, resource: resource) { return outcome }
        case .attention(let packet):
            attention = Held(value: packet.data, asOf: packet.asOf, receivedAt: now)
            needsRead.remove(.attention)
        case .artifact(let packet):
            let data = packet.data
            guard openArtifact == .artifact(runId: data.runId, artifactId: data.artifactId) else {
                return .dropped(.artifactMismatch)
            }
            artifact = Held(value: data, asOf: packet.asOf, receivedAt: now)
            needsRead.remove(.artifact(runId: data.runId, artifactId: data.artifactId))
        }
        lastFailure = nil
        return .applied
    }

    private mutating func acceptRuns(_ packet: MobilePacket<MobileRunsData>, resource: ReadResource) -> DeliveryOutcome? {
        var data = packet.data
        if data.restartRequired {
            // Never append across revisions: drop every held page and read page one again.
            runs = nil
            needsRead.insert(.runs)
            return .dropped(.restartRequired)
        }
        let held = Dictionary(runs?.value.items.map { ($0.runId, $0) } ?? [], uniquingKeysWith: { first, _ in first })
        data.items = data.items.map { run in
            // Within one boot, never replace newer data with an older observation of the same run.
            if let mark = watermarks[run.runId], mark > run.observedSeq, let newer = held[run.runId] { return newer }
            return run
        }
        for run in data.items {
            watermarks[run.runId] = max(watermarks[run.runId] ?? run.observedSeq, run.observedSeq)
            if let hint = hinted[run.runId], run.observedSeq >= hint {
                hinted.removeValue(forKey: run.runId)
                needsRead.remove(.run(run.runId))
            }
        }
        switch resource {
        case .runsNextPage where runs != nil:
            var current = runs!
            current.value.items += data.items.filter { run in !current.value.items.contains { $0.runId == run.runId } }
            current.value.nextCursor = data.nextCursor
            current.value.truncated = data.truncated
            runs = current
            needsRead.remove(.runsNextPage)
        case .run(let runId):
            // One run updates its row in the held list; it is never a list of its own.
            needsRead.remove(.run(runId))
            guard var current = runs else {
                needsRead.insert(.runs)
                return nil
            }
            for run in data.items {
                if let index = current.value.items.firstIndex(where: { $0.runId == run.runId }) {
                    current.value.items[index] = run
                } else {
                    current.value.items.append(run)
                }
            }
            runs = current
        default:
            // A page names no files. The open run keeps the ones it had until it is read again.
            if let openRun, let index = data.items.firstIndex(where: { $0.runId == openRun }), data.items[index].files == nil {
                data.items[index].files = held[openRun]?.files
            }
            runs = Held(value: data, asOf: packet.asOf, receivedAt: now)
            needsRead.remove(.runs)
            readFilesOfOpenRun()
        }
        return nil
    }

    /// Ask for the open run on its own, when this session names files to phones. Only for a run the
    /// held list has: reading one this phone may not see would clear everything it holds.
    private mutating func readFilesOfOpenRun() {
        guard let runId = openRun else { return }
        guard runs?.value.items.contains(where: { $0.runId == runId }) == true else {
            openRun = nil
            return
        }
        if session?.value.capabilities.contains(MobileFileContract.filesCapability) == true { needsRead.insert(.run(runId)) }
    }

    private mutating func refuse(_ refusal: MobileRefusal) -> DeliveryOutcome {
        switch refusal.reason {
        case .schemaMajor, .protocolMajor:
            // No guessed decoder and no fallback: block new reads, keep the last observed data.
            outstanding.removeAll()
            block = .versionMismatch
        default:
            lastFailure = .refused(refusal.reason)
        }
        return .applied
    }

    private mutating func fail(_ failure: ReadFailure) -> DeliveryOutcome {
        switch failure.code {
        case .revoked:
            purge(includingSession: true)
            advanceGeneration()
            block = .revoked
        case .identityMismatch:
            purge(includingSession: true)
            advanceGeneration()
            block = .identityMismatch
        case .protocolMismatch:
            outstanding.removeAll()
            block = .versionMismatch
        case .denied:
            // Clear what that scope covered; say nothing about whether the resource exists.
            purge(includingSession: false)
            advanceGeneration()
        case .unavailable, .capabilityMissing, .malformed, .tooLarge:
            // A failed read keeps eligible prior data and never extends its TTL.
            break
        }
        lastFailure = .read(failure)
        return .applied
    }

    // MARK: - Hints

    private mutating func invalidate(_ hint: MobileInvalidatedParams) -> InvalidationOutcome {
        var wanted: Set<ReadResource> = []
        switch hint.collection {
        case .session:
            wanted = [.session]
        case .attention:
            // No sequence moves for an attention hint: reread, nothing more.
            wanted = [.attention]
        case .runs:
            guard let runId = hint.runId else {
                wanted = [.runs]
                break
            }
            guard let seq = hint.seq else {
                wanted = [.run(runId)]
                break
            }
            let mark = watermarks[runId]
            if let mark, seq <= mark { return .covered }
            hinted[runId] = max(hinted[runId] ?? seq, seq)
            // A gap is a conservative recovery trigger: this run and the attention it may hold.
            wanted = [.run(runId), .attention]
            // A run this phone has not seen: one scoped read plus a membership refresh.
            if mark == nil { wanted.insert(.runs) }
        }
        needsRead.formUnion(wanted)
        // A newer hint overtakes a read already in flight, even if its reply arrives last.
        if outstanding.values.contains(where: { ticket in wanted.contains { ticket.resource.overlaps($0) } }) {
            advanceGeneration()
        }
        return .reread(wanted)
    }

    // MARK: - Helpers

    private mutating func advanceGeneration() {
        generation += 1
        outstanding.removeAll()
    }

    private mutating func requireFullRecovery() {
        advanceGeneration()
        needsRead.formUnion([.session, .runs, .attention])
    }

    private mutating func purge(includingSession: Bool) {
        runs = nil
        attention = nil
        artifact = nil
        watermarks.removeAll()
        hinted.removeAll()
        if includingSession { session = nil }
    }

    /// Protected summaries expire a fixed time after receipt, whatever happened since.
    private mutating func expire() {
        if let held = runs, now - held.receivedAt > policy.ttlSeconds { runs = nil }
        if let held = attention, now - held.receivedAt > policy.ttlSeconds { attention = nil }
    }
}
