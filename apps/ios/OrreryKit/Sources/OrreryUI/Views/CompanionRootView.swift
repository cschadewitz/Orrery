// The app's root: three tabs, each a navigation stack, with the view-only notice under every
// screen. It draws whatever snapshot it is given; where the snapshot comes from (the fixtures, or
// a live session through LiveCompanionView) is the app shell's business.

#if canImport(SwiftUI)
import OrreryDesign
import OrrerySession
import OrreryWire
import SwiftUI

public struct CompanionRootView: View {
    private let load: (@MainActor () -> CompanionSnapshot)?
    private let onRetry: (@MainActor () -> Void)?
    private let onOpenArtifact: (@MainActor (String, String) -> Void)?
    /// A live session's snapshot, owned by the caller and redrawn whenever it changes.
    private let external: CompanionSnapshot?
    /// Bumped by each tapped attention alert: Attention opens at its root.
    private let attentionRequests: Int
    /// The Connection screen's line about alerts, when the app has alerts.
    private let alertsStatus: String?
    @State private var local: CompanionSnapshot
    @State private var tab: CompanionTab
    @State private var attentionPath: [CompanionRoute]
    @State private var runsPath: [CompanionRoute]

    /// - Parameters:
    ///   - initial: the destination to open, from `LaunchOptions.destination(in:)`.
    ///   - load: makes a fresh snapshot. Retry calls it; it is only ever a read.
    public init(
        snapshot: CompanionSnapshot,
        initial: (tab: CompanionTab, path: [CompanionRoute]) = (.attention, []),
        load: @escaping @MainActor () -> CompanionSnapshot,
        attentionRequests: Int = 0
    ) {
        self.load = load
        self.onRetry = nil
        self.onOpenArtifact = nil
        self.external = nil
        self.attentionRequests = attentionRequests
        self.alertsStatus = nil
        _local = State(initialValue: snapshot)
        _tab = State(initialValue: initial.tab)
        _attentionPath = State(initialValue: initial.tab == .attention ? initial.path : [])
        _runsPath = State(initialValue: initial.tab == .runs ? initial.path : [])
    }

    /// A live session's root: `snapshot` is redrawn as it changes; Retry and opening an artifact
    /// are handed to the session, and both are only ever reads.
    public init(
        live snapshot: CompanionSnapshot,
        onRetry: @escaping @MainActor () -> Void,
        onOpenArtifact: @escaping @MainActor (String, String) -> Void,
        attentionRequests: Int = 0,
        alertsStatus: String? = nil
    ) {
        self.load = nil
        self.onRetry = onRetry
        self.onOpenArtifact = onOpenArtifact
        self.external = snapshot
        self.attentionRequests = attentionRequests
        self.alertsStatus = alertsStatus
        _local = State(initialValue: snapshot)
        _tab = State(initialValue: .attention)
        _attentionPath = State(initialValue: [])
        _runsPath = State(initialValue: [])
    }

    private var snapshot: CompanionSnapshot { external ?? local }

    public var body: some View {
        TabView(selection: $tab) {
            NavigationStack(path: $attentionPath) {
                AttentionScreen(snapshot: snapshot, onRetry: { retry() })
                    .navigationDestination(for: CompanionRoute.self) { destination($0) }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) { ViewOnlyNotice(synthetic: snapshot.isSynthetic) }
            .tabItem { Label(CompanionTab.attention.title, systemImage: "diamond") }
            .badge(AttentionModel.waiting(snapshot) ?? 0)
            .tag(CompanionTab.attention)

            NavigationStack(path: $runsPath) {
                RunsScreen(snapshot: snapshot, onRetry: { retry() })
                    .navigationDestination(for: CompanionRoute.self) { destination($0) }
            }
            .safeAreaInset(edge: .bottom, spacing: 0) { ViewOnlyNotice(synthetic: snapshot.isSynthetic) }
            .tabItem { Label(CompanionTab.runs.title, systemImage: "list.bullet") }
            .tag(CompanionTab.runs)

            NavigationStack {
                ConnectionScreen(snapshot: snapshot, alertsStatus: alertsStatus, onRetry: { retry() })
            }
            .safeAreaInset(edge: .bottom, spacing: 0) { ViewOnlyNotice(synthetic: snapshot.isSynthetic) }
            .tabItem { Label(CompanionTab.connection.title, systemImage: "antenna.radiowaves.left.and.right") }
            .tag(CompanionTab.connection)
        }
        .tint(Color.orrery(.accent))
        .onChange(of: attentionRequests) {
            tab = .attention
            attentionPath = []
        }
    }

    private func retry() {
        if let load {
            local = load()
        } else {
            onRetry?()
        }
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
                .onAppear { onOpenArtifact?(runId, artifactId) }
        }
    }
}
#endif
