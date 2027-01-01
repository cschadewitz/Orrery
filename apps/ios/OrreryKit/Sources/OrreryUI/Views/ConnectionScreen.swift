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
        ScreenColumn {
            CardSection {
                if let connection = snapshot.connection {
                    ConnectionLabel(connection.state)
                }
                if snapshot.isSynthetic {
                    Text(Words.syntheticPreview)
                        .orreryText(.label)
                        .foregroundStyle(Color.orrery(.inkSecondary))
                        .wrapsFully()
                }
                ForEach(ConnectionModel.connectionFacts(snapshot)) { FactRowView(fact: $0) }
                Button("Retry") { onRetry() }
                    .orreryButton()
            }
            if let alertsStatus {
                CardSection(header: "Alerts") {
                    Text(alertsStatus)
                        .orreryText(.body)
                        .foregroundStyle(Color.orrery(.inkPrimary))
                        .wrapsFully()
                        .accessibilityIdentifier("connection.alerts")
                }
            }
            switch snapshot.availability {
            case .blocked(let notice):
                CardSection {
                    Text(notice.title).orreryText(.bodyStrong).wrapsFully()
                    Text(notice.detail).orreryText(.body).wrapsFully()
                }
            default:
                let facts = ConnectionModel.sessionFacts(snapshot)
                if !facts.isEmpty {
                    CardSection(header: "Session") {
                        ForEach(facts) { FactRowView(fact: $0) }
                    }
                }
            }
        }
        .navigationTitle(CompanionTab.connection.title)
        .accessibilityIdentifier("screen.connection")
    }
}
#endif
