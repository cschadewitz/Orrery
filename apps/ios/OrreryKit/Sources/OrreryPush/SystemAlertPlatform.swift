// The UserNotifications side of attention alerts: the ORRERY_ATTENTION category (no actions), the
// authorization request, the badge, and the delegate that turns a tap into `NotificationTap`.
// Apple only; none of this is compiled on Linux. The decisions it hands over (what a payload is,
// what a tap does) are in AttentionAlert.swift and are tested there.

#if canImport(UserNotifications) && canImport(UIKit)
import Foundation
import UIKit
import UserNotifications

public enum AttentionNotifications {
    /// The one category. No actions and no text input, so nothing on a lock screen or a Watch can
    /// act; a tap only opens the app.
    public static func category() -> UNNotificationCategory {
        UNNotificationCategory(identifier: AttentionAlertTemplate.category, actions: [], intentIdentifiers: [], options: [])
    }

    /// Register the category and route taps. Call before the app finishes launching, so a tap
    /// that launched the app is not missed.
    @MainActor
    public static func install() {
        let center = UNUserNotificationCenter.current()
        center.setNotificationCategories([category()])
        center.delegate = AttentionNotificationRouter.shared
    }
}

/// Receives taps and hands them to whoever is listening; a tap that came before a listener (one
/// that launched the app) is kept until one arrives.
@MainActor
public final class AttentionNotificationRouter: NSObject, UNUserNotificationCenterDelegate {
    public static let shared = AttentionNotificationRouter()

    private var handler: (@MainActor (NotificationTap) -> Void)?
    private var pending: NotificationTap?

    public func setHandler(_ handler: @escaping @MainActor (NotificationTap) -> Void) {
        self.handler = handler
        if let pending {
            self.pending = nil
            handler(pending)
        }
    }

    func deliver(_ tap: NotificationTap) {
        guard tap != .ignore else { return }
        if let handler {
            handler(tap)
        } else {
            pending = tap
        }
    }

    // The completion-handler forms, not the `async` ones. Swift runs an `async` delegate method in
    // a task off the main thread and calls UIKit's completion handler from there, which UIKit
    // refuses ("Call must be made on main thread") and the app terminates on the first tap. Here
    // the handler is called on the thread iOS called the delegate on, and only the hand-over to
    // the listener hops to the main actor.

    public nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse,
        withCompletionHandler completionHandler: @escaping () -> Void
    ) {
        // Only the default action exists; a dismissal is not a tap.
        let tap: NotificationTap =
            response.actionIdentifier == UNNotificationDefaultActionIdentifier
            ? NotificationTap.route(userInfo: response.notification.request.content.userInfo) : .ignore
        Task { @MainActor in self.deliver(tap) }
        completionHandler()
    }

    /// In the foreground the alert is shown, but the badge is left to the app's own reads.
    public nonisolated func userNotificationCenter(
        _ center: UNUserNotificationCenter, willPresent notification: UNNotification,
        withCompletionHandler completionHandler: @escaping (UNNotificationPresentationOptions) -> Void
    ) {
        completionHandler([.banner, .list])
    }
}

public struct SystemAlertPlatform: AlertPlatform {
    public init() {}

    public func authorization() async -> AlertAuthorization {
        await withCheckedContinuation { continuation in
            UNUserNotificationCenter.current().getNotificationSettings { settings in
                continuation.resume(returning: Self.authorization(settings.authorizationStatus))
            }
        }
    }

    public func requestAuthorization() async -> AlertAuthorization {
        // Never `.provisional`: see AlertPermission.swift.
        _ = try? await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .sound, .badge])
        return await authorization()
    }

    public func registerForRemoteNotifications() async {
        await MainActor.run { UIApplication.shared.registerForRemoteNotifications() }
    }

    public func setBadge(_ count: Int) async {
        try? await UNUserNotificationCenter.current().setBadgeCount(max(0, count))
    }

    static func authorization(_ status: UNAuthorizationStatus) -> AlertAuthorization {
        switch status {
        case .notDetermined: .undecided
        case .authorized: .allowed
        case .provisional, .ephemeral: .quiet
        case .denied: .refused
        @unknown default: .refused
        }
    }
}
#endif
