// Pairing from the phone's side (docs/daemon-security.md, "Pairing"; devices.ts):
//
// 1. A scanned payload names the pairing, its workspace, the one https origin and a pairing token.
// 2. The phone makes a new device key and calls `devices.pairClaim` with the pairing token, its
//    public key and a signature over `orrery-pairing-v1 / pairingId / workspaceId / endpoint`.
// 3. Both screens show six digits from SHA-256(key | pairingId); the owner confirms on the desktop.
// 4. The phone polls `devices.pairStatus`. Once confirmed it gets a nonce, signs
//    `orrery-pairing-delivery-v1 / pairingId / enrollmentId / workspaceId / nonce` and calls
//    `devices.pairStatus` with that proof, which delivers the device credential once.
// 5. The credential goes to the Keychain with the pinned origin. The pairing token is dropped.
//
// Commands (#476): the phone also makes a confirmation key, a second P-256 key with user-presence
// access control, and registers it as `confirmKey` in the claim. The claim's proof covers it (a
// fifth line), so the device key vouches for it. A phone that cannot make one still pairs, as a
// reader only, and the stored enrollment says it has none.
//
// A claim is never sent twice blindly: a second claim voids the pairing, so a claim whose answer
// was lost is followed by a status poll, and the phone claims again only if the pairing is
// still `open`.

import Foundation
import OrreryTransport
import OrreryVault
import OrreryWire

/// What the phone tells the daemon about itself in its claim.
public struct DeviceDescription: Sendable, Hashable {
    /// The inventory label until the owner renames it: 1 to 100 characters after trimming.
    public var name: String
    /// `^[a-z][a-z0-9-]{0,31}$`.
    public var platform: String
    /// `^[A-Za-z0-9][A-Za-z0-9.+_-]{0,63}$`.
    public var appVersion: String

    public init(name: String, platform: String = "ios", appVersion: String) {
        let trimmed = name.trimmingCharacters(in: .whitespacesAndNewlines)
        self.name = trimmed.isEmpty ? "iPhone" : String(trimmed.prefix(100))
        self.platform = platform
        self.appVersion = appVersion
    }
}

/// Where a pairing is.
public enum PairingPhase: Sendable, Hashable {
    case claiming
    /// Claimed: show this code and wait for the owner to confirm it on the desktop.
    case awaitingConfirmation(code: String)
    /// Confirmed: proving the key and collecting the credential.
    case delivering
    case paired(StoredEnrollment)
    case failed(PairingFailure)
}

/// Why pairing stopped. The daemon tells a phone only that a pairing was refused; the reason is
/// in the desktop's audit log.
public enum PairingFailure: Error, Sendable, Hashable {
    /// The pairing's ten minutes ran out.
    case expired
    /// The daemon refused the pairing: voided, already claimed, or the token is no longer valid.
    case refused
    /// The daemon could not be reached.
    case offline
    /// An answer that does not fit the pairing (another pairing, enrollment or workspace).
    case mismatch
    /// The device key or the Keychain could not be used.
    case vault(VaultError)

    public var message: String {
        switch self {
        case .expired: "The pairing expired before it finished. Start pairing again on your desktop."
        case .refused: "The desktop refused this pairing. Start pairing again on your desktop."
        case .offline: "Orrery could not be reached. Check that this phone is on your tailnet, then try again."
        case .mismatch: "The answer did not match this pairing, so nothing was kept. Start pairing again."
        case .vault(.passcodeRequired): "Set a passcode on this phone. Orrery keeps its credential only on a phone with a passcode."
        case .vault: "This phone could not store the credential securely. Try again."
        }
    }
}

