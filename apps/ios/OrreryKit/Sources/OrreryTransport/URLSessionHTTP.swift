// The real HTTP exchange: URLSession with an ephemeral configuration (no cookies, no cache, no
// stored credentials, no proxy-supplied authentication) and a delegate that refuses every
// redirect, so a 3xx comes back as itself and RPCClient refuses it. App Transport Security is on
// with no exception: the tailnet certificate is publicly trusted and the app overrides nothing.

import Foundation
import OrreryWire
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif

public final class URLSessionHTTP: NSObject, HTTPExchanging, URLSessionTaskDelegate, @unchecked Sendable {
    private let maxBodyBytes: Int
    private let stopsWhenCancelled: Bool
    private var session: URLSession!

    /// `stopsWhenCancelled`: end the request when the task that waits for it is cancelled. Only for
    /// calls that change nothing, such as the pieces of a file: a command that was sent must still
    /// hear its answer.
    public init(
        timeout: TimeInterval = 15, maxBodyBytes: Int = MobileContract.packetBytes + MobileWire.envelopeAllowance,
        stopsWhenCancelled: Bool = false
    ) {
        self.maxBodyBytes = maxBodyBytes
        self.stopsWhenCancelled = stopsWhenCancelled
        super.init()
        session = URLSession(configuration: Self.configuration(timeout: timeout), delegate: self, delegateQueue: nil)
    }

    static func configuration(timeout: TimeInterval) -> URLSessionConfiguration {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.httpCookieStorage = nil
        configuration.httpShouldSetCookies = false
        configuration.urlCache = nil
        configuration.urlCredentialStorage = nil
        configuration.requestCachePolicy = .reloadIgnoringLocalAndRemoteCacheData
        configuration.timeoutIntervalForRequest = timeout
        configuration.timeoutIntervalForResource = timeout * 2
        #if canImport(Darwin)
        configuration.waitsForConnectivity = false
        #endif
        return configuration
    }

    deinit {
        session?.invalidateAndCancel()
    }

    public func exchange(_ request: HTTPRequest) async throws -> HTTPReply {
        var urlRequest = URLRequest(url: request.url)
        urlRequest.httpMethod = "POST"
        urlRequest.httpBody = Data(request.body)
        urlRequest.httpShouldHandleCookies = false
        for (name, value) in request.headers { urlRequest.setValue(value, forHTTPHeaderField: name) }
        guard stopsWhenCancelled else { return try await send(urlRequest, nil) }
        let running = RunningTask()
        return try await withTaskCancellationHandler {
            try await send(urlRequest, running)
        } onCancel: {
            running.cancel()
        }
    }

    private func send(_ urlRequest: URLRequest, _ running: RunningTask?) async throws -> HTTPReply {
        let maxBodyBytes = self.maxBodyBytes
        return try await withCheckedThrowingContinuation { continuation in
            let task = session.dataTask(with: urlRequest) { data, response, error in
                if let error {
                    let cancelled = (error as? URLError)?.code == .cancelled
                    continuation.resume(throwing: cancelled ? TransportFailure.cancelled : TransportFailure.offline)
                    return
                }
                guard let http = response as? HTTPURLResponse else {
                    continuation.resume(throwing: TransportFailure.malformedEnvelope)
                    return
                }
                let body = data ?? Data()
                guard body.count <= maxBodyBytes else {
                    continuation.resume(throwing: TransportFailure.tooLarge)
                    return
                }
                continuation.resume(returning: HTTPReply(status: http.statusCode, url: http.url, body: [UInt8](body)))
            }
            task.resume()
            running?.set(task)
        }
    }

    /// Never follow a redirect: hand back the 3xx itself.
    public func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest, completionHandler: @escaping (URLRequest?) -> Void
    ) {
        completionHandler(nil)
    }

    /// Never answer an authentication challenge with a stored or system credential: the bearer
    /// header is the only identity. Server trust is left to the system's default evaluation.
    public func urlSession(
        _ session: URLSession, task: URLSessionTask, didReceive challenge: URLAuthenticationChallenge,
        completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void
    ) {
        #if canImport(Darwin)
        if challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust {
            completionHandler(.performDefaultHandling, nil)
            return
        }
        #endif
        completionHandler(.cancelAuthenticationChallenge, nil)
    }
}

/// The request under way, so a cancellation can reach it: whichever of the two comes second acts.
private final class RunningTask: @unchecked Sendable {
    private let lock = NSLock()
    private var task: URLSessionTask?
    private var cancelled = false

    func set(_ task: URLSessionTask) {
        let late = lock.withLock {
            self.task = task
            return cancelled
        }
        if late { task.cancel() }
    }

    func cancel() {
        let task = lock.withLock {
            cancelled = true
            return self.task
        }
        task?.cancel()
    }
}
