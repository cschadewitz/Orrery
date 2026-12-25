// The app's root: three tabs, each a navigation stack, with the view-only notice leading every
// screen. It draws whatever snapshot it is given; where the snapshot comes from (the fixtures, or
// a live session through LiveCompanionView) is the app shell's business.

#if canImport(SwiftUI)
import OrreryDesign
import OrrerySession
import OrreryWire
import SwiftUI

#if canImport(UIKit)
import UIKit
#endif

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
    /// Answering and cancelling (#476), or nil where nothing can be sent.
    private let commands: CommandController?
    /// A run's files (#2548), or nil where none can be fetched.
    private let files: FileAccess?
    /// The person opened a run: a live session reads it on its own for its files.
    private let onOpenRun: (@MainActor (String) -> Void)?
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
        attentionRequests: Int = 0,
        commands: CommandController? = nil,
        files: FileAccess? = nil
    ) {
        self.load = load
        self.commands = commands
        self.files = files
        self.onOpenRun = nil
        self.onRetry = nil
        self.onOpenArtifact = nil
        self.external = nil
        self.attentionRequests = attentionRequests
        self.alertsStatus = nil
        Self.styleSystemBars()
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
        alertsStatus: String? = nil,
        commands: CommandController? = nil,
        files: FileAccess? = nil,
        onOpenRun: (@MainActor (String) -> Void)? = nil
    ) {
        self.load = nil
        self.commands = commands
        self.files = files
        self.onOpenRun = onOpenRun
        self.onRetry = onRetry
        self.onOpenArtifact = onOpenArtifact
        self.external = snapshot
        self.attentionRequests = attentionRequests
        self.alertsStatus = alertsStatus
        Self.styleSystemBars()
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
            .tabItem { Label(CompanionTab.attention.title, systemImage: "diamond") }
            .badge(AttentionModel.waiting(snapshot) ?? 0)
            .tag(CompanionTab.attention)

            NavigationStack(path: $runsPath) {
                RunsScreen(snapshot: snapshot, onRetry: { retry() })
                    .navigationDestination(for: CompanionRoute.self) { destination($0) }
            }
            .tabItem { Label(CompanionTab.runs.title, systemImage: "list.bullet") }
            .tag(CompanionTab.runs)

            NavigationStack {
                ConnectionScreen(snapshot: snapshot, alertsStatus: alertsStatus, onRetry: { retry() })
            }
            .tabItem { Label(CompanionTab.connection.title, systemImage: "antenna.radiowaves.left.and.right") }
            .tag(CompanionTab.connection)
        }
        .tint(Color.orrery(.accent))
        .onChange(of: attentionRequests) {
            tab = .attention
            attentionPath = []
        }
        // Every screen leads with the notice of what this phone may do (ScreenColumn draws it).
        .environment(
            \.viewOnlyNotice, ViewOnlyNoticeContext(synthetic: snapshot.isSynthetic, access: commands?.access ?? .readOnly))
        .environment(\.commandController, commands)
        .environment(\.fileAccess, files)
        .task(id: CommandController.sessionKey(snapshot)) { await commands?.update(snapshot) }
        .sheet(item: sheet) { sheet in
            if let commands { CommandSheetView(sheet: sheet, controller: commands) }
        }
    }

    /// The command sheet, over every tab. Swiping it away is the same as Don't send or Done.
    private var sheet: Binding<CommandController.Sheet?> {
        Binding(
            get: { commands?.sheet },
            set: { next in
                guard let commands else { return }
                if next == nil { commands.close() } else { commands.sheet = next }
            })
    }

    /// The tab bar in the tokens: the raised ground of the cards, ink for the tabs not chosen,
    /// the accent for the chosen one, and the waiting count on status-waiting (rule 6). The
    /// system's grey unselected tabs and red badge fall short of contrast on this ground.
    ///
    /// Raised, not the page's surface-base: a card row the bar cuts off at the bottom of the
    /// screen keeps one ground across the cut. On surface-base the audit measured such a row's
    /// text against the two grounds together (white card above the cut, the bar's base below)
    /// and failed its contrast.
    private static func styleSystemBars() {
        #if canImport(UIKit)
        let bar = UITabBarAppearance()
        bar.configureWithOpaqueBackground()
        bar.backgroundColor = OrreryColorToken.surfaceRaised.uiColor
        bar.shadowColor = OrreryColorToken.borderHairline.uiColor
        for item in [bar.stackedLayoutAppearance, bar.inlineLayoutAppearance, bar.compactInlineLayoutAppearance] {
            item.normal.iconColor = OrreryColorToken.inkSecondary.uiColor
            item.normal.titleTextAttributes = [.foregroundColor: OrreryColorToken.inkSecondary.uiColor]
            item.selected.iconColor = OrreryColorToken.accent.uiColor
            item.selected.titleTextAttributes = [.foregroundColor: OrreryColorToken.accent.uiColor]
            for state in [item.normal, item.selected] {
                state.badgeBackgroundColor = OrreryColorToken.statusWaiting.uiColor
                state.badgeTextAttributes = [.foregroundColor: OrreryColorToken.inkInverse.uiColor]
            }
        }
        UITabBar.appearance().standardAppearance = bar
        UITabBar.appearance().scrollEdgeAppearance = bar
        #endif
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
                .onAppear { onOpenRun?(runId) }
        case .artifact(let runId, let artifactId):
            ArtifactScreen(snapshot: snapshot, runId: runId, artifactId: artifactId)
                .onAppear { onOpenArtifact?(runId, artifactId) }
        case .file(let runId, let ref):
            FileScreen(snapshot: snapshot, runId: runId, ref: ref)
        }
    }
}
#endif
