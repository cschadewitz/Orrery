// The Watch's end of the link (#2480): it takes the summaries the iPhone sends, asks for a refresh
// when the app comes to the front or the person taps Refresh, and keeps the board the view draws.
// It holds no credential and opens no connection of its own.

#if os(watchOS)
import Foundation
import Observation
import WatchConnectivity

@MainActor
@Observable
public final class WatchLinkModel {
    public private(set) var board: WatchBoard
    /// Set by a fixture launch: the board is synthetic and nothing is asked of a phone.
    public let isSynthetic: Bool
    @ObservationIgnored private var link: PhoneLink?
    /// Tells the answer to this refresh from one that already timed out.
    @ObservationIgnored private var attempt = 0
    /// The app came to the front before the link was up.
    @ObservationIgnored private var wantsRefresh = false

    public init(fixture: WatchFixture? = nil) {
        isSynthetic = fixture != nil
        board = fixture?.board(now: Date().timeIntervalSince1970) ?? WatchBoard()
        guard fixture == nil, WCSession.isSupported() else { return }
        let link = PhoneLink()
        self.link = link
        link.start(
            onReady: { [weak self] kept in Task { @MainActor in self?.linkReady(kept) } },
            onSummary: { [weak self] summary in Task { @MainActor in self?.board.received(summary) } })
    }

    private func linkReady(_ kept: WatchSummary?) {
        if let kept { board.received(kept) }
        if wantsRefresh { refresh() }
    }

    public func cameToFront() {
        guard !isSynthetic else { return }
        refresh()
    }

    public func leftFront() {
        guard !isSynthetic else { return }
        wantsRefresh = false
        board.leftFront()
    }

    public func refresh() {
        guard !isSynthetic, !board.isRefreshing, let link else { return }
        guard link.isActivated else {
            wantsRefresh = true
            return
        }
        wantsRefresh = false
        attempt += 1
        let mine = attempt
        board.refreshStarted()
        link.askForRefresh { [weak self] reply in Task { @MainActor in self?.ended(mine, reply) } }
        // The phone gives up on a read after 20 seconds; a phone that never answers is given 25.
        Task { [weak self] in
            try? await Task.sleep(nanoseconds: 25_000_000_000)
            self?.ended(mine, nil)
        }
    }

    private func ended(_ which: Int, _ reply: WatchReply?) {
        guard which == attempt, board.isRefreshing else { return }
        board.refreshEnded(reply)
    }
}

/// The WCSession delegate. WatchConnectivity calls it on its own queue; it decodes there and hands
/// over only values. Its callbacks are set once, before the session is activated.
private final class PhoneLink: NSObject, WCSessionDelegate, @unchecked Sendable {
    private var onReady: @Sendable (WatchSummary?) -> Void = { _ in }
    private var onSummary: @Sendable (WatchSummary) -> Void = { _ in }

    var isActivated: Bool { WCSession.default.activationState == .activated }

    func start(onReady: @escaping @Sendable (WatchSummary?) -> Void, onSummary: @escaping @Sendable (WatchSummary) -> Void) {
        self.onReady = onReady
        self.onSummary = onSummary
        WCSession.default.delegate = self
        WCSession.default.activate()
    }

    /// Asks the phone for one read, waking its app if needed. `done` may be called with nil.
    func askForRefresh(_ done: @escaping @Sendable (WatchReply?) -> Void) {
        guard WCSession.default.isReachable else { return done(nil) }
        WCSession.default.sendMessage(
            WatchCodec.refreshRequest, replyHandler: { done(WatchCodec.reply($0)) }, errorHandler: { _ in done(nil) })
    }

    func session(_ session: WCSession, activationDidCompleteWith state: WCSessionActivationState, error: (any Error)?) {
        guard state == .activated else { return }
        onReady(WatchCodec.summary(session.receivedApplicationContext))
    }

    func session(_ session: WCSession, didReceiveApplicationContext applicationContext: [String: Any]) {
        if let summary = WatchCodec.summary(applicationContext) { onSummary(summary) }
    }
}
#endif
