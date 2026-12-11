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
            ScreenColumn {
                CardSection {
                    ForEach(AlertsModel.explanation, id: \.self) { paragraph in
                        Text(paragraph)
                            .orreryText(.body)
                            .foregroundStyle(Color.orrery(.inkPrimary))
                            .wrapsFully()
                    }
                }
                CardSection {
                    Button(AlertsModel.allow) { onAllow() }
                        .orreryButton()
                        .accessibilityIdentifier("alerts.allow")
                    Button(AlertsModel.notNow, role: .cancel) { onNotNow() }
                        .orreryButton()
                        .accessibilityIdentifier("alerts.not-now")
                }
            }
            // A sheet about alerts, not a screen of the workspace: no view-only notice.
            .environment(\.viewOnlyNotice, nil)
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
