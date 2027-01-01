// The app shell. A thin target: it picks a data source and hands it to OrreryUI.
//
// Live by default: Pairing until a credential is in the Keychain, then the session over the one
// origin pinned at pairing (LiveCompanionView). The shared fixtures, bundled from
// packages/protocol/fixtures/mobile-v1/ by project.yml and labelled "Synthetic preview" on every
// screen, are played instead when a launch argument names a fixture screen or connection, which
// is how the simulator tests open each screen:
//
//     -orrery-screen run-detail -orrery-connection offline
//
// Attention alerts (#475): the app delegate installs the ORRERY_ATTENTION category and the tap
// router before launch finishes, and hands the device token to the live model. With fixtures, a
// tapped alert opens Attention (no read is made), and `-orrery-request-notifications` asks for
// alerts at launch so the simulator push test (AppUITests/PushNotificationTests.swift) can run.
//
// Commands (#476): `-orrery-commands on|read-only|no-key` plays a fixture phone that may cancel
// (gate answers stay on the desktop, except a phone gate's), one that is view only, or one paired without a confirmation
// key. With `-orrery-phone-gate` as well, Attention leads with a phone gate (protocol 2.172,
// `phone-gates.json`) that the fixture phone may answer Continue or Stop the run. The fixture flow
// signs nothing and sends nothing.
//
// A run's files (#2548): `-orrery-files on|names-only` plays a daemon that names files to the phone,
// with or without their contents. The one picture the fixture has is written to the temporary folder.
//
// The Watch app (#2480) is fed by WatchBridge, started here before launch finishes so a refresh from
// the Watch can start the app in the background. Fixture launches do not start it.

import OrreryPairing
import OrreryPush
import OrreryTransport
import OrreryUI
import OrreryVault
import SwiftUI
import UIKit

@main
struct OrreryCompanionApp: App {
    @UIApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @State private var fixtureAttentionRequests = 0
    private let arguments = ProcessInfo.processInfo.arguments
    private let options = LaunchOptions(arguments: ProcessInfo.processInfo.arguments)

    var body: some Scene {
        WindowGroup {
            root
        }
    }

    private var usesFixtures: Bool {
        arguments.contains("-orrery-screen") || arguments.contains("-orrery-connection") || arguments.contains("-orrery-fixtures")
    }

    @ViewBuilder
    private var root: some View {
        if usesFixtures {
            fixtureRoot
        } else {
            LiveCompanionView(model: LiveApp.model)
                .task { AttentionNotificationRouter.shared.setHandler { LiveApp.model.notificationTapped($0) } }
        }
    }

    @ViewBuilder
    private var fixtureRoot: some View {
        let options = self.options
        if let source = FixtureBundle.source(options) {
            let snapshot = FixtureBundle.snapshot(source, options)
            CompanionRootView(
                snapshot: snapshot,
                initial: options.destination(in: source.snapshot()),
                load: { FixtureBundle.snapshot(source, options) },
                attentionRequests: fixtureAttentionRequests,
                commands: FixtureBundle.commands(options),
                files: FixtureBundle.files(options).map { FileAccess(service: $0) })
            .task {
                AttentionNotificationRouter.shared.setHandler { tap in
                    if tap == .attention { fixtureAttentionRequests += 1 }
                }
                if arguments.contains("-orrery-request-notifications") {
                    _ = await SystemAlertPlatform().requestAuthorization()
                }
            }
        } else {
            Text("The bundled fixtures could not be read.")
                .padding()
        }
    }
}

@MainActor
enum LiveApp {
    /// One model for the process: the Keychain credential, the Secure Enclave key (a software key
    /// on the simulator), the protected cache file and URLSession with redirects refused.
    static let model: LiveCompanionModel = {
        let cache: any SummaryCacheStore =
            (try? FileSummaryCache.standard()) ?? FileSummaryCache(
                url: FileManager.default.temporaryDirectory.appendingPathComponent("summaries.json"))
        let version = Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.0.0"
        let dependencies = LiveDependencies(
            vault: KeychainCredentialVault(),
            keys: platformDeviceKeyStore(),
            cache: cache,
            http: URLSessionHTTP(),
            sockets: URLSessionSockets(),
            device: DeviceDescription(name: UIDevice.current.name, appVersion: version),
            push: PushDependencies(
                platform: SystemAlertPlatform(), store: DefaultsPushStateStore(), environment: pushEnvironment,
                topic: Bundle.main.bundleIdentifier ?? ""),
            // The confirmation key (#476): Secure Enclave, user presence; a software key on the simulator.
            confirmKeys: platformConfirmationKeyStore(),
            pendingCommands: KeychainPendingCommandStore(),
            // A run's files (#2548): their own connection, which takes a whole piece and stops with
            // the screen. Without a caches folder there are no previews.
            files: (try? FileCache.standard()).map { cache in
                FileDependencies(
                    cache: cache, http: URLSessionHTTP(timeout: 30, maxBodyBytes: FileFetcher.replyBytes, stopsWhenCancelled: true),
                    cost: SystemNetworkCost())
            })
        return LiveCompanionModel(dependencies: dependencies)
    }()

