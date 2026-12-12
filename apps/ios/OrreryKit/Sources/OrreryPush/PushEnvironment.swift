// Which APNs environment the device token belongs to, for `mobile.pushRegister`'s `environment`.
// A token is only valid in the environment named by the `aps-environment` entitlement the app was
// signed with, so that entitlement decides and nothing else does:
//
// - `development` (a debug build signed with a development profile, App/OrreryCompanion.entitlements)
//   registers as `sandbox`;
// - `production` (what a distribution profile carries, for TestFlight and the App Store) registers
//   as `production`.
//
// The signed entitlements are not readable at run time, but the provisioning profile they were
// checked against is embedded in every build except the App Store's (`embedded.mobileprovision`,
// a CMS envelope around an XML property list). With no profile the build came from the App Store,
// which is production; on the simulator, which is signed with no profile, it is sandbox.

import Foundation

/// `MobilePushEnvironmentSchema`.
public enum PushEnvironment: String, Sendable, Hashable, CaseIterable {
    case sandbox
    case production

    /// The `aps-environment` entitlement's value.
    public init?(apsEnvironment: String) {
        switch apsEnvironment {
        case "development": self = .sandbox
        case "production": self = .production
        default: return nil
        }
    }

    /// The environment of a build whose embedded profile is `profile`, or `nil` when the profile
    /// grants no push entitlement this build understands (then the app does not register).
    ///
    /// - Parameters:
    ///   - profile: the bytes of `embedded.mobileprovision`, or `nil` when there is none.
    ///   - simulator: whether this is a simulator build.
    public static func resolve(profile: [UInt8]?, simulator: Bool) -> PushEnvironment? {
        guard let profile else { return simulator ? .sandbox : .production }
        guard let value = apsEnvironment(inProfile: profile) else { return nil }
        return PushEnvironment(apsEnvironment: value)
    }

    /// `Entitlements["aps-environment"]` of a provisioning profile. The profile is signed CMS; the
    /// property list sits in it as plain XML, which is all that is read. Its signature was checked
    /// by the system when the app was installed.
    public static func apsEnvironment(inProfile bytes: [UInt8]) -> String? {
        let start = Array("<?xml".utf8)
        let end = Array("</plist>".utf8)
        guard let from = firstIndex(of: start, in: bytes, from: 0),
            let to = firstIndex(of: end, in: bytes, from: from)
        else { return nil }
        let xml = Data(bytes[from..<(to + end.count)])
        guard
            let plist = try? PropertyListSerialization.propertyList(from: xml, options: [], format: nil) as? [String: Any],
            let entitlements = plist["Entitlements"] as? [String: Any]
        else { return nil }
        return entitlements["aps-environment"] as? String
    }

    private static func firstIndex(of needle: [UInt8], in haystack: [UInt8], from: Int) -> Int? {
        guard !needle.isEmpty, haystack.count >= needle.count, from <= haystack.count - needle.count else { return nil }
        var index = from
        while index <= haystack.count - needle.count {
            if haystack[index] == needle[0], Array(haystack[index..<(index + needle.count)]) == needle { return index }
            index += 1
        }
        return nil
    }
}
