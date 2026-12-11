// The `/socket` connection that carries `mobile.watch` and its `mobile.invalidated` feed. The
// connection is a protocol: the reducer-facing logic (SessionDriver) is tested on Linux with a
// stub, and URLSessionSocket below is the real one on Apple platforms. Linux's FoundationNetworking
// has no WebSocket parity, so the real one is not built there.

import Foundation
import OrreryWire
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

/// The socket closed. `code` is the WebSocket close code when one was received.
public struct SocketClosed: Error, Sendable, Hashable {
    public var code: Int?

    public init(code: Int?) {
        self.code = code
    }
}

/// What the daemon's close codes mean to the phone (`MOBILE_CLOSE_CODES` in mobile.ts and the
/// close table in docs/daemon-security.md).
public enum SocketCloseMeaning: Sendable, Hashable {
    /// 4401: the credential was revoked, rotated by a renewal, or expired. Read again to learn
    /// which: a renewed credential reads, a revoked one answers `AUTH_INVALID`.
    case credentialInvalid
    /// 4403: the credential is live but this device may no longer read.
    case forbidden
    /// 4409: a newer socket of the same enrollment replaced this one. Not fought over: the phone
    /// reconnects only when it is next foregrounded.
    case superseded
    /// 1011 or anything else: the feed ended. Reconnect after the backoff, then reread.
    case ended

    public init(code: Int?) {
        switch code {
        case 4401: self = .credentialInvalid
        case 4403: self = .forbidden
        case 4409: self = .superseded
        default: self = .ended
        }
    }
}

/// An open socket. Text frames only: the daemon sends nothing else.
public protocol SocketConnection: Sendable {
    func send(_ text: [UInt8]) async throws
    /// The next text frame. Throws `SocketClosed` when the connection ends.
    func receive() async throws -> [UInt8]
    func close()
}

/// Opens sockets to the pinned origin with the bearer.
public protocol SocketConnecting: Sendable {
    func connect(origin: PinnedOrigin, bearer: String) async throws -> any SocketConnection
}

/// The subprotocol the daemon selects (`SOCKET_PROTOCOL` in auth/transport.ts).
public let orrerySocketProtocol = "orrery.v1"

#if !canImport(FoundationNetworking)
/// URLSessionWebSocketTask to `wss://<origin>/socket`, with the bearer in the `Authorization`
/// header (never in the URL), `orrery.v1` offered as the subprotocol, redirects refused and the
/// frame size capped at the envelope limit.
public final class URLSessionSockets: NSObject, SocketConnecting, URLSessionTaskDelegate, @unchecked Sendable {
    private var session: URLSession!

    public init(timeout: TimeInterval = 15) {
        super.init()
        session = URLSession(
            configuration: URLSessionHTTP.configuration(timeout: timeout), delegate: self, delegateQueue: nil)
    }

    deinit {
        session?.invalidateAndCancel()
    }

    public func connect(origin: PinnedOrigin, bearer: String) async throws -> any SocketConnection {
        var request = URLRequest(url: origin.socketURL)
        request.setValue("Bearer \(bearer)", forHTTPHeaderField: "Authorization")
        request.setValue(orrerySocketProtocol, forHTTPHeaderField: "Sec-WebSocket-Protocol")
        request.httpShouldHandleCookies = false
        let task = session.webSocketTask(with: request)
        task.maximumMessageSize = MobileContract.packetBytes + MobileWire.envelopeAllowance
        task.resume()
        return URLSessionSocket(task: task, origin: origin)
    }

    public func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }
}

final class URLSessionSocket: SocketConnection, @unchecked Sendable {
    private let task: URLSessionWebSocketTask
    private let origin: PinnedOrigin

    init(task: URLSessionWebSocketTask, origin: PinnedOrigin) {
        self.task = task
        self.origin = origin
    }

    func send(_ text: [UInt8]) async throws {
        let string = String(decoding: text, as: UTF8.self)
        do {
            try await task.send(.string(string))
        } catch {
            throw SocketClosed(code: closeCode)
        }
    }

    func receive() async throws -> [UInt8] {
        let message: URLSessionWebSocketTask.Message
        do {
            message = try await task.receive()
        } catch {
            throw SocketClosed(code: closeCode)
        }
        if let url = task.currentRequest?.url, !origin.admits(url) {
            close()
            throw SocketClosed(code: nil)
        }
        switch message {
        case .string(let text): return Array(text.utf8)
        // The daemon sends text only; a binary frame is not a frame of this protocol.
        case .data: throw SocketClosed(code: nil)
        @unknown default: throw SocketClosed(code: nil)
        }
    }

    func close() {
        task.cancel(with: .normalClosure, reason: nil)
    }

    private var closeCode: Int? {
        let code = task.closeCode.rawValue
        return code == URLSessionWebSocketTask.CloseCode.invalid.rawValue ? nil : code
    }
}
#endif
