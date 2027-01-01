// The two alerts the daemon sends (#475): `MobilePushPayloadSchema` in
// packages/protocol/src/mobile-push.ts. The phone reads them here, on Linux as on iOS, before it
// acts on a tap.
//
//     { "aps": { "alert": { "loc-key": "ATTENTION_WAITING", "loc-args": ["2"] }, "badge": 2,
//                "thread-id": "attention", "category": "ORRERY_ATTENTION" },
//       "h": "<22 base64url characters>" }
//
// or, when a run failed and nothing waits on an answer, the count-free template with a badge of
// zero, so a failure never announces "0 waiting":
//
//     { "aps": { "alert": { "loc-key": "ATTENTION_FAILED" }, "badge": 0,
//                "thread-id": "attention", "category": "ORRERY_ATTENTION" },
//       "h": "<22 base64url characters>" }
//
// Every member a template names must be there with exactly its value or shape; members it does
// not name (a `sound`, an APNs `mutable-content`, a key a newer daemon adds) are ignored. Nothing
// read here is ever shown: iOS draws the alert from the app's own strings (ATTENTION_WAITING and
// ATTENTION_FAILED in Localizable.strings, never a .stringsdict, whose plural rules iOS does not
// apply to a remote alert), and the app shows only what an authenticated `mobile.attention` read
// returns. The hint is an opaque id that selects nothing on its own.

import Foundation
import OrreryWire

public enum AttentionAlertTemplate {
    /// `MOBILE_PUSH_LOC_KEY`: something waits on an answer; the count is its one argument. The
    /// app's strings word it; the daemon sends no words.
    public static let locKey = "ATTENTION_WAITING"
    /// `MOBILE_PUSH_FAILED_LOC_KEY`: a run failed and nothing waits. No argument, badge zero.
    public static let failedLocKey = "ATTENTION_FAILED"
    /// Every key the app's strings must word.
    public static let locKeys = [locKey, failedLocKey]
    /// `MOBILE_PUSH_CATEGORY`. Registered with no actions.
    public static let category = "ORRERY_ATTENTION"
    /// `MOBILE_PUSH_THREAD_ID`.
    public static let threadId = "attention"
    /// The largest count the template carries (`999_999`).
    public static let maxCount = 999_999
    /// APNs refuses a larger alert payload, so a larger one did not come from APNs.
    public static let maxPayloadBytes = 4096
}

/// An opaque hint id: 128 random bits as 22 base64url characters. It means nothing to the phone;
/// it is never sent anywhere, shown, logged or used to choose what to read.
public struct PushHint: Sendable, Hashable {
    public let value: String

    public init?(_ value: String) {
        let scalars = Array(value.unicodeScalars)
        guard scalars.count == 22,
            scalars.allSatisfy({ ("A"..."Z").contains($0) || ("a"..."z").contains($0) || ("0"..."9").contains($0) || $0 == "-" || $0 == "_" })
        else { return nil }
        self.value = value
    }
}

extension PushHint: CustomStringConvertible, CustomDebugStringConvertible {
    public var description: String { "PushHint(<opaque>)" }
    public var debugDescription: String { description }
}

/// Which of the two templates an alert is.
public enum AttentionAlertKind: Sendable, Hashable {
    /// `ATTENTION_WAITING` with the waiting count (one or more) the alert was sent with. Only iOS
    /// shows it, through the localized template; the app's own badge comes from the server's
    /// `mobile.attention` count instead.
    case waiting(Int)
    /// `ATTENTION_FAILED`: a run failed and nothing waits on an answer. It carries no count.
    case failed
}

/// A notification read against the fixed templates.
public struct AttentionAlert: Sendable, Hashable {
    public let kind: AttentionAlertKind
    public let badge: Int
    public let hint: PushHint

    /// The waiting count of an `ATTENTION_WAITING` alert; `nil` for a failure alert.
    public var waiting: Int? {
        if case .waiting(let count) = kind { return count }
        return nil
    }

    /// Read a notification's `userInfo`. Anything that is not exactly a template is `nil`.
    public static func read(userInfo: [AnyHashable: Any]) -> AttentionAlert? {
        var members: [String: Any] = [:]
        for (key, value) in userInfo {
            guard let key = key.base as? String else { continue }
            members[key] = value
        }
        guard JSONSerialization.isValidJSONObject(members),
            let data = try? JSONSerialization.data(withJSONObject: members)
        else { return nil }
        return read(bytes: [UInt8](data))
    }

    /// Read a payload's bytes, through the same strict reader as every reply.
    public static func read(bytes: [UInt8]) -> AttentionAlert? {
        guard bytes.count <= AttentionAlertTemplate.maxPayloadBytes,
            case .success(let value) = MobileWire.decodeJSON(bytes)
        else { return nil }
        return read(value)
    }

    /// Read a decoded payload.
    public static func read(_ payload: JSONValue) -> AttentionAlert? {
        guard case .object = payload, let aps = payload[member: "aps"], case .object = aps,
            let alert = aps[member: "alert"], case .object = alert,
            case .string(let locKey)? = alert[member: "loc-key"],
            case .number(let badgeNumber)? = aps[member: "badge"], let badge = integer(badgeNumber),
            aps[member: "thread-id"] == .string(AttentionAlertTemplate.threadId),
            aps[member: "category"] == .string(AttentionAlertTemplate.category),
            case .string(let hintText)? = payload[member: "h"], let hint = PushHint(hintText)
        else { return nil }
        switch locKey {
        case AttentionAlertTemplate.locKey:
            // One argument, the count, one or more, and the same number as the badge.
            guard case .array(let args)? = alert[member: "loc-args"], args.count == 1,
                case .string(let countText) = args[0], let waiting = count(countText), waiting >= 1, badge == waiting
            else { return nil }
            return AttentionAlert(kind: .waiting(waiting), badge: badge, hint: hint)
        case AttentionAlertTemplate.failedLocKey:
            // No argument at all (not even an empty list) and a cleared badge.
            guard alert[member: "loc-args"] == nil, badge == 0 else { return nil }
            return AttentionAlert(kind: .failed, badge: badge, hint: hint)
        default:
            return nil
        }
    }

    /// `^(0|[1-9][0-9]{0,5})$`, as the daemon writes the count.
    static func count(_ text: String) -> Int? {
        let scalars = Array(text.unicodeScalars)
        guard (1...6).contains(scalars.count), scalars.allSatisfy({ ("0"..."9").contains($0) }) else { return nil }
        if scalars.count > 1, scalars[0] == "0" { return nil }
        return Int(text)
    }

    /// A whole number from 0 to `maxCount`.
    static func integer(_ number: Double) -> Int? {
        guard number.isFinite, number >= 0, number <= Double(AttentionAlertTemplate.maxCount), number.rounded(.towardZero) == number
        else { return nil }
        return Int(number)
    }
}

/// What a tapped notification does. Either template (waiting or failure-only) opens Attention, the
/// one screen that lists both what waits and what failed. The hint is untrusted: whatever it says,
/// a tap can only cause one authenticated `mobile.attention` read and open Attention. An id the daemon no longer knows,
/// or one that has expired, therefore lands on Attention like any other. A notification that is
/// not a template opens the app where it was and reads nothing extra.
public enum NotificationTap: Sendable, Hashable {
    case attention
    case ignore

    public static func route(userInfo: [AnyHashable: Any]) -> NotificationTap {
        AttentionAlert.read(userInfo: userInfo) == nil ? .ignore : .attention
    }

    public static func route(bytes: [UInt8]) -> NotificationTap {
        AttentionAlert.read(bytes: bytes) == nil ? .ignore : .attention
    }
}