    /// The APNs environment of this build's `aps-environment`, read from its embedded profile.
    static var pushEnvironment: PushEnvironment? {
        let profile = Bundle.main.url(forResource: "embedded", withExtension: "mobileprovision")
            .flatMap { try? Data(contentsOf: $0) }
            .map { [UInt8]($0) }
        #if targetEnvironment(simulator)
        return PushEnvironment.resolve(profile: profile, simulator: true)
        #else
        return PushEnvironment.resolve(profile: profile, simulator: false)
        #endif
    }
}

/// The remote notification callbacks SwiftUI has no modifier for.
@MainActor
final class AppDelegate: NSObject, UIApplicationDelegate {
    /// No launch argument asks for the fixtures.
    private static var isLive: Bool {
        let fixtureFlags: Set<String> = ["-orrery-screen", "-orrery-connection", "-orrery-fixtures"]
        return fixtureFlags.isDisjoint(with: ProcessInfo.processInfo.arguments)
    }

    func application(
        _ application: UIApplication, willFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        AttentionNotifications.install()
        if Self.isLive { WatchBridge.shared.start(LiveApp.model) }
        return true
    }

    func application(_ application: UIApplication, didRegisterForRemoteNotificationsWithDeviceToken deviceToken: Data) {
        guard Self.isLive else { return }
        LiveApp.model.pushTokenArrived([UInt8](deviceToken))
    }

    func application(_ application: UIApplication, didFailToRegisterForRemoteNotificationsWithError error: any Error) {
        // No token (the simulator without signing, or no network): nothing is registered, and the
        // next launch asks again. The error is not shown or kept.
    }
}

enum FixtureBundle {
    /// The command flow over the bundled `commands.json`: it signs and sends nothing. One per
    /// launch, so the sheet it shows survives redraws.
    @MainActor
    static func commands(_ options: LaunchOptions) -> CommandController? {
        if let made = controller { return made }
        guard let url = Bundle.main.url(forResource: "commands", withExtension: "json"),
            let data = try? Data(contentsOf: url)
        else { return nil }
        var gates: Data?
        if options.phoneGate {
            guard let url = Bundle.main.url(forResource: "phone-gates", withExtension: "json"),
                let read = try? Data(contentsOf: url)
            else { return nil }
            gates = read
        }
        guard let service = try? FixtureCommandService(commands: data, phoneGates: gates) else { return nil }
        let made = CommandController(
            service: service, hasConfirmationKey: options.hasConfirmationKey, host: "orrery-host.example.invalid",
            synthetic: true)
        controller = made
        return made
    }

    @MainActor private static var controller: CommandController?

    /// The screens' packets, naming files when `-orrery-files` asks for it.
    @MainActor
    static func snapshot(_ source: FixtureDataSource, _ options: LaunchOptions) -> CompanionSnapshot {
        let snapshot = source.snapshot(options.connection, commands: options.commands)
        guard let mode = options.files, let service = files(options) else { return snapshot }
        return service.naming(in: snapshot, mode)
    }

    /// The files over the bundled `files.json`: nothing is fetched. One per launch.
    @MainActor
    static func files(_ options: LaunchOptions) -> FixtureFileService? {
        guard options.files != nil else { return nil }
        if let made = fileService { return made }
        guard let url = Bundle.main.url(forResource: "files", withExtension: "json"), let data = try? Data(contentsOf: url)
        else { return nil }
        fileService = try? FixtureFileService(
            files: data, folder: FileManager.default.temporaryDirectory.appendingPathComponent("fixture-files", isDirectory: true))
        return fileService
    }

    @MainActor private static var fileService: FixtureFileService?

    /// The fixtures copied into the app bundle as resources, read through the strict decoder.
    /// With `-orrery-phone-gate`, Attention is `phone-gates.json`'s.
    static func source(_ options: LaunchOptions = LaunchOptions()) -> FixtureDataSource? {
        guard let packets = Bundle.main.url(forResource: "packets", withExtension: "json"),
            let local = Bundle.main.url(forResource: "local", withExtension: "json"),
            let source = try? FixtureDataSource(packets: Data(contentsOf: packets), local: Data(contentsOf: local))
        else { return nil }
        guard options.phoneGate else { return source }
        guard let gates = Bundle.main.url(forResource: "phone-gates", withExtension: "json"),
            let data = try? Data(contentsOf: gates)
        else { return nil }
        return try? source.withPhoneGates(data)
    }
}
