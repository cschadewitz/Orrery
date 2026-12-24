// The exact bytes the phone hashes and signs during pairing and renewal, mirroring
// `pairingProofMessage`, `pairingDeliveryProofMessage` and `PAIRING_CODE_DERIVATION` in
// packages/protocol/src/devices.ts and `mobileRenewProofMessage` in packages/protocol/src/mobile.ts.
// Pure Swift: the Linux tests hold them to vectors the daemon's own TypeScript produced
// (Tests/Vectors/pairing-vectors.json).

/// The texts a device key signs. Each is fixed lines joined by `\n`, as UTF-8. The first line
/// names the step, so a signature for one step is never a proof for another.
public enum ProofMessage {
    /// `devices.pairClaim`: which pairing, workspace and endpoint the key holder means.
    public static func claim(pairingId: String, workspaceId: String, endpoint: String) -> [UInt8]? {
        lines(["orrery-pairing-v1", pairingId, workspaceId, endpoint])
    }

    /// `devices.pairStatus` with `proof`: the delivery of the device credential, bound to the
    /// enrollment the confirmed pairing becomes and to the daemon's nonce.
    public static func delivery(pairingId: String, enrollmentId: String, workspaceId: String, nonce: String) -> [UInt8]? {
        lines(["orrery-pairing-delivery-v1", pairingId, enrollmentId, workspaceId, nonce])
    }

    /// `mobile.renew` with `proof`: the credential being replaced, under the daemon's nonce.
    public static func renewal(enrollmentId: String, workspaceId: String, credentialId: String, nonce: String) -> [UInt8]? {
        lines(["orrery-mobile-renew-v1", enrollmentId, workspaceId, credentialId, nonce])
    }

    /// The lines as UTF-8, or nil when a value would add a line of its own. The daemon's schemas
    /// already forbid that; the phone refuses to sign such a text rather than trust them.
    private static func lines(_ parts: [String]) -> [UInt8]? {
        guard parts.allSatisfy({ !$0.unicodeScalars.contains { $0 == "\n" || $0 == "\r" } }) else { return nil }
        return Array(parts.joined(separator: "\n").utf8)
    }
}

public enum PairingCode {
    /// The six digits both screens show: SHA-256 over the device key's SPKI DER bytes, the byte
    /// `|` and the pairing id as UTF-8; the first four bytes as a big-endian unsigned integer,
    /// modulo 1,000,000, as six decimal digits with leading zeros.
    public static func derive(deviceKey spki: [UInt8], pairingId: String) -> String {
        let digest = OrrerySHA256.digest(spki + [UInt8(ascii: "|")] + Array(pairingId.utf8))
        let value = UInt32(digest[0]) << 24 | UInt32(digest[1]) << 16 | UInt32(digest[2]) << 8 | UInt32(digest[3])
        return String(value % 1_000_000).leftPadded(to: 6)
    }

    /// `sha256:` and the hex digest of the key's SPKI DER bytes: how the desktop's device list
    /// names a key.
    public static func fingerprint(deviceKey spki: [UInt8]) -> String {
        "sha256:" + OrrerySHA256.hex(spki)
    }
}
