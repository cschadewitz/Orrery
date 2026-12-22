// The one origin a phone talks to, fixed at pairing from the scanned payload. Every request,
// socket and answer is checked against it; nothing the daemon or a page says can move it.

import Foundation

/// An `https` origin, exactly as the daemon's `PairingEndpointSchema` accepts one
/// (`new URL(value).origin === value`): lowercase host, an optional port other than 443, and no
/// path, query, fragment or user info. The phone is stricter in three ways: it refuses `http`
/// (the daemon allows it on loopback, which a phone never reaches), IPv6 literals and empty
/// host labels.
public struct PinnedOrigin: Sendable, Hashable, Codable, CustomStringConvertible {
    /// The origin text, as the payload and the device's claim proof carry it.
    public let value: String
    public let host: String
    public let port: Int?

    public init?(_ text: String) {
        guard text.utf16.count <= 300, text.hasPrefix("https://") else { return nil }
        let rest = text.dropFirst("https://".count)
        guard !rest.isEmpty else { return nil }
        var host = Substring(rest)
        var port: Int?
        if let colon = rest.lastIndex(of: ":") {
            host = rest[..<colon]
            let digits = rest[rest.index(after: colon)...]
            guard !digits.isEmpty, digits.count <= 5, digits.allSatisfy({ $0.isASCII && $0.isNumber }),
                digits == "0" || digits.first != "0", let number = Int(digits), number <= 65535, number != 443
            else { return nil }
            port = number
        }
        guard Self.validHost(host) else { return nil }
        self.value = text
        self.host = String(host)
        self.port = port
    }

    private static func validHost(_ host: Substring) -> Bool {
        let allowed = Set("abcdefghijklmnopqrstuvwxyz0123456789-._")
        guard !host.isEmpty, host.allSatisfy({ allowed.contains($0) }) else { return false }
        var labels = host.split(separator: ".", omittingEmptySubsequences: false)
        // One trailing dot is a fully qualified name; any other empty label is refused.
        if labels.count > 1, labels.last == "" { labels.removeLast() }
        guard !labels.contains(where: \.isEmpty) else { return false }
        // A name whose last label is a number is an IPv4 address to a URL parser, which rewrites
        // every form but the canonical dotted quad. Only that form is its own origin.
        let last = labels.last!
        if last.allSatisfy(\.isNumber) || last.hasPrefix("0x") {
            guard !host.hasSuffix("."), labels.count == 4 else { return false }
            return labels.allSatisfy { part in
                part.allSatisfy(\.isNumber) && (part == "0" || part.first != "0") && (Int(part).map { $0 <= 255 } ?? false)
            }
        }
        return true
    }

    public var description: String { value }

    /// `POST` here for every call.
    public var rpcURL: URL { URL(string: value + "/rpc")! }

    /// The WebSocket endpoint, on the same host and port.
    public var socketURL: URL {
        URL(string: "wss://" + host + (port.map { ":\($0)" } ?? "") + "/socket")!
    }

    /// Whether `url` is on this origin (same host and port, `https` or `wss`). An answer from
    /// anywhere else is never read.
    public func admits(_ url: URL?) -> Bool {
        guard let url, let scheme = url.scheme?.lowercased(), scheme == "https" || scheme == "wss" else { return false }
        guard url.host?.lowercased() == host else { return false }
        let effective = url.port == 443 ? nil : url.port
        return effective == port
    }

    public init(from decoder: any Decoder) throws {
        let text = try decoder.singleValueContainer().decode(String.self)
        guard let origin = PinnedOrigin(text) else {
            throw DecodingError.dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "not an https origin"))
        }
        self = origin
    }

    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        try container.encode(value)
    }
}
