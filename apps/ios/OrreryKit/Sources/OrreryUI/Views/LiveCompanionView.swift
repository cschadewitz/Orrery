// The live app: Pairing until a credential is stored, then the session's screens. A session that
// ends with AUTH_INVALID or an expiry forgets the credential, the device key and the cache and
// comes back here. Foregrounding renews the credential past half its life and rereads everything;
// backgrounding closes the socket and drops artifact bodies. No background sockets, no polling.
//
// Attention alerts (#475): once paired, the app explains alerts and asks iOS for them, registers
// the device token with `mobile.pushRegister` (again on a new token and after renewal), and
// unregisters before a new pairing replaces this one. A tapped alert opens Attention after at
// most one `mobile.attention` read; its hint is never used. The app badge is the daemon's count.

#if canImport(SwiftUI)
import Foundation
import Observation
import OrreryPairing
import OrreryPush
import OrrerySession
import OrreryTransport
import OrreryVault
import OrreryWatch
import SwiftUI

/// What the live app needs from the platform. The app shell builds it from the Keychain, the
/// Secure Enclave and URLSession; previews can build it from the in-memory doubles.
public struct LiveDependencies: Sendable {
    public var vault: any CredentialVault
    public var keys: any DeviceKeyStore
    public var cache: any SummaryCacheStore
    public var http: any HTTPExchanging
    public var sockets: (any SocketConnecting)?
    public var device: DeviceDescription
    public var clock: TransportClock
    /// Attention alerts, or nil where there are none (previews).
    public var push: PushDependencies?
    /// The confirmation key (#476), made at pairing; nil pairs as a reader only.
    public var confirmKeys: (any DeviceKeyStore)?
    /// Where a confirmed command waits until it is seen settled; nil sends no commands.
    public var pendingCommands: (any PendingCommandStore)?
    /// A run's files (#2548), or nil where none are fetched.
    public var files: FileDependencies?

    public init(
        vault: any CredentialVault, keys: any DeviceKeyStore, cache: any SummaryCacheStore, http: any HTTPExchanging,
        sockets: (any SocketConnecting)?, device: DeviceDescription, clock: TransportClock = .system,
        push: PushDependencies? = nil, confirmKeys: (any DeviceKeyStore)? = nil,
        pendingCommands: (any PendingCommandStore)? = nil, files: FileDependencies? = nil
    ) {
        self.files = files
        self.confirmKeys = confirmKeys
        self.pendingCommands = pendingCommands
        self.vault = vault
        self.keys = keys
        self.cache = cache
        self.http = http
        self.sockets = sockets
        self.device = device
        self.clock = clock
        self.push = push
    }
}

/// What a run's files need from the platform (#2548).
public struct FileDependencies: Sendable {
    public var cache: FileCache
    /// Takes replies of ``FileFetcher/replyBytes`` and stops when the screen goes away.
    public var http: any HTTPExchanging
    public var cost: any NetworkCostSource

    public init(cache: FileCache, http: any HTTPExchanging, cost: any NetworkCostSource) {
        self.cache = cache
        self.http = http
        self.cost = cost
    }
}

/// What alerts need from the platform and the build.
public struct PushDependencies: Sendable {
    public var platform: any AlertPlatform
    public var store: any PushStateStore
    /// From the signed `aps-environment` (PushEnvironment.resolve); nil registers nothing.
    public var environment: PushEnvironment?
    /// The bundle id.
    public var topic: String

    public init(platform: any AlertPlatform, store: any PushStateStore, environment: PushEnvironment?, topic: String) {
        self.platform = platform
        self.store = store
        self.environment = environment
        self.topic = topic
    }
}

@MainActor
@Observable
public final class LiveCompanionModel {
    public enum Screen: Equatable {
        case pairing(PairingStep)
        case session(CompanionSnapshot)
    }

    public private(set) var screen: Screen = .pairing(.start(nil))
    /// iOS's alert authorization, for the Connection screen.
    public private(set) var alerts: AlertAuthorization = .undecided
    /// The explanation before iOS's prompt is showing.
    public private(set) var explainingAlerts = false
    /// Bumped by each tapped alert: the root opens Attention.
    public private(set) var attentionRequests = 0
    /// Answering and cancelling for the session in use (#476).
    public private(set) var commands: CommandController?
    private var runner: CommandRunner?
    /// The files of the session in use (#2548).
    public private(set) var files: FileAccess?
    private var fetcher: FileFetcher?

