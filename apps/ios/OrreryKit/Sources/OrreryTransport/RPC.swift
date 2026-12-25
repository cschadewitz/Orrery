// JSON-RPC over `POST /rpc`: one request envelope out, one response envelope back
// (packages/protocol/src/envelope.ts). The HTTP exchange is a protocol so the logic here is tested
// on Linux with a stub; URLSessionHTTP.swift is the real one.

import Foundation
import OrrerySession
import OrreryWire

/// One `POST`. Headers are fixed by the client: content type and the bearer.
public struct HTTPRequest: Sendable, Hashable {
    public var url: URL
    public var headers: [String: String]
    public var body: [UInt8]
}

/// What came back. `url` is where it came from, when the exchange knows.
public struct HTTPReply: Sendable, Hashable {
    public var status: Int
    public var url: URL?
    public var body: [UInt8]

    public init(status: Int, url: URL?, body: [UInt8]) {
        self.status = status
        self.url = url
        self.body = body
    }
}

/// Performs one HTTP exchange. It must not follow a redirect: a 3xx comes back as itself.
public protocol HTTPExchanging: Sendable {
    func exchange(_ request: HTTPRequest) async throws -> HTTPReply
}

/// Why a call produced no result. Fixed values: never a server message or a body.
public enum TransportFailure: Error, Sendable, Hashable {
    /// No network, a timeout, a lost connection or a name that did not resolve.
    case offline
    /// The server answered with a redirect, which is never followed.
    case redirectRefused
    /// An answer came from somewhere other than the pinned origin.
    case originMismatch
    /// The answer was larger than any reply may be.
    case tooLarge
    /// The answer was not a response envelope for this request.
    case malformedEnvelope
    /// An HTTP status with no usable envelope.
    case http(status: Int)
    /// The daemon's error envelope: its code and whether it says a retry can help.
    case server(code: String, retryable: Bool)
    /// The body was refused by the strict reader before anything read it.
    case refused(MobileRefusal)
    case cancelled
    /// `MOBILE_COMMAND_REFUSED` with one of `MOBILE_COMMAND_REFUSALS` (#476). A refusal whose
    /// reason this build does not know stays a `server` failure.
    case commandRefused(MobileCommandRefusal)
}

/// The daemon's error codes a phone branches on (`MOBILE_ERROR_RETRYABLE` and the transport's).
public enum DaemonErrorCode {
    public static let authRequired = "AUTH_REQUIRED"
    public static let authInvalid = "AUTH_INVALID"
    public static let authForbidden = "AUTH_FORBIDDEN"
    public static let protocolMessage = "PROTOCOL_MESSAGE"
    public static let protocolMethod = "PROTOCOL_METHOD"
    public static let protocolVersion = "PROTOCOL_VERSION"
    public static let runNotFound = "RUN_NOT_FOUND"
    public static let artifactMissing = "ARTIFACT_MISSING"
    public static let mobileUnavailable = "MOBILE_UNAVAILABLE"
    public static let mobileRateLimited = "MOBILE_RATE_LIMITED"
    public static let mobileSuperseded = "MOBILE_SUPERSEDED"
}

extension TransportFailure {
    /// The client-local state this failure is, as `local.json` in the shared fixtures names them
    /// and `MOBILE_ERROR_RETRYABLE` in mobile.ts assigns them.
    public var readFailure: ReadFailure {
        switch self {
        case .offline: ReadFailure(code: .unavailable, retryable: true)
        case .redirectRefused, .originMismatch: ReadFailure(code: .unavailable, retryable: false)
        case .tooLarge: ReadFailure(code: .tooLarge, retryable: false)
        case .malformedEnvelope: ReadFailure(code: .malformed, retryable: false)
        case .refused(let refusal):
            refusal.reason == .tooLarge
                ? ReadFailure(code: .tooLarge, retryable: false) : ReadFailure(code: .malformed, retryable: false)
        case .cancelled: ReadFailure(code: .unavailable, retryable: true)
        case .commandRefused: ReadFailure(code: .unavailable, retryable: false)
        case .http(let status):
            switch status {
            case 401: ReadFailure(code: .revoked, retryable: false)
            case 403: ReadFailure(code: .denied, retryable: false)
            case 413: ReadFailure(code: .tooLarge, retryable: false)
            case 429, 500...599: ReadFailure(code: .unavailable, retryable: true)
            default: ReadFailure(code: .unavailable, retryable: false)
            }
        case .server(let code, let retryable):
            switch code {
            // The credential is gone or expired: discard protected content and pair again.
            case DaemonErrorCode.authRequired, DaemonErrorCode.authInvalid: ReadFailure(code: .revoked, retryable: false)
            // This credential may not read that. A run or artifact that does not exist answers the
            // same as one outside the scope, so both are a denial and say nothing more.
            case DaemonErrorCode.authForbidden, DaemonErrorCode.runNotFound, DaemonErrorCode.artifactMissing:
                ReadFailure(code: .denied, retryable: false)
            case DaemonErrorCode.mobileUnavailable, DaemonErrorCode.mobileRateLimited:
                ReadFailure(code: .unavailable, retryable: true)
            case DaemonErrorCode.protocolMethod: ReadFailure(code: .capabilityMissing, retryable: false)
            case DaemonErrorCode.protocolMessage: ReadFailure(code: .malformed, retryable: false)
            case DaemonErrorCode.protocolVersion: ReadFailure(code: .protocolMismatch, retryable: false)
            default: ReadFailure(code: .unavailable, retryable: retryable)
            }
        }
    }

