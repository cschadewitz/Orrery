// Connection: the verified identity, versions, capabilities, connection state and freshness.
// Retry is a read. No endpoint entry and no secrets; recovery that needs enrollment points to the
// desktop.

#if canImport(SwiftUI)
import OrreryDesign
import OrrerySession
import OrreryWire
import SwiftUI

struct ConnectionScreen: View {
    let snapshot: CompanionSnapshot
    var alertsStatus: String? = nil
    let onRetry: @MainActor () -> Void

    var body: some View {
        List {
            Section {
                if let connection = snapshot.connection {
                    ConnectionLabel(connection.state)
                }
                if snapshot.isSynthetic {
                    Text(Words.syntheticPreview)
                        .orreryText(.label)
                        .foregroundStyle(Color.orrery(.inkSecondary))
                }
                ForEach(ConnectionModel.connectionFacts(snapshot)) { FactRowView(fact: $0) }
                Button("Retry") { onRetry() }
                    .tint(Color.orrery(.accent))
            }
            if let alertsStatus {
                Section {
                    Text(alertsStatus)
                        .orreryText(.body)
                        .foregroundStyle(Color.orrery(.inkPrimary))
                        .accessibilityIdentifier("connection.alerts")
                } header: {
                    Text("Alerts").accessibilityAddTraits(.isHeader)
                }
            }
            switch snapshot.availability {
            case .blocked(let notice):
                Section {
                    Text(notice.title).orreryText(.bodyStrong)
                    Text(notice.detail).orreryText(.body)
                }
            default:
                let facts = ConnectionModel.sessionFacts(snapshot)
                if !facts.isEmpty {
                    Section {
                        ForEach(facts) { FactRowView(fact: $0) }
                    } header: {
                        Text("Session").accessibilityAddTraits(.isHeader)
                    }
                }
            }
        }
        .orreryScreenBackground()
        .navigationTitle(CompanionTab.connection.title)
        .accessibilityIdentifier("screen.connection")
    }
}
#endif