    private let dependencies: LiveDependencies
    private let lifecycle: CompanionLifecycle
    private var driver: SessionDriver?
    private var pairing: Task<Void, Never>?
    /// Push registration fenced to the enrollment in use now; nil without alerts.
    private let pushLifecycle: PushLifecycle?
    private var pushAddress: PushAddress?
    private var badge: Int?
    /// Whether the app decided between Pairing and a session. A launch the Watch caused has not.
    private var launched = false
    /// The session's own start (watch, commands, renewal, alerts) ran, not only a read for the Watch.
    private var started = false
    private var watchFeed = WatchFeed()
    /// Sends a summary to the Watch (App/WatchBridge.swift); nil without one.
    @ObservationIgnored public var onWatchSummary: (@MainActor (WatchSummary) -> Void)?

    public init(dependencies: LiveDependencies) {
        self.dependencies = dependencies
        self.lifecycle = CompanionLifecycle(
            vault: dependencies.vault, keys: dependencies.keys, cache: dependencies.cache,
            confirmKeys: dependencies.confirmKeys, pendingCommands: dependencies.pendingCommands,
            files: dependencies.files?.cache)
        let clock = dependencies.clock
        self.pushLifecycle = dependencies.push.map {
            PushLifecycle(registrar: PushRegistrar(http: dependencies.http, store: $0.store, wall: { clock.wall() }))
        }
    }

    /// Every change of screen goes through here, so the Watch never keeps what the phone gave up.
    private func present(_ next: Screen) {
        screen = next
        let summary: WatchSummary? =
            switch next {
            case .pairing: watchFeed.unpaired()
            case .session(let snapshot): watchFeed.summary(snapshot, now: dependencies.clock.wall())
            }
        if let summary { onWatchSummary?(summary) }
    }

    public func launch() {
        if driver != nil {
            // A read for the Watch opened the session already: start the rest of it now.
            launched = true
            if !started { beginSession() }
            return
        }
        switch lifecycle.phase(now: dependencies.clock.wall()) {
        case .needsPairing(let reason): present(.pairing(.start(reason)))
        case .paired(let enrollment): startSession(enrollment)
        case .locked: return
        }
        launched = true
    }

    /// One read for the Watch, also when iOS started or woke the app in the background for it
    /// (#2480). It opens no socket, renews nothing and touches no command. While the phone is
    /// locked a fresh process cannot open the credential, and the pairing is left as it is.
    public func readForWatch() async -> WatchReply {
        if driver == nil {
            guard !launched else { return WatchReply(outcome: .read, summary: watchFeed.unpaired()) }
            switch lifecycle.phase(now: dependencies.clock.wall()) {
            case .locked: return WatchReply(outcome: .locked, summary: nil)
            case .needsPairing(let reason):
                launched = true
                present(.pairing(.start(reason)))
                return WatchReply(outcome: .read, summary: watchFeed.unpaired())
            case .paired(let enrollment): openSession(enrollment)
            }
        }
        guard let driver else { return WatchReply(outcome: .read, summary: watchFeed.unpaired()) }
        let view = await driver.readOnce()
        // Ended or replaced by a new pairing while it read: that session's rows are not sent.
        guard self.driver === driver else { return WatchReply(outcome: .read, summary: watchFeed.unpaired()) }
        return watchFeed.reply(CompanionSnapshot(view: view), now: dependencies.clock.wall())
    }

    // MARK: Pairing

    public func submit(_ text: String) {
        switch PairingPayload.parse(text, now: dependencies.clock.wall()) {
        case .failure(let error):
            present(.pairing(.scan(notice: error.message)))
        case .success(let payload):
            pairing?.cancel()
            // A new pairing replaces this one: take its push address off the daemon first, with
            // the credential that is about to be forgotten. The registrar waits for any register
            // still on the wire for it and sends none after; late answers for it no longer count.
            pushLifecycle?.replace(try? dependencies.vault.load())
            driver = nil
            endCommands()
            endFiles()
            lifecycle.forget()
            let flow = PairingFlow(
                payload: payload, http: dependencies.http, keys: dependencies.keys, vault: dependencies.vault,
                device: dependencies.device, clock: dependencies.clock, confirmKeys: dependencies.confirmKeys)
            present(.pairing(.working("Contacting Orrery on your desktop.")))
            pairing = Task { [weak self] in
                let outcome = await flow.run { phase in
                    Task { @MainActor in self?.show(phase) }
                }
                await MainActor.run { self?.finishPairing(outcome) }
            }
        }
    }

    public func restartPairing() {
        pairing?.cancel()
        pairing = nil
        present(.pairing(.start(nil)))
    }

    private func show(_ phase: PairingPhase) {
        guard case .pairing = screen, pairing != nil else { return }
        if case .paired = phase { return }
        present(.pairing(PairingStep(phase)))
    }

