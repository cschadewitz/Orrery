// The pairing payload the desktop shows as a QR code (`PairingPayloadSchema` in
// packages/protocol/src/devices.ts): the payload's JSON text, scanned only by this app's own
// scanner or pasted by hand, and never a URL. Read with the strict reader and held to the same
// rules as the schema, plus the phone's own: an `https` endpoint and an expiry still ahead.

import Foundation
import OrreryTransport
import OrreryVault
import OrreryWire

public struct PairingPayload: Sendable, Hashable {
    public let endpoint: PinnedOrigin
    public let workspaceId: String
    public let pairingId: String
    /// A bearer credential for `devices.pairClaim` and `devices.pairStatus` only. Never logged,
    /// stored or shown.
    public let pairingToken: String
    public let expiresAt: String
    /// `expiresAt` in seconds since 1970.
    public let expiresAtSeconds: Double

    /// The longest text accepted: the schema's members at their limits fit well inside it.
    public static let maxBytes = 2048

    /// Read the scanned or pasted text. `now` is seconds since 1970.
    public static func parse(_ text: String, now: Double) -> Result<PairingPayload, PairingPayloadError> {
        let bytes = Array(text.trimmingCharacters(in: .whitespacesAndNewlines).utf8)
        guard bytes.count <= maxBytes else { return .failure(.notAPairingCode) }
        guard case .success(let value) = MobileWire.decodeJSON(bytes), case .object(let members) = value else {
            return .failure(.notAPairingCode)
        }
        let names = members.map(\.key)
        let known = ["v", "endpoint", "workspaceId", "pairingId", "pairingToken", "expiresAt"]
        // Strict, as the schema is: an unknown member is a payload this build does not read.
        guard Set(names) == Set(known), names.count == known.count else { return .failure(.notAPairingCode) }
        guard case .number(let version)? = value[member: "v"] else { return .failure(.notAPairingCode) }
        guard version == 1 else { return .failure(.unsupportedVersion) }
        guard case .string(let endpointText)? = value[member: "endpoint"],
            case .string(let workspaceId)? = value[member: "workspaceId"],
            case .string(let pairingId)? = value[member: "pairingId"],
            case .string(let pairingToken)? = value[member: "pairingToken"],
            case .string(let expiresAt)? = value[member: "expiresAt"]
        else { return .failure(.notAPairingCode) }
        guard let endpoint = PinnedOrigin(endpointText) else { return .failure(.endpointNotHTTPS) }
        guard (1...200).contains(workspaceId.utf16.count), PairingIds.isId(pairingId),
            (1...200).contains(pairingToken.utf16.count)
        else { return .failure(.notAPairingCode) }
        guard let expires = ISOTime.seconds(expiresAt) else { return .failure(.notAPairingCode) }
        guard now < expires else { return .failure(.expired) }
        return .success(
            PairingPayload(
                endpoint: endpoint, workspaceId: workspaceId, pairingId: pairingId, pairingToken: pairingToken,
                expiresAt: expiresAt, expiresAtSeconds: expires))
    }
}

extension PairingPayload: CustomStringConvertible, CustomDebugStringConvertible {
    /// Never the token.
    public var description: String {
        "PairingPayload(endpoint: \(endpoint), pairingId: \(pairingId), pairingToken: <redacted>)"
    }

    public var debugDescription: String { description }
}

/// Why a scanned or pasted text is not used. Fixed words for the screen.
public enum PairingPayloadError: Error, Sendable, Hashable {
    case notAPairingCode
    case unsupportedVersion
    case endpointNotHTTPS
    case expired

    public var message: String {
        switch self {
        case .notAPairingCode: "This is not an Orrery pairing code."
        case .unsupportedVersion: "This pairing code is from a newer Orrery. Update the app."
        case .endpointNotHTTPS: "This pairing code does not name a secure (https) address."
        case .expired: "This pairing code has expired. Start pairing again on your desktop."
        }
    }
}

/// The id rules `devices.ts` applies.
enum PairingIds {
    /// `^[A-Za-z0-9][A-Za-z0-9_-]{7,63}$`
    static func isId(_ text: String) -> Bool {
        let scalars = Array(text.unicodeScalars)
        guard (8...64).contains(scalars.count), isAlnum(scalars[0]) else { return false }
        return scalars.dropFirst().allSatisfy { isAlnum($0) || $0 == "_" || $0 == "-" }
    }

    /// A delivery nonce: `^[A-Za-z0-9_-]{32,64}$`.
    static func isNonce(_ text: String) -> Bool {
        let scalars = Array(text.unicodeScalars)
        return (32...64).contains(scalars.count) && scalars.allSatisfy { isAlnum($0) || $0 == "_" || $0 == "-" }
    }

    private static func isAlnum(_ scalar: Unicode.Scalar) -> Bool {
        ("a"..."z").contains(scalar) || ("A"..."Z").contains(scalar) || ("0"..."9").contains(scalar)
    }
}
