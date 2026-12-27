// The exact bytes the phone hashes and signs during pairing and renewal, mirroring
// `pairingProofMessage`, `pairingDeliveryProofMessage` and `PAIRING_CODE_DERIVATION` in
// packages/protocol/src/devices.ts and `mobileRenewProofMessage` in packages/protocol/src/mobile.ts.
// Pure Swift: the Linux tests hold them to vectors the daemon's own TypeScript produced
// (Tests/Vectors/pairing-vectors.json).

/// The texts a device key signs. Each is fixed lines joined by `\n`, as UTF-8. The first line
/// names the step, so a signature for one step is never a proof for another.
public enum ProofMessage {
    /// `devices.pairClaim`: which pairing, workspace and endpoint the key holder means, and, when
    /// the claim registers one, the confirmation key (its SPKI DER as base64) as a fifth line, so
    /// the device key vouches for it and nobody can add, drop or swap it on the way.
    public static func claim(pairingId: String, workspaceId: String, endpoint: String, confirmKey: String? = nil) -> [UInt8]? {
        lines(["orrery-pairing-v1", pairingId, workspaceId, endpoint] + (confirmKey.map { ["confirm-key \($0)"] } ?? []))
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

    /// `mobile.commandSubmit`: the exact bytes the confirmation key signs for one command
    /// (`mobileCommandSigningMessage`). The workspace, enrollment, command id, kind, presentation
    /// revision and nonce, then one line per `target` and `payload` member, each ordered by its
    /// ASCII name. Nil when a value holds a control character or a name is not a command field:
    /// the daemon's schemas forbid both, and the phone refuses to sign such a text.
    public static func command(
        workspaceId: String, enrollmentId: String, commandId: String, kind: String, presentationRevision: String,
        nonce: String, target: [String: String], payload: [String: String]
    ) -> [UInt8]? {
        func members(_ prefix: String, _ fields: [String: String]) -> [String]? {
            var out: [String] = []
            let names = fields.keys.sorted { Array($0.utf8).lexicographicallyPrecedes(Array($1.utf8)) }
            for name in names {
                guard isField(name), let value = fields[name], !value.isEmpty, !hasControl(value) else { return nil }
                out.append("\(prefix).\(name) \(value)")
            }
            return out
        }
        let head = [
            "workspace \(workspaceId)", "enrollment \(enrollmentId)", "command \(commandId)", "kind \(kind)",
            "revision \(presentationRevision)", "nonce \(nonce)",
        ]
        guard head.allSatisfy({ !hasControl($0) }), let targets = members("target", target),
            let payloads = members("payload", payload)
        else { return nil }
        return lines(["orrery-mobile-command-v1"] + head + targets + payloads)
    }

    private static func hasControl(_ text: String) -> Bool {
        text.unicodeScalars.contains { $0.value < 0x20 || $0.value == 0x7f }
    }

    /// `^[A-Za-z][A-Za-z0-9]{0,63}$`.
    private static func isField(_ name: String) -> Bool {
        let bytes = Array(name.utf8)
        guard (1...64).contains(bytes.count), bytes.count == name.unicodeScalars.count else { return false }
        func letter(_ b: UInt8) -> Bool {
            (UInt8(ascii: "a")...UInt8(ascii: "z")).contains(b) || (UInt8(ascii: "A")...UInt8(ascii: "Z")).contains(b)
        }
        return letter(bytes[0]) && bytes.allSatisfy { letter($0) || (UInt8(ascii: "0")...UInt8(ascii: "9")).contains($0) }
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
