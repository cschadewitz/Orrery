// The live session: performs the reads the OrrerySession reducer asks for, feeds the replies back
// as events under their tickets, keeps `/socket` watching for `mobile.invalidated`, and keeps the
// protected summary cache in step with what the reducer may hold. It decides nothing the reducer
// decides: identity, boot and policy checks, watermarks and expiry all stay in SessionState.
//
// Order of work (design 4.4, "watch before snapshot"): open the socket and call `mobile.watch`,
// then read `mobile.session`, then the collections the session's capabilities allow. Each time
// the watch is attached again, everything is reread.

import Foundation
import OrrerySession
import OrreryVault
import OrreryWire

/// Time, injected so the tests control it.
public struct TransportClock: Sendable {
    /// Seconds since 1970 by the phone's clock: cache age and credential expiry.
    public var wall: @Sendable () -> Double
    /// Seconds that only move forward: the reducer's freshness and TTL.
    public var monotonic: @Sendable () -> Double
    public var sleep: @Sendable (Double) async -> Void

    public init(
        wall: @escaping @Sendable () -> Double, monotonic: @escaping @Sendable () -> Double,
        sleep: @escaping @Sendable (Double) async -> Void
    ) {
        self.wall = wall
        self.monotonic = monotonic
        self.sleep = sleep
    }

    public static let system = TransportClock(
        wall: { Date().timeIntervalSince1970 },
        monotonic: { ProcessInfo.processInfo.systemUptime },
        sleep: { seconds in try? await Task.sleep(nanoseconds: UInt64(max(0, seconds) * 1_000_000_000)) })
}

/// Why a session stopped for good. Each needs something outside the session.
public enum SessionTerminal: Sendable, Hashable {
    /// `AUTH_INVALID` or `AUTH_REQUIRED`: the credential is gone. Clear it and pair again.
    case revoked
    /// The credential's own expiry passed. Pair again.
    case expired
    /// A reply for another workspace, principal or enrollment. Review the pairing on the desktop.
    case identityMismatch
    /// The daemon speaks another schema or protocol major.
    case versionMismatch
}

/// What the screens are drawn from: the reducer's state and the packets it holds, rebuilt with
/// their envelopes.
public struct SessionView: Sendable, Hashable {
    public var state: SessionState
    public var session: MobilePacket<MobileSessionData>?
    public var runs: MobilePacket<MobileRunsData>?
    public var attention: MobilePacket<MobileAttentionData>?
    public var artifact: MobilePacket<MobileArtifactData>?
    public var connection: ConnectionStatus
}

/// The socket's part of the connection state.
enum SocketPhase: Sendable, Hashable {
    /// No socket is wanted: backgrounded, or none can be made on this platform.
    case idle
    case connecting
    case live
    /// The daemon does not serve `mobile.watch` to this session. Reads still work.
    case unsupported
    /// The network failed; a reconnect is scheduled.
    case offline
    /// 4409 or 4403: not reconnected until the app is next foregrounded.
    case parked
}

