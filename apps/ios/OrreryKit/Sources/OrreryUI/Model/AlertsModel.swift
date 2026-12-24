// The words for attention alerts (#475): the explanation shown after pairing, before iOS asks,
// and the Connection screen's line about whether alerts reach this phone. The app badge is the
// daemon's waiting count from `mobile.attention`, never a number from a notification.

import Foundation
import OrreryPush

public enum AlertsModel {
    public static let explanationTitle = "Alerts when something waits"

    /// What an alert holds, and why the app asks for ordinary rather than quiet delivery.
    public static let explanation = [
        "Orrery can alert this phone when a gate, a permission ask or a failed run waits for you.",
        "An alert says only how many things wait. It never names a run, a workflow, a host or a question, and it has no buttons. Open the app to see what waits, then answer on your desktop.",
        "Orrery asks iOS to show alerts rather than deliver them quietly to Notification Center, where a waiting run is easy to miss. You can change this in Settings at any time.",
    ]

    public static let allow = "Allow alerts"
    public static let notNow = "Not now"

    /// The Connection screen's line.
    public static func status(_ authorization: AlertAuthorization) -> String {
        switch authorization {
        case .allowed: "Alerts on. An alert says only how many things wait."
        case .quiet: "Alerts are delivered quietly. Turn on banners in Settings, Notifications, Orrery."
        case .refused: "Alerts off. Turn them on in Settings, Notifications, Orrery."
        case .undecided: "Alerts not set up."
        }
    }

    /// The badge to show over `snapshot`: the daemon's count, or nil to leave the badge as it is
    /// when no attention packet has been read.
    public static func badge(_ snapshot: CompanionSnapshot) -> Int? {
        AttentionModel.waiting(snapshot).map { max(0, $0) }
    }
}
