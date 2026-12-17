// Pairing: scan the desktop's QR code with the app's own scanner, or paste the pairing text, then
// compare the six digits with the desktop's. The scanner reads QR codes only and hands their
// text to the payload parser; it never opens a URL. Words come from PairingScreenModel.

#if canImport(SwiftUI)
import OrreryDesign
import SwiftUI
#if canImport(VisionKit) && os(iOS)
import VisionKit
#endif

struct PairingScreen: View {
    let step: PairingStep
    let onCode: @MainActor (String) -> Void
    let onRestart: @MainActor () -> Void

    @State private var pasted = ""
    @State private var scanning = false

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
    }

    @ViewBuilder
    private var entry: some View {
        if case .failed = step {
            CardSection {
                Button("Start again") { onRestart() }
                    .orreryButton()
            }
        }
        if QRScanner.isAvailable {
            CardSection {
                Button("Scan pairing code") { scanning = true }
                    .orreryButton()
                    .accessibilityIdentifier("pairing.scan")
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

    @MainActor static var isAvailable: Bool {
        DataScannerViewController.isSupported && DataScannerViewController.isAvailable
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
    @MainActor static var isAvailable: Bool { false }
    var body: some View { EmptyView() }
}
#endif
#endif
