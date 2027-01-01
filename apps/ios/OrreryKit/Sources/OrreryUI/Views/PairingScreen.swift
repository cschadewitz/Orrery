// Pairing: scan the desktop's QR code with the app's own scanner, or paste the pairing text, then
// compare the six digits with the desktop's. The scanner reads QR codes only and hands their
// text to the payload parser; it never opens a URL. Words come from PairingScreenModel.
//
// Scan pairing code is always on the screen. Where the scanner cannot open (the simulator, a
// device without a camera scanner, a camera the person did not allow) it is disabled and the
// reason is shown under it (ScannerAccess); pasting the pairing text works in every case. The
// camera is asked for only when the person first chooses to scan, and the answer is read again
// when the app comes back to the foreground, as after a visit to Settings.

#if canImport(SwiftUI)
import OrreryDesign
import SwiftUI
#if canImport(VisionKit) && os(iOS)
import AVFoundation
import VisionKit
#endif

struct PairingScreen: View {
    let step: PairingStep
    let onCode: @MainActor (String) -> Void
    let onRestart: @MainActor () -> Void

    @State private var pasted = ""
    @State private var scanning = false
    /// Read when the screen appears and on each return to the foreground. Nil before the first read.
    @State private var access: ScannerAccess?
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        NavigationStack {
            ScreenColumn {
                CardSection {
                    Text(step.instructions)
                        .orreryText(.body)
                        .foregroundStyle(Color.orrery(.inkPrimary))
                        .wrapsFully()
                    if case .scan(let notice?) = step {
                        Text(notice)
                            .orreryText(.bodyStrong)
                            .foregroundStyle(Color.orrery(.statusWaiting))
                            .wrapsFully()
                    }
                }
                switch step {
                case .scan, .failed:
                    entry
                case .working:
                    CardSection {
                        ProgressView()
                            .accessibilityLabel(step.instructions)
                    }
                case .confirm(let code):
                    CardSection {
                        Text(PairingCodeText.grouped(code))
                            .orreryText(.display)
                            .monospacedDigit()
                            .foregroundStyle(Color.orrery(.inkPrimary))
                            .frame(maxWidth: .infinity)
                            .padding(.vertical, OrrerySpacing.space4)
                            .accessibilityLabel(PairingCodeText.spoken(code))
                            .accessibilityIdentifier("pairing.code")
                        Text("Waiting for confirmation on your desktop.")
                            .orreryText(.label)
                            .foregroundStyle(Color.orrery(.inkSecondary))
                            .wrapsFully()
                        Button("Cancel pairing", role: .cancel) { onRestart() }
                            .orreryButton()
                    }
                }
            }
            .navigationTitle(step.title)
            .accessibilityIdentifier("screen.pairing")
        }
        .sheet(isPresented: $scanning) { scanner }
        .onAppear { access = QRScanner.access }
        .onChange(of: scenePhase) { _, phase in
            if phase == .active { access = QRScanner.access }
        }
    }

    @ViewBuilder
    private var entry: some View {
        if case .failed = step {
            CardSection {
                Button("Start again") { onRestart() }
                    .orreryButton()
            }
        }
        CardSection {
            Button("Scan pairing code") { startScanning() }
                .disabled(access?.canScan != true)
                .orreryButton()
                .accessibilityIdentifier("pairing.scan")
            if let notice = access?.notice {
                Text(notice)
                    .orreryText(.label)
                    .foregroundStyle(Color.orrery(.inkSecondary))
                    .wrapsFully()
                    .accessibilityIdentifier("pairing.scan-unavailable")
            }
        }
        CardSection(header: "Or paste the pairing text") {
            TextField(
                "Pairing text", text: $pasted,
                prompt: Text("Pairing text").foregroundStyle(Color.orrery(.inkSecondary)),
                axis: .vertical
            )
            .orreryText(.monoBody)
            .foregroundStyle(Color.orrery(.inkPrimary))
            .plainTextEntry()
            .lineLimit(3...6)
            .accessibilityIdentifier("pairing.text")
            PasteButton(payloadType: String.self) { strings in
                if let first = strings.first { pasted = first }
            }
            .controlSize(.large)
            Button("Pair") { onCode(pasted) }
                .disabled(pasted.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                .orreryButton()
        }
    }

    /// Opens the scanner, asking for the camera first if the system has not asked yet.
    private func startScanning() {
        switch access {
        case .ready?:
            scanning = true
        case .askFirst?:
            Task { @MainActor in
                _ = await QRScanner.requestCamera()
                let now = QRScanner.access
                access = now
                if now == .ready { scanning = true }
            }
        default:
            break
        }
    }

    @ViewBuilder
    private var scanner: some View {
        QRScanner { text in
            scanning = false
            onCode(text)
        }
        .ignoresSafeArea()
    }
}

