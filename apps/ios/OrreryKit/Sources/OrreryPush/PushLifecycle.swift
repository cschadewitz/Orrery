// Push registration bound to the enrollment the app is using now. The app tells it when a session
// starts (`adopt`), when the credential is renewed (`renewed`), when the session ends (`ended`) and
// when a new pairing replaces the old one (`replace`). Each of those starts a new generation.
//
// A register answers after an await, by which time the pairing it was sent for may be gone. Its
// answer only counts if no generation started meanwhile: a late `.revoked` from the old pairing or
// the old credential must not end the session that replaced it. Retired enrollments are kept off
// the daemon by `PushRegistrar` (see there).

import OrreryVault

@MainActor
public final class PushLifecycle {
    public let registrar: PushRegistrar
    /// The enrollment registers are sent for, or nil between sessions.
    public private(set) var current: StoredEnrollment?
    private var generation: UInt64 = 0

    public init(registrar: PushRegistrar) {
        self.registrar = registrar
    }

    /// A session started with `enrollment`.
    public func adopt(_ enrollment: StoredEnrollment) {
        generation &+= 1
        current = enrollment
    }

    /// The current enrollment's credential was renewed. Answers sent with the old credential no
    /// longer count.
    public func renewed(_ enrollment: StoredEnrollment) {
        guard let current, current.enrollmentId == enrollment.enrollmentId, current.workspaceId == enrollment.workspaceId,
            current.origin == enrollment.origin
        else { return }
        generation &+= 1
        self.current = enrollment
    }

    /// The session ended because the credential was revoked or expired: the daemon dropped the
    /// address itself, so it is only forgotten here, and the enrollment is retired.
    @discardableResult
    public func ended() -> Task<Void, Never> {
        let gone = current
        generation &+= 1
        current = nil
        let registrar = self.registrar
        return Task { await registrar.forget(gone) }
    }

    /// A new pairing replaces `previous` (or the current enrollment): unregister it while its
    /// credential still works. From here on, nothing registered for it counts or is sent.
    @discardableResult
    public func replace(_ previous: StoredEnrollment?) -> Task<Void, Never>? {
        let retiring = previous ?? current
        generation &+= 1
        current = nil
        guard let retiring else { return nil }
        let registrar = self.registrar
        return Task { await registrar.unregister(retiring) }
    }

    /// Register `address` for the current enrollment. `onRevoked` runs only when the credential
    /// was refused and the enrollment it was sent for is still the current one; an answer for an
    /// enrollment or credential that has since been replaced comes back as `.stale`.
    @discardableResult
    public func register(_ address: PushAddress, onRevoked: () -> Void) async -> PushRegistrationOutcome {
        guard let enrollment = current else { return .stale }
        let sentIn = generation
        let outcome = await registrar.register(address, for: enrollment)
        guard sentIn == generation else { return .stale }
        if outcome == .revoked { onRevoked() }
        return outcome
    }
}
