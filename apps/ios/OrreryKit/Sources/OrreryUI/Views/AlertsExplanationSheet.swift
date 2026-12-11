// Shown once after pairing, before iOS's own prompt: what an alert holds, and why the app asks
// for ordinary rather than quiet (provisional) delivery. Allow hands over to iOS; Not now leaves
// alerts off until the person turns them on in Settings. Words come from AlertsModel.

#if canImport(SwiftUI)
import OrreryDesign
import SwiftUI

struct AlertsExplanationSheet: View {
    let onAllow: @MainActor () -> Void
    let onNotNow: @MainActor () -> Void

    var body: some View {
        NavigationStack {
            List {
                Section {
                    ForEach(AlertsModel.explanation, id: \.self) { paragraph in
                        Text(paragraph)
                            .orreryText(.body)
                            .foregroundStyle(Color.orrery(.inkPrimary))
                    }
                }
                Section {
                    Button(AlertsModel.allow) { onAllow() }
                        .tint(Color.orrery(.accent))
                        .accessibilityIdentifier("alerts.allow")
                    Button(AlertsModel.notNow, role: .cancel) { onNotNow() }
                        .accessibilityIdentifier("alerts.not-now")
                }
            }
            .orreryScreenBackground()
            .navigationTitle(AlertsModel.explanationTitle)
            #if os(iOS)
            .navigationBarTitleDisplayMode(.inline)
            #endif
            .accessibilityIdentifier("screen.alerts")
        }
        .interactiveDismissDisabled()
    }
}
#endif
