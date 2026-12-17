// Asking for alerts. After pairing the app explains what an alert holds and then asks iOS for
// ordinary (not provisional) authorization: a provisional alert goes quietly to Notification
// Center, and a gate or a permission ask that nobody sees keeps a run waiting. The explanation is
// shown once; after that the person decides in Settings.

import Foundation

/// iOS's authorization, as far as the app cares.
public enum AlertAuthorization: Sendable, Hashable {
    /// Never asked.
    case undecided
    case allowed
    /// Delivered quietly (provisional or ephemeral). The app never asks for this.
    case quiet
    case refused
}

/// What the app does about alerts once it is paired.
public enum AlertsStep: Sendable, Hashable {
    /// Show the explanation, whose Allow button asks iOS.
    case explain
    /// Ask iOS for a device token, which is then registered with the daemon.
    case register
    case nothing

    public static func next(_ authorization: AlertAuthorization, askedBefore: Bool) -> AlertsStep {
        switch authorization {
        case .undecided: askedBefore ? .nothing : .explain
        case .allowed, .quiet: .register
        case .refused: .nothing
        }
    }
}

/// The platform's notification calls. `SystemAlertPlatform` is the real one (iOS only); tests
/// and previews use a double.
public protocol AlertPlatform: Sendable {
    func authorization() async -> AlertAuthorization
    /// Ask for alert, sound and badge authorization (never provisional). Answers the result.
    func requestAuthorization() async -> AlertAuthorization
    /// Ask iOS for a device token. It arrives through the app delegate.
    func registerForRemoteNotifications() async
    /// The app icon's badge. Only ever the daemon's own waiting count, or 0 when unpaired.
    func setBadge(_ count: Int) async
}
