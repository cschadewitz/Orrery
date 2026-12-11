// The app's root: three tabs, each a navigation stack, with the view-only notice stacked under
// every screen. It draws whatever snapshot it is given; where the snapshot comes from (fixtures today,
// the transport later) is the app shell's business.

#if canImport(SwiftUI)
import OrreryDesign
import OrrerySession
import OrreryWire
import SwiftUI

public struct CompanionRootView: View {
    private let load: @MainActor () -> CompanionSnapshot
    @State private var snapshot: CompanionSnapshot
    @State private var tab: CompanionTab
    @State private var attentionPath: [CompanionRoute]
    @State private var runsPath: [CompanionRoute]

    /// - Parameters:
    ///   - initial: the destination to open, from `LaunchOptions.destination(in:)`.
    ///   - load: makes a fresh snapshot. Retry calls it; it is only ever a read.
    public init(
        snapshot: CompanionSnapshot,
        initial: (tab: CompanionTab, path: [CompanionRoute]) = (.attention, []),
        load: @escaping @MainActor () -> CompanionSnapshot
    ) {
        self.load = load
        _snapshot = State(initialValue: snapshot)
        _tab = State(initialValue: initial.tab)
        _attentionPath = State(initialValue: initial.tab == .attention ? initial.path : [])
        _runsPath = State(initialValue: initial.tab == .runs ? initial.path : [])
    }

    public var body: some View {
        TabView(selection: $tab) {
            withNotice {
                NavigationStack(path: $attentionPath) {
                    AttentionScreen(snapshot: snapshot, onRetry: { retry() })
                        .navigationDestination(for: CompanionRoute.self) { destination($0) }
                }
            }
            .tabItem { Label(CompanionTab.attention.title, systemImage: "diamond") }
            .badge(AttentionModel.waiting(snapshot) ?? 0)
            .tag(CompanionTab.attention)

            withNotice {
                NavigationStack(path: $runsPath) {
                    RunsScreen(snapshot: snapshot, onRetry: { retry() })
                        .navigationDestination(for: CompanionRoute.self) { destination($0) }
                }
            }
            .tabItem { Label(CompanionTab.runs.title, systemImage: "list.bullet") }
            .tag(CompanionTab.runs)

            withNotice {
                NavigationStack {
                    ConnectionScreen(snapshot: snapshot, onRetry: { retry() })
                }
            }
            .tabItem { Label(CompanionTab.connection.title, systemImage: "antenna.radiowaves.left.and.right") }
            .tag(CompanionTab.connection)
        }
        .tint(Color.orrery(.accent))
    }

    /// A tab's navigation stack with the view-only notice under it. The notice is stacked below
    /// the screen, not inset over it: content never scrolls beneath the notice, so no text sits
    /// half-hidden behind it at the largest text sizes.
    private func withNotice<Content: View>(@ViewBuilder _ content: () -> Content) -> some View {
        VStack(spacing: 0) {
            content()
            ViewOnlyNotice(synthetic: snapshot.isSynthetic)
        }
    }

    private func retry() {
        snapshot = load()
    }

    @ViewBuilder
    private func destination(_ route: CompanionRoute) -> some View {
        switch route {
        case .approval(let index):
            ApprovalSummaryScreen(snapshot: snapshot, index: index)
        case .run(let runId):
            RunDetailScreen(snapshot: snapshot, runId: runId)
        case .artifact(let runId, let artifactId):
            ArtifactScreen(snapshot: snapshot, runId: runId, artifactId: artifactId)
        }
    }
}
#endif
