// What the Pairing screen shows at each step, and its words. Foundation only, so the steps and
// their text are tested on Linux; PairingScreen.swift only draws them.

import Foundation
import OrreryPairing

/// The Pairing screen's state.
public enum PairingStep: Sendable, Hashable {
    /// Waiting for a code to be scanned or pasted. `notice` says why pairing is needed again, or
    /// why the last code was not used.
    case scan(notice: String?)
    /// Talking to the desktop: claiming, or collecting the credential.
    case working(String)
    /// Claimed: show the code and wait for the owner to confirm it on the desktop.
    case confirm(code: String)
    case failed(String)

    public init(_ phase: PairingPhase) {
        switch phase {
        case .claiming: self = .working("Contacting Orrery on your desktop.")
        case .awaitingConfirmation(let code): self = .confirm(code: code)
        case .delivering: self = .working("Confirmed. Finishing pairing.")
        case .paired: self = .working("Paired.")
        case .failed(let failure): self = .failed(failure.message)
        }
    }

    public static func start(_ reason: PairingReason?) -> PairingStep {
        .scan(notice: reason?.message)
    }

    public var title: String {
        switch self {
        case .scan: "Pair with Orrery"
        case .working: "Pairing"
        case .confirm: "Check the code"
        case .failed: "Pairing stopped"
        }
    }

    public var instructions: String {
        switch self {
        case .scan:
            "On your desktop, open Orrery, then Settings, Devices, and choose Pair a phone. Scan the code it shows, or paste the pairing text."
        case .working(let text): text
        case .confirm:
            "Your desktop shows a code too. Confirm there only if it is the same as this one. If it differs, cancel pairing on the desktop."
        case .failed(let text): text
        }
    }

    /// Whether a new code may be scanned or pasted now.
    public var acceptsCode: Bool {
        switch self {
        case .scan, .failed: true
        default: false
        }
    }
}

public enum PairingCodeText {
    /// Six digits as two groups of three, for reading aloud and comparing at a glance.
    public static func grouped(_ code: String) -> String {
        guard code.count == 6 else { return code }
        return String(code.prefix(3)) + " " + String(code.suffix(3))
    }

    /// The code digit by digit for VoiceOver, so it is not read as one large number.
    public static func spoken(_ code: String) -> String {
        "Pairing code " + code.map(String.init).joined(separator: " ")
    }
}

/// Whether the phone let Orrery use the camera. The app shell reads it from AVFoundation; this is
/// Foundation only so the words below are tested on Linux.
public enum CameraPermission: Sendable, Hashable {
    /// Never asked: the system asks when the person first chooses to scan.
    case notAsked
    case allowed
    /// Denied by the person, or blocked by a restriction such as Screen Time.
    case refused
}

/// Whether the Pairing screen can scan a QR code now, and what it says when it cannot. Scanning is
/// only one way in: pasting the pairing text works in every case.
public enum ScannerAccess: Sendable, Hashable {
    /// The camera scanner can open now.
    case ready
    /// The scanner can open once the system has asked for the camera.
    case askFirst
    /// The person, or a restriction, did not allow the camera.
    case refused
    /// No camera scanner here: the simulator, a device without one, or the camera is busy.
    case unavailable

    /// `supported` and `available` are VisionKit's `DataScannerViewController.isSupported` and
    /// `.isAvailable`.
    public init(supported: Bool, permission: CameraPermission, available: Bool) {
        guard supported else {
            self = .unavailable
            return
        }
        switch permission {
        case .notAsked: self = .askFirst
        case .refused: self = .refused
        case .allowed: self = available ? .ready : .unavailable
        }
    }

    /// Whether Scan pairing code is enabled.
    public var canScan: Bool {
        switch self {
        case .ready, .askFirst: true
        case .refused, .unavailable: false
        }
    }

    /// Why scanning is off, shown under the disabled Scan button. Nil while it can scan.
    public var notice: String? {
        switch self {
        case .ready, .askFirst: nil
        case .refused:
            "Orrery is not allowed to use the camera, so it cannot scan. Turn on Camera for Orrery in Settings, or paste the pairing text below."
        case .unavailable: "Scanning is not available on this device right now. Paste the pairing text below instead."
        }
    }
}