public actor SessionDriver {
    public private(set) var state: SessionState
    public private(set) var enrollment: StoredEnrollment
    public private(set) var terminal: SessionTerminal?

    private var rpc: RPCClient
    private let sockets: (any SocketConnecting)?
    private let cache: any SummaryCacheStore
    private let clock: TransportClock
    private let onUpdate: @Sendable (SessionView) -> Void
    private let onTerminal: @Sendable (SessionTerminal) -> Void

    private var lastMonotonic: Double
    /// Set while nothing on disk may be restored or saved: this driver or an earlier launch
    /// quarantined the cache, and no live session read has verified the enrollment and policy
    /// since. Lifted only once the purge is confirmed and the marker is cleared.
    private var fence: CacheFence?
    /// What the protected cache held at launch, kept back until a live session read verifies
    /// the enrollment and policy. Never shown before that: a revocation or policy denial whose
    /// marker and purge both failed leaves summaries on disk that look like any other cache, so
    /// nothing on disk alone can prove a cache safe to show across a relaunch.
    private var heldCache: StoredSummaries?
    private var packets = HeldPackets()
    private var lastSuccessAsOf: String?
    /// Reads asked for by the person (next page, an artifact), beyond what the reducer needs.
    private var explicit: Set<ReadResource> = []
    /// Reads that failed for good until the next foreground or Retry.
    private var suppressed: Set<ReadResource> = []
    /// Reads that failed and may succeed later: retried after the backoff.
    private var waiting: Set<ReadResource> = []
    private var readAttempts = 0
    private var retryTask: Task<Void, Never>?
    private var pumping = false

    private var socketPhase = SocketPhase.idle
    private var socketGeneration = 0
    private var socketAttempts = 0
    private var socket: (any SocketConnection)?
    private var socketTask: Task<Void, Never>?
    private var reconnectTask: Task<Void, Never>?
    private var watchId: String?

    /// Between `foreground` and `background`: the socket and the backoff may run.
    private var inFront = false
    private var cachePrepared = false
    private var oneRead: Task<SessionView, Never>?

    public init(
        enrollment: StoredEnrollment, http: any HTTPExchanging, sockets: (any SocketConnecting)?,
        cache: any SummaryCacheStore, clock: TransportClock = .system, policy: CachePolicy = .standard,
        makeId: @escaping @Sendable () -> String = { UUID().uuidString.lowercased() },
        onUpdate: @escaping @Sendable (SessionView) -> Void = { _ in },
        onTerminal: @escaping @Sendable (SessionTerminal) -> Void = { _ in }
    ) throws {
        guard let origin = PinnedOrigin(enrollment.origin) else { throw TransportFailure.originMismatch }
        self.enrollment = enrollment
        self.state = SessionState(
            enrollment: Enrollment(
                workspaceId: enrollment.workspaceId, principalId: enrollment.principalId,
                enrollmentId: enrollment.enrollmentId),
            policy: policy)
        self.rpc = RPCClient(origin: origin, http: http, makeId: makeId)
        self.sockets = sockets
        self.cache = cache
        self.clock = clock
        self.onUpdate = onUpdate
        self.onTerminal = onTerminal
        self.lastMonotonic = clock.monotonic()
    }

    // MARK: - Lifecycle

    /// Connect, holding back what the protected cache still has for this enrollment: it is shown
    /// only once a live session read verifies the enrollment and policy (`restoreHeldCache`),
    /// never offline and never before. Under a quarantine marker nothing is held: the purge is
    /// tried again, and the cache stays fenced until a live session read verifies the session.
    public func start() async {
        prepareCache()
        await foreground()
    }

    /// Once per driver, before its first read.
    private func prepareCache() {
        guard !cachePrepared else { return }
        cachePrepared = true
        if cache.quarantineMarker() != nil {
            fence = CacheFence(purged: (try? cache.purge()) != nil)
        } else if let stored = cache.load() {
            if Self.mayRestore(stored, for: state.enrollment, policy: state.policy, now: clock.wall()) {
                heldCache = stored
            } else {
                // Another enrollment, too old, or the clock went back: not kept.
                try? cache.purge()
            }
        }
    }

    /// Whether a cache could be restored for this enrollment at this age. The policy revision is
    /// checked against the live session when it is restored.
    private static func mayRestore(_ stored: StoredSummaries, for enrollment: Enrollment, policy: CachePolicy, now: Double) -> Bool {
        guard let age = stored.age(now: now), age <= policy.ttlSeconds else { return false }
        let key = stored.summaries.key
        return key.workspaceId == enrollment.workspaceId && key.principalId == enrollment.principalId
            && key.enrollmentId == enrollment.enrollmentId
    }

    /// The app came to the front: rediscover and reread everything, after the watch is attached.
    public func foreground() async {
        inFront = true
        guard beginRereading() else { return }
        socketAttempts = 0
        if socketPhase == .parked || socketPhase == .unsupported { socketPhase = .idle }
        if openSocket() {
            publish()
            return
        }
        await pump()
    }

    /// Everything is due again. False, and nothing is, when the session is over or just expired.
    private func beginRereading() -> Bool {
        guard terminal == nil else { return false }
        if let expires = ISOTime.seconds(enrollment.expiresAt), clock.wall() >= expires {
            finish(.expired)
            return false
        }
        apply(.foreground)
        suppressed.removeAll()
        waiting.removeAll()
        readAttempts = 0
        return true
    }

    /// One pass of the ordinary reads while the app is not in front, for the Watch (#2480): no
    /// socket is opened and no retry is left behind. In front, the session is already followed, so
    /// this only finishes what is due. Calls made while one is running share its answer.
    public func readOnce() async -> SessionView {
        if let oneRead { return await oneRead.value }
        let task = Task { await self.performOneRead() }
        oneRead = task
        let view = await task.value
        oneRead = nil
        return view
    }

    private func performOneRead() async -> SessionView {
        prepareCache()
        if inFront {
            await pump()
            return view()
        }
        guard beginRereading() else { return view() }
        await pump()
        // The app may have come to the front meanwhile; then its session goes on.
        if !inFront { background() }
        return view()
    }

    /// The app left the front: stop work, close the socket, drop what is memory only.
    public func background() {
        inFront = false
        apply(.background)
        closeSocket(phase: .idle)
        retryTask?.cancel()
        retryTask = nil
        explicit = explicit.filter { if case .artifact = $0 { return false } else { return true } }
        publish()
    }

    /// The Retry control: only ever a read.
    public func retry() async {
        await foreground()
    }

    /// A credential renewed in the background replaces the bearer. The old one's sockets close
    /// with 4401, so the socket is reopened with the new one.
    public func replaceCredential(_ renewed: StoredEnrollment) async {
        guard renewed.enrollmentId == enrollment.enrollmentId, renewed.workspaceId == enrollment.workspaceId,
            renewed.origin == enrollment.origin
        else { return }
        enrollment = renewed
        closeSocket(phase: .idle)
        if !openSocket() { await pump() }
    }

    public func openArtifact(runId: String, artifactId: String) async {
        apply(.openArtifact(runId: runId, artifactId: artifactId))
        let resource = ReadResource.artifact(runId: runId, artifactId: artifactId)
        explicit.insert(resource)
        suppressed.remove(resource)
        await pump()
    }

    public func closeArtifact() {
        apply(.closeArtifact)
        explicit = explicit.filter { if case .artifact = $0 { return false } else { return true } }
        publish()
    }

    /// The person opened a run: read it on its own when it has files to name (#2548).
    public func openRun(_ runId: String) async {
        apply(.openRun(runId: runId))
        suppressed.remove(.run(runId))
        await pump()
    }

    public func loadMoreRuns() async {
        guard state.runs?.value.nextCursor != nil else { return }
        explicit.insert(.runsNextPage)
        suppressed.remove(.runsNextPage)
        await pump()
    }

    /// A tapped push: untrusted, it can only cause an authenticated attention read.
    public func notificationHint(route: String) async {
        apply(.notificationHint(route: route))
        await pump()
    }

    /// How recent an attention read must be for a tapped alert to use it instead of reading again.
    public static let tapCoalesceSeconds: Double = 2

    /// A tapped attention alert (#475). Its hint is never passed here: whatever it said, the tap
    /// causes at most one authenticated `mobile.attention` read. None when a read of it is already
    /// due or in flight (a tap that brought the app to the front, whose foreground rereads
    /// everything) or one was applied within ``tapCoalesceSeconds``. Returns whether it read.
    @discardableResult
    public func attentionAlertTapped() async -> Bool {
        guard terminal == nil, state.canBeginRead else { return false }
        advanceClock()
        let inFlight = state.outstanding.values.contains { $0.resource == .attention && $0.generation == state.generation }
        let recent = state.attention.map { state.now - $0.receivedAt < Self.tapCoalesceSeconds } ?? false
        if state.needsRead.contains(.attention) || inFlight || recent {
            publish()
            return false
        }
        apply(.notificationHint(route: "attention"))
        suppressed.remove(.attention)
        waiting.remove(.attention)
        await pump()
        return true
    }

    /// Move the reducer's clock and publish, so expiry and staleness show without a read.
    public func tick() {
        advanceClock()
        publish()
    }

    // MARK: - Reads

    /// Perform the reads that are needed, one at a time, until none is left or the session
    /// blocks. Bounded, so a server that keeps answering something unusable cannot spin it.
    func pump() async {
        guard !pumping else { return }
        pumping = true
        defer { pumping = false }
        var budget = 32
        while budget > 0, terminal == nil, let resource = nextResource() {
            budget -= 1
            await perform(resource)
        }
        publish()
    }

    /// The next read to make: the session first, then the collections, then single runs, a next
    /// page and the open artifact.
    func nextResource() -> ReadResource? {
        guard state.canBeginRead else { return nil }
        let inFlight = Set(state.outstanding.values.map(\.resource))
        let blocked = suppressed.union(waiting).union(inFlight)
        if state.session == nil || state.needsRead.contains(.session) {
            return blocked.contains(.session) ? nil : .session
        }
        let wanted = state.needsRead.union(explicit).subtracting(blocked)
        if wanted.contains(.runs) { return .runs }
        if wanted.contains(.attention) { return .attention }
        let runs = wanted.compactMap { resource -> String? in
            if case .run(let runId) = resource { return runId }
            return nil
        }
        if let runId = runs.sorted().first { return .run(runId) }
        if wanted.contains(.runsNextPage) {
            if state.runs?.value.nextCursor != nil { return .runsNextPage }
            explicit.remove(.runsNextPage)
        }
        if let open = state.openArtifact, wanted.contains(open) { return open }
        return nil
    }

    private func perform(_ resource: ReadResource) async {
        let ticket = "t-" + UUID().uuidString.lowercased()
        let generation = state.generation
        apply(.beginRead(ticket: ticket, resource: resource))
        let delivery: Delivery
        let failure: TransportFailure?
        if let capability = Self.capability(for: resource), !state.availableSurfaces.contains(capability) {
            // Not offered by this session: never called.
            delivery = .failure(ReadFailure(code: .capabilityMissing, retryable: false))
            failure = nil
        } else {
            (delivery, failure) = await read(resource)
        }
        apply(.deliver(ticket: ticket, generation: generation, delivery))
        settle(resource, delivery, failure)
    }

    /// One read over `/rpc`, as a delivery for the reducer.
    private func read(_ resource: ReadResource) async -> (Delivery, TransportFailure?) {
        let (method, params, kind) = Self.call(for: resource, cursor: state.runs?.value.nextCursor)
        switch await rpc.call(method, params: params, bearer: enrollment.token) {
        case .success(let result):
            switch MobileWire.parsePacket(result, expecting: kind) {
            case .success(let packet): return (.packet(packet), nil)
            case .failure(let refusal): return (.refused(refusal), nil)
            }
        case .failure(.refused(let refusal)):
            return (.refused(refusal), nil)
        case .failure(let failure):
            return (.failure(failure.readFailure), failure)
        }
    }

    /// The method, parameters and packet kind of each read.
    static func call(for resource: ReadResource, cursor: String?) -> (String, JSONValue, MobilePacketKind) {
        switch resource {
        case .session: ("mobile.session", .object([]), .session)
        case .runs: ("mobile.runs", .object([]), .runs)
        case .runsNextPage: ("mobile.runs", .members(cursor.map { [("cursor", .string($0))] } ?? []), .runs)
        case .run(let runId): ("mobile.run", .members([("runId", .string(runId))]), .runs)
        case .attention: ("mobile.attention", .object([]), .attention)
        case .artifact(let runId, let artifactId):
            ("mobile.artifact", .members([("runId", .string(runId)), ("artifactId", .string(artifactId))]), .artifact)
        }
    }

    static func capability(for resource: ReadResource) -> Surface? {
        switch resource {
        case .session: nil
        case .runs, .runsNextPage, .run: .runs
        case .attention: .attention
        case .artifact: .artifact
        }
    }

    /// After a delivery: remember what to retry or skip, keep the cache in step, and stop for
    /// good when the reducer blocked.
    private func settle(_ resource: ReadResource, _ delivery: Delivery, _ failure: TransportFailure?) {
        switch (state.lastOutcome, delivery) {
        case (.applied?, .packet(let packet)):
            packets.hold(packet)
            lastSuccessAsOf = packet.asOf
            readAttempts = 0
            explicit.remove(resource)
        case (.applied?, .failure(let readFailure)):
            if readFailure.retryable {
                waiting.insert(resource)
                scheduleRetry(longer: failure?.isRateLimited ?? false)
            } else {
                suppressed.insert(resource)
                explicit.remove(resource)
            }
        case (.applied?, .refused):
            suppressed.insert(resource)
            explicit.remove(resource)
        case (.dropped(let reason)?, _):
            switch reason {
            case .resourceMismatch, .artifactMismatch:
                // Not what was asked for; asking again would get the same.
                suppressed.insert(resource)
            default:
                // Stale, superseded by a new boot or policy, or a restart: the reducer says what
                // to read next.
                break
            }
        case (nil, _):
            break
        }
        let applied: Bool = {
            guard case .applied? = state.lastOutcome, case .packet = delivery else { return false }
            return true
        }()
        keepCache(afterPacket: applied, verifiedSession: applied && resource == .session)
    }

    private func keepCache(afterPacket: Bool, verifiedSession: Bool) {
        if let block = state.block {
            switch block {
            case .revoked:
                quarantineCache(.revoked)
                finish(.revoked)
            case .identityMismatch:
                // Quarantine: nothing this enrollment saw may be shown again.
                quarantineCache(.identityMismatch)
                finish(.identityMismatch)
            case .versionMismatch:
                finish(.versionMismatch)
            }
            return
        }
        if state.pendingPolicyRevision != nil {
            // A new policy was seen: what the old one allowed is gone from memory, and from disk.
            if fence?.purged != true { quarantineCache(.policyChanged) }
            return
        }
        if case .read(let failure)? = state.lastFailure, failure.code == .denied {
            if fence?.purged != true { quarantineCache(.denied) }
            return
        }
        if verifiedSession { liftFence() }
        // Not saved on the read that restored it: the summaries keep the age they were cached at.
        let restored = verifiedSession && restoreHeldCache()
        guard fence == nil, afterPacket, !restored, let snapshot = state.cacheSnapshot() else { return }
        try? cache.save(snapshot, savedAt: clock.wall(), maxBytes: state.policy.maxBytes)
    }

    /// The live session just verified the enrollment and policy: show the cache held back at
    /// launch, if it is still young enough, under the policy the session named, and nothing
    /// live has replaced it. Refused, it is purged. Returns whether it was restored.
    private func restoreHeldCache() -> Bool {
        guard let held = heldCache else { return false }
        heldCache = nil
        guard fence == nil, state.runs == nil, state.attention == nil else { return false }
        guard state.restore(held.summaries, ageSeconds: held.age(now: clock.wall())) else {
            // A new policy, or too old by now: not kept.
            try? cache.purge()
            return false
        }
        return true
    }

    /// Fence, then purge (`SummaryCacheStore.quarantine`). A purge that fails leaves the fence up
    /// in this driver and the marker on disk for the next launch.
    private func quarantineCache(_ reason: CacheQuarantine.Reason) {
        heldCache = nil
        fence = CacheFence(purged: cache.quarantine(reason, at: clock.wall()))
    }

    /// A session packet was applied with no block and no pending policy: the enrollment and
    /// policy are verified live. Finish the purge if it never completed, then clear the marker.
    /// If either fails the fence stays: nothing is saved, and the next launch restores nothing.
    private func liftFence() {
        guard var current = fence else { return }
        if !current.purged { current.purged = (try? cache.purge()) != nil }
        fence = current
        guard current.purged, (try? cache.clearQuarantine()) != nil else { return }
        fence = nil
    }

    private func scheduleRetry(longer: Bool) {
        guard retryTask == nil else { return }
        let base = state.policy.retryDelay(attempt: readAttempts)
        // A rate limit asks for a pause: wait at least the longest step.
        let delay = longer ? max(base, state.policy.retryBackoffSeconds.last ?? base) : base
        readAttempts += 1
        let sleep = clock.sleep
        retryTask = Task { [weak self] in
            await sleep(delay)
            await self?.retryDue()
        }
    }

    private func retryDue() async {
        retryTask = nil
        guard !Task.isCancelled, terminal == nil else { return }
        waiting.removeAll()
        await pump()
    }

    private func finish(_ outcome: SessionTerminal) {
        guard terminal == nil else { return }
        terminal = outcome
        closeSocket(phase: .idle)
        retryTask?.cancel()
        retryTask = nil
        publish()
        onTerminal(outcome)
    }

    // MARK: - Socket

    /// Open the socket and ask for the watch, when a socket can be made and none is open. Returns
    /// whether reads now wait for the watch to be attached.
    private func openSocket() -> Bool {
        guard let sockets, terminal == nil, socketTask == nil else { return socketPhase == .connecting }
        guard socketPhase == .idle || socketPhase == .offline else { return false }
        socketPhase = .connecting
        socketGeneration += 1
        let generation = socketGeneration
        let origin = rpc.origin
        let bearer = enrollment.token
        socketTask = Task { [weak self] in
            do {
                let connection = try await sockets.connect(origin: origin, bearer: bearer)
                await self?.socketOpened(connection, generation: generation)
            } catch let closed as SocketClosed {
                await self?.socketEnded(code: closed.code, generation: generation)
            } catch {
                await self?.socketEnded(code: nil, generation: generation)
            }
        }
        return true
    }

    private func socketOpened(_ connection: any SocketConnection, generation: Int) async {
        guard generation == socketGeneration, terminal == nil else {
            connection.close()
            return
        }
        socket = connection
        let id = "watch-" + UUID().uuidString.lowercased()
        watchId = id
        let request = JSONText.bytes(
            .members([("kind", .string("request")), ("id", .string(id)), ("method", .string("mobile.watch")), ("params", .object([]))]))
        do {
            try await connection.send(request)
            while true {
                let frame = try await connection.receive()
                guard generation == socketGeneration else { return }
                await handleFrame(frame)
            }
        } catch let closed as SocketClosed {
            await socketEnded(code: closed.code, generation: generation)
        } catch {
            await socketEnded(code: nil, generation: generation)
        }
    }

    func handleFrame(_ frame: [UInt8]) async {
        guard case .success(let envelope) = MobileWire.decodeEnvelope(frame) else {
            // A frame this build cannot read may have been an invalidation: reread everything.
            apply(.invalidationRefused)
            await pump()
            return
        }
        switch envelope[member: "kind"]?.stringValue {
        case "response"?:
            guard let watchId, envelope[member: "id"] == .string(watchId) else { return }
            self.watchId = nil
            if envelope[member: "ok"]?.boolValue == true {
                socketPhase = .live
                socketAttempts = 0
                // Watch, then snapshot: everything read before the feed was attached is reread.
                apply(.foreground)
                suppressed.removeAll()
            } else {
                // No feed for this session (an older daemon, or no `watch` capability). Reads
                // still work; a refused credential shows up on the next read.
                socketPhase = .unsupported
                closeSocket(phase: .unsupported)
            }
            await pump()
        case "notification"?:
            guard envelope[member: "method"]?.stringValue == MobileContract.invalidatedMethod else { return }
            switch MobileWire.parseInvalidated(envelope[member: "params"] ?? .null) {
            case .success(let params): apply(.invalidated(params))
            case .failure: apply(.invalidationRefused)
            }
            await pump()
        default:
            return
        }
    }

    private func socketEnded(code: Int?, generation: Int) async {
        guard generation == socketGeneration else { return }
        socket = nil
        socketTask = nil
        watchId = nil
        guard terminal == nil else { return }
        let wasConnecting = socketPhase == .connecting
        switch SocketCloseMeaning(code: code) {
        case .credentialInvalid:
            // Revoked, expired or rotated: the next read says which. A renewed credential
            // reopens the socket through replaceCredential.
            socketPhase = .offline
            apply(.foreground)
            await pump()
            if terminal == nil { scheduleReconnect() }
        case .forbidden:
            socketPhase = .parked
            apply(.foreground)
            await pump()
        case .superseded:
            socketPhase = .parked
            publish()
        case .ended:
            socketPhase = .offline
            if wasConnecting {
                // Never attached: read what can be read, and try the feed again later.
                await pump()
            }
            scheduleReconnect()
            publish()
        }
    }

    private func scheduleReconnect() {
        guard reconnectTask == nil, terminal == nil, sockets != nil else { return }
        let delay = state.policy.retryDelay(attempt: socketAttempts)
        socketAttempts += 1
        let sleep = clock.sleep
        reconnectTask = Task { [weak self] in
            await sleep(delay)
            await self?.reconnectDue()
        }
    }

    private func reconnectDue() {
        reconnectTask = nil
        guard terminal == nil, socketPhase == .offline else { return }
        _ = openSocket()
        publish()
    }

    private func closeSocket(phase: SocketPhase) {
        socketGeneration += 1
        socket?.close()
        socket = nil
        socketTask?.cancel()
        socketTask = nil
        reconnectTask?.cancel()
        reconnectTask = nil
        watchId = nil
        socketPhase = phase
    }

    // MARK: - State

    private func advanceClock() {
        let now = clock.monotonic()
        if now > lastMonotonic { state.apply(.advance(seconds: now - lastMonotonic)) }
        lastMonotonic = max(lastMonotonic, now)
    }

    private func apply(_ event: SessionEvent) {
        advanceClock()
        state.apply(event)
    }

    /// The connection as the screens show it, from the socket and the reads.
    func connectionStatus() -> ConnectionStatus {
        let held = state.session != nil || state.runs != nil || state.attention != nil
        let stale = [SessionCollection.session, .runs, .attention].contains { state.freshness(of: $0) == .stale }
        let freshness: Freshness = !held ? .none : (stale ? .stale : .fresh)
        if state.block == .versionMismatch {
            return ConnectionStatus(state: .mismatch, freshness: freshness, lastSuccessAt: lastSuccessAsOf, reason: .protocol)
        }
        let offline: Bool = {
            guard case .read(let failure)? = state.lastFailure else { return false }
            return failure.code == .unavailable && failure.retryable
        }()
        let (connection, reason): (ConnectionState, ConnectionReason)
        switch socketPhase {
        case .live: (connection, reason) = offline ? (.disconnected, .offline) : (.live, .none)
        case .connecting: (connection, reason) = (.reconnecting, .recovering)
        case .offline: (connection, reason) = (.disconnected, .offline)
        case .parked: (connection, reason) = (.disconnected, .unavailable)
        case .idle, .unsupported:
            if offline {
                (connection, reason) = (.disconnected, .offline)
            } else if lastSuccessAsOf == nil {
                (connection, reason) = (.reconnecting, .recovering)
            } else {
                (connection, reason) = (.live, .none)
            }
        }
        return ConnectionStatus(state: connection, freshness: freshness, lastSuccessAt: lastSuccessAsOf, reason: reason)
    }

    private func publish() {
        var status = connectionStatus()
        if state.connection?.state != status.state || state.connection?.reason != status.reason {
            state.apply(.connection(status))
            // Freshness reads the connection: compute it again under the new one.
            status = connectionStatus()
            state.apply(.connection(status))
        }
        onUpdate(view(connection: status))
    }

    public func view() -> SessionView {
        view(connection: connectionStatus())
    }

    private func view(connection: ConnectionStatus) -> SessionView {
        let fallback = MobileContext(
            workspaceId: enrollment.workspaceId, instanceId: state.instanceId ?? "", principalId: enrollment.principalId,
            enrollmentId: enrollment.enrollmentId, policyRevision: state.policyRevision ?? "")
        return SessionView(
            state: state,
            session: state.session.map { packets.session.rebuilt(.session, $0, fallback) },
            runs: state.runs.map { packets.runs.rebuilt(.runs, $0, fallback) },
            attention: state.attention.map { packets.attention.rebuilt(.attention, $0, fallback) },
            artifact: state.artifact.map { packets.artifact.rebuilt(.artifact, $0, fallback) },
            connection: connection)
    }
}

