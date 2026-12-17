// Renewal of the device credential (docs/daemon-security.md, "mobile.renew"): when the app is
// foregrounded past half the credential's life, ask for a challenge, sign
// `orrery-mobile-renew-v1 / enrollmentId / workspaceId / credentialId / nonce` with the enrolled
// device key, and store the rotated credential. A copied bearer without the key renews nothing.

import Foundation
import OrreryTransport
import OrreryVault
import OrreryWire

public enum RenewalSchedule {
    /// Whether the credential is past half its life: half way from when the phone received it
    /// to its expiry. An expiry that cannot be read is due at once.
    public static func isDue(_ enrollment: StoredEnrollment, now: Double) -> Bool {
        guard let expires = ISOTime.seconds(enrollment.expiresAt) else { return true }
        return now >= enrollment.receivedAt + (expires - enrollment.receivedAt) / 2
    }

    /// Whether the credential has expired. An expired credential cannot renew: pair again.
    public static func isExpired(_ enrollment: StoredEnrollment, now: Double) -> Bool {
        guard let expires = ISOTime.seconds(enrollment.expiresAt) else { return true }
        return now >= expires
    }
}

public enum RenewalOutcome: Sendable, Hashable {
    case renewed(StoredEnrollment)
    /// The credential is gone (`AUTH_INVALID`): clear it and pair again.
    case revoked
    /// Not renewed this time. The credential still works until it expires; try again at the next
    /// foreground.
    case notRenewed(retryable: Bool)
}

public struct CredentialRenewer: Sendable {
    private let rpc: RPCClient
    private let keys: any DeviceKeyStore
    private let vault: any CredentialVault
    private let clock: TransportClock

    public init(
        origin: PinnedOrigin, http: any HTTPExchanging, keys: any DeviceKeyStore, vault: any CredentialVault,
        clock: TransportClock = .system, makeId: @escaping @Sendable () -> String = { UUID().uuidString.lowercased() }
    ) {
        self.rpc = RPCClient(origin: origin, http: http, makeId: makeId)
        self.keys = keys
        self.vault = vault
        self.clock = clock
    }

    public func renew(_ enrollment: StoredEnrollment) async -> RenewalOutcome {
        guard enrollment.origin == rpc.origin.value else { return .notRenewed(retryable: false) }
        let challenge: JSONValue
        switch await rpc.call("mobile.renew", params: .object([]), bearer: enrollment.token) {
        case .success(let result): challenge = result
        case .failure(let failure): return Self.outcome(failure)
        }
        guard challenge[member: "state"] == .string("challenge"),
            challenge[member: "enrollmentId"] == .string(enrollment.enrollmentId),
            challenge[member: "credentialId"] == .string(enrollment.credentialId),
            case .string(let nonce)? = challenge[member: "challenge"]?[member: "nonce"], !nonce.isEmpty
        else { return .notRenewed(retryable: false) }
        guard let key = try? keys.load() else { return .notRenewed(retryable: false) }
        guard
            let message = ProofMessage.renewal(
                enrollmentId: enrollment.enrollmentId, workspaceId: enrollment.workspaceId,
                credentialId: enrollment.credentialId, nonce: nonce),
            let proof = try? key.signature(for: message)
        else { return .notRenewed(retryable: false) }
        let renewed: JSONValue
        switch await rpc.call(
            "mobile.renew", params: .object([JSONMember("proof", .string(Data(proof).base64EncodedString()))]),
            bearer: enrollment.token)
        {
        case .success(let result): renewed = result
        case .failure(let failure): return Self.outcome(failure)
        }
        let credential = renewed[member: "credential"]
        guard renewed[member: "state"] == .string("renewed"), let credential,
            case .string(let token)? = credential[member: "token"], !token.isEmpty,
            case .string(let credentialId)? = credential[member: "credentialId"], !credentialId.isEmpty,
            credential[member: "enrollmentId"] == .string(enrollment.enrollmentId),
            credential[member: "workspaceId"] == .string(enrollment.workspaceId),
            credential[member: "principalId"] == .string(enrollment.principalId),
            case .string(let policyRevision)? = credential[member: "policyRevision"], !policyRevision.isEmpty,
            case .string(let expiresAt)? = credential[member: "expiresAt"], ISOTime.seconds(expiresAt) != nil
        else { return .notRenewed(retryable: false) }
        var next = enrollment
        next.token = token
        next.credentialId = credentialId
        next.policyRevision = policyRevision
        next.expiresAt = expiresAt
        next.receivedAt = clock.wall()
        // The old credential is already revoked by the daemon: losing this write means pairing
        // again, so it is not retried with the old token.
        guard (try? vault.save(next)) != nil else { return .notRenewed(retryable: false) }
        return .renewed(next)
    }

    static func outcome(_ failure: TransportFailure) -> RenewalOutcome {
        if failure.isCredentialInvalid { return .revoked }
        return .notRenewed(retryable: failure.readFailure.retryable)
    }
}
