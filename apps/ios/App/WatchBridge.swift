// The iPhone's WatchConnectivity session (#2480). It sends the newest summary as the application
// context, which replaces the one before it, and answers the Watch's one request, a refresh, with
// one authenticated read. A message of any other shape is refused: nothing the Watch sends reaches
// a command. What may be sent is decided by OrreryUI's WatchFeed.

import OrreryUI
import OrreryWatch
import UIKit
import WatchConnectivity

@MainActor
final class WatchBridge {
    static let shared = WatchBridge()

    /// A refresh the Watch is still waiting for is answered after this long, read or not.
    static let answerWithinSeconds: UInt64 = 20

    private let relay = Relay()
    private var model: LiveCompanionModel?
    private var latest: WatchSummary?
    private var sent: WatchSummary?

    /// Called before launch finishes, so a refresh that started the app in the background is heard.
    func start(_ model: LiveCompanionModel) {
        guard WCSession.isSupported() else { return }
        self.model = model
        model.onWatchSummary = { [weak self] in self?.send($0) }
        relay.activate()
    }

    private func send(_ summary: WatchSummary) {
        latest = summary
        flush()
    }

    /// Send what is newest, once a Watch with the app is there to have it.
    fileprivate func flush() {
        let session = WCSession.default
        guard let latest, latest != sent, session.activationState == .activated, session.isPaired,
            session.isWatchAppInstalled
        else { return }
        if (try? session.updateApplicationContext(WatchCodec.encode(latest))) != nil { sent = latest }
    }

    /// Another Watch, or a reinstalled app, has nothing yet.
    fileprivate func watchChanged() {
        sent = nil
        flush()
    }

    fileprivate func refresh(_ answer: Answer) async {
        guard let model else { return answer.send(WatchReply(outcome: .notRead, summary: nil)) }
        // iOS gives a message a few seconds in the background; this asks for the time of one read.
        let app = UIApplication.shared
        var task = UIBackgroundTaskIdentifier.invalid
        task = app.beginBackgroundTask(withName: "Watch refresh") {
            answer.send(WatchReply(outcome: .notRead, summary: nil))
            app.endBackgroundTask(task)
            task = .invalid
        }
        let limit = Task {
            try? await Task.sleep(nanoseconds: Self.answerWithinSeconds * 1_000_000_000)
            if !Task.isCancelled { answer.send(WatchReply(outcome: .notRead, summary: nil)) }
        }
        let reply = await model.readForWatch()
        limit.cancel()
        answer.send(reply)
        if task != .invalid { app.endBackgroundTask(task) }
    }
}

/// One reply handler, called once whichever of the read, the limit and the expiry is first.
final class Answer: @unchecked Sendable {
    private let lock = NSLock()
    private var handler: (([String: Any]) -> Void)?

    init(_ handler: @escaping ([String: Any]) -> Void) {
        self.handler = handler
    }

    func send(_ reply: WatchReply) {
        let handler = lock.withLock {
            defer { self.handler = nil }
            return self.handler
        }
        handler?(WatchCodec.encode(reply))
    }
}

/// The delegate, called on WatchConnectivity's own queue.
private final class Relay: NSObject, WCSessionDelegate, Sendable {
    func activate() {
        WCSession.default.delegate = self
        WCSession.default.activate()
    }

    func session(_ session: WCSession, activationDidCompleteWith state: WCSessionActivationState, error: (any Error)?) {
        Task { @MainActor in WatchBridge.shared.flush() }
    }

    func sessionDidBecomeInactive(_ session: WCSession) {}

    /// The person switched to another Watch: follow it.
    func sessionDidDeactivate(_ session: WCSession) {
        session.activate()
        Task { @MainActor in WatchBridge.shared.watchChanged() }
    }

    func sessionWatchStateDidChange(_ session: WCSession) {
        Task { @MainActor in WatchBridge.shared.watchChanged() }
    }

    func session(
        _ session: WCSession, didReceiveMessage message: [String: Any], replyHandler: @escaping ([String: Any]) -> Void
    ) {
        guard WatchCodec.isRefresh(message) else { return replyHandler([:]) }
        let answer = Answer(replyHandler)
        Task { @MainActor in await WatchBridge.shared.refresh(answer) }
    }
}
