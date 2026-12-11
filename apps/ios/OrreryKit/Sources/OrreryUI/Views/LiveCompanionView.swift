// The live app: Pairing until a credential is stored, then the session's screens. A session that
// ends with AUTH_INVALID or an expiry forgets the credential, the device key and the cache and
// comes back here. Foregrounding renews the credential past half its life and rereads everything;
// backgrounding closes the socket and drops artifact bodies. No background sockets, no polling.

#if canImport(SwiftUI)
import Foundation
import Observation
import OrreryPairing
import OrrerySession
import OrreryTransport
import OrreryVault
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

    public init(
        vault: any CredentialVault, keys: any DeviceKeyStore, cache: any SummaryCacheStore, http: any HTTPExchanging,
        sockets: (any SocketConnecting)?, device: DeviceDescription, clock: TransportClock = .system
    ) {
        self.vault = vault
        self.keys = keys
        self.cache = cache
        self.http = http
        self.sockets = sockets
        self.device = device
        self.clock = clock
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

    private let dependencies: LiveDependencies
    private let lifecycle: CompanionLifecycle
    private var driver: SessionDriver?
    private var pairing: Task<Void, Never>?

    public init(dependencies: LiveDependencies) {
        self.dependencies = dependencies
        self.lifecycle = CompanionLifecycle(vault: dependencies.vault, keys: dependencies.keys, cache: dependencies.cache)
    }

    public func launch() {
        switch lifecycle.phase(now: dependencies.clock.wall()) {
        case .needsPairing(let reason): screen = .pairing(.start(reason))
        case .paired(let enrollment): startSession(enrollment)
        }
    }

    // MARK: Pairing

    public func submit(_ text: String) {
        switch PairingPayload.parse(text, now: dependencies.clock.wall()) {
        case .failure(let error):
            screen = .pairing(.scan(notice: error.message))
        case .success(let payload):
            pairing?.cancel()
            lifecycle.forget()
            let flow = PairingFlow(
                payload: payload, http: dependencies.http, keys: dependencies.keys, vault: dependencies.vault,
                device: dependencies.device, clock: dependencies.clock)
            screen = .pairing(.working("Contacting Orrery on your desktop."))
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
        screen = .pairing(.start(nil))
    }

    private func show(_ phase: PairingPhase) {
        guard case .pairing = screen, pairing != nil else { return }
        if case .paired = phase { return }
        screen = .pairing(PairingStep(phase))
    }

    private func finishPairing(_ outcome: PairingPhase) {
        pairing = nil
        if case .paired(let enrollment) = outcome {
            startSession(enrollment)
        } else {
            screen = .pairing(PairingStep(outcome))
        }
    }

    // MARK: Session

    private func startSession(_ enrollment: StoredEnrollment) {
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
            screen = .pairing(.start(.unreadable))
            return
        }
        self.driver = driver
        screen = .session(CompanionSnapshot())
        Task {
            await driver.start()
            await self.renewIfDue()
        }
    }

    private func showSession(_ snapshot: CompanionSnapshot) {
        guard driver != nil else { return }
        screen = .session(snapshot)
    }

    private func sessionEnded(_ terminal: SessionTerminal) {
        guard let phase = lifecycle.phase(after: terminal) else { return }
        driver = nil
        if case .needsPairing(let reason) = phase { screen = .pairing(.start(reason)) }
    }

    public func retry() {
        guard let driver else { return }
        Task { await driver.retry() }
    }

    public func openArtifact(runId: String, artifactId: String) {
        guard let driver else { return }
        Task { await driver.openArtifact(runId: runId, artifactId: artifactId) }
    }

    public func foreground() {
        guard let driver else { return }
        Task {
            await self.renewIfDue()
            await driver.foreground()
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
        case .renewed(let next): await driver.replaceCredential(next)
        case .revoked: sessionEnded(.revoked)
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
                    onOpenArtifact: { model.openArtifact(runId: $0, artifactId: $1) })
            }
        }
        .task { model.launch() }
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