    private func finishPairing(_ outcome: PairingPhase) {
        pairing = nil
        if case .paired(let enrollment) = outcome {
            startSession(enrollment)
        } else {
            present(.pairing(PairingStep(outcome)))
        }
    }

    // MARK: Session

    private func startSession(_ enrollment: StoredEnrollment) {
        openSession(enrollment)
        beginSession()
    }

    /// Make the session's driver, reading nothing yet.
    private func openSession(_ enrollment: StoredEnrollment) {
        let onUpdate: @Sendable (SessionView) -> Void = { [weak self] view in
            let snapshot = CompanionSnapshot(view: view)
            Task { @MainActor in self?.showSession(snapshot) }
        }
        let onTerminal: @Sendable (SessionTerminal) -> Void = { [weak self] terminal in
            Task { @MainActor in self?.sessionEnded(terminal) }
        }
        guard
            let driver = try? SessionDriver(
                enrollment: enrollment, http: dependencies.http, sockets: dependencies.sockets, cache: dependencies.cache,
                clock: dependencies.clock, onUpdate: onUpdate, onTerminal: onTerminal)
        else {
            lifecycle.forget()
            present(.pairing(.start(.unreadable)))
            return
        }
        self.driver = driver
        started = false
        startCommands(enrollment)
        startFiles(enrollment)
        pushLifecycle?.adopt(enrollment)
        present(.session(CompanionSnapshot()))
    }

    private func beginSession() {
        guard let driver else { return }
        started = true
        Task {
            await driver.start()
            await self.commands?.resumePending()
            await self.renewIfDue()
            await self.prepareAlerts()
        }
    }

    /// The command flow for this enrollment, when the app can keep a pending command.
    private func startCommands(_ enrollment: StoredEnrollment) {
        endCommands()
        guard let confirmKeys = dependencies.confirmKeys, let store = dependencies.pendingCommands,
            let runner = try? CommandRunner(
                enrollment: enrollment, http: dependencies.http, confirmKeys: confirmKeys, store: store,
                clock: dependencies.clock)
        else { return }
        self.runner = runner
        let host = URL(string: enrollment.origin)?.host ?? enrollment.origin
        commands = CommandController(
            service: runner, hasConfirmationKey: enrollment.hasConfirmationKey == true, host: host, synthetic: false,
            onSettled: { [weak self] in self?.retry() })
    }

    private func endCommands() {
        commands?.sheet = nil
        commands = nil
        runner = nil
    }

    /// Fetching for this enrollment, into a cache opened for it alone. Without the cache there are
    /// no previews, only names.
    private func startFiles(_ enrollment: StoredEnrollment) {
        endFiles()
        guard let needs = dependencies.files, (try? needs.cache.open(enrollmentId: enrollment.enrollmentId)) != nil,
            let fetcher = try? FileFetcher(
                enrollment: enrollment, http: needs.http, cache: needs.cache, cost: needs.cost, clock: dependencies.clock)
        else { return }
        self.fetcher = fetcher
        files = FileAccess(service: fetcher, onRevoked: { [weak self] in self?.retry() })
    }

    private func endFiles() {
        files = nil
        fetcher = nil
    }

    private func showSession(_ snapshot: CompanionSnapshot) {
        guard driver != nil else { return }
        present(.session(snapshot))
        // The owner took back the right to a run's files: remove the ones this phone has.
        if snapshot.session != nil, FileRights.of(snapshot.session?.data) != .contents { try? dependencies.files?.cache.clear() }
        if let count = AlertsModel.badge(snapshot), count != badge {
            badge = count
            setBadge(count)
        }
    }

    private func sessionEnded(_ terminal: SessionTerminal) {
        guard let phase = lifecycle.phase(after: terminal) else { return }
        driver = nil
        launched = true
        endCommands()
        endFiles()
        if case .needsPairing(let reason) = phase {
            present(.pairing(.start(reason)))
            explainingAlerts = false
            // Revoking deleted the address on the daemon; an expired credential can call nothing.
            pushLifecycle?.ended()
            badge = 0
            setBadge(0)
        }
    }

    // MARK: Alerts

    private func prepareAlerts() async {
        guard let push = dependencies.push, driver != nil else { return }
        alerts = await push.platform.authorization()
        switch AlertsStep.next(alerts, askedBefore: push.store.load().askedForAlerts) {
        case .explain: explainingAlerts = true
        case .register: await push.platform.registerForRemoteNotifications()
        case .nothing: break
        }
    }

    /// The explanation's Allow button: now iOS asks.
    public func allowAlerts() {
        guard let push = dependencies.push else { return }
        explainingAlerts = false
        markAsked(push.store)
        Task {
            alerts = await push.platform.requestAuthorization()
            if AlertsStep.next(alerts, askedBefore: true) == .register {
                await push.platform.registerForRemoteNotifications()
            }
        }
    }