public actor PairingFlow {
    private let payload: PairingPayload
    private let rpc: RPCClient
    private let keys: any DeviceKeyStore
    private let confirmKeys: (any DeviceKeyStore)?
    private let vault: any CredentialVault
    private let device: DeviceDescription
    private let clock: TransportClock
    private let pollSeconds: Double

    public init(
        payload: PairingPayload, http: any HTTPExchanging, keys: any DeviceKeyStore, vault: any CredentialVault,
        device: DeviceDescription, clock: TransportClock = .system, pollSeconds: Double = 2,
        confirmKeys: (any DeviceKeyStore)? = nil,
        makeId: @escaping @Sendable () -> String = { UUID().uuidString.lowercased() }
    ) {
        self.confirmKeys = confirmKeys
        self.payload = payload
        self.rpc = RPCClient(origin: payload.endpoint, http: http, makeId: makeId)
        self.keys = keys
        self.vault = vault
        self.device = device
        self.clock = clock
        self.pollSeconds = pollSeconds
    }

    /// Run the pairing to its end, reporting each phase. Cancelling the task stops it; nothing is
    /// kept from a pairing that did not finish.
    public func run(onPhase: @escaping @Sendable (PairingPhase) -> Void = { _ in }) async -> PairingPhase {
        let outcome = await pair(onPhase)
        if case .failed = outcome {
            try? keys.delete()
            try? confirmKeys?.delete()
        }
        onPhase(outcome)
        return outcome
    }

    private func pair(_ onPhase: @Sendable (PairingPhase) -> Void) async -> PairingPhase {
        guard !expired else { return .failed(.expired) }
        onPhase(.claiming)
        let key: any DeviceKey
        do {
            key = try keys.create()
        } catch let error as VaultError {
            return .failed(.vault(error))
        } catch {
            return .failed(.vault(.secureEnclaveUnavailable))
        }
        let spki = key.publicKeyDER
        // The confirmation key, when this phone can make one. Without it the phone pairs as a
        // reader, and its owner cannot allow commands for it until it pairs again.
        var confirmKey: [UInt8]?
        if let confirmKeys {
            try? confirmKeys.delete()
            if let made = try? confirmKeys.create(), made.publicKeyDER != spki { confirmKey = made.publicKeyDER }
            if confirmKey == nil { try? confirmKeys.delete() }
        }
        self.confirmKey = confirmKey
        if let failure = await claim(key: key, spki: spki, confirmKey: confirmKey) { return .failed(failure) }
        onPhase(.awaitingConfirmation(code: PairingCode.derive(deviceKey: spki, pairingId: payload.pairingId)))

        var offlineStreak = 0
        while true {
            if Task.isCancelled { return .failed(.refused) }
            if expired { return .failed(.expired) }
            switch await status(proof: nil) {
            case .failure(.offline):
                offlineStreak += 1
                if offlineStreak > 5 { return .failed(.offline) }
            case .failure(let failure):
                return .failed(failure)
            case .success(.waiting):
                offlineStreak = 0
            case .success(.open):
                // The claim's answer said claimed; an open pairing now means it was voided and
                // reopened, which a daemon does not do. Stop rather than claim twice.
                return .failed(.refused)
            case .success(.paired):
                // A credential without a proof is not one the phone asked for.
                return .failed(.mismatch)
            case .success(.confirmed(let enrollmentId, let nonce)):
                onPhase(.delivering)
                return await deliver(key: key, enrollmentId: enrollmentId, nonce: nonce)
            }
            await clock.sleep(pollSeconds)
        }
    }

    private var expired: Bool { clock.wall() >= payload.expiresAtSeconds }

    /// The confirmation key this pairing registered, if any.
    private var confirmKey: [UInt8]?

    /// `devices.pairClaim`, and if its answer is lost, a poll to learn whether it landed.
    private func claim(key: any DeviceKey, spki: [UInt8], confirmKey: [UInt8]?) async -> PairingFailure? {
        let confirmText = confirmKey.map { Data($0).base64EncodedString() }
        guard
            let message = ProofMessage.claim(
                pairingId: payload.pairingId, workspaceId: payload.workspaceId, endpoint: payload.endpoint.value,
                confirmKey: confirmText)
        else { return .mismatch }
        let proof: [UInt8]
        do {
            proof = try key.signature(for: message)
        } catch {
            return .vault(.secureEnclaveUnavailable)
        }
        var members = [
            JSONMember("pairingId", .string(payload.pairingId)),
            JSONMember("workspaceId", .string(payload.workspaceId)),
            JSONMember("deviceKey", .string(Data(spki).base64EncodedString())),
            JSONMember("deviceName", .string(device.name)),
            JSONMember("platform", .string(device.platform)),
            JSONMember("appVersion", .string(device.appVersion)),
            JSONMember("proof", .string(Data(proof).base64EncodedString())),
        ]
        if let confirmText { members.append(JSONMember("confirmKey", .string(confirmText))) }
        let params = JSONValue.object(members)
        for _ in 0..<3 {
            switch await rpc.call("devices.pairClaim", params: params, bearer: payload.pairingToken) {
            case .success(let result):
                guard result[member: "pairingId"] == .string(payload.pairingId),
                    result[member: "state"] == .string("claimed")
                else { return .mismatch }
                return nil
            case .failure(let failure) where failure == .offline || failure == .cancelled:
                // Did the claim land? Only a pairing still `open` may be claimed again.
                switch await settleLostClaim() {
                case .claimAgain: continue
                case .landed: return nil
                case .stop(let failure): return failure
                }
            case .failure(let failure):
                return Self.pairingFailure(failure)
            }
        }
        return .offline
    }

    private enum LostClaim {
        case claimAgain, landed
        case stop(PairingFailure)
    }

    private func settleLostClaim() async -> LostClaim {
        for _ in 0..<3 {
            await clock.sleep(pollSeconds)
            switch await status(proof: nil) {
            case .success(.open): return .claimAgain
            case .success(.waiting), .success(.confirmed): return .landed
            case .success(.paired): return .stop(.mismatch)
            case .failure(.offline): continue
            case .failure(let other): return .stop(other)
            }
        }
        return .stop(.offline)
    }

    private enum Status: Sendable, Hashable {
        case open
        case waiting
        case confirmed(enrollmentId: String, nonce: String)
        case paired(JSONValue)
    }

    /// `devices.pairStatus`, read to the answer's own rules.
    private func status(proof: [UInt8]?) async -> Result<Status, PairingFailure> {
        var members = [JSONMember("pairingId", .string(payload.pairingId))]
        if let proof { members.append(JSONMember("proof", .string(Data(proof).base64EncodedString()))) }
        switch await rpc.call("devices.pairStatus", params: .object(members), bearer: payload.pairingToken) {
        case .failure(let failure):
            return .failure(Self.pairingFailure(failure))
        case .success(let result):
            guard result[member: "pairingId"] == .string(payload.pairingId), case .string(let state)? = result[member: "state"]
            else { return .failure(.mismatch) }
            switch state {
            case "open": return .success(.open)
            case "claimed": return .success(.waiting)
            case "confirmed":
                guard case .string(let enrollmentId)? = result[member: "enrollmentId"], PairingIds.isId(enrollmentId),
                    case .string(let nonce)? = result[member: "challenge"]?[member: "nonce"], PairingIds.isNonce(nonce)
                else { return .failure(.mismatch) }
                return .success(.confirmed(enrollmentId: enrollmentId, nonce: nonce))
            case "paired":
                guard let credential = result[member: "credential"] else { return .failure(.mismatch) }
                return .success(.paired(credential))
            default:
                return .failure(.mismatch)
            }
        }
    }

    /// Sign the delivery message and collect the credential. A nonce is spent by the first proof
    /// that reaches the daemon, so a lost answer is followed by a fresh poll and a fresh proof.
    private func deliver(key: any DeviceKey, enrollmentId firstEnrollment: String, nonce firstNonce: String) async -> PairingPhase {
        var enrollmentId = firstEnrollment
        var nonce = firstNonce
        for _ in 0..<3 {
            if expired { return .failed(.expired) }
            guard
                let message = ProofMessage.delivery(
                    pairingId: payload.pairingId, enrollmentId: enrollmentId, workspaceId: payload.workspaceId, nonce: nonce)
            else { return .failed(.mismatch) }
            let proof: [UInt8]
            do {
                proof = try key.signature(for: message)
            } catch {
                return .failed(.vault(.secureEnclaveUnavailable))
            }
            switch await status(proof: proof) {
            case .success(.paired(let credential)):
                return store(credential, enrollmentId: enrollmentId)
            case .success(.confirmed(let next, let fresh)):
                enrollmentId = next
                nonce = fresh
            case .success:
                return .failed(.mismatch)
            case .failure(.offline):
                await clock.sleep(pollSeconds)
                switch await status(proof: nil) {
                case .success(.confirmed(let next, let fresh)):
                    enrollmentId = next
                    nonce = fresh
                case .failure(.offline): continue
                // Delivered while the answer was lost: the token is spent, the credential is not
                // recoverable, and the owner pairs again.
                case .failure(let failure): return .failed(failure)
                case .success: return .failed(.mismatch)
                }
            case .failure(let failure):
                return .failed(failure)
            }
        }
        return .failed(.offline)
    }

    private func store(_ credential: JSONValue, enrollmentId: String) -> PairingPhase {
        guard case .string(let token)? = credential[member: "token"], (1...200).contains(token.utf16.count),
            case .string(let credentialId)? = credential[member: "credentialId"], !credentialId.isEmpty,
            credential[member: "enrollmentId"] == .string(enrollmentId),
            credential[member: "workspaceId"] == .string(payload.workspaceId),
            case .string(let principalId)? = credential[member: "principalId"], !principalId.isEmpty,
            case .string(let policyRevision)? = credential[member: "policyRevision"], !policyRevision.isEmpty,
            case .string(let expiresAt)? = credential[member: "expiresAt"], ISOTime.seconds(expiresAt) != nil
        else { return .failed(.mismatch) }
        let enrollment = StoredEnrollment(
            origin: payload.endpoint.value, workspaceId: payload.workspaceId, principalId: principalId,
            enrollmentId: enrollmentId, credentialId: credentialId, token: token, policyRevision: policyRevision,
            expiresAt: expiresAt, receivedAt: clock.wall(), hasConfirmationKey: confirmKey != nil)
        do {
            try vault.save(enrollment)
        } catch let error as VaultError {
            return .failed(.vault(error))
        } catch {
            return .failed(.vault(.corrupt))
        }
        return .paired(enrollment)
    }

    static func pairingFailure(_ failure: TransportFailure) -> PairingFailure {
        switch failure {
        case .offline, .cancelled: .offline
        case .server(let code, _) where code == DaemonErrorCode.mobileRateLimited: .offline
        case .redirectRefused, .originMismatch, .malformedEnvelope, .refused, .tooLarge: .mismatch
        case .server, .http, .commandRefused: .refused
        }
    }
}