extension View {
    /// No capitalisation or correction: the pairing text is JSON and must arrive as written.
    func plainTextEntry() -> some View {
        #if os(iOS)
        self.textInputAutocapitalization(.never).autocorrectionDisabled()
        #else
        self.autocorrectionDisabled()
        #endif
    }
}

#if canImport(VisionKit) && os(iOS)
/// The app's own QR scanner (VisionKit's DataScannerViewController), QR codes only. The first code
/// read is handed over as text; nothing in it is opened.
struct QRScanner: UIViewControllerRepresentable {
    let onText: @MainActor (String) -> Void

    /// Whether the scanner can open now, from VisionKit and the camera permission.
    @MainActor static var access: ScannerAccess {
        let permission: CameraPermission =
            switch AVCaptureDevice.authorizationStatus(for: .video) {
            case .authorized: .allowed
            case .notDetermined: .notAsked
            default: .refused
            }
        return ScannerAccess(
            supported: DataScannerViewController.isSupported, permission: permission,
            available: DataScannerViewController.isAvailable)
    }

    /// Asks for the camera (the system shows `NSCameraUsageDescription`). True if allowed.
    @MainActor static func requestCamera() async -> Bool {
        await AVCaptureDevice.requestAccess(for: .video)
    }

    func makeUIViewController(context: Context) -> DataScannerViewController {
        let controller = DataScannerViewController(
            recognizedDataTypes: [.barcode(symbologies: [.qr])], qualityLevel: .balanced, recognizesMultipleItems: false,
            isHighFrameRateTrackingEnabled: false, isPinchToZoomEnabled: true, isGuidanceEnabled: true,
            isHighlightingEnabled: true)
        controller.delegate = context.coordinator
        try? controller.startScanning()
        return controller
    }

    func updateUIViewController(_ controller: DataScannerViewController, context: Context) {}

    static func dismantleUIViewController(_ controller: DataScannerViewController, coordinator: Coordinator) {
        controller.stopScanning()
    }

    func makeCoordinator() -> Coordinator { Coordinator(onText: onText) }

    @MainActor
    final class Coordinator: NSObject, DataScannerViewControllerDelegate {
        let onText: @MainActor (String) -> Void
        private var delivered = false

        init(onText: @escaping @MainActor (String) -> Void) {
            self.onText = onText
        }

        func dataScanner(
            _ dataScanner: DataScannerViewController, didAdd addedItems: [RecognizedItem], allItems: [RecognizedItem]
        ) {
            guard !delivered else { return }
            for item in addedItems {
                if case .barcode(let barcode) = item, let text = barcode.payloadStringValue {
                    delivered = true
                    dataScanner.stopScanning()
                    onText(text)
                    return
                }
            }
        }
    }
}
#else
/// No camera scanner on this platform: the pasted text is the only way in.
struct QRScanner: View {
    let onText: @MainActor (String) -> Void
    @MainActor static var access: ScannerAccess { .unavailable }
    @MainActor static func requestCamera() async -> Bool { false }
    var body: some View { EmptyView() }
}
#endif
#endif