/// The cache is fenced: `purged` is whether the purge since the quarantine was confirmed.
struct CacheFence: Sendable, Hashable {
    var purged: Bool
}

/// The envelopes of the last packet of each kind, so held data can be shown as a packet again.
struct HeldPackets: Sendable {
    var session: Envelope?
    var runs: Envelope?
    var attention: Envelope?
    var artifact: Envelope?

    struct Envelope: Sendable, Hashable {
        var schema: MobileVersion
        var context: MobileContext
        var revision: String
    }

    mutating func hold(_ packet: AnyMobilePacket) {
        switch packet {
        case .session(let p): session = Envelope(schema: p.schema, context: p.context, revision: p.revision)
        case .runs(let p): runs = Envelope(schema: p.schema, context: p.context, revision: p.revision)
        case .attention(let p): attention = Envelope(schema: p.schema, context: p.context, revision: p.revision)
        case .artifact(let p): artifact = Envelope(schema: p.schema, context: p.context, revision: p.revision)
        }
    }
}

extension Optional where Wrapped == HeldPackets.Envelope {
    /// The held value in its last envelope, or, for data restored from the cache, in an envelope
    /// naming the enrollment it was cached under.
    func rebuilt<Payload>(_ kind: MobilePacketKind, _ held: Held<Payload>, _ fallback: MobileContext) -> MobilePacket<Payload> {
        let envelope = self ?? HeldPackets.Envelope(
            schema: MobileVersion(major: MobileContract.schemaMajor, minor: 0), context: fallback, revision: "cached")
        return MobilePacket(
            schema: envelope.schema, kind: kind, context: envelope.context, asOf: held.asOf, revision: envelope.revision,
            data: held.value)
    }
}