    /// The daemon asked this enrollment to slow down.
    public var isRateLimited: Bool {
        if case .server(DaemonErrorCode.mobileRateLimited, _) = self { return true }
        if case .http(429) = self { return true }
        return false
    }

    /// The credential itself was refused: the phone must pair again.
    public var isCredentialInvalid: Bool { readFailure.code == .revoked }
}

/// Calls methods on the pinned origin with a bearer credential.
public struct RPCClient: Sendable {
    public let origin: PinnedOrigin
    let http: any HTTPExchanging
    let maxBodyBytes: Int
    let makeId: @Sendable () -> String

    public init(
        origin: PinnedOrigin, http: any HTTPExchanging,
        maxBodyBytes: Int = MobileContract.packetBytes + MobileWire.envelopeAllowance,
        makeId: @escaping @Sendable () -> String = { UUID().uuidString.lowercased() }
    ) {
        self.origin = origin
        self.http = http
        self.maxBodyBytes = maxBodyBytes
        self.makeId = makeId
    }

    /// Call `method` and return its `result`, already read by the strict reader.
    public func call(_ method: String, params: JSONValue, bearer: String) async -> Result<JSONValue, TransportFailure> {
        let id = makeId()
        let body = JSONText.bytes(
            .members([("kind", .string("request")), ("id", .string(id)), ("method", .string(method)), ("params", params)]))
        let request = HTTPRequest(
            url: origin.rpcURL,
            headers: ["Content-Type": "application/json", "Accept": "application/json", "Authorization": "Bearer \(bearer)"],
            body: body)
        let reply: HTTPReply
        do {
            reply = try await http.exchange(request)
        } catch let failure as TransportFailure {
            return .failure(failure)
        } catch is CancellationError {
            return .failure(.cancelled)
        } catch {
            return .failure(.offline)
        }
        return Self.read(reply, id: id, origin: origin, maxBodyBytes: maxBodyBytes)
    }

    static func read(_ reply: HTTPReply, id: String, origin: PinnedOrigin, maxBodyBytes: Int) -> Result<JSONValue, TransportFailure> {
        if (300..<400).contains(reply.status) { return .failure(.redirectRefused) }
        if let url = reply.url, !origin.admits(url) { return .failure(.originMismatch) }
        guard reply.body.count <= maxBodyBytes else { return .failure(.tooLarge) }
        let envelope: JSONValue
        switch MobileWire.decodeEnvelope(reply.body, maxBytes: maxBodyBytes) {
        case .success(let value): envelope = value
        case .failure(let refusal):
            if refusal.reason == .tooLarge { return .failure(.tooLarge) }
            return .failure(reply.status == 200 ? .refused(refusal) : .http(status: reply.status))
        }
        guard envelope[member: "kind"]?.stringValue == "response", let ok = envelope[member: "ok"]?.boolValue else {
            return .failure(reply.status == 200 ? .malformedEnvelope : .http(status: reply.status))
        }
        // A refusal made before the envelope was read answers with id 0.
        let answered = envelope[member: "id"]
        let sameId = answered == .string(id)
        if ok {
            guard reply.status == 200, sameId, let result = envelope[member: "result"] else { return .failure(.malformedEnvelope) }
            return .success(result)
        }
        guard sameId || answered == .number(0), let error = envelope[member: "error"],
            let code = error[member: "code"]?.stringValue
        else { return .failure(reply.status == 200 ? .malformedEnvelope : .http(status: reply.status)) }
        let retryable = error[member: "details"]?[member: "retryable"]?.boolValue ?? false
        if code == MobileCommandContract.refusedCode, case .string(let word)? = error[member: "details"]?[member: "reason"],
            let reason = MobileCommandRefusal.allCases.first(where: { $0.rawValue == word })
        {
            return .failure(.commandRefused(reason))
        }
        return .failure(.server(code: code, retryable: retryable))
    }
}