    public func declineAlerts() {
        guard let push = dependencies.push else { return }
        explainingAlerts = false
        markAsked(push.store)
    }

    private func markAsked(_ store: any PushStateStore) {
        var state = store.load()
        state.askedForAlerts = true
        store.save(state)
    }

    /// iOS handed over a device token (the app delegate's `didRegisterForRemoteNotifications`).
    public func pushTokenArrived(_ token: [UInt8]) {
        guard let push = dependencies.push, let environment = push.environment,
            let address = PushAddress(deviceToken: token, environment: environment, topic: push.topic)
        else { return }
        pushAddress = address
        Task { await registerPush() }
    }

    private func registerPush() async {
        guard let pushLifecycle, let address = pushAddress else { return }
        // A refusal ends the session only if it answers the enrollment and credential still in use.
        await pushLifecycle.register(address) { sessionEnded(.revoked) }
    }

    /// A tapped notification. Only the fixed attention template does anything.
    public func notificationTapped(_ tap: NotificationTap) {
        guard tap == .attention, let driver else { return }
        attentionRequests += 1
        Task { await driver.attentionAlertTapped() }
    }

    private func setBadge(_ count: Int) {
        guard let platform = dependencies.push?.platform else { return }
        Task { await platform.setBadge(count) }
    }

    public func retry() {
        guard let driver else { return }
        Task { await driver.retry() }
    }

    public func openArtifact(runId: String, artifactId: String) {
        guard let driver else { return }
        Task { await driver.openArtifact(runId: runId, artifactId: artifactId) }
    }

    public func openRun(_ runId: String) {
        guard let driver else { return }
        Task { await driver.openRun(runId) }
    }

    public func foreground() {
        // Launched in the background for the Watch, or while the phone was locked.
        guard launched, driver == nil || started else { return launch() }
        guard let driver else { return }
        Task {
            await self.renewIfDue()
            await driver.foreground()
            await self.commands?.resumePending()
        }
    }

    public func background() {
        guard let driver else { return }
        Task { await driver.background() }
    }

    /// Renew past half life. A refused renewal leaves the credential to work until it expires.
    private func renewIfDue() async {
        guard let driver else { return }
        let enrollment = await driver.enrollment
        guard RenewalSchedule.isDue(enrollment, now: dependencies.clock.wall()),
            let origin = PinnedOrigin(enrollment.origin)
        else { return }
        let renewer = CredentialRenewer(
            origin: origin, http: dependencies.http, keys: dependencies.keys, vault: dependencies.vault,
            clock: dependencies.clock)
        switch await renewer.renew(enrollment) {
        case .renewed(let next):
            await driver.replaceCredential(next)
            guard self.driver === driver else { return }
            await runner?.replaceCredential(next)
            await fetcher?.replaceCredential(next)
            pushLifecycle?.renewed(next)
            await registerPush()
        case .revoked:
            // Only for the session this renewal was for, not one a new pairing started since.
            guard self.driver === driver else { return }
            sessionEnded(.revoked)
        case .notRenewed: break
        }
    }
}

/// The live root: Pairing or the session's tabs.
public struct LiveCompanionView: View {
    @State private var model: LiveCompanionModel
    @Environment(\.scenePhase) private var scenePhase

    public init(model: LiveCompanionModel) {
        _model = State(initialValue: model)
    }

    public var body: some View {
        Group {
            switch model.screen {
            case .pairing(let step):
                PairingScreen(step: step, onCode: { model.submit($0) }, onRestart: { model.restartPairing() })
            case .session(let snapshot):
                CompanionRootView(
                    live: snapshot, onRetry: { model.retry() },
                    onOpenArtifact: { model.openArtifact(runId: $0, artifactId: $1) },
                    attentionRequests: model.attentionRequests,
                    alertsStatus: AlertsModel.status(model.alerts),
                    commands: model.commands, files: model.files, onOpenRun: { model.openRun($0) })
                .sheet(isPresented: Binding(get: { model.explainingAlerts }, set: { if !$0 { model.declineAlerts() } })) {
                    AlertsExplanationSheet(onAllow: { model.allowAlerts() }, onNotNow: { model.declineAlerts() })
                }
            }
        }
        // A launch in the background for the Watch shows nothing and must not start a session; the
        // first `.active` below launches then.
        .task { if scenePhase != .background { model.launch() } }
        .onChange(of: scenePhase) { _, phase in
            switch phase {
            case .active: model.foreground()
            case .background: model.background()
            default: break
            }
        }
    }
}
#endif
