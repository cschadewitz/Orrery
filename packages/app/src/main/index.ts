/**
 * Electron main process. Owns the daemon connection, the preferences file, the application
 * menu and the window; the renderer only sees what the preload bridge exposes.
 *
 * Which daemon, in order: `ORRERY_DAEMON_URL`, then the saved endpoint, then the daemon inside a
 * packaged app over a verified first-run selection or explicit ORRERY_WORKSPACE. Without an
 * explicit target or verified selection the app opens disconnected for setup. This file
 * owns the composition; `daemon-process.ts` is Electron-
 * free so that it can be tested as a plain module. **Which store that daemon serves is
 * `./workspace.ts`'s**, because it can change while the app is running (#164), and every
 * bridge call waits on the switch rather than on a promise that resolved once at startup.
 *
 * The other thing that arrives from outside is an `orrery://` URL (#165). The three ways an
 * operating system delivers one — a cold start's `argv`, `open-url`, `second-instance` —
 * are folded into `./deep-link.ts` here and resolved by one route table in the renderer.
 *
 * The window loads the built renderer from `dist/renderer` unless `ORRERY_RENDERER_URL` is
 * set, which is what `pnpm --filter @orrery/app dev` does to point it at the Vite dev
 * server for hot reload (scripts/dev.js).
 */
import { callScopedPermission } from "../client/scoped-permission-client.js";
import type { ScopedPermissionMethod } from "@orrery/protocol";
import { z } from "zod";
import { createDiagnosticsInitializer } from "./diagnostics/initialize.js";
import { createManagedMacReplacementStartup } from "./mac-managed-replacement-startup.js";
import { MacAppWriterBarrier } from "./mac-app-writer-barrier.js";
import { diagnosticsAddonPath } from "./diagnostics/native-addon.js";
import type { OwnedDiagnosticObservation } from "./diagnostics/source-producers.js";
import { FirstRunSetup } from "./first-run/setup.js";
import { installFirstRunIPC, startFirstRunWorkspace } from "./first-run/ipc.js";
import { FirstRunRefusal } from "./first-run/refusal.js";
import { SavedConfiguration } from "./first-run/settle-save.js";
import type { DiagnosticsResult } from "../diagnostics-contract.js";
import { AdmissionIntents, AdmissionIntentController, protectedStorageBridgeError } from "./admission-intents.js";
import { intentTarget } from "./intent-target.js";
import { RecoveryIntentController, RecoveryIntents } from "./recovery-intents.js";
import { GuidedLaunchAdapter } from "./guided-launch-adapter.js";
import { WorkflowManage } from "./workflow-manage.js";
import { WorkflowLaunchFence } from "./workflow-launch-fence.js";
import type { LaunchReview, PreflightParams } from "../configuration-launch-contract.js";
import {
  ConfigGetResultSchema,
  RunsAdmitResultSchema,
  ServerPathSchema,
  TemplateCatalogSchema,
  WorkflowsListResultSchema,
  discoveredOperations,
} from "@orrery/protocol";
import { ConnectionTarget, ConnectionRefusal, connectionFailure, callInConnection } from "./connection-target.js";
import { evalsBindingHandlers } from "./evals-binding.js";
import { memoryBindingHandlers } from "./memory-binding.js";
import { uiBindingHandlers, type UiConnectionFacts } from "./ui-binding.js";
import { RemoteProfiles } from "./remote-profiles.js";
import { CredentialSetupRefusal } from "./remote-credentials.js";
import { authenticationCode } from "../client/auth.js";
import { HttpsConnections } from "./https-connections.js";
import { electronActions, wireFileActions } from "./files/actions-wiring.js";
import { AppFiles } from "./files/app-files.js";
import { wireCurrentFiles } from "./files/current-wiring.js";
import { FileActions } from "./files/file-actions.js";
import { OpenedCopies } from "./files/opened-copies.js";
import { callingWindow, followWindow, registerFileScheme, serveFileScheme } from "./files/window-wiring.js";
import { AgentSignIns } from "./agent-sign-ins.js";
import { ServerUpdater } from "./server-update.js";
import { isUpdateAction, prepareDrafts } from "./update-ipc.js";
import { Updates, type UpdateGuards } from "./updates.js";
import { TypedText, type TypedTextWindow } from "./typed-text.js";
import { AutoUpdates, idleThreshold } from "./auto-updates.js";
import { MacUpdateWindows } from "./mac-update-windows.js";
import { MacUpdateGuards } from "./mac-update-guards.js";
import { installMacUpdateIPC } from "./mac-update-application.js";
import { createManagedMacUpdateApplication } from "./mac-managed-update-application.js";
import { createManagedMacNativeProviders } from "./mac-native-providers.js";
import { updateDriver } from "./update-driver.js";
import {
  LAUNCH_RECEIPTS_DIR,
  PROVENANCE_DIR,
  recordLaunchReceipt,
  recordVerifiedDownload,
} from "./update-provenance.js";
import { SUPERVISOR_RESOURCE, superviseUpdate } from "./update-supervisor.js";
import { launchNotSentBridgeError } from "./launch-not-sent.js";
import { fencePaletteStart, NEVER_ADMITTED } from "./palette-start.js";
import { isDebInstall, LinuxReleaseWatch } from "./linux-release-notice.js";
import { executableMatchesPackage, LinuxPackageRestart, readInstalledDebVersion } from "./linux-package-restart.js";
import { basename, dirname, join } from "node:path";
import { existsSync, readFileSync, statSync } from "node:fs";
import { windowIcon } from "./window-icon.js";
import { carryLegacyUserData } from "./legacy-user-data.js";
import { windowsDirectory, windowsPrivateChild, windowsWrite } from "@orrery/protocol/first-run-fence";
import { removeLegacyUpdaterCache } from "./legacy-updater-cache.js";
import { revealWarning, revealWhenReady } from "./window-reveal.js";
import { fileURLToPath } from "node:url";
import {
  app,
  BrowserWindow,
  dialog,
  ipcMain,
  Menu,
  nativeTheme,
  Notification,
  safeStorage,
  powerMonitor,
  autoUpdater,
  systemPreferences,
  clipboard,
  net,
  protocol,
  session,
  shell,
  webContents,
} from "electron";
import { rawTokens, type ThemeId } from "@orrery/design";
import type { FilesListParams, NotificationMessage } from "@orrery/protocol";
import type {
  AlertItem,
  AlertsUpdate,
  BoundCoordinatorActionsDecideParams,
  BoundCoordinatorActionsListParams,
  BridgeResult,
  ConnectionSnapshot,
  WorkspaceSnapshot,
} from "../bridge.js";
import { BindingRefusal, decideBound, listBound, type BindingSource } from "./coordinator-actions-binding.js";
import { dashboardBindingHandlers } from "./dashboard-binding.js";
import { assertExpectedConnection } from "./expected-connection.js";
import { DEFAULT_DAEMON_URL, DaemonClient, DaemonClientError } from "../client/daemon-client.js";
import { callTemplate } from "../client/template-client.js";
import type { TemplateMethod } from "../template-bridge.js";
import type { WorkflowDraftMethodName } from "../workflow-draft-bridge.js";
import { callWorkflowDraft } from "../client/workflow-draft-client.js";
import { loadStarters } from "../workflow-starters.js";
import {
  daemonEndpoint,
  type DaemonConnectionRequest,
  type LoginApprovalView,
  type ProfileResult,
  type TailnetMachinesView,
} from "../daemon-connection.js";
import {
  httpsConnectionsEnabled,
  readTailnet,
  setProcessOptIns,
  tailnetEnabled,
  tailnetHttpsEnabled,
} from "@orrery/protocol/tailnet";
import { connectionOffers, whileHttpsConnectionsOffered } from "./https-gate.js";
import { updateGoBackEnabled } from "@orrery/protocol/update-go-back";
import { remoteFilesEnabled } from "@orrery/protocol/remote-files";
import {
  linuxServerRoot,
  restartInvocation,
  windowsServerRoot,
  windowsSshBootstrap,
  windowsUpdateInvocation,
} from "@orrery/protocol/server-setup";
import { isLoopbackDaemon, LocalDaemonToken } from "../client/auth.js";
import { PreferencesFile } from "../preferences/preferences-file.js";
import type { Preferences, ThemePreference } from "../preferences/schema.js";
import { hostname } from "node:os";
import { appMenuTemplate, type RelayMenuItem } from "./app-menu.js";
import { CoordinatorRelayClient, type RelayLocal, type RelayRemote } from "./coordinator-relay.js";
import { RelaySwitches } from "./coordinator-relay-switch.js";
import { liveReviewParent, reviewRelayStart } from "./relay-review.js";
import { hasTitleBarOverlay, MIN_WINDOW_SIZE, titleBarOverlay, windowChrome } from "./window-chrome.js";
import { gtkThemeFor } from "./linux-gtk-theme.js";
import { createAlerts, type AlertTier } from "./alerts.js";
import { ConnectionMachine } from "./connection-state.js";
import { DeepLinkQueue, ORRERY_SCHEME, protocolClientArgs, urlFromArgv } from "./deep-link.js";
import { findBundledDaemon, startBundledDaemon } from "./daemon-process.js";
import { DaemonRestart, readRestartWork, restartServer } from "./daemon-restart.js";
import { locateLocalCommand } from "./first-run/agent-preflight.js";
import { AGENT_PRESETS, type AgentCommandLookup } from "../agent-presets.js";
import { parseLocalSignInRequest, signInLocalAgent, type LocalSignInPlan } from "./local-agent-sign-in.js";
import { StoreSwitchRestart, takeStoreSwitchRequest, writeStoreSwitchRequest } from "./store-switch.js";
import { storeRoot, Workspace } from "./workspace.js";
import { Fleet, alertScope, labelAlerts, type FleetTarget, type FocusedMachine } from "./fleet.js";
import { shownBindings, shownHttpsBindings, TailnetPresenceWatch } from "./tailnet-presence.js";
import { httpsTargets, openWatchedHttps } from "./watched-https.js";
import { triggersBindingHandlers } from "./triggers-binding.js";
import { hooksBindingHandlers } from "./hooks-binding.js";
import { serverTemplateDigests } from "@orrery/protocol/server-workflows";
import { HostWorkflows } from "./host-workflows.js";
import { enrollFromTailnet } from "./remote-tailnet-enroll.js";
import { MAX_WATCHED_MACHINES } from "../preferences/schema.js";

// One running app per settings folder. Taken first, so only the instance that holds it carries
// settings across below; a second launch never writes there and quits (see `!primary`).
const primary = app.requestSingleInstanceLock();

// Before anything reads or writes the settings folder: a packaged app's first launch under
// the new name brings the saved preferences and remote profiles over from the old folder.
// A failure leaves the new folder as it is and the app starts with defaults.
if (app.isPackaged && primary) {
  try {
    carryLegacyUserData(
      app.getPath("userData"),
      process.platform === "win32"
        ? {
            // First-run setup trusts the receipt on Windows only when it is private to this user.
            writeReceipt: (target, text) => {
              // As setup writes its own receipt: a private folder, made here or checked if an
              // interrupted attempt already made it, then a private write placed by replacement,
              // so the receipt is either absent or whole. The carry calls this only when absent.
              if (existsSync(dirname(target))) windowsDirectory(dirname(target));
              else windowsPrivateChild(dirname(target));
              windowsWrite(target, text, true);
            },
          }
        : {},
    );
  } catch (error) {
    console.error(`settings from the previous app name were not copied: ${(error as Error).message}`);
  }
}
// The Windows updater's cache under the pre-rename name is nobody's now; remove it once.
if (app.isPackaged && process.platform === "win32") removeLegacyUpdaterCache(process.env.LOCALAPPDATA);

// Mount synchronously before producers. Selected workspace/configuration roots are
// enrolled before their first producer; replacement activation remains held below.
// The updater only ever replaces a packaged app, and only a packaged app carries the
// native storage addon this gate needs, so unpackaged Electron (development, the app
// smoke tests) never mounts it and starts like Linux and Windows do.
const appWriterRoot = app.getPath("userData");
const appWriters = new MacAppWriterBarrier();
const macReplacement =
  process.platform === "darwin" && app.isPackaged
    ? createManagedMacReplacementStartup({
        control: join(dirname(appWriterRoot), basename(appWriterRoot) + "-native-replacement"),
        appRoot: appWriterRoot,
        safeStorage,
      })
    : undefined;
/**
 * The directory-bound new-file creation addon for the daemon's own file executor on macOS and
 * Windows (#1034), when this build carries it; without it the daemon keeps the best-effort path.
 */
const ownedFsAddon = (() => {
  const path = diagnosticsAddonPath("owned_fs", {
    platform: process.platform,
    arch: process.arch,
    electron: process.versions.electron !== undefined,
    ...(process.resourcesPath ? { resourcesPath: process.resourcesPath } : {}),
  });
  return path !== undefined && existsSync(path) ? path : undefined;
})();
const ordinaryStartupAllowed = () =>
  appWriters.admitting && (!macReplacement || macReplacement.bootstrap.ordinaryAllowed);
function assertOrdinaryStartup(): void {
  if (!ordinaryStartupAllowed()) throw new Error("Native replacement recovery keeps protected startup closed");
}

// Existing run completion and observation remain available during the reserved drain.
// New admissions and app/configuration mutations still require the open window.
const drainCompletionChannels = new Set([
  "orrery:hello",
  "orrery:runs.list",
  "orrery:runs.get",
  "orrery:runs.events",
  "orrery:inputs.list",
  "orrery:claims.list",
  "orrery:artifacts.list",
  "orrery:artifacts.get",
  "orrery:search",
  "orrery:agents.list",
  "orrery:agents.detect",
  "orrery:operator.hostResources",
  "orrery:workflows.list",
  "orrery:workflows.get",
  "orrery:config.get",
  "orrery:plans.list",
  "orrery:plan.get",
  "orrery:items.list",
  "orrery:schedule.get",
  "orrery:schedule.explain",
  "orrery:dependencies.list",
  "orrery:risks.list",
  "orrery:decisions.list",
  "orrery:journal.list",
  "orrery:inputs.revise",
  "orrery:inputs.revisionPending",
  "orrery:inputs.replaceRevision",
  "orrery:inputs.answer",
  "orrery:runs.cancel",
  "orrery:runs.resume",
  // Recovery reads and side-effect reviews finish existing work; starting an attempt does not.
  "orrery:runs.recovery",
  "orrery:runs.reviewEffect",
  "orrery:runs.restoreFiles",
]);
function assertDispatchAllowed(channel: string): void {
  if (
    ordinaryStartupAllowed() ||
    (appWriters.admitting &&
      workspace.macUpdateReserved &&
      macReplacement?.bootstrap.existingWorkAllowed &&
      drainCompletionChannels.has(channel))
  )
    return;
  assertOrdinaryStartup();
}

/** Bind to MacClosedWindowCommit only with the real native session/root inventory.
 * The barrier seals synchronously; outstanding storage work retains kernel ownership. */
export async function pauseMacUpdateAppWriters(signal: AbortSignal): Promise<boolean> {
  if (!macReplacement || signal.aborted) return false;
  stopDiagnosticObservations();
  const paused = await appWriters.pause(
    () => diagnosticsInitializer.close(),
    () => macReplacement.releasePausedAppWriter(),
  );
  return paused && !signal.aborted;
}

/** The recovery shell's one action, offered only when the update-protection records are lost
 * or unreadable and record no attempt; docs/archive/implementation/mac-closed-window-fixed-path.md. */
async function offerUpdateProtectionReset(startup: NonNullable<typeof macReplacement>): Promise<void> {
  const { response } = await dialog.showMessageBox({
    type: "warning",
    title: "Update protection needs a reset",
    message: "Orrery's update-protection records are missing or damaged",
    detail:
      "This happens when Orrery's data folder is restored or moved without the recovery folder kept " +
      "beside it, or when that folder is removed. No update is recorded as in progress. Resetting " +
      "replaces the records and restarts Orrery; workspaces, settings and keychain items are kept.",
    buttons: ["Keep", "Reset and restart"],
    defaultId: 0,
    cancelId: 0,
  });
  if (response !== 1) return;
  if (await startup.reset()) {
    app.relaunch();
    app.quit();
    return;
  }
  dialog.showErrorBox(
    "Update protection could not be reset",
    "Protected startup remains closed. Quit any other Orrery process, then open Orrery again.",
  );
}

const preferences = new PreferencesFile(join(app.getPath("userData"), "preferences.json"));
// The app's experimental features (#1225), read once: a change in App preferences takes effect at
// the next start, so every window and handler in this process sees the same answer.
setProcessOptIns(preferences.read().experimental ?? {});
{
  // Before the app is ready, while GTK can still take it: the menu bar's theme (#1109).
  const gtkTheme = gtkThemeFor(process.platform, preferences.read().theme, process.env);
  if (gtkTheme) process.env.GTK_THEME = gtkTheme;
}
/** Saved SSH profiles, their pinned host keys and sealed credentials (#874). Main only. */
/** The last Tailscale SSH approval page each profile was sent to (#1228), already checked. */
const loginApprovals = new Map<string, string>();
/** Agent sign-ins on managed servers (#1236), each bound to the window that started it. */
const agentSignIns = new AgentSignIns();
/** Local agents' sign-ins from "Connect an agent" (#1372), on a channel of their own. */
const LOCAL_SIGN_IN_CHANNEL = "orrery:agentConnect.signInPrompt";
const LOCAL_SIGN_IN_PROFILE = "local";
const localSignIns = new AgentSignIns(LOCAL_SIGN_IN_CHANNEL);
const remoteProfiles = new RemoteProfiles({
  dir: join(app.getPath("userData"), "remote-daemons"),
  cipher: safeStorage,
  // Phase and refusal code only: ssh's own output never reaches the console or the renderer.
  onTunnelState: (id, state) => {
    if (state.phase === "reconnecting" || state.phase === "failed")
      console.error(`ssh tunnel for profile ${id}: ${state.phase} (${state.refusal})`);
  },
  // Tailscale SSH check mode (#1228): the page is kept here and opened only on the person's
  // click; the renderer learns which profile waits and the page's host, never the URL.
  onLoginApproval: (profileId, url) => {
    loginApprovals.set(profileId, url);
    const approval: LoginApprovalView = { profileId, host: new URL(url).host };
    for (const win of BrowserWindow.getAllWindows())
      if (!win.isDestroyed()) win.webContents.send("orrery:profiles.loginApproval", approval);
  },
});

/**
 * Saved HTTPS connections (#1646): a daemon's https URL and the credential issued for this app,
 * sealed like a profile's. Only with the `tailnet-https` flag, like the ingress they reach, or
 * the incubating `docker-images` flag, for a containerized daemon's proxy socket (#1863).
 */
const httpsConnections = new HttpsConnections({
  dir: join(app.getPath("userData"), "https-daemons"),
  cipher: safeStorage,
  inUse: (connection) => {
    const target = workspace.connectionTarget;
    return target.source === "saved" && !target.profile && target.url === connection.url;
  },
});

/** The dev server's URL when `scripts/dev.js` started one; undefined in a packaged app. */
const rendererUrl = process.env.ORRERY_RENDERER_URL;

// Capture and native recovery remain unavailable until independent/native review.
// This controller is separate from admission intents, daemon hello and execution keys.
const diagnosticsInitializer = createDiagnosticsInitializer({
  root: join(app.getPath("userData"), "diagnostics"),
  safeStorage,
  chooseDestination: async () => {
    const result = await dialog.showSaveDialog({
      title: "Save diagnostic preview",
      defaultPath: "orrery-diagnostics.json",
      filters: [{ name: "Diagnostic JSON", extensions: ["json"] }],
    });
    return result.canceled ? undefined : result.filePath;
  },
});
const diagnostics = diagnosticsInitializer.controller;
let diagnosticsStopping = false;
let powerObservationMounted = false;
function observeDiagnostic(...fact: OwnedDiagnosticObservation): void {
  if (!diagnosticsStopping && appWriters.admitting && (!macReplacement || macReplacement.bootstrap.existingWorkAllowed))
    diagnosticsInitializer.observer(...fact);
}
const observeSuspend = () => observeDiagnostic("lifecycle", "sleep_observed");
const observeResume = () => observeDiagnostic("lifecycle", "wake_observed");
function stopDiagnosticObservations(): void {
  if (diagnosticsStopping) return;
  observeDiagnostic("lifecycle", "app_stopping");
  diagnosticsStopping = true;
  if (powerObservationMounted) {
    powerMonitor.removeListener("suspend", observeSuspend);
    powerMonitor.removeListener("resume", observeResume);
    powerObservationMounted = false;
  }
}
diagnostics.subscribe((status) => {
  for (const win of BrowserWindow.getAllWindows())
    if (!win.isDestroyed()) win.webContents.send("orrery:diagnostics.changed", status);
});
const diagnosticWindowGenerations = new Map<number, number>();
let diagnosticConsentGeneration = 0;
const diagnosticHandle = (
  method: string,
  schema: z.ZodType,
  run: (params: unknown) => unknown,
  disposalOnly = false,
): void => {
  ipcMain.handle(`orrery:diagnostics.${method}`, async (event, params: unknown, epoch: number): Promise<unknown> => {
    try {
      assertOrdinaryStartup();
      const win = BrowserWindow.fromWebContents(event.sender);
      const generation = diagnosticWindowGenerations.get(event.sender.id) ?? 0;
      const consentGeneration = diagnosticConsentGeneration;
      const frame = event.senderFrame;
      const currentSender = () =>
        win &&
        !win.isDestroyed() &&
        BrowserWindow.getAllWindows().length === 1 &&
        event.senderFrame === event.sender.mainFrame &&
        frame === event.sender.mainFrame &&
        generation === (diagnosticWindowGenerations.get(event.sender.id) ?? 0);
      if (!currentSender()) return { ok: false, code: "stale_export" } satisfies DiagnosticsResult<never>;
      if (
        !win ||
        win.isDestroyed() ||
        event.senderFrame !== event.sender.mainFrame ||
        (!disposalOnly && epoch !== workspace.connectionTarget.epoch)
      )
        return { ok: false, code: "stale_export" } satisfies DiagnosticsResult<never>;
      const parsed = schema.safeParse(params);
      if (!parsed.success) return { ok: false, code: "refused" } satisfies DiagnosticsResult<never>;
      // Exact-handle disposal grants no capture, content, picker or Save authority.
      // A workspace switch may revoke its old target epoch before export cancellation;
      // cancel the frozen report from this same verified document without initialization.
      if (disposalOnly) return await appWriters.run(() => run(parsed.data));
      // Opt-out revokes in the controller before any initialization wait. Its
      // current sender, target and strict consent parameters were verified above.
      if (method === "setEnabled" && (parsed.data as { enabled: boolean }).enabled === false) {
        diagnosticConsentGeneration++;
        return await appWriters.run(() => run(parsed.data));
      }
      return await appWriters.run(async () => {
        await diagnosticsInitializer.initialize();
        if (
          !currentSender() ||
          epoch !== workspace.connectionTarget.epoch ||
          (method === "setEnabled" && consentGeneration !== diagnosticConsentGeneration)
        )
          return { ok: false, code: "stale_export" } satisfies DiagnosticsResult<never>;
        return await run(parsed.data);
      });
    } catch {
      return { ok: false, code: "unavailable" } satisfies DiagnosticsResult<never>;
    }
  });
};
const noDiagnosticParams = z.undefined();
const opaqueDiagnosticHandle = z.string().uuid();
diagnosticHandle("status", noDiagnosticParams, () => ({ ok: true, value: diagnostics.status() }));
diagnosticHandle("setEnabled", z.object({ enabled: z.boolean(), scopeVersion: z.literal(1) }).strict(), (params) => {
  const choice = params as { enabled: boolean; scopeVersion: number };
  return diagnostics.setEnabled(choice.enabled, choice.scopeVersion);
});
diagnosticHandle("setMinutes", z.object({ minutes: z.number().int().min(1).max(15) }).strict(), (params) =>
  diagnostics.setMinutes((params as { minutes: number }).minutes),
);
diagnosticHandle("prepareExport", z.object({ source: z.enum(["current", "previous"]) }).strict(), (params) =>
  diagnostics.prepareExport((params as { source: "current" | "previous" }).source),
);
diagnosticHandle(
  "cancelExport",
  z.object({ handle: opaqueDiagnosticHandle }).strict(),
  (params) => diagnostics.cancelExport((params as { handle: string }).handle),
  true,
);
diagnosticHandle("chooseDestination", z.object({ handle: opaqueDiagnosticHandle }).strict(), (params) =>
  diagnostics.chooseDestination((params as { handle: string }).handle),
);
diagnosticHandle(
  "save",
  z.object({ handle: opaqueDiagnosticHandle, destinationToken: opaqueDiagnosticHandle }).strict(),
  (params) => {
    const choice = params as { handle: string; destinationToken: string };
    return diagnostics.save(choice.handle, choice.destinationToken);
  },
);
diagnosticHandle("discardPrevious", noDiagnosticParams, () => diagnostics.discardPrevious());
diagnosticHandle("retryCleanup", noDiagnosticParams, () => diagnostics.retryCleanup());
diagnosticHandle("acknowledgeUnknown", z.object({ operationHandle: opaqueDiagnosticHandle }).strict(), (params) =>
  diagnostics.acknowledgeUnknown((params as { operationHandle: string }).operationHandle),
);

/* ---------- one app, one window onto a store ---------- */

/**
 * A second launch is not a second app. Without the lock, following an `orrery://` link on
 * Windows or Linux starts another process with another window onto the same store — two
 * copies of one run tree, and the link opening in the one nobody was looking at. With it,
 * the second process exits and hands its command line to this one as `second-instance`
 * (#165); macOS never starts a second process and sends `open-url` instead.
 */

const deepLinks = new DeepLinkQueue();

/** The URL this process was started for, on the platforms that put it in the command line. */
deepLinks.offer(urlFromArgv(process.argv));

/* ---------- the daemon ---------- */

/**
 * Every bridge call answers rather than rejects: a rejection over the context bridge reaches
 * the renderer as a stringified `Error` with the main process's stack, which no screen can
 * render. See `../bridge.ts`.
 *
 * `workspace.ready()` is what the old `daemonReady` promise was, awaited on every call
 * rather than only on the first ones: the app can be re-pointed at another store while it
 * runs, so "which daemon" has a new answer each time rather than a settled one.
 */
function handle<P, R>(channel: string, run: (params: P, event: Electron.IpcMainInvokeEvent) => Promise<R>): void {
  ipcMain.handle(channel, async (event, params: P, epoch: number, expected?: unknown): Promise<BridgeResult<R>> => {
    try {
      assertDispatchAllowed(channel);
      if (macUpdateWindows.active) throw new Error("Update window preparation is in progress");
      if (!channel.startsWith("orrery:workspace.")) {
        return {
          ok: true,
          result: await appWriters.run(() =>
            callInConnection(workspace, epoch, () => {
              assertDispatchAllowed(channel);
              if (macUpdateWindows.active) throw new Error("Update window preparation is in progress");
              assertExpectedConnection(connectionFacts, expected);
              return run(params, event);
            }),
          ),
        };
      }
      workspace.assertEpoch(epoch);
      await workspace.ready();
      workspace.assertEpoch(epoch);
      assertDispatchAllowed(channel);
      if (macUpdateWindows.active) throw new Error("Update window preparation is in progress");
      return { ok: true, result: await appWriters.run(() => run(params, event)) };
    } catch (e) {
      if (e instanceof DaemonClientError) return { ok: false, error: e.error };
      if (e instanceof BindingRefusal) return { ok: false, error: e.error };
      const refused = protectedStorageBridgeError(e) ?? launchNotSentBridgeError(e);
      if (refused) return { ok: false, error: refused };
      return { ok: false, error: { code: "AGENT_TRANSPORT", message: e instanceof Error ? e.message : String(e) } };
    }
  });
}

/** What a call's `expected` connection is compared with (`expected-connection.ts`). */
const connectionFacts = (): UiConnectionFacts => {
  const { epoch, identity } = workspace.connectionTarget;
  return { epoch, authority: connection.authority, ...(identity ? { identity } : {}) };
};

/** The client of the moment, read at call time and never captured. */
const client = (): DaemonClient => workspace.client;

// Consume only the verified projection of operator.discover; no peer-feature source import.
const intentDiscovery = z.object({
  principalId: z.string().min(1),
  authentication: z.literal("credential"),
  target: z.object({ workspaceId: z.uuid(), instanceId: z.uuid() }),
  operations: z.array(z.string()),
});
const intentJournal = new AdmissionIntents(join(app.getPath("userData"), "admission-intents.enc"), safeStorage);
// Launches from Launch work and from the palette, and a workflow rename or delete, exclude each other (#1378).
const launchFence = new WorkflowLaunchFence();
const intents = new AdmissionIntentController(
  intentJournal,
  async () => {
    const captured = client();
    const target = workspace.connectionTarget;
    const endpoint = workspace.profileEndpoint;
    const found = await captured.call("operator.discover", {}, intentDiscovery);
    workspace.assertEpoch(target.epoch);
    if (
      !discoveredOperations(found).includes("runs.admit") ||
      !target.identity ||
      found.target.workspaceId !== target.identity.workspaceId ||
      found.target.instanceId !== target.identity.instanceId
    )
      throw new Error(
        "The authenticated daemon target changed or retry admission is unavailable. Refresh before retrying.",
      );
    return {
      scope: {
        target: intentTarget(target, workspace.snapshot.path, endpoint),
        principalId: found.principalId,
        workspaceId: found.target.workspaceId,
      },
      assertCurrent: () => workspace.assertEpoch(target.epoch),
      admit: (params) => captured.call("runs.admit", params, RunsAdmitResultSchema),
      neverAdmitted: async (record) =>
        (await fencePaletteStart((method, params, result) => captured.call(method, params, result), record)) ===
        NEVER_ADMITTED,
    };
  },
  launchFence,
);
const guided = new GuidedLaunchAdapter(
  intentJournal,
  () => {
    const target = workspace.connectionTarget;
    return {
      client: client(),
      target,
      endpoint: workspace.profileEndpoint,
      workspace: workspace.snapshot,
      assertCurrent: () => workspace.assertEpoch(target.epoch),
    };
  },
  launchFence,
);
// Workflow rename and delete (#1378): reviewed and sent on the guided launch's verified target,
// with the final check of both kinds of retained launch fenced against launches of the workflow.
const workflowManage = new WorkflowManage(() => guided.manageConnection(), intentJournal, launchFence);
handle("orrery:workflowManage.review", (request: unknown) => workflowManage.review(request));
handle("orrery:workflowManage.act", (reviewId: unknown) => workflowManage.act(reviewId));
handle("orrery:guidedLaunch.snapshot", () => guided.snapshot());
handle("orrery:guidedLaunch.preflight", (params: PreflightParams) => guided.preflight(params));
handle("orrery:guidedLaunch.submit", (review: LaunchReview) => guided.controller.submit(review));
handle("orrery:guidedLaunch.retained", () => guided.controller.retained());
handle("orrery:guidedLaunch.load", (id: string) => guided.load(id));
handle("orrery:guidedLaunch.resolve", (review: LaunchReview) => guided.resolve(review));
handle("orrery:guidedLaunch.recover", (params: { id: string; action: "inspect" | "reconcile" }) => {
  if (params.action !== "inspect" && params.action !== "reconcile")
    throw new Error("Choose an explicit recovery action.");
  return guided.controller.recover(params.id, params.action);
});
handle("orrery:guidedLaunch.abandon", (id: string) =>
  guided.controller.abandon(id, async () => {
    const result = await dialog.showMessageBox({
      type: "warning",
      buttons: ["Keep retained intent", "Abandon intent"],
      defaultId: 0,
      cancelId: 0,
      message: "Abandon this launch intent?",
      detail:
        "The original work may already exist or still be running. This does not cancel it. A new launch creates separate work with a new key.",
    });
    return result.response === 1;
  }),
);
// Checkpoint attempts (#357): the same verified scope as run intents, bound to the captured
// connection, with `runs.recover` required in the principal's operations.
const recoveryIntents = new RecoveryIntentController(
  new RecoveryIntents(join(app.getPath("userData"), "recovery-intents.enc"), safeStorage),
  async () => {
    const captured = client();
    const target = workspace.connectionTarget;
    const endpoint = workspace.profileEndpoint;
    const found = await captured.call("operator.discover", {}, intentDiscovery);
    workspace.assertEpoch(target.epoch);
    if (
      !discoveredOperations(found).includes("runs.recover") ||
      !target.identity ||
      found.target.workspaceId !== target.identity.workspaceId ||
      found.target.instanceId !== target.identity.instanceId
    )
      throw new Error("The authenticated daemon target changed or recovery is unavailable. Refresh before retrying.");
    return {
      scope: {
        target: intentTarget(target, workspace.snapshot.path, endpoint),
        principalId: found.principalId,
        workspaceId: found.target.workspaceId,
      },
      assertCurrent: () => workspace.assertEpoch(target.epoch),
      recover: (params) => captured.runsRecover(params),
      reconcile: (params) => captured.runsRecoverReconcile(params),
    };
  },
  async (state) => {
    const result = await dialog.showMessageBox(
      state === "resolved"
        ? {
            type: "question",
            buttons: ["Keep it", "Start a separate attempt"],
            defaultId: 0,
            cancelId: 0,
            message: "Start a separate checkpoint attempt?",
            detail:
              "The attempt this recovery started stays as it is. Orrery forgets the link to it here, and the next start creates a separate attempt with a new key.",
          }
        : {
            type: "warning",
            buttons: ["Keep recovery", "Abandon recovery"],
            defaultId: 0,
            cancelId: 0,
            message: "Abandon this checkpoint recovery?",
            detail:
              "An attempt may already exist or be running. This does not cancel it. The next start creates a separate attempt with a new key.",
          },
    );
    return result.response === 1;
  },
);
handle("orrery:recoveryIntents.list", (params: { runId: string }) => recoveryIntents.list(params.runId));
handle("orrery:recoveryIntents.start", (params: { runId: string; checkpoint: string }) =>
  recoveryIntents.start(params.runId, params.checkpoint),
);
handle("orrery:recoveryIntents.finish", (params: { id: string }) => recoveryIntents.finish(params.id));
handle("orrery:recoveryIntents.dismiss", (params: { id: string }) => recoveryIntents.dismiss(params.id));
handle("orrery:admissionIntents.start", (workflowId: string) => intents.start(workflowId));
handle("orrery:admissionIntents.list", () => intents.list());
handle("orrery:admissionIntents.abandon", (id: string) =>
  intents.abandon(id, async () => {
    const result = await dialog.showMessageBox({
      type: "warning",
      buttons: ["Keep retained intent", "Abandon intent"],
      defaultId: 0,
      cancelId: 0,
      message: "Abandon this run intent?",
      detail:
        "The original run may already exist or still be running. This does not cancel it. The next start creates a separate run with a new key.",
    });
    return result.response === 1;
  }),
);

handle("orrery:hello", () => client().hello(`orrery-app/${app.getVersion()}`));
handle("orrery:runs.list", (params: Parameters<DaemonClient["runsList"]>[0]) => client().runsList(params));
handle("orrery:runs.get", (params: Parameters<DaemonClient["runsGet"]>[0]) => client().runsGet(params));
handle("orrery:runs.events", (params: Parameters<DaemonClient["runsEvents"]>[0]) => client().runsEvents(params));
handle("orrery:inputs.list", (params: Parameters<DaemonClient["inputsList"]>[0]) => client().inputsList(params));
handle("orrery:claims.list", (params: Parameters<DaemonClient["claimsList"]>[0]) => client().claimsList(params));
handle("orrery:artifacts.list", (params: Parameters<DaemonClient["artifactsList"]>[0]) =>
  client().artifactsList(params),
);
handle("orrery:artifacts.get", (params: Parameters<DaemonClient["artifactsGet"]>[0]) => client().artifactsGet(params));
// `search` (#255): a read, bounded by the daemon; the palette asks `hello.methods` first.
handle("orrery:search", (params: Parameters<DaemonClient["search"]>[0]) => client().search(params));
handle("orrery:agents.list", (params: Parameters<DaemonClient["agentsList"]>[0]) => client().agentsList(params));
// Test connection on an agent card (#1361): spawns the agent for a handshake and closes it, so
// it is not in the drain set above; it starts no run.
handle("orrery:agents.ping", (params: Parameters<DaemonClient["agentsPing"]>[0]) => client().agentsPing(params));
// Which agent commands the daemon's own machine has (#1370): a look, never a run, so a read.
handle("orrery:agents.detect", (params: Parameters<DaemonClient["agentsDetect"]>[0]) => client().agentsDetect(params));
handle("orrery:operator.hostResources", (params: Parameters<DaemonClient["operatorHostResources"]>[0]) =>
  client().operatorHostResources(params),
);
// The workflow viewer's two reads (#174, for #177). Reads like the ones above: a
// `--read-only` daemon answers both, because a workflow is a file and not a run.
handle("orrery:workflows.list", (params: Parameters<DaemonClient["workflowsList"]>[0]) =>
  client().workflowsList(params),
);
handle("orrery:workflows.get", (params: Parameters<DaemonClient["workflowsGet"]>[0]) => client().workflowsGet(params));
handle("orrery:scopedPermissions", (command: { method: ScopedPermissionMethod; params: unknown }) =>
  callScopedPermission(client(), command.method, command.params),
);
handle("orrery:templates", (command: { method: TemplateMethod; params: unknown }) =>
  callTemplate(client(), command.method, command.params),
);
// Workflow drafts (#180): one channel for the closed method family, validated in the client.
handle("orrery:workflowDrafts", (command: { method: WorkflowDraftMethodName; params: unknown }) =>
  callWorkflowDraft(client(), command.method, command.params),
);
// The starters (#1377) are this build's own files, read here rather than asked of a daemon.
ipcMain.handle("orrery:workflowStarters", async () => {
  try {
    return await loadStarters(starterRoot());
  } catch {
    return [];
  }
});
handle("orrery:config.get", (params: Parameters<DaemonClient["configGet"]>[0]) => client().configGet(params));
handle("orrery:config.apply", (params: Parameters<DaemonClient["configApply"]>[0]) => client().configApply(params));
handle("orrery:workflows.validateInputs", (params: Parameters<DaemonClient["workflowsValidateInputs"]>[0]) =>
  client().workflowsValidateInputs(params),
);
handle("orrery:operator.preflight", (params: Parameters<DaemonClient["operatorPreflight"]>[0]) =>
  client().operatorPreflight(params),
);

// The plan reads (#169). Same channel shape as the run reads; the daemon omits all nine when
// it serves no plan, so a surface checks `hello.methods` rather than calling and failing.
handle("orrery:plans.list", (params: Parameters<DaemonClient["plansList"]>[0]) => client().plansList(params));
handle("orrery:plan.get", (params: Parameters<DaemonClient["planGet"]>[0]) => client().planGet(params));
handle("orrery:items.list", (params: Parameters<DaemonClient["itemsList"]>[0]) => client().itemsList(params));
handle("orrery:schedule.get", (params: Parameters<DaemonClient["scheduleGet"]>[0]) => client().scheduleGet(params));
handle("orrery:schedule.explain", (params: Parameters<DaemonClient["scheduleExplain"]>[0]) =>
  client().scheduleExplain(params),
);
handle("orrery:dependencies.list", (params: Parameters<DaemonClient["dependenciesList"]>[0]) =>
  client().dependenciesList(params),
);
handle("orrery:risks.list", (params: Parameters<DaemonClient["risksList"]>[0]) => client().risksList(params));
handle("orrery:decisions.list", (params: Parameters<DaemonClient["decisionsList"]>[0]) =>
  client().decisionsList(params),
);
handle("orrery:journal.list", (params: Parameters<DaemonClient["journalList"]>[0]) => client().journalList(params));

// The four that write a run (#160, #161, #178). They reach the daemon the same way the
// reads do; what makes them different is on the other two sides - the daemon refuses them
// without the run's lease, and the renderer asks `useWritability()` before offering the
// control at all. `runs.start` needs no lease: there is no run to hold one yet.
handle("orrery:inputs.revise", (params: Parameters<DaemonClient["inputsRevise"]>[0]) => client().inputsRevise(params));
handle("orrery:inputs.revisionPending", (params: Parameters<DaemonClient["inputsRevisionPending"]>[0]) =>
  client().inputsRevisionPending(params),
);
handle("orrery:inputs.replaceRevision", (params: Parameters<DaemonClient["inputsReplaceRevision"]>[0]) =>
  client().inputsReplaceRevision(params),
);
handle("orrery:inputs.answer", (params: Parameters<DaemonClient["inputsAnswer"]>[0]) => client().inputsAnswer(params));
// Project memory (#1403, #1404, #1407): the digest and the notes a person may see, their answers
// to what it learned, and their own changes. Each is offered by the renderer only while
// `hello.methods` lists it; the daemon decides who may. All of them are bound to the daemon and
// grant they were shown under (`./memory-binding.ts`): a note's words never go to another.
const memoryBound = memoryBindingHandlers({
  connection: () => {
    const target = workspace.connectionTarget;
    return {
      epoch: target.epoch,
      authority: connection.authority,
      ...(target.identity ? { identity: target.identity } : {}),
    };
  },
  client: () => client(),
});
handle("orrery:memory.digest", (params: Parameters<typeof memoryBound.digest>[0]) => memoryBound.digest(params));
handle("orrery:memory.accept", (params: Parameters<typeof memoryBound.accept>[0]) => memoryBound.accept(params));
handle("orrery:memory.reject", (params: Parameters<typeof memoryBound.reject>[0]) => memoryBound.reject(params));
handle("orrery:memory.undo", (params: Parameters<typeof memoryBound.undo>[0]) => memoryBound.undo(params));
handle("orrery:memory.pin", (params: Parameters<typeof memoryBound.pin>[0]) => memoryBound.pin(params));
handle("orrery:memory.declinePin", (params: Parameters<typeof memoryBound.declinePin>[0]) =>
  memoryBound.declinePin(params),
);
handle("orrery:memory.list", (params: Parameters<typeof memoryBound.list>[0]) => memoryBound.list(params));
handle("orrery:memory.history", (params: Parameters<typeof memoryBound.history>[0]) => memoryBound.history(params));
handle("orrery:memory.add", (params: Parameters<typeof memoryBound.add>[0]) => memoryBound.add(params));
handle("orrery:memory.supersede", (params: Parameters<typeof memoryBound.supersede>[0]) =>
  memoryBound.supersede(params),
);
handle("orrery:memory.unpin", (params: Parameters<typeof memoryBound.unpin>[0]) => memoryBound.unpin(params));
handle("orrery:memory.forget", (params: Parameters<typeof memoryBound.forget>[0]) => memoryBound.forget(params));
// Peer collaboration's reads (#377, experimental `peer-collaboration`): offered by the renderer
// only while `hello.methods` lists them; the daemon decides what the credential may read.
handle("orrery:peers.participants", (params: Parameters<DaemonClient["peersParticipants"]>[0]) =>
  client().peersParticipants(params),
);
handle("orrery:peers.messages", (params: Parameters<DaemonClient["peersMessages"]>[0]) =>
  client().peersMessages(params),
);
handle("orrery:peers.message", (params: Parameters<DaemonClient["peersMessage"]>[0]) => client().peersMessage(params));
handle("orrery:peers.cancel", (params: Parameters<DaemonClient["peersCancel"]>[0]) => client().peersCancel(params));
// The coordinator (#1883, incubating flag `coordinator`): the focused daemon's threads, offered
// by the renderer only while `hello.methods` lists them. `client()` is the focused daemon, so a
// thread is always read from the daemon it belongs to; the renderer fences what it holds by epoch.
handle("orrery:coordinator.threads.list", (params: Parameters<DaemonClient["coordinatorThreadsList"]>[0]) =>
  client().coordinatorThreadsList(params),
);
handle("orrery:coordinator.threads.get", (params: Parameters<DaemonClient["coordinatorThreadsGet"]>[0]) =>
  client().coordinatorThreadsGet(params),
);
handle("orrery:coordinator.threads.open", (params: Parameters<DaemonClient["coordinatorThreadsOpen"]>[0]) =>
  client().coordinatorThreadsOpen(params),
);
handle("orrery:coordinator.threads.close", (params: Parameters<DaemonClient["coordinatorThreadsClose"]>[0]) =>
  client().coordinatorThreadsClose(params),
);
handle("orrery:coordinator.send", (params: Parameters<DaemonClient["coordinatorSend"]>[0]) =>
  client().coordinatorSend(params),
);
handle("orrery:coordinator.cancelTurn", (params: Parameters<DaemonClient["coordinatorCancelTurn"]>[0]) =>
  client().coordinatorCancelTurn(params),
);
// A person's cancel of one of their thread's watches (#1895, 2.91), from the thread view: the
// daemon checks the thread is the caller's and journals it as theirs.
handle("orrery:coordinator.watches.cancel", (params: Parameters<DaemonClient["coordinatorWatchesCancel"]>[0]) =>
  client().coordinatorWatchesCancel(params),
);
// A person's end of one of their thread's mandates (#2348, 2.88), from the thread view: the daemon
// checks the mandate is the caller's and journals the end as theirs.
handle("orrery:coordinator.mandates.revoke", (params: Parameters<DaemonClient["coordinatorMandatesRevoke"]>[0]) =>
  client().coordinatorMandatesRevoke(params),
);
// Linked daemons (#1901): the focused daemon's own check of each link, for this caller. A read; it
// takes nothing from the renderer, and the renderer fences the answer by epoch like a thread.
handle("orrery:coordinator.daemons.list", () => client().coordinatorDaemonsList());
// The action gate's cards (#1886): read with their exact arguments, decided by the person.
// Each read names the binding of the view that asks and is refused, before `client()` is read,
// unless that is the connection of the moment; it returns the connection it was read on (target
// epoch, grant, daemon identity). A decision carries the card's back and is refused the same way.
const actionsBinding: BindingSource = {
  epoch: () => workspace.connectionTarget.epoch,
  grant: () => connection.authority,
  identity: () => workspace.connectionTarget.identity ?? undefined,
};
handle("orrery:coordinator.actions.list", (params: Partial<BoundCoordinatorActionsListParams> | undefined) =>
  listBound(actionsBinding, client, params ?? {}),
);
handle("orrery:coordinator.actions.decide", (params: BoundCoordinatorActionsDecideParams) =>
  decideBound(actionsBinding, client, params),
);
// Feedback triggers (#1852): offered by the renderer only while `hello.methods` lists each. The
// list answers with the binding it was read under, and pause, resume and pause-and-cancel are
// refused before any client is touched unless they carry that binding and it is still current: an
// act from a screen read under another daemon or an earlier grant never lands on this one.
const triggersBound = triggersBindingHandlers({
  connection: () => {
    const target = workspace.connectionTarget;
    return {
      epoch: target.epoch,
      authority: connection.authority,
      ...(target.identity ? { identity: target.identity } : {}),
    };
  },
  client: () => client(),
});
// Hooks (#1946, experimental flag `hooks`): the list and the owner's acts, each offered by the
// renderer only while `hello.methods` lists it; the daemon decides who holds `hooks.trust`.
// The list answers with the binding it was read under, and Trust, Revoke and Retry are refused
// before any client is touched unless they carry that binding and it is still current: an act
// from a screen read under another daemon or an earlier grant never lands on this one.
const hooksBound = hooksBindingHandlers({
  connection: () => {
    const target = workspace.connectionTarget;
    return {
      epoch: target.epoch,
      authority: connection.authority,
      ...(target.identity ? { identity: target.identity } : {}),
    };
  },
  client: () => client(),
});
handle("orrery:triggers.list", (params: Parameters<typeof triggersBound.list>[0]) => triggersBound.list(params));
handle("orrery:triggers.get", (params: Parameters<typeof triggersBound.get>[0]) => triggersBound.get(params));
handle("orrery:triggers.setEnabled", (params: Parameters<typeof triggersBound.setEnabled>[0]) =>
  triggersBound.setEnabled(params),
);
handle("orrery:triggers.settleEffect", (params: Parameters<typeof triggersBound.settleEffect>[0]) =>
  triggersBound.settleEffect(params),
);
handle("orrery:triggers.intakeList", (params: Parameters<typeof triggersBound.intakeList>[0]) =>
  triggersBound.intakeList(params),
);
handle("orrery:triggers.intakeGet", (params: Parameters<typeof triggersBound.intakeGet>[0]) =>
  triggersBound.intakeGet(params),
);
// Agent-designed views (#1970): a stored revision's bindings, answered by the focused daemon
// for this client's principal. A read; offered only while `hello.methods` lists it. Bound to the
// connection it ran under (`./ui-binding.ts`): an answer read across a switch to another daemon
// or a new grant on the same one is refused, never handed to the window that is now elsewhere.
const boundToConnection = { connection: connectionFacts, client: () => client() };
const uiBound = uiBindingHandlers(boundToConnection);
handle("orrery:ui.data.query", (params: Parameters<typeof uiBound.dataQuery>[0]) => uiBound.dataQuery(params));
// The person's own views (#1971): two reads, and the five choices that are theirs alone. Each is
// the focused daemon's to allow (`ui.read` for the reads, `ui.manage` for the choices) and
// offered only while it lists the method.
// The reads answer with the binding they ran under; each choice carries the binding its row and
// its confirmation were shown from, and is refused before any client is touched unless that is
// still the current connection: a choice from a screen read under another daemon or an earlier
// grant never lands on this one.
handle("orrery:ui.views.list", (params: Parameters<typeof uiBound.viewsList>[0]) => uiBound.viewsList(params));
handle("orrery:ui.views.get", (params: Parameters<typeof uiBound.viewsGet>[0]) => uiBound.viewsGet(params));
handle("orrery:ui.views.activate", (params: Parameters<typeof uiBound.viewsActivate>[0]) =>
  uiBound.viewsActivate(params),
);
handle("orrery:ui.views.pin", (params: Parameters<typeof uiBound.viewsPin>[0]) => uiBound.viewsPin(params));
handle("orrery:ui.views.unpin", (params: Parameters<typeof uiBound.viewsUnpin>[0]) => uiBound.viewsUnpin(params));
handle("orrery:ui.views.rename", (params: Parameters<typeof uiBound.viewsRename>[0]) => uiBound.viewsRename(params));
handle("orrery:ui.views.delete", (params: Parameters<typeof uiBound.viewsDelete>[0]) => uiBound.viewsDelete(params));
/* A person's comments on their own views (#1972). The daemon records who wrote one. The read
   answers with the binding it ran under; a comment carries the binding its draft was begun
   under and a resolve the binding of the read that showed the comment, and each is refused
   before any client is touched unless that is still the current connection. */
handle("orrery:ui.feedback.list", (params: Parameters<typeof uiBound.feedbackList>[0]) => uiBound.feedbackList(params));
handle("orrery:ui.feedback.add", (params: Parameters<typeof uiBound.feedbackAdd>[0]) => uiBound.feedbackAdd(params));
handle("orrery:ui.feedback.resolve", (params: Parameters<typeof uiBound.feedbackResolve>[0]) =>
  uiBound.feedbackResolve(params),
);
/* Ask the coordinator to revise (#1974): the person's message to the thread a view belongs to,
   refused before any client is touched unless the binding of the view it names is current. */
handle("orrery:ui.coordinator.send", (params: Parameters<typeof uiBound.coordinatorSend>[0]) =>
  uiBound.coordinatorSend(params),
);
// Evals (#2475, incubating flag `evals`): the reads, and a person's start and cancel, each offered
// only while the focused daemon lists it and bound to the connection it was shown under.
const evalsBound = evalsBindingHandlers(boundToConnection);
handle("orrery:evals.suites", (params: Parameters<typeof evalsBound.suites>[0]) => evalsBound.suites(params));
handle("orrery:evals.experiments", (params: Parameters<typeof evalsBound.experiments>[0]) =>
  evalsBound.experiments(params),
);
handle("orrery:evals.experiment", (params: Parameters<typeof evalsBound.experiment>[0]) =>
  evalsBound.experiment(params),
);
handle("orrery:evals.trials", (params: Parameters<typeof evalsBound.trials>[0]) => evalsBound.trials(params));
handle("orrery:evals.plan", (params: Parameters<typeof evalsBound.plan>[0]) => evalsBound.plan(params));
handle("orrery:evals.start", (params: Parameters<typeof evalsBound.start>[0]) => evalsBound.start(params));
handle("orrery:evals.cancel", (params: Parameters<typeof evalsBound.cancel>[0]) => evalsBound.cancel(params));
handle("orrery:evals.suite", (params: Parameters<typeof evalsBound.suite>[0]) => evalsBound.suite(params));
handle("orrery:evals.choices", (params: Parameters<typeof evalsBound.choices>[0]) => evalsBound.choices(params));
handle("orrery:evals.check", (params: Parameters<typeof evalsBound.check>[0]) => evalsBound.check(params));
handle("orrery:evals.caseFromRun", (params: Parameters<typeof evalsBound.caseFromRun>[0]) =>
  evalsBound.caseFromRun(params),
);
handle("orrery:evals.save", (params: Parameters<typeof evalsBound.save>[0]) => evalsBound.save(params));
handle("orrery:hooks.list", (params: Parameters<typeof hooksBound.list>[0]) => hooksBound.list(params));
handle("orrery:hooks.trust", (params: Parameters<typeof hooksBound.trust>[0]) => hooksBound.trust(params));
handle("orrery:hooks.revoke", (params: Parameters<typeof hooksBound.revoke>[0]) => hooksBound.revoke(params));
handle("orrery:hooks.deliveries.retry", (params: Parameters<typeof hooksBound.retryDelivery>[0]) =>
  hooksBound.retryDelivery(params),
);
handle("orrery:runs.cancel", (params: Parameters<DaemonClient["runsCancel"]>[0]) => client().runsCancel(params));
handle("orrery:runs.resume", (params: Parameters<DaemonClient["runsResume"]>[0]) => client().runsResume(params));
handle("orrery:runs.start", (params: Parameters<DaemonClient["runsStart"]>[0]) => client().runsStart(params));
// Operator recovery (#357): a read and a side-effect review. Checkpoint attempts go through
// `orrery:recoveryIntents.*` below, whose keys live in the encrypted journal.
handle("orrery:runs.recovery", (params: Parameters<DaemonClient["runsRecovery"]>[0]) => client().runsRecovery(params));
handle("orrery:runs.reviewEffect", (params: Parameters<DaemonClient["runsReviewEffect"]>[0]) =>
  client().runsReviewEffect(params),
);
// Restoring an interrupted step's files (#1139) finishes existing work the same way.
handle("orrery:runs.restoreFiles", (params: Parameters<DaemonClient["runsRestoreFiles"]>[0]) =>
  client().runsRestoreFiles(params),
);
// Live session controls (#1144): a read of a running step's agent session, and one control.
handle("orrery:runs.liveSession", (params: Parameters<DaemonClient["runsLiveSession"]>[0]) =>
  client().runsLiveSession(params),
);
handle("orrery:runs.controlSession", (params: Parameters<DaemonClient["runsControlSession"]>[0]) =>
  client().runsControlSession(params),
);
// The fourth (#174, #266). It writes a file rather than a run, so no lease is involved, but
// it is still absent from a `--read-only` daemon and `useWritability()` still governs it.
handle("orrery:config.set", (params: Parameters<DaemonClient["configSet"]>[0]) =>
  savedConfiguration.track(params, client().configSet(params)),
);
// Protocol 2.12 (#701): a plain-language rule, saved to the permission sidecar.
handle("orrery:permissions.saveJudgedRule", (params: Parameters<DaemonClient["permissionsSaveJudgedRule"]>[0]) =>
  client().permissionsSaveJudgedRule(params),
);
// Protocol 2.12 (#701): where the judge's setup stands, read-only.
handle("orrery:judge.status", () => client().judgeStatus());
// Protocol 2.120 (#472, flag `mobile-companion`): pair, list, rename and revoke phones. The
// daemon checks `devices.manage` on each call; a pairing payload passes through and is not kept.
handle("orrery:devices.list", () => client().devicesList());
handle("orrery:devices.pairBegin", (params: Parameters<DaemonClient["devicesPairBegin"]>[0]) =>
  client().devicesPairBegin(params),
);
handle("orrery:devices.pairConfirm", (params: Parameters<DaemonClient["devicesPairConfirm"]>[0]) =>
  client().devicesPairConfirm(params),
);
handle("orrery:devices.rename", (params: Parameters<DaemonClient["devicesRename"]>[0]) =>
  client().devicesRename(params),
);
handle("orrery:devices.revoke", (params: Parameters<DaemonClient["devicesRevoke"]>[0]) =>
  client().devicesRevoke(params),
);
handle("orrery:devices.setMode", (params: Parameters<DaemonClient["devicesSetMode"]>[0]) =>
  client().devicesSetMode(params),
);
// The daemon dashboard's owner methods (#2017, #2018; experimental `daemon-dashboard`), offered by
// Settings › Dashboard only while `hello.methods` lists each. Every read and act carries the
// connection its row was drawn for and is refused, before `client()` is read, unless that is the
// connection of the moment; the call is then made on that one client (`dashboard-binding.ts`).
const dashboardBound = dashboardBindingHandlers(actionsBinding, client);
handle("orrery:dashboard.status", (params: unknown) => dashboardBound.status(params));
handle("orrery:dashboard.sessions.list", (params: unknown) => dashboardBound.sessions(params));
handle("orrery:dashboard.sessions.revoke", (params: Parameters<typeof dashboardBound.revokeSession>[0]) =>
  dashboardBound.revokeSession(params),
);
handle("orrery:dashboard.signin.pending", (params: unknown) => dashboardBound.pending(params));
handle("orrery:dashboard.signin.approve", (params: Parameters<typeof dashboardBound.approve>[0]) =>
  dashboardBound.approve(params),
);
handle("orrery:dashboard.signin.deny", (params: Parameters<typeof dashboardBound.deny>[0]) =>
  dashboardBound.deny(params),
);
// Protocol 2.13 (#1206): delegation remotes, and enrollment by the daemon that owns the workspace.
handle("orrery:remotes.list", () => client().remotesList());
// The binding as the daemon reviews it: with the tailnet node where it answers that (#1229).
handle("orrery:remotes.binding", async (params: Parameters<DaemonClient["remotesBinding"]>[0]) => {
  const { remote, binding } = await client().remotesReview(params);
  return { remote, binding };
});
handle("orrery:remotes.enroll", (params: Parameters<DaemonClient["remotesEnroll"]>[0]) =>
  client().remotesEnroll(params),
);
// With the `tailnet-hosts` flag (#1229): the same enrollment, with the host keys this computer's
// tailnet advertises for the remote, read here at the moment of the request.
handle("orrery:remotes.enrollFromTailnet", (params: unknown) => {
  const captured = client();
  const target = workspace.connectionTarget;
  return enrollFromTailnet(params, {
    enabled: tailnetEnabled(),
    read: () => remoteProfiles.tailnetMachines(),
    binding: (id) => captured.remotesReview({ id }),
    enroll: (enroll) => captured.remotesEnroll(enroll),
    assertCurrent: () => workspace.assertEpoch(target.epoch),
  });
});

// The plan writes and `claims.release` (#169, #88). `--read-only` omits them exactly as it
// omits the three above, so the same `useWritability()` answer covers all of them.
handle("orrery:dependencies.waive", (params: Parameters<DaemonClient["dependenciesWaive"]>[0]) =>
  client().dependenciesWaive(params),
);
handle("orrery:decisions.decide", (params: Parameters<DaemonClient["decisionsDecide"]>[0]) =>
  client().decisionsDecide(params),
);
handle("orrery:decisions.reopen", (params: Parameters<DaemonClient["decisionsReopen"]>[0]) =>
  client().decisionsReopen(params),
);
handle("orrery:risks.update", (params: Parameters<DaemonClient["risksUpdate"]>[0]) => client().risksUpdate(params));
handle("orrery:claims.release", (params: Parameters<DaemonClient["claimsRelease"]>[0]) =>
  client().claimsRelease(params),
);

/** Everything the main process pushes goes out the same way: every window, none destroyed. */
function send(channel: string, payload: unknown): void {
  for (const win of BrowserWindow.getAllWindows()) {
    if (!win.isDestroyed()) win.webContents.send(channel, payload, workspace.connectionTarget.epoch);
  }
}

/**
 * One socket for the whole app, store-wide, forwarded to every open window. A subscription
 * per window would mean one daemon connection per window showing the same runs, and the
 * renderer has no business choosing what the main process connects to — it says which
 * notifications interest it by what it does with them.
 *
 * The stream reconnects and resumes on its own (`../client/subscription.ts`), so nothing
 * here retries and nothing here notices a daemon restarting. A daemon *swap* is a different
 * thing and belongs to the workspace, which closes this stream and opens another.
 */
function broadcast(notification: NotificationMessage): void {
  send("orrery:notification", notification);
}

/* ---------- watched machines (#882) ---------- */

/**
 * Tailnet presence for the Machines view (#1230): read only while a window shows that view, only
 * for the machines on its screen, and sent only to those windows. Profiles bound to a node need
 * the `tailnet-hosts` flag; saved HTTPS connections (#1811) need `tailnet-https`.
 */
const presenceWindows = new Map<number, Electron.WebContents>();
const tailnetPresence = new TailnetPresenceWatch({
  read: () => readTailnet({ https: true }),
  // Only the machines the Machines view shows: the ones on the fleet's screen now.
  bindings: () => {
    const keys = fleet.snapshot.machines.map((machine) => machine.key);
    return [
      ...(tailnetEnabled() ? shownBindings(remoteProfiles.list(), keys) : []),
      ...(tailnetHttpsEnabled() ? shownHttpsBindings(httpsConnections.list(), keys) : []),
    ];
  },
  onChange: (snapshot) => {
    for (const contents of presenceWindows.values())
      if (!contents.isDestroyed()) contents.send("orrery:fleet.tailnetPresence", snapshot);
  },
});
/** The machines on the fleet's screen when presence last looked. */
let presenceKeys = "";
/**
 * Every daemon on the Machines surface that is not the focused one: saved profiles and HTTPS
 * connections a person chose to watch, and the bundled daemon the workspace parked when focus moved elsewhere.
 * Each has its own client, stream and credential and is only ever read (`./fleet.ts`);
 * writes go to the focused daemon alone, through the workspace. Declared before the
 * connection machine and the workspace because both tell it when focus or state changes;
 * its own dependencies are read at call time.
 */
const fleet = new Fleet({
  open: async (target, hooks) => {
    if (target.kind === "profile") {
      // Watching only: never signs in, renews or pins a key (#882). Focusing signs in.
      const lease = await remoteProfiles.observe(target.id);
      try {
        const reader = new DaemonClient(daemonEndpoint(lease.url), lease.transport.fetch, {
          socket: lease.transport.socket,
          requireAuthentication: true,
          auth: lease.auth,
          onHello: hooks.onHello,
        });
        return {
          client: reader,
          explainFailure: () =>
            lease.remoteRefused()
              ? `SSH to ${lease.profile.destination} works, but no Orrery daemon is listening on its port ${lease.profile.remotePort}.`
              : undefined,
          release: () => lease.release(),
        };
      } catch (error) {
        await lease.release();
        throw error;
      }
    }
    if (target.kind === "https") return openWatchedHttps(httpsConnections, target, hooks);
    const url = daemonEndpoint(target.url);
    return {
      client: new DaemonClient(url, fetch, {
        requireAuthentication: true,
        auth: new LocalDaemonToken({
          url,
          workspace: target.workspace,
          ...(target.tokenFile ? { tokenFile: target.tokenFile } : {}),
          env: {},
        }),
        onHello: hooks.onHello,
      }),
      // The workspace owns the parked daemon's process; the fleet only lets go of its reads.
      release: async () => undefined,
    };
  },
  focusedReader: () =>
    connection.current.state === "live" || connection.current.state === "file"
      ? { reader: workspace.client, epoch: workspace.connectionTarget.epoch }
      : undefined,
  onChange: (snapshot) => {
    send("orrery:fleet", snapshot);
    // Presence covers only the machines on screen (#1230): a change to which ones are there
    // reads it again rather than waiting for the next interval.
    const keys = snapshot.machines.map((machine) => machine.key).join("\n");
    if (keys !== presenceKeys) {
      presenceKeys = keys;
      tailnetPresence.refresh();
    }
  },
  onAlerts: (update) => {
    fleetAlerts = update;
    publishAlerts();
  },
  onError: (message) => console.error(message),
  onRefused: (target) => {
    if (target.kind === "profile") appFiles?.forgetProfile(target.id);
  },
});

/** The focused daemon as the Machines surface names it. Its key matches a watched member's. */
function focusedMachine(): FocusedMachine | undefined {
  const target = workspace.connectionTarget;
  const state = connection.current;
  if (!target.url && !target.profile) return undefined;
  const bundled = target.source === "bundled";
  // A URL that is a saved HTTPS connection is that machine (#1811), however it was focused, so a
  // watched one is not streamed twice.
  const https =
    target.profile || bundled || !httpsConnectionsEnabled() ? undefined : httpsConnections.byUrl(target.url);
  return {
    key: target.profile
      ? `profile:${target.profile.id}`
      : bundled
        ? "bundled"
        : https
          ? `https:${https.id}`
          : `url:${target.url}`,
    name: target.profile?.name ?? https?.name ?? (bundled ? "This computer" : target.url),
    detail: target.profile
      ? `ssh ${target.profile.destination}`
      : bundled
        ? "Bundled daemon"
        : target.source === "env"
          ? "ORRERY_DAEMON_URL"
          : https
            ? https.url
            : "Daemon URL",
    workspaceId: target.identity?.workspaceId,
    epoch: target.epoch,
    state: state.state,
    since: state.since,
    authority: connection.authority,
  };
}

/** What the fleet should watch: the saved choice of machines, plus a parked bundled daemon. */
function fleetTargets(): FleetTarget[] {
  const targets: FleetTarget[] = [];
  const parked = workspace.parkedBundled;
  if (parked) targets.push({ kind: "bundled", ...parked });
  for (const id of preferences.read().watchedProfiles ?? []) {
    const profile = remoteProfiles.get(id);
    if (profile)
      targets.push({
        kind: "profile",
        id,
        name: profile.name,
        destination: profile.destination,
        revision: remoteProfiles.revisionOf(id),
      });
  }
  if (httpsConnectionsEnabled()) {
    const profiles = targets.filter((target) => target.kind === "profile").length;
    targets.push(...httpsTargets(httpsConnections, preferences.read().watchedHttps ?? [], profiles));
  }
  return targets;
}
/**
 * Off until startup has built the workspace, the connection machine and the alerts: both of
 * the first two report changes while they are still being constructed, and nothing here may
 * read them before they exist.
 */
let fleetStarted = false;
function refreshFleet(): void {
  if (!fleetStarted) return;
  fleet.setFocused(focusedMachine());
  fleet.setTargets(fleetTargets());
}
function syncFocus(): void {
  if (fleetStarted) fleet.setFocused(focusedMachine());
}

/**
 * The renderer states the focused daemon's alerts; the fleet states every other machine's.
 * Both are labelled with their machine here, so an alert keeps one id when focus moves to or
 * from its machine and is never posted twice. The badge stays the focused daemon's count, the
 * same one number the title bar and the sidebar carry (docs/design/20-attention-and-gates.md).
 */
let focusedAlerts: AlertsUpdate = { waiting: 0, items: [] };
/** The grant the focused report was read under; its alerts and their clicks carry it. */
let focusedAlertsGrant: number | undefined;
let fleetAlerts: AlertsUpdate = { waiting: 0, items: [] };
function publishAlerts(): void {
  if (!fleetStarted) {
    alerts.update(focusedAlerts);
    return;
  }
  const focused = focusedMachine();
  const named = fleetAlerts.items.length > 0 || fleet.snapshot.machines.length > 1;
  const own = focused
    ? labelAlerts(
        focusedAlerts.items,
        {
          key: focused.key,
          name: focused.name,
          focused: true,
          scope: alertScope(focused.workspaceId, focused.key),
          workspaceId: focused.workspaceId,
          grant: focusedAlertsGrant,
        },
        named,
      )
    : [...focusedAlerts.items];
  alerts.update({ waiting: focusedAlerts.waiting, items: [...own, ...fleetAlerts.items] });
}

/* ---------- the connection state ---------- */

/**
 * One connection state for the whole app, decided here because this is the only place that
 * can see the socket, the bundled daemon's exit and the handshake at once (see
 * `./connection-state.ts`). Built before `whenReady` so that a window opening at any moment
 * has a state to read rather than a hole; the client is read at call time, so the machine
 * follows every switch the workspace makes.
 */
/** Set once the menu and the coordinator relay exist (#1903): the workspace reports changes before. */
let relayStarted = false;
/** Files of runs (#2537), made below once everything they ask exists. */
let appFiles: AppFiles | undefined;
/** Opening, saving, copying and dragging them (#2542), made with it. */
let fileActions: FileActions | undefined;
let rebuildMenu: (() => void) | undefined;
const connection = new ConnectionMachine({
  hello: () => client().hello(`orrery-app/${app.getVersion()}`),
  onHello: (hello) => {
    // Legacy replies acquire their distinct scope in subscription verification. An
    // identified post-subscribe reply may reveal a boot change, but only after fencing.
    if (hello.identity) workspace.observeHello(workspace.client, hello);
  },
  onChange: (snapshot) => {
    send("orrery:connection", snapshot);
    appFiles?.reachabilityChanged();
    syncFocus();
  },
  // A refusal takes the focused daemon's alerts down with it: they were read under an
  // authority the app no longer has, and the renderer's next report after a fresh hello
  // states them again (#882).
  onAuthority: (authority) => {
    appFiles?.connectionChanged();
    if (authority !== focusedAlertsGrant) {
      focusedAlerts = { waiting: 0, items: [] };
      focusedAlertsGrant = undefined;
    }
    if (!fleetStarted) return;
    syncFocus();
    publishAlerts();
  },
  onDiagnostic: observeDiagnostic,
});

// Synchronous, like `preferences.read`: the chrome draws the status bar on its first pass.
ipcMain.on("orrery:connection.read", (event) => {
  event.returnValue = connection.current satisfies ConnectionSnapshot;
});

/* ---------- the workspace ---------- */

let alertsEpoch = 0;

/**
 * The store on screen, and the daemon serving it. Everything Electron knows and the module
 * must not — where the resources are, what the home directory is, what the environment
 * said — arrives here as a dependency, which is what keeps the switch itself a plain test.
 */
/** "Switch to SQLite" and back for the app's own workspace (#339); created with the update guards below. */
const storeSwitchRef: { current?: StoreSwitchRestart } = {};
/** "Restart daemon now" (#1368); created with the update guards below. */
const daemonRestartRef: { current?: DaemonRestart } = {};
const storeSwitchRequestFile = join(app.getPath("userData"), "store-switch", "request.json");
// Offered to people only after the native signed/installed switch and rollback acceptance
// (#339); until then only that acceptance turns it on.
const sqliteSwitchEnabled = process.env.ORRERY_SQLITE_SWITCH === "1";
const workspace = new Workspace({
  updateBootstrap: {
    get ordinaryAllowed() {
      return ordinaryStartupAllowed();
    },
    get existingWorkAllowed() {
      return appWriters.admitting && macReplacement?.bootstrap.existingWorkAllowed === true;
    },
  },
  findEntry: () =>
    findBundledDaemon([
      // A packaged app: electron-builder's `extraResources`, beside `app.asar`.
      process.resourcesPath,
      // A build run from the repository: `dist/`, one level up from `dist/main`.
      fileURLToPath(new URL("../", import.meta.url)),
    ]),
  start: ({ entry, cwd, readOnly, configPath, firstRunToken, renewFirstRun, storeSwitch: switchStore, onExit }) =>
    startBundledDaemon({
      entry,
      cwd,
      ...(switchStore ? { storeSwitch: switchStore } : {}),
      ...(configPath ? { configPath } : {}),
      ...(macReplacement || ownedFsAddon
        ? {
            env: {
              ...process.env,
              // Directory-bound new-file creation for the daemon's own file executor (#1034).
              ...(ownedFsAddon ? { ORRERY_OWNED_FS_ADDON: ownedFsAddon } : {}),
            },
          }
        : {}),
      ...(macReplacement
        ? {
            env: {
              ...process.env,
              ...(ownedFsAddon ? { ORRERY_OWNED_FS_ADDON: ownedFsAddon } : {}),
              ORRERY_MANAGED_UPDATE_CONTROL: join(
                dirname(appWriterRoot),
                basename(appWriterRoot) + "-native-replacement",
              ),
              ORRERY_MANAGED_UPDATE_ADDON: diagnosticsAddonPath("diagnostics_storage", {
                platform: process.platform,
                arch: process.arch,
                electron: process.versions.electron !== undefined,
                ...(process.resourcesPath ? { resourcesPath: process.resourcesPath } : {}),
              }),
            },
          }
        : {}),
      ...(firstRunToken ? { firstRunToken } : {}),
      ...(renewFirstRun ? { renewFirstRun } : {}),
      // A first-run startup never retries an owned child whose exit could be uncertain. One that
      // is known to have ended for want of its port gets a new launch (#2760).
      ...(configPath ? { attempts: 1 } : {}),
      // The one flag the app passes, through the seam `daemon-process.ts` left for it:
      // file mode *is* a read-only daemon, because ADR 0008 forbids a second store path
      // in the renderer (#164).
      ...(readOnly ? { args: ["--read-only"] } : {}),
      onStartupDiagnostic: diagnosticsInitializer.startupObserver,
      onLog: (line) => console.error(`[daemon] ${line}`),
      onExit: (exit) => {
        console.error(`the bundled daemon exited on its own (code ${exit.code}, signal ${exit.signal})`);
        // The socket will go on retrying, but a daemon this process started and then
        // watched exit is not coming back on its own: that is `disconnected`, not
        // `reconnecting`, and the difference is the whole of what the status bar says.
        onExit(exit);
      },
    }),
  client: (url, options) => {
    try {
      url = daemonEndpoint(url);
    } catch {
      // An inert client keeps IPC installed; Workspace publishes disconnected without
      // subscribing or falling back to a different store. Never retain the invalid input.
      return new DaemonClient("");
    }
    // A saved profile's requests and socket travel only on its tunnel's authenticated streams.
    const candidate = new DaemonClient(url, options.transport?.fetch ?? fetch, {
      ...(options.transport ? { socket: options.transport.socket } : {}),
      requireAuthentication: options.bundled || !isLoopbackDaemon(url),
      // A profile's credential comes from its keychain slot and always requires authentication.
      ...(options.auth ? { requireAuthentication: true } : {}),
      auth:
        options.auth ??
        new LocalDaemonToken({
          url,
          workspace: options.workspace,
          ...(options.tokenFile ? { tokenFile: options.tokenFile } : {}),
          // A spawned daemon issues its own token. A remote override in the app's environment
          // belongs to the explicitly connected daemon, never to a newly opened local store.
          ...(options.bundled ? { env: {} } : {}),
        }),
      onAuthFailure: () => {
        if (workspace.client === candidate) connection.authenticationFailed();
      },
      onDiagnostic: (...fact) => {
        if (workspace.client === candidate) observeDiagnostic(...fact);
      },
      onHello: (hello) => {
        if (workspace.client !== candidate) return;
        workspace.observeHello(candidate, hello);
        connection.acceptHello(hello);
      },
    });
    return candidate;
  },
  subscribe: (daemonClient) =>
    daemonClient.subscribe({
      params: {},
      onNotification: (n) => {
        // A replaced daemon's stream is not the focused one's: `send` tags each frame with the
        // target's epoch now, so a late frame from the stream that was closed on a swap would
        // otherwise reach the new daemon's screens under the new daemon's name.
        if (workspace.client !== daemonClient) return;
        // The existing stream already validated this closed failure verdict.
        if (n.method === "run.changed" && n.params.event === "run.failed") observeDiagnostic("run", "run_failed");
        broadcast({ kind: "notification", method: n.method, params: n.params });
        if (fleetStarted) fleet.focusedChanged(n);
        appFiles?.notified(n);
        // The cursor the stream would resume from. A sequence number is per-run, so this
        // store-wide subscription has none and the status bar shows no event number — see
        // the note on `ConnectionMachine.sawCursor`.
        connection.sawCursor(workspace.subscription?.lastSeq);
      },
      // The retry count comes with the word because `reconnecting` alone cannot say how
      // long it has been failing, which is what decides `disconnected` now (#239).
      onState: (state, retries) => connection.linkChanged(state, retries),
    }),
  onSwitch: (fileMode) => connection.reset(fileMode),
  onSnapshot: (snapshot) => {
    send("orrery:workspace", snapshot);
    storeSwitchRef.current?.refresh();
    daemonRestartRef.current?.refresh();
  },
  // A chosen store whose daemon would not start is not connected to anything (#269). The
  // machine's own input for "there is no daemon" is the one to use, so the status bar reads
  // `disconnected` through the same path as a daemon that exited, and the reason is on the
  // console beside it rather than in a field the renderer has no rendering for.
  onDaemonGone: () => {
    connection.daemonExited();
    storeSwitchRef.current?.refresh();
    daemonRestartRef.current?.refresh();
  },
  onError: (message, cause) => {
    // The window still opens, on a status bar that reads disconnected. A desktop app that
    // refuses to start because its daemon would not is a worse failure than one that shows
    // you it has no daemon.
    console.error(message);
    console.error(cause instanceof Error ? cause.message : String(cause));
  },
  savedUrl: preferences.read().daemonUrl,
  savedProfile: (() => {
    const id = preferences.read().daemonProfile;
    return id && remoteProfiles.get(id) ? id : undefined;
  })(),
  openProfile: async (id, options) => {
    try {
      return await remoteProfiles.open(id, options);
    } catch (error) {
      if (error instanceof CredentialSetupRefusal && ["credential-refused", "imported-refused"].includes(error.code))
        appFiles?.forgetProfile(id);
      throw error;
    }
  },
  savedProfileView: (id) => remoteProfiles.describe(id),
  abandonProfile: (id) => remoteProfiles.abandon(id),
  background: (run) =>
    appWriters.run(async () => {
      assertOrdinaryStartup();
      if (macUpdateWindows.active || firstRun.isBusy) return;
      await run();
    }),
  urlCredential: async (url) => (httpsConnectionsEnabled() ? httpsConnections.credentialFor(url) : undefined),
  savedUrlHasCredential: (() => {
    const url = preferences.read().daemonUrl;
    const saved = url && httpsConnectionsEnabled() ? httpsConnections.byUrl(url) : undefined;
    return saved ? httpsConnections.list().some((view) => view.id === saved.id && view.hasCredential) : false;
  })(),
  onParked: () => {
    refreshFleet();
    refreshRelay();
  },
  onTarget: (target) => {
    // The first verified hello enriches the current epoch. It must not erase alerts
    // already supplied by that epoch's renderer while verification was in flight.
    if (target.epoch !== alertsEpoch) {
      diagnostics.revokeExportAuthority();
      alertsEpoch = target.epoch;
      focusedAlerts = { waiting: 0, items: [] };
      publishAlerts();
    }
    send("orrery:daemon.target", target);
    appFiles?.connectionChanged();
    syncFocus();
    refreshRelay();
    daemonRestartRef.current?.refresh();
  },
  explicitUrl: process.env.ORRERY_DAEMON_URL,
  defaultUrl: DEFAULT_DAEMON_URL,
  defaultPath: () => process.env.ORRERY_WORKSPACE || undefined,
  setupBusy: () => firstRun.isBusy,
  // The gate is checked here too: a request written while enabled is never acted on once not.
  takeStoreSwitch: (path, ownership) =>
    takeStoreSwitchRequest(storeSwitchRequestFile, path, ownership, sqliteSwitchEnabled),
  recoverFirstRun: async (path, check, prepareConnection) => {
    const attempt = ++firstRunConnectionAttempt;
    await appWriters.run(() =>
      firstRun.connect(
        () => {
          assertOrdinaryStartup();
          check();
          if (attempt !== firstRunConnectionAttempt) throw new Error("Connection cancelled");
        },
        { workspace: path, prepareConnection },
      ),
    );
  },
});

const firstRun = new FirstRunSetup({
  enroll: async (path) => {
    if (macReplacement) await macReplacement.enrollProtectedRoots([path]);
  },
  home: app.getPath("home"),
  receiptPath: join(app.getPath("userData"), "first-run", "selection.json"),
  choose: async (kind) => {
    const options = {
      title:
        kind === "project"
          ? "Choose a prepared Git project"
          : process.platform === "win32"
            ? "Choose a parent for a new private app workspace"
            : "Choose a separate empty app workspace",
      properties: ["openDirectory" as const],
      // Neutral, because the Linux portal (GTK on Ubuntu 24.04) ignores the label and says "Open",
      // and "Choose folder" and "Open" both read right there (#1200). The setup guide names both.
      buttonLabel: "Choose folder",
    };
    const window = BrowserWindow.getFocusedWindow() ?? BrowserWindow.getAllWindows()[0];
    const result = await (window ? dialog.showOpenDialog(window, options) : dialog.showOpenDialog(options));
    return result.canceled ? undefined : result.filePaths[0];
  },
  prepareConnection: async (path) => {
    const candidate = await workspace.prepareFirstRunConnection(path);
    return {
      ...candidate,
      activate: (hello) => {
        candidate.validateActivation(hello);
        assertOrdinaryStartup();
        preferences.saveDaemonUrl(null);
        candidate.activate(hello);
      },
    };
  },
  current: (path) => workspace.currentFirstRun(path),
  configuration: (path) => workspace.captureFirstRunConfiguration(path),
});

/** The app's last configuration save, which a quit waits for (#2604). */
const savedConfiguration = new SavedConfiguration(firstRun);

let firstRunConnectionAttempt = 0;
async function connectFirstRun(assertCurrent: () => void) {
  if (firstRun.isBusy || macUpdateWindows.active || workspace.macUpdateReserved)
    throw new FirstRunRefusal(
      "Project setup or an app update is already in progress. Wait for it to finish, then retry.",
    );
  const attempt = ++firstRunConnectionAttempt;
  const check = () => {
    assertCurrent();
    if (attempt !== firstRunConnectionAttempt)
      throw new FirstRunRefusal("A newer connect request replaced this one. Nothing was connected by this request.");
  };
  check();
  const release = await guardConnectionDrafts();
  if (!release)
    throw new FirstRunRefusal(
      "Save or discard pending edits before connecting a different workspace. Your edits were kept.",
    );
  try {
    check();
    return await firstRun.connect(check);
  } finally {
    release();
  }
}

function captureFirstRunCaller(event: Electron.IpcMainInvokeEvent, epoch: number): () => void {
  const frame = event.senderFrame;
  const generation = diagnosticWindowGenerations.get(event.sender.id) ?? 0;
  return () => {
    assertOrdinaryStartup();
    workspace.assertEpoch(epoch);
    if (workspace.macUpdateReserved) throw new Error("Update window preparation is in progress");
    if (
      !BrowserWindow.getAllWindows().some((win) => !win.isDestroyed() && win.webContents === event.sender) ||
      !frame ||
      frame !== event.sender.mainFrame ||
      generation !== (diagnosticWindowGenerations.get(event.sender.id) ?? 0)
    )
      throw new Error("Project setup belongs to a previous window document");
  };
}
installFirstRunIPC(firstRun, {
  ipc: ipcMain,
  ready: () => workspace.ready(),
  held: () => !ordinaryStartupAllowed() || macUpdateWindows.active || workspace.macUpdateReserved,
  run: (work) => appWriters.run(work),
  capture: captureFirstRunCaller,
  connect: connectFirstRun,
});

ipcMain.on("orrery:workspace.read", (event) => {
  event.returnValue = workspace.snapshot satisfies WorkspaceSnapshot;
});

/** The dialog behind File ▸ Open a store…, and behind the file-mode banner's own button. */
const OPEN_STORE_DIALOG = {
  title: "Open a store",
  // A workspace directory rather than a file: a store is `<workspace>/.orrery`, and the
  // daemon is pointed at the workspace above it.
  properties: ["openDirectory" as const],
  buttonLabel: "Open read-only",
};

/**
 * Open a store read-only. A path from the renderer is used as given; without one the
 * directory is asked for here, because a dialog belongs to the process that owns the
 * window. Cancelling answers the workspace unchanged — a cancelled dialog is not an error
 * and must not be rendered as one.
 */
async function openStore(path?: string): Promise<WorkspaceSnapshot> {
  if (macUpdateWindows.active || firstRun.isBusy) throw new Error("Setup or update preparation is in progress");
  let chosen = path;
  if (chosen === undefined) {
    const window = BrowserWindow.getFocusedWindow() ?? BrowserWindow.getAllWindows()[0];
    const result = await (window
      ? dialog.showOpenDialog(window, OPEN_STORE_DIALOG)
      : dialog.showOpenDialog(OPEN_STORE_DIALOG));
    if (result.canceled) return workspace.snapshot;
    chosen = result.filePaths[0];
    if (chosen === undefined) return workspace.snapshot;
  }
  const release = await guardConnectionDrafts();
  if (!release) throw new Error("Save or discard pending edits before opening a store");
  try {
    const snapshot = await workspace.open(storeRoot(chosen));
    if (BrowserWindow.getAllWindows().length === 0) createWindow();
    return snapshot;
  } finally {
    release();
  }
}

handle("orrery:workspace.open", (params: { path?: string }) => openStore(params.path));
handle("orrery:workspace.connectLive", async () => {
  // Returning from a store to the launch-pinned target does not override the environment.
  if (workspace.connectionTarget.environmentOverride) {
    try {
      await targets.returnToEnvironment();
      return workspace.snapshot;
    } catch (error) {
      throw new Error(connectionFailure(error), { cause: error });
    }
  }
  send("orrery:daemon.show", null);
  return workspace.snapshot;
});

const macUpdateWindows = new MacUpdateWindows({
  windows: () => BrowserWindow.getAllWindows(),
  ipc: ipcMain,
  createDeferred: createWindow,
});
// Trusted candidate/recovery/native owners are absent: production routing stays unavailable.
export const macUpdateGuards = new MacUpdateGuards(
  workspace,
  macUpdateWindows,
  () => firstRun.isBusy,
  (target) => workspace.captureMacUpdateDrainTarget(target),
);
// Source composition is present while the catalog/invitation authority and native
// acceptance are unresolved. Casey's activation hold is independent of that policy.
export const managedMacUpdates = createManagedMacUpdateApplication({
  control: join(dirname(appWriterRoot), basename(appWriterRoot) + "-native-replacement"),
  workspace,
  guards: macUpdateGuards,
  providers: createManagedMacNativeProviders({
    appRoot: appWriterRoot,
    control: join(dirname(appWriterRoot), basename(appWriterRoot) + "-native-replacement"),
    executable: () => app.getPath("exe"),
    helper: () => join(process.resourcesPath, "native/mac-validator/tools/deploy/native-mac-runtime.py"),
    intents: intentJournal,
    storage: safeStorage,
    permissions: () => systemPreferences,
  }),
  native: () => autoUpdater,
  activationAllowed: () => false,
  pauseAppWriters: pauseMacUpdateAppWriters,
});
const macUpdates = managedMacUpdates.application;
installMacUpdateIPC(macUpdates, {
  ipc: ipcMain,
  windows: () => BrowserWindow.getAllWindows(),
  epoch: () => workspace.connectionTarget.epoch,
  held: () => macUpdateWindows.active || firstRun.isBusy,
});
app.on("browser-window-created", (_event, window) => macUpdateWindows.track(window));

async function guardConnectionDrafts(): Promise<(() => void) | undefined> {
  const relinquish = macUpdateWindows.beginLegacy();
  if (!relinquish) return undefined;
  let released = false;
  const release = () => {
    if (released) return;
    released = true;
    try {
      send("orrery:update.prepare", null);
    } finally {
      relinquish();
    }
  };
  const ids = BrowserWindow.getAllWindows()
    .filter((win) => !win.isDestroyed())
    .map((win) => win.webContents.id);
  if (ids.length === 0) return release;
  try {
    await prepareDrafts({
      ids,
      send: (nonce) => send("orrery:update.prepare", nonce),
      listen: (callback) => {
        const listener = (event: Electron.IpcMainEvent, value: unknown) => {
          if (event.senderFrame === event.sender.mainFrame) callback(event.sender.id, value);
        };
        ipcMain.on("orrery:update.prepared", listener);
        return () => {
          ipcMain.off("orrery:update.prepared", listener);
        };
      },
    });
    return release;
  } catch {
    release();
    return undefined;
  }
}
let connectionDraftRelease: (() => void) | undefined;
const targets = new ConnectionTarget({
  explicitUrl: process.env.ORRERY_DAEMON_URL,
  prepare: (url, source) => workspace.prepareConnection(url, source),
  save: (request) => {
    assertOrdinaryStartup();
    if (request !== null && typeof request === "object") preferences.saveDaemonProfile(request.profile);
    else preferences.saveDaemonUrl(request);
  },
  guard: async () => {
    connectionDraftRelease = await guardConnectionDrafts();
    return connectionDraftRelease !== undefined;
  },
  release: () => {
    connectionDraftRelease?.();
    connectionDraftRelease = undefined;
  },
});
ipcMain.on("orrery:daemon.read", (event) => {
  event.returnValue = workspace.connectionTarget;
});
ipcMain.on("orrery:daemon.show", () => send("orrery:daemon.show", null));
ipcMain.on("orrery:daemon.cancel", () => {
  targets.cancel();
  firstRunConnectionAttempt++;
});
ipcMain.handle("orrery:daemon.connect", async (event, target: unknown, epoch: number) => {
  const url = connectionRequest(target);
  if (url === undefined) return { ok: false, message: "Invalid daemon URL" };
  try {
    assertOrdinaryStartup();
    if (macUpdateWindows.active || firstRun.isBusy) throw new Error("Setup or update preparation is in progress");
    await appWriters.run(async () => {
      assertOrdinaryStartup();
      if (url === null && !process.env.ORRERY_WORKSPACE) {
        const check = captureFirstRunCaller(event, epoch);
        await connectFirstRun(check);
      } else await targets.connect(url);
    });
    return { ok: true };
  } catch (error) {
    // The refused target is not the one on screen, so nothing else hears about it.
    if (authenticationCode(error)) {
      if (typeof url === "string") appFiles?.forgetUrl(url);
      else if (url) appFiles?.forgetProfile(url.profile);
    }
    return { ok: false, message: connectionFailure(error) };
  }
});

/** `orrery:daemon.connect`'s argument: a URL, `null` (bundled), or `{ profile }` (with `signInAgain`). */
function connectionRequest(value: unknown): DaemonConnectionRequest | undefined {
  if (value === null || typeof value === "string") return value;
  const parsed = z
    .object({ profile: z.string().max(64), signInAgain: z.literal(true).optional() })
    .strict()
    .safeParse(value);
  if (!parsed.success) return undefined;
  const { profile, signInAgain } = parsed.data;
  return { profile, ...(signInAgain ? { signInAgain } : {}) };
}
async function profileResult<T>(run: () => T | Promise<T>): Promise<ProfileResult<T>> {
  try {
    return { ok: true, value: await run() };
  } catch (error) {
    return { ok: false, message: connectionFailure(error) };
  }
}
const ProfileIdSchema = z.string().regex(/^[a-z0-9][a-z0-9-]{0,62}$/);
/** The profile the current connection runs through: never edited or removed underneath it. */
function profileInUse(id: string): boolean {
  return workspace.connectionTarget.profile?.id === id;
}
/** Change a saved profile while neither the fleet nor a retry of the current one is opening it. */
function whileProfileIdle<T>(id: string, change: () => T | Promise<T>): Promise<T> {
  return workspace.whileProfileIdle(id, () => fleet.whileReleased(id, change));
}
/* Updating the connected server (#879): its own updater, over the profile's own ssh. The
   daemon only said where the updater is; nothing installs through it. */
const serverUpdater = new ServerUpdater({
  version: app.getVersion(),
  connection: () => workspace.serverConnection,
  serverVersion: () => connection.current.orreryVersion,
  declared: () => connection.managedDeployment(),
  approved: (profile) => remoteProfiles.serverUpdater(profile),
  approve: (profile, approval) => remoteProfiles.approveServerUpdater(profile, approval),
  run: (command, onLine, input) => workspace.runOnServer(command, onLine, input),
  windowsRoot: (profile) => windowsServerRoot(remoteProfiles.get(profile)?.serverCommand),
  windowsUpdate: (root, version, current) => windowsUpdateInvocation(serverSetupScripts(), version, { root, current }),
  hello: async () => {
    const hello = await workspace.client.hello(`orrery-app/${app.getVersion()}`);
    return {
      orreryVersion: hello.orreryVersion,
      ...(hello.identity ? { workspaceId: hello.identity.workspaceId } : {}),
    };
  },
  onProgress: (progress) => send("orrery:server.update.progress", progress),
});
/* The renderer names a preview main made; ServerUpdater checks the connection still matches
   it. Anything malformed is refused before it gets there. */
const PreviewId = z.uuid();
const ServerUpdateRequestSchema = z.object({ preview: PreviewId }).strict();
const ServerUpdaterApprovalSchema = z
  .object({ preview: PreviewId, adapter: ServerPathSchema, manifest: ServerPathSchema })
  .strict();
ipcMain.handle("orrery:server.read", () => serverUpdater.read());
ipcMain.handle("orrery:server.approve", (_event, approval: unknown) => {
  const parsed = ServerUpdaterApprovalSchema.safeParse(approval);
  if (!parsed.success) return { ok: false, message: "Enter the updater's and the manifest's full paths." };
  try {
    return serverUpdater.approve(parsed.data);
  } catch (error) {
    return { ok: false, message: connectionFailure(error) };
  }
});
ipcMain.handle("orrery:server.update", (_event, request: unknown) => {
  const parsed = ServerUpdateRequestSchema.safeParse(request);
  if (!parsed.success) return { status: "unavailable", reason: "Invalid update request" };
  return serverUpdater.update(parsed.data).finally(() => appFiles?.updateEnded());
});
/** The connected server or this app is being updated or restarted. */
function updateRunning(): boolean {
  return (
    serverUpdater.busy ||
    macUpdateWindows.active ||
    [updates, linuxRestart, storeSwitch, daemonRestart].some((restart) => restart?.state?.phase === "restarting")
  );
}

ipcMain.handle("orrery:profiles.list", () => remoteProfiles.list());
// Synchronous, like `daemon.read`: the Machines surface draws from it on its first pass.
ipcMain.on("orrery:fleet.read", (event) => {
  event.returnValue = fleet.snapshot;
});
/** Watch or stop watching a saved profile. Reads only; focusing one is `daemon.connect`. */
ipcMain.handle("orrery:fleet.watch", (_event, id: unknown, watched: unknown) =>
  profileResult(() => watch("profile", id, watched)),
);
/** The same for a saved HTTPS connection (#1811), where those are offered. */
ipcMain.handle("orrery:fleet.watchHttps", (_event, id: unknown, watched: unknown) =>
  httpsResult(() => watch("https", id, watched)),
);
/** Save the choice of watched machines. Watching reads only; focusing one is `daemon.connect`. */
function watch(kind: "profile" | "https", id: unknown, watched: unknown): Promise<null> {
  // A preference write: under the same fence as every other app writer, and not while
  // setup, an update's preparation or native recovery holds the app (#882).
  if (!ordinaryStartupAllowed() || macUpdateWindows.active || workspace.macUpdateReserved || firstRun.isBusy)
    throw new ConnectionRefusal("Setup or an update is in progress. Try again when it has finished.");
  return appWriters.run(() => {
    const valid = ProfileIdSchema.parse(id);
    if (typeof watched !== "boolean") throw new ConnectionRefusal("Say whether to watch the machine.");
    const saved = preferences.read();
    const https = kind === "https";
    const current = (https ? saved.watchedHttps : saved.watchedProfiles) ?? [];
    const save = (ids: string[]) => (https ? preferences.saveWatchedHttps(ids) : preferences.saveWatchedProfiles(ids));
    if (watched && !(https ? httpsConnections.get(valid) : remoteProfiles.get(valid)))
      throw new ConnectionRefusal(`That ${https ? "connection" : "profile"} no longer exists.`);
    if (!watched) save(current.filter((other) => other !== valid));
    else if (!current.includes(valid)) {
      // Both kinds count: the limit is on machines, and only on the ones watched now.
      if (fleetTargets().filter((target) => target.kind !== "bundled").length >= MAX_WATCHED_MACHINES)
        throw new ConnectionRefusal(`The app watches at most ${MAX_WATCHED_MACHINES} machines at once.`);
      save([...current, valid]);
    }
    refreshFleet();
    return null;
  });
}
ipcMain.handle("orrery:profiles.save", (_event, input: unknown) =>
  profileResult(async () => {
    const id = typeof input === "object" && input !== null && "id" in input ? input.id : undefined;
    const save = () => {
      const saved = remoteProfiles.save(input);
      // A renamed or re-pointed watched profile reconnects under its new name.
      refreshFleet();
      appFiles?.savedChanged();
      return saved;
    };
    // A watched profile lets go of its tunnel while it is edited, then reconnects.
    return typeof id === "string" ? await whileProfileIdle(id, save) : save();
  }),
);
ipcMain.handle("orrery:profiles.remove", (_event, id: unknown) =>
  profileResult(async () => {
    const valid = ProfileIdSchema.parse(id);
    if (profileInUse(valid)) throw new ConnectionRefusal("Connect to another daemon before removing this profile.");
    // Revokes the credential on the server first, when it can be reached (#875).
    const revoke = await whileProfileIdle(valid, async () => {
      const outcome = await remoteProfiles.remove(valid);
      appFiles?.savedChanged();
      const watched = preferences.read().watchedProfiles ?? [];
      if (watched.includes(valid)) preferences.saveWatchedProfiles(watched.filter((other) => other !== valid));
      refreshFleet();
      return outcome;
    });
    if (preferences.read().daemonProfile === valid) preferences.saveDaemonProfile(null);
    return { revoke };
  }),
);
ipcMain.handle("orrery:profiles.forgetHostKey", (_event, id: unknown) =>
  profileResult(async () => {
    const valid = ProfileIdSchema.parse(id);
    if (profileInUse(valid)) {
      // A server with a new key can only be lost. Without this there is no way on but a restart (#2680).
      if (connection.current.state !== "disconnected")
        throw new ConnectionRefusal("Connect to another daemon before forgetting this key.");
      const release = await guardConnectionDrafts();
      if (!release) throw new ConnectionRefusal("Save or discard pending edits before forgetting this key.");
      try {
        if (profileInUse(valid) && connection.current.state !== "disconnected")
          throw new ConnectionRefusal("This profile connected again. Its key was not forgotten.");
        await workspace.releaseLostProfile(
          valid,
          "Its host key was forgotten. Connect to it again to trust the key it presents now.",
        );
      } finally {
        release();
      }
    }
    return whileProfileIdle(valid, () => {
      remoteProfiles.forgetHostKey(valid);
      // Another key may be another server: what the last one gave is not kept for it.
      appFiles?.forgetProfile(valid);
      refreshFleet();
      const view = remoteProfiles.describe(valid);
      if (!view) throw new ConnectionRefusal("That profile no longer exists.");
      return view;
    });
  }),
);
ipcMain.handle("orrery:profiles.useAutomaticSignIn", (_event, id: unknown) =>
  profileResult(() => {
    const valid = ProfileIdSchema.parse(id);
    if (profileInUse(valid)) throw new ConnectionRefusal("Connect to another daemon before changing its sign-in.");
    return whileProfileIdle(valid, () => {
      const view = remoteProfiles.useAutomaticSignIn(valid);
      appFiles?.forgetProfile(valid);
      refreshFleet();
      return view;
    });
  }),
);
/* Saved HTTPS connections (#1646): only with the `tailnet-https` flag, or the incubating
   `docker-images` flag (#1863). Connecting to one is `daemon.connect` with its URL; the
   credential is found by that URL in main. */
function httpsResult<T>(run: () => T | Promise<T>): Promise<ProfileResult<T>> {
  return profileResult(() => whileHttpsConnectionsOffered(run));
}
/**
 * Changes a saved connection, then lets the fleet see it (#1811): a watched one reopens under its
 * new name, URL or credential, or closes, and drops what the old one read.
 */
async function changeHttps<T>(change: () => T | Promise<T>): Promise<T> {
  try {
    return await appWriters.run(change);
  } finally {
    refreshFleet();
  }
}
ipcMain.handle("orrery:https.list", () => (httpsConnectionsEnabled() ? httpsConnections.list() : []));
ipcMain.handle("orrery:https.save", (_event, input: unknown) =>
  httpsResult(() =>
    changeHttps(() => {
      const saved = httpsConnections.save(input);
      appFiles?.savedChanged();
      return saved;
    }),
  ),
);
ipcMain.handle("orrery:https.remove", (_event, id: unknown) =>
  httpsResult(() =>
    changeHttps(() => {
      const valid = ProfileIdSchema.parse(id);
      httpsConnections.remove(valid);
      appFiles?.savedChanged();
      const watched = preferences.read().watchedHttps ?? [];
      if (watched.includes(valid)) preferences.saveWatchedHttps(watched.filter((other) => other !== valid));
      return null;
    }),
  ),
);
ipcMain.handle("orrery:https.forgetCredential", (_event, id: unknown) =>
  httpsResult(() =>
    changeHttps(() => {
      const forgotten = httpsConnections.forgetCredential(ProfileIdSchema.parse(id));
      appFiles?.forgetUrl(forgotten.url);
      return forgotten;
    }),
  ),
);
/** Main reads the file the person picks; the token goes from disk to the keychain slot only. */
ipcMain.handle("orrery:https.importCredential", (event, id: unknown) =>
  httpsResult(async () => {
    // The picker can stay open while the connection is edited or removed: the ticket makes
    // the write refuse unless it is still the same connection, at the same URL.
    const ticket = httpsConnections.ticket(ProfileIdSchema.parse(id));
    const window = BrowserWindow.fromWebContents(event.sender);
    const options: Electron.OpenDialogOptions = {
      title: "Import daemon credential",
      buttonLabel: "Import",
      properties: ["openFile"],
    };
    const picked = await (window ? dialog.showOpenDialog(window, options) : dialog.showOpenDialog(options));
    const path = picked.canceled ? undefined : picked.filePaths[0];
    if (!path) return null;
    let token: string;
    try {
      if (statSync(path).size > 8192) throw new Error("too large");
      token = readFileSync(path, "utf8");
    } catch {
      throw new ConnectionRefusal("That file could not be read as a daemon credential.");
    }
    return changeHttps(async () => {
      const view = await httpsConnections.importCredential(ticket, token);
      // It may be somebody else's: what the last one was given is not known to be theirs.
      appFiles?.forgetUrl(view.url);
      return view;
    });
  }),
);

/**
 * Set up the profile's machine as a managed Orrery server (#881), at this app's own version. The
 * setup and the adapter it installs are this build's own files: shipped beside app.asar, or
 * read from the checkout in development.
 */
/** Where the starters (#1377) are: beside app.asar, or the checkout's root in development. */
function starterRoot(): string {
  return app.isPackaged
    ? join(process.resourcesPath, "starters")
    : fileURLToPath(new URL("../../../../", import.meta.url));
}
function serverSetupScripts(): string {
  return app.isPackaged
    ? join(process.resourcesPath, "server-setup")
    : fileURLToPath(new URL("../../../../tools/deploy/", import.meta.url));
}
ipcMain.handle("orrery:profiles.inspectServer", (_event, id: unknown) =>
  profileResult(async () => {
    const valid = ProfileIdSchema.parse(id);
    if (profileInUse(valid)) throw new ConnectionRefusal("Connect to another daemon before setting up this server.");
    const { inspection, outcome } = await remoteProfiles.inspectServer(valid, {
      version: app.getVersion(),
      scripts: serverSetupScripts(),
    });
    return inspection ? { inspection } : { setup: outcome as Exclude<typeof outcome, { kind: "inspected" }> };
  }),
);
ipcMain.handle("orrery:profiles.setUpServer", (_event, id: unknown, confirmation: unknown, options: unknown) =>
  profileResult(async () => {
    const valid = ProfileIdSchema.parse(id);
    if (typeof confirmation !== "string" || confirmation.length > 64)
      throw new ConnectionRefusal("Confirm the server first.");
    if (profileInUse(valid)) throw new ConnectionRefusal("Connect to another daemon before setting up this server.");
    return remoteProfiles.setUpServer(valid, {
      version: app.getVersion(),
      scripts: serverSetupScripts(),
      confirmation,
      // A machine on the tailnet needs nothing but Tailscale (#1225): this computer carries the
      // signed bundle to it, and the host still verifies the signature (#1234).
      // The person can choose the machine's own internet access instead (a root this Orrery does
      // not pin yet, say): only an explicit `carryBundle: false` turns carrying off.
      ...(tailnetEnabled() &&
      remoteProfiles.get(valid)?.tailnet &&
      !(typeof options === "object" && options !== null && "carryBundle" in options && options.carryBundle === false)
        ? { pushBundle: true }
        : {}),
    });
  }),
);
ipcMain.handle("orrery:profiles.tailnetMachines", () =>
  profileResult(async (): Promise<TailnetMachinesView> => {
    const read = await remoteProfiles.tailnetMachines();
    if (read.state !== "running") return { state: read.state, ...(read.detail ? { detail: read.detail } : {}) };
    const { snapshot } = read;
    const windows = snapshot.peers.some((peer) => peer.os.toLowerCase() === "windows")
      ? windowsSshBootstrap(serverSetupScripts(), app.getVersion())
      : undefined;
    return {
      state: "running",
      ...(snapshot.tailnetName ? { tailnetName: snapshot.tailnetName } : {}),
      machines: snapshot.peers.map((peer) => ({
        node: peer.nodeId,
        name: peer.dnsName,
        hostName: peer.hostName,
        os: peer.os,
        online: peer.online,
        tailscaleSsh: peer.tailscaleSsh,
        sharedIn: peer.sharedIn,
        hostSupported: peer.hostSupported,
        ...(windows && peer.os.toLowerCase() === "windows"
          ? { windowsSsh: { command: windows.command, sha256: windows.sha256 } }
          : {}),
      })),
    };
  }),
);
ipcMain.on("orrery:profiles.tailnetHosts", (event) => {
  event.returnValue = tailnetEnabled();
});
/** Whether saved HTTPS connections are offered (#1646, #1863), as the preload reads it once. */
ipcMain.on("orrery:https.enabled", (event) => {
  event.returnValue = connectionOffers().https;
});
/**
 * Whether Add a machine offers the Docker path (#1863): the incubating `docker-images` flag
 * alone, never `tailnet-hosts`, which Settings can turn on.
 */
ipcMain.on("orrery:docker.enabled", (event) => {
  event.returnValue = connectionOffers().docker;
});
/* Files of runs (#2537, incubating flag `remote-files`): fetched and kept here, shown to the page
   under addresses only this process can read. With the flag off nothing is fetched or shown: no
   scheme, no folder, no handler but the flag's own. A folder left from when it was on still loses
   the files of a connection that is removed, signed out or refused. */
const remoteFiles = remoteFilesEnabled();
const filesDir = join(app.getPath("userData"), "remote-files");
const openedCopies = new OpenedCopies({
  dir: join(app.getPath("userData"), "opened-files"),
  write: (work) => appWriters.run(work),
});
const FileAddressSchema = z.object({ url: z.string().max(200) }).strict();
const ShownRunSchema = z.string().min(1).max(200).nullable();
ipcMain.on("orrery:files.enabled", (event) => {
  event.returnValue = remoteFiles;
});
if (remoteFiles || existsSync(filesDir))
  appFiles = new AppFiles({
    dir: filesDir,
    write: (work) => appWriters.run(work),
    onError: (message, cause) => console.error(message, cause),
    target: () => workspace.connectionTarget,
    authority: () => connection.authority,
    client,
    // `versions` is there once a hello was accepted; a daemon from before `methods` lists none.
    methods: () => (connection.current.versions ? (connection.current.methods ?? []) : undefined),
    fileFields: () => connection.current.fileFields,
    profile: (id) => remoteProfiles.get(id),
    saved: () => ({
      profiles: remoteProfiles.list().flatMap(({ id }) => remoteProfiles.get(id) ?? []),
      urls: [
        ...httpsConnections.list().map(({ url }) => url),
        ...[preferences.read().daemonUrl, process.env.ORRERY_DAEMON_URL].filter((url) => typeof url === "string"),
      ],
    }),
    removesOnly: !remoteFiles,
    offline: () => connection.current.state !== "live" && connection.current.state !== "file",
    onBattery: () => powerMonitor.isOnBatteryPower(),
    cacheBytes: preferences.read().files?.cacheBytes,
    onChecked: (window, checked) => {
      const contents = webContents.fromId(window);
      if (contents && !contents.isDestroyed()) contents.send("orrery:keptFiles.checked", checked);
    },
    signIn: {
      up: () => connection.current.state === "live" && workspace.subscription?.state === "live",
      steady: () => workspace.steady && !updateRunning(),
      daemonVersion: () => connection.current.orreryVersion,
      renew: (profile, context) => appWriters.run(() => remoteProfiles.renewForFiles(profile, context)),
      handOver: (daemonClient) => workspace.reopenStream(daemonClient),
      log: (line) => console.warn(line),
    },
  });
if (remoteFiles && appFiles) {
  registerFileScheme(protocol);
  const kept = appFiles;
  const { files } = kept;
  ipcMain.on("orrery:keptFiles.showing", (event, runId: unknown) => {
    const shown = ShownRunSchema.safeParse(runId);
    // A page that is going away has no frame any more, and `followWindow` hears that it goes.
    if (shown.success && event.senderFrame === event.sender.mainFrame) kept.showing(event.sender.id, shown.data);
  });
  const answerBytes = async (work: () => Promise<number>): Promise<BridgeResult<number>> => {
    try {
      return { ok: true, result: await work() };
    } catch (error) {
      console.error("The files kept on this computer could not be read or deleted", error);
      return {
        ok: false,
        error: { code: "FILE_CACHE", message: "The files kept on this computer could not be read or deleted." },
      };
    }
  };
  ipcMain.handle("orrery:keptFiles.used", () => answerBytes(() => kept.usedBytes()));
  ipcMain.handle("orrery:keptFiles.clear", () => answerBytes(() => kept.clear()));
  handle("orrery:files.open", (params: unknown, event) => files.open(callingWindow(event), params));
  handle("orrery:files.list", (params: FilesListParams) => client().filesList(params));
  handle("orrery:files.workspaces", () => kept.workspaces());
  // Not through `handle`: an address can be given back whatever the connection does meanwhile.
  ipcMain.handle("orrery:files.release", (event, params: unknown): BridgeResult<null> => {
    const parsed = FileAddressSchema.safeParse(params);
    if (parsed.success) files.release(callingWindow(event), parsed.data.url);
    return { ok: true, result: null };
  });
  fileActions = new FileActions({
    files,
    copies: openedCopies,
    system: electronActions,
    onError: (message, cause) => console.error(message, cause),
  });
  const admitFileCall = (channel: string, epoch: number) => {
    assertDispatchAllowed(channel);
    workspace.assertEpoch(epoch);
  };
  wireCurrentFiles(ipcMain, files, admitFileCall);
  wireFileActions(ipcMain, fileActions, admitFileCall);
}
/** Windows whose end is already followed: each one's listeners are added once. */
const presenceFollowed = new Set<number>();
/** Whether presence on the tailnet is read at all here (#1230, #1811), as the preload reads it once. */
const presenceOffered = () => tailnetEnabled() || tailnetHttpsEnabled();
ipcMain.on("orrery:fleet.tailnetPresenceEnabled", (event) => {
  event.returnValue = presenceOffered();
});
ipcMain.on("orrery:fleet.watchTailnetPresence", (event, on: unknown) => {
  if (!presenceOffered() || typeof on !== "boolean") return;
  const contents = event.sender;
  if (contents.isDestroyed()) return;
  if (on && !presenceFollowed.has(contents.id)) {
    presenceFollowed.add(contents.id);
    // The window stops watching when it closes, crashes or leaves its page.
    const leave = () => {
      presenceFollowed.delete(contents.id);
      presenceWindows.delete(contents.id);
      tailnetPresence.watch(contents.id, false);
      contents.removeListener("destroyed", leave);
      contents.removeListener("render-process-gone", leave);
      contents.removeListener("did-navigate", leave);
    };
    contents.on("destroyed", leave);
    contents.on("render-process-gone", leave);
    contents.on("did-navigate", leave);
  }
  if (on) presenceWindows.set(contents.id, contents);
  else presenceWindows.delete(contents.id);
  tailnetPresence.watch(contents.id, on);
  if (on) contents.send("orrery:fleet.tailnetPresence", tailnetPresence.snapshot);
});
const AgentIdSchema = z.string().regex(/^[a-z][a-z0-9-]{0,31}$/);
ipcMain.handle("orrery:profiles.hostAgents", (_event, id: unknown) =>
  profileResult(() => remoteProfiles.hostAgents(ProfileIdSchema.parse(id), serverSetupScripts())),
);
ipcMain.handle("orrery:profiles.hostRepositories", (_event, id: unknown) =>
  profileResult(() => remoteProfiles.hostRepositories(ProfileIdSchema.parse(id))),
);
/*
 * This computer's workflows for the connected managed server (#1235). The local side is the
 * workspace the app's own daemon serves, parked while the window looks at the server; the server
 * side is the focused daemon and the profile's pinned ssh. Both bound to the connection epoch.
 */
/*
 * The coordinator relay (#1903, incubating flag `coordinator`): the focused remote daemon's
 * coordinator reaches this computer's bundled daemon through the app, only while the person's
 * switch for that remote is on (`coordinator-relay-switch.ts`, off by default) and the bundled
 * daemon is running behind it. Everything is in the main process: the switch is a File menu item,
 * and a relayed start is asked in the app's review (`relay-review.ts`), a view of its own over the
 * live window, never in a window-less prompt; nothing crosses the app window's preload bridge, so no
 * page in the window can turn the relay on or approve a start. The relay's coordinator credential and
 * the app's own stay here (`coordinator-relay.ts`).
 */
/** The app's window, when one is live to ask in (`relay-review.ts`); without one nothing is asked. */
function relayReviewParent(): BrowserWindow | undefined {
  return BrowserWindow.getAllWindows()
    .map((win) => liveReviewParent(win))
    .find((win) => win !== undefined);
}
const relaySwitches = new RelaySwitches({ file: join(app.getPath("userData"), "coordinator-relay.json") });
function refreshRelay(): void {
  if (!relayStarted) return;
  coordinatorRelay.refresh();
  rebuildMenu?.();
}
/** The focused daemon, when it is a remote with a verified identity: never the bundled one. */
function relayRemote(): RelayRemote | undefined {
  const target = workspace.connectionTarget;
  if (target.source === "bundled" || target.source === "store" || !target.identity) return undefined;
  return {
    epoch: target.epoch,
    identity: target.identity,
    name: target.profile?.name ?? target.url,
    client: workspace.client,
  };
}
function relayLocal(): RelayLocal | undefined {
  const parked = workspace.parkedBundled;
  if (!parked) return undefined;
  let url: string;
  try {
    url = daemonEndpoint(parked.url);
  } catch {
    return undefined;
  }
  return {
    url,
    client: new DaemonClient(url, fetch, {
      requireAuthentication: true,
      auth: new LocalDaemonToken({
        url,
        workspace: parked.workspace,
        ...(parked.tokenFile ? { tokenFile: parked.tokenFile } : {}),
        env: {},
      }),
    }),
    // The relay's credential, and nothing else: no refresh, no other source.
    withToken: (token) =>
      new DaemonClient(url, fetch, { requireAuthentication: true, auth: { read: () => token, refresh: () => false } }),
  };
}
const coordinatorRelay = new CoordinatorRelayClient({
  remote: relayRemote,
  local: relayLocal,
  isOn: (workspaceId) => relaySwitches.isOn(workspaceId),
  computerName: hostname(),
  canAsk: () => relayReviewParent() !== undefined,
  confirmStart: (prompt, signal) => reviewRelayStart(relayReviewParent(), prompt, signal),
  dropped: (message) => {
    console.error(message);
    if (Notification.isSupported()) new Notification({ title: "Coordinator relay dropped", body: message }).show();
  },
  changed: () => rebuildMenu?.(),
});
relaySwitches.onChange(() => refreshRelay());
/** The File menu's relay switch for the focused remote, while one is focused and this computer's daemon runs. */
function relayMenuItem(): RelayMenuItem | undefined {
  const remote = relayRemote();
  if (!remote || !workspace.parkedBundled) return undefined;
  const state = coordinatorRelay.state;
  const on = relaySwitches.isOn(remote.identity.workspaceId);
  return {
    remote: remote.name,
    on,
    ...(on
      ? {
          detail:
            state.state === "live" ? "on" : state.state === "failed" ? `not connected: ${state.problem}` : "connecting",
        }
      : {}),
    toggle: () => {
      if (relaySwitches.isOn(remote.identity.workspaceId)) {
        relaySwitches.set(remote.identity.workspaceId, false);
        return;
      }
      void (async () => {
        const options = {
          type: "question" as const,
          title: "Relay this computer?",
          message: `Let the coordinator on ${remote.name} reach this computer's daemon while the app is open?`,
          detail:
            "It can read this computer's runs, workflows, plans and agents with a read-only credential made for it. It can start a workflow here only after you approve each one in this app. Turn it off here at any time; quitting the app ends it.",
          buttons: ["Cancel", "Turn on"],
          defaultId: 0,
          cancelId: 0,
          noLink: true,
        };
        // Asked only in a live window, like a relayed start: never in a prompt nothing can close.
        const parent = relayReviewParent();
        if (!parent) return;
        const { response } = await dialog.showMessageBox(parent, options);
        // Only for the remote still focused, as verified now.
        const now = relayRemote();
        if (response === 1 && now && now.identity.workspaceId === remote.identity.workspaceId)
          relaySwitches.set(remote.identity.workspaceId, true, remote.name);
        rebuildMenu?.();
      })();
    },
  };
}

const hostWorkflows = new HostWorkflows({
  enabled: () => tailnetEnabled(),
  focus: () => ({ epoch: workspace.connectionTarget.epoch, profileId: workspace.connectionTarget.profile?.id }),
  localConfig: async () => {
    const parked = workspace.parkedBundled;
    if (!parked) return undefined;
    const url = daemonEndpoint(parked.url);
    const local = new DaemonClient(url, fetch, {
      requireAuthentication: true,
      auth: new LocalDaemonToken({
        url,
        workspace: parked.workspace,
        ...(parked.tokenFile ? { tokenFile: parked.tokenFile } : {}),
        env: {},
      }),
    });
    const { config } = await local.call("config.get", {}, ConfigGetResultSchema);
    return config.exists ? { path: config.path, parsed: config.parsed } : undefined;
  },
  serverWorkflows: async () =>
    (await workspace.client.call("workflows.list", {}, WorkflowsListResultSchema)).workflows.map((item) => item.id),
  serverTemplates: async () => {
    try {
      return serverTemplateDigests((await workspace.client.call("templates.get", {}, TemplateCatalogSchema)).assets);
    } catch {
      return undefined;
    }
  },
  serverRoot: (profileId) => remoteProfiles.workflowServerRoot(profileId),
  copy: (profileId, files) => remoteProfiles.copyWorkflowFiles(profileId, files),
});
const CopyWorkflowSchema = z
  .object({
    workflow: z.string().regex(/^[a-z0-9][a-z0-9-]{0,127}$/),
    sha256: z.string().regex(/^[0-9a-f]{64}$/),
    paths: z.array(z.string().min(1).max(1024)).min(1).max(64),
  })
  .strict();
ipcMain.handle("orrery:profiles.hostWorkflows", (_event, id: unknown) =>
  profileResult(() => hostWorkflows.offer(ProfileIdSchema.parse(id))),
);
ipcMain.handle("orrery:profiles.copyHostWorkflow", (_event, id: unknown, request: unknown) =>
  profileResult(() => hostWorkflows.copy(ProfileIdSchema.parse(id), CopyWorkflowSchema.parse(request))),
);
ipcMain.handle("orrery:profiles.installHostAgent", (_event, id: unknown, agent: unknown) =>
  profileResult(() =>
    remoteProfiles.installHostAgent(ProfileIdSchema.parse(id), AgentIdSchema.parse(agent), serverSetupScripts()),
  ),
);
ipcMain.handle("orrery:profiles.signInHostAgent", (event, id: unknown, agent: unknown) =>
  profileResult(async () => {
    const profileId = ProfileIdSchema.parse(id);
    const agentId = AgentIdSchema.parse(agent);
    // Refused before any sign-in attempt or connection for an agent the person signs in themselves.
    remoteProfiles.signInOffered(agentId);
    // The page is kept in main and opened only on a click in the window that asked; that window
    // learns its host and the code to enter, never the URL, and no other window learns anything.
    await agentSignIns.run(event.sender, profileId, agentId, (onPrompt, signal) =>
      remoteProfiles.signInHostAgent(profileId, agentId, serverSetupScripts(), onPrompt, signal),
    );
    return null;
  }),
);
ipcMain.handle("orrery:profiles.openAgentSignIn", (event, id: unknown, agent: unknown, attempt: unknown) =>
  profileResult(async () => {
    const url = agentSignIns.url(
      event.sender,
      ProfileIdSchema.parse(id),
      AgentIdSchema.parse(agent),
      z.uuid().parse(attempt),
    );
    await shell.openExternal(url);
    return null;
  }),
);
ipcMain.handle("orrery:profiles.openLoginApproval", (_event, id: unknown) =>
  profileResult(async () => {
    const url = loginApprovals.get(ProfileIdSchema.parse(id));
    if (!url) throw new ConnectionRefusal("Tailscale has not asked to approve a connection for this profile.");
    await shell.openExternal(url);
    return null;
  }),
);
/** Main reads the file the person picks; the token goes from disk to the keychain slot only. */
ipcMain.handle("orrery:profiles.importCredential", (event, id: unknown) =>
  profileResult(async () => {
    const valid = ProfileIdSchema.parse(id);
    // The picker can stay open while the profile is edited, removed or reset elsewhere:
    // the ticket makes the write below refuse unless it is still the same profile.
    const ticket = remoteProfiles.ticket(valid);
    // Refused before the picker opens, not after a file is chosen (#1741).
    remoteProfiles.checkImportable(ticket);
    const window = BrowserWindow.fromWebContents(event.sender);
    const options: Electron.OpenDialogOptions = {
      title: "Import daemon credential",
      buttonLabel: "Import",
      properties: ["openFile"],
    };
    const picked = await (window ? dialog.showOpenDialog(window, options) : dialog.showOpenDialog(options));
    const path = picked.canceled ? undefined : picked.filePaths[0];
    if (!path) return null;
    let token: string;
    try {
      if (statSync(path).size > 8192) throw new Error("too large");
      token = readFileSync(path, "utf8");
    } catch {
      throw new ConnectionRefusal("That file could not be read as a daemon credential.");
    }
    return whileProfileIdle(valid, async () => {
      const view = await remoteProfiles.importCredential(valid, token, ticket);
      // It may be somebody else's: what the last one was given is not known to be theirs.
      appFiles?.forgetProfile(valid);
      refreshFleet();
      return view;
    });
  }),
);

/* Updates use their own IPC and never wait on daemon readiness to check/download. */
let windowsDraftRelease: (() => void) | undefined;
/** The restart guards: the Windows updater's, and the Linux `.deb` restart's (#905). */
/**
 * Where automatic go-back keeps its records (#995), only with the incubating `update-go-back`
 * flag. Off: nothing is recorded, copied or kept.
 */
const goBack = updateGoBackEnabled()
  ? (() => {
      const root = join(app.getPath("userData"), "update-rollback");
      // The predecessor copy and go-back record (`update-go-back-prepare.ts`) are not wired yet:
      // they wait for stage 3's evidence that a record was finished before the updater's deadline.
      return { root, provenance: join(root, PROVENANCE_DIR), launches: join(root, LAUNCH_RECEIPTS_DIR) };
    })()
  : undefined;
const updateGuards: UpdateGuards = {
  prepareDrafts: async () => {
    const relinquish = macUpdateWindows.beginLegacy();
    if (!relinquish) throw new Error("Window draft preparation is busy");
    windowsDraftRelease = () => {
      try {
        send("orrery:update.prepare", null);
      } finally {
        relinquish();
      }
    };
    await prepareDrafts({
      ids: BrowserWindow.getAllWindows().map((win) => win.webContents.id),
      send: (nonce) => send("orrery:update.prepare", nonce),
      listen: (callback) => {
        const listener = (event: Electron.IpcMainEvent, value: unknown) => {
          if (event.senderFrame === event.sender.mainFrame) callback(event.sender.id, value);
        };
        ipcMain.on("orrery:update.prepared", listener);
        return () => {
          ipcMain.off("orrery:update.prepared", listener);
        };
      },
    });
  },
  prepareDaemon: (token, options) => workspace.prepareUpdate(token, options),
  stopDaemon: (token) => workspace.stopForUpdate(token),
  handOff: (token, from, to) => workspace.handOffForUpdate(token, from, to),
  resume: (token) => workspace.cancelUpdate(token),
  releaseDrafts: () => {
    windowsDraftRelease?.();
    windowsDraftRelease = undefined;
  },
};
const updates = new Updates(
  updateDriver(
    app.isPackaged,
    process.platform,
    process.arch,
    goBack
      ? {
          onVerifiedDownload: (download) => recordVerifiedDownload(goBack.provenance, download),
          beforeLaunch: (launch) =>
            recordLaunchReceipt(
              { provenance: goBack.provenance, launches: goBack.launches },
              { ...launch, from: app.getVersion() },
            ),
          // The application handoff: an accepted launch goes to the update supervisor, which
          // runs the installer, watches it, and alone writes the completion record. Nothing
          // reads that record to promote or roll back yet (probation and the executor are
          // later stages), so with the flag on this changes who starts the installer, not what
          // is installed.
          ...(process.platform === "win32"
            ? {
                supervise: superviseUpdate({
                  root: goBack.root,
                  script: join(process.resourcesPath, SUPERVISOR_RESOURCE),
                  updateConfig: join(process.resourcesPath, "app-update.yml"),
                }),
                quit: () => app.quit(),
              }
            : {}),
        }
      : {},
  ),
  app.getVersion(),
  updateGuards,

  (state) => send("orrery:update", state),
);
/* Check, download and install at a natural idle moment unless turned off (#566). */
const autoUpdates = new AutoUpdates({
  updates,
  enabled: () => preferences.read().updates.automatic,
  idleSeconds: () => powerMonitor.getSystemIdleTime(),
  now: () => Date.now(),
  timing: idleThreshold(process.env.ORRERY_UPDATE_IDLE_SECONDS, process.env.ORRERY_UPDATE_URL),
});
const storeSwitch = new StoreSwitchRestart({
  guards: updateGuards,
  target: () => workspace.storeSwitchTarget,
  settle: (token) => workspace.settleForStoreSwitch(token),
  request: (path, after, to) => writeStoreSwitchRequest(storeSwitchRequestFile, path, after, to),
  relaunch: () => {
    app.relaunch();
    app.quit();
  },
  changed: (state) => send("orrery:storeSwitch", state),
  enabled: sqliteSwitchEnabled,
  log: (message) => console.error(message),
});
storeSwitchRef.current = storeSwitch;
storeSwitch.refresh();
ipcMain.on("orrery:storeSwitch.read", (event) => {
  event.returnValue = storeSwitch.state;
});
ipcMain.handle("orrery:storeSwitch.restart", async (event) => {
  if (
    updates.state.phase === "restarting" ||
    linuxRestart?.state?.phase === "restarting" ||
    macUpdateWindows.active ||
    firstRun.isBusy ||
    !BrowserWindow.getAllWindows().some((win) => win.webContents === event.sender) ||
    event.senderFrame !== event.sender.mainFrame
  )
    return {
      ok: false,
      error: { code: "UPDATE", message: "Switching the workspace storage is not available right now" },
    };
  return { ok: true, result: await storeSwitch.restart() };
});
/* "Restart daemon now" after a change that needs a restart, such as an agent change (#1368). */
/** The exact daemon a restart confirmation is bound to: this connection epoch and its verified instance. */
function connectedDaemonKey(): string | undefined {
  const target = workspace.connectionTarget;
  const identity = target.identity;
  return identity?.instanceId ? `${target.epoch}:${identity.workspaceId}:${identity.instanceId}` : undefined;
}
/** The setup directory of the connected Linux server Orrery set up, whose daemon it can restart (#2448). */
function connectedServerRoot(): string | undefined {
  const profile = workspace.connectionTarget.profile;
  return profile ? linuxServerRoot(remoteProfiles.get(profile.id)?.serverCommand) : undefined;
}
/** That server as it is reached, and the daemon process verified there (`DaemonRestartOptions.server`). */
function connectedServer(): { place: string; instance: string } | undefined {
  const { profile, identity } = workspace.connectionTarget;
  const saved = profile && remoteProfiles.get(profile.id);
  if (!profile || !saved || !identity?.instanceId || connectedServerRoot() === undefined) return undefined;
  return {
    place: JSON.stringify([
      profile.id,
      profile.destination,
      saved.destination,
      saved.sshPort,
      saved.jump,
      saved.tailnet?.node,
      saved.remotePort,
      saved.serverCommand,
      identity.workspaceId,
    ]),
    instance: identity.instanceId,
  };
}
const daemonRestart = new DaemonRestart({
  guards: updateGuards,
  target: () => {
    const kind = workspace.restartTarget;
    if (kind === "owned") {
      const key = connectedDaemonKey();
      return key ? { kind, key } : undefined;
    }
    if (kind === "relaunch")
      return { kind: "external", command: "Quit and reopen Orrery to restart the daemon it started." };
    if (kind !== "external") return undefined;
    const profile = workspace.connectionTarget.profile;
    const key = connectedServerRoot() === undefined ? undefined : connectedDaemonKey();
    if (key) return { kind: "server", key };
    return {
      kind: "external",
      command: profile
        ? `Orrery did not start this daemon. On ${profile.destination}, stop \`orrery serve\` and start it again.`
        : "Orrery did not start this daemon. Where it runs, stop `orrery serve` and start it again in the same workspace.",
    };
  },
  connected: connectedDaemonKey,
  activity: async () => {
    await workspace.ready();
    return readRestartWork(workspace.client);
  },
  server: connectedServer,
  restartServer: async () => {
    const root = connectedServerRoot();
    if (root === undefined) return { kind: "refused", detail: "The connection changed, so nothing was restarted." };
    return restartServer(restartInvocation(serverSetupScripts(), root), root, (command, onLine, input) =>
      workspace.runOnServer(command, onLine, input),
    );
  },
  changed: (state) => {
    send("orrery:daemonRestart", state);
    appFiles?.updateEnded();
  },
});
daemonRestartRef.current = daemonRestart;
daemonRestart.refresh();
ipcMain.on("orrery:daemonRestart.read", (event) => {
  event.returnValue = daemonRestart.state;
});
ipcMain.handle("orrery:daemonRestart.restart", async (event, confirmation: unknown) => {
  if (
    updates.state.phase === "restarting" ||
    linuxRestart?.state?.phase === "restarting" ||
    storeSwitch.state.phase === "restarting" ||
    macUpdateWindows.active ||
    firstRun.isBusy ||
    !BrowserWindow.getAllWindows().some((win) => win.webContents === event.sender) ||
    event.senderFrame !== event.sender.mainFrame ||
    (confirmation !== undefined &&
      confirmation !== null &&
      (typeof confirmation !== "string" || confirmation.length === 0 || confirmation.length > 64))
  )
    return {
      ok: false,
      error: { code: "UPDATE", message: "Restarting the daemon is not available right now" },
    };
  return {
    ok: true,
    result: await daemonRestart.restart(typeof confirmation === "string" ? confirmation : undefined),
  };
});
ipcMain.handle("orrery:daemonRestart.dismiss", (event) => {
  if (event.senderFrame !== event.sender.mainFrame)
    return { ok: false, error: { code: "UPDATE", message: "Invalid request" } };
  return { ok: true, result: daemonRestart.dismiss() };
});
ipcMain.handle(
  "orrery:agentConnect.detect",
  async (event, params: unknown): Promise<BridgeResult<AgentCommandLookup>> => {
    const command = (params as { command?: unknown } | null)?.command;
    if (
      event.senderFrame !== event.sender.mainFrame ||
      typeof command !== "string" ||
      command.trim() === "" ||
      command.length > 4096 ||
      command.includes("\0")
    )
      return { ok: false, error: { code: "CONFIG_INVALID", message: "Give a command to look for." } };
    const found = await locateLocalCommand(command.trim());
    return {
      ok: true,
      result:
        found.state === "handshake-required" && found.path
          ? { state: "found", path: found.path }
          : {
              state:
                found.state === "architecture" ? "architecture" : found.state === "missing" ? "missing" : "unavailable",
            },
    };
  },
);
/** A preset that offers the app's sign-in, named by the renderer; anything else is refused. */
function deviceSignInPreset(kind: unknown) {
  const preset = AGENT_PRESETS.find((candidate) => candidate.kind === kind);
  return preset?.deviceSignIn ? preset : undefined;
}
const signInRefused = (message: string): BridgeResult<null> => ({
  ok: false,
  error: { code: "AGENT_SIGN_IN", message },
});
ipcMain.handle("orrery:agentConnect.signIn", async (event, params: unknown): Promise<BridgeResult<null>> => {
  const request = parseLocalSignInRequest(params);
  if (event.senderFrame !== event.sender.mainFrame || "refused" in request)
    return signInRefused("refused" in request ? request.refused : "This agent cannot be signed in from the app.");
  const { preset } = request;
  const owner = BrowserWindow.fromWebContents(event.sender);
  // The person's yes to this very executable, in a dialog the renderer cannot answer.
  const confirm = async (plan: LocalSignInPlan) => {
    const options = {
      type: "question" as const,
      buttons: ["Cancel", "Run sign-in"],
      defaultId: 1,
      cancelId: 0,
      noLink: true,
      message: `Run ${plan.label}'s sign-in on this computer?`,
      detail: `The app will run the ${plan.label} build it verified, from:\n\n${plan.program} ${plan.args.join(" ")}\n\nIt signs in to this profile, and only this one:\n\n${plan.profile.variable}=${plan.profile.path}\n\nIt shows a code to enter on ${plan.label}'s sign-in page. ${plan.label} keeps what it signs in with in that profile; the app stores none of it.`,
    };
    const { response } = owner ? await dialog.showMessageBox(owner, options) : await dialog.showMessageBox(options);
    return response === 1;
  };
  try {
    // The prompt goes only to this window; the page stays here and opens only on its click.
    await localSignIns.run(event.sender, LOCAL_SIGN_IN_PROFILE, preset.kind, (onPrompt, signal) =>
      signInLocalAgent(request, onPrompt, signal, {
        confirm,
        // A private copy of the verified build runs from here, and is removed when it ends.
        stageRoot: join(app.getPath("userData"), "agent-sign-in"),
      }),
    );
    return { ok: true, result: null };
  } catch (error) {
    return signInRefused(
      error instanceof ConnectionRefusal ? error.message : `${preset.label} was not signed in. Try again.`,
    );
  }
});
ipcMain.handle("orrery:agentConnect.cancelSignIn", (event, kind: unknown): BridgeResult<null> => {
  const preset = deviceSignInPreset(kind);
  if (preset && event.senderFrame === event.sender.mainFrame)
    localSignIns.cancel(event.sender, LOCAL_SIGN_IN_PROFILE, preset.kind);
  return { ok: true, result: null };
});
ipcMain.handle(
  "orrery:agentConnect.openSignIn",
  async (event, kind: unknown, attempt: unknown): Promise<BridgeResult<null>> => {
    const preset = deviceSignInPreset(kind);
    const id = z.uuid().safeParse(attempt);
    if (!preset || !id.success || event.senderFrame !== event.sender.mainFrame)
      return signInRefused("That sign-in is not waiting for you.");
    try {
      await shell.openExternal(localSignIns.url(event.sender, LOCAL_SIGN_IN_PROFILE, preset.kind, id.data));
      return { ok: true, result: null };
    } catch (error) {
      return signInRefused(
        error instanceof ConnectionRefusal ? error.message : "The sign-in page could not be opened.",
      );
    }
  },
);
ipcMain.on("orrery:update.read", (event) => {
  event.returnValue = updates.state;
});
ipcMain.handle("orrery:update.act", async (event, action: unknown) => {
  if (
    macUpdateWindows.active ||
    firstRun.isBusy ||
    !BrowserWindow.getAllWindows().some((win) => win.webContents === event.sender) ||
    event.senderFrame !== event.sender.mainFrame ||
    !isUpdateAction(action)
  ) {
    return { ok: false, error: { code: "UPDATE", message: "Invalid update request" } };
  }
  return { ok: true, result: await updates.act(action) };
});

/* The Linux .deb has no updater: a read-only release check and a notice (#888). Only the
   two main-built strings ever leave here: the renderer cannot name a URL or a command. */
const linuxReleases = isDebInstall(app.isPackaged, process.platform, process.execPath)
  ? new LinuxReleaseWatch({
      current: app.getVersion(),
      arch: process.arch,
      fetch: (url, init) => net.fetch(url, init),
      changed: (notice) => send("orrery:linuxUpdate", notice ?? null),
    })
  : undefined;
/* The `.deb` upgraded beneath this app (#905): restart through the same guards as the Windows
   updater, hand the store to the installed version, and start it. */
const linuxRestart = isDebInstall(app.isPackaged, process.platform, process.execPath)
  ? new LinuxPackageRestart({
      current: app.getVersion(),
      readInstalled: () => readInstalledDebVersion(),
      verifyTarget: (installed) =>
        readInstalledDebVersion() === installed && executableMatchesPackage(process.execPath),
      guards: updateGuards,
      relaunch: () => {
        // process.execPath is /opt/Orrery/orrery-desktop (isDebInstall), now the installed package's
        // binary, just verified against dpkg's checksum.
        app.relaunch({ execPath: process.execPath, args: process.argv.slice(1) });
        app.quit();
      },
      changed: (state) => send("orrery:linuxRestart", state ?? null),
    })
  : undefined;
ipcMain.on("orrery:linuxRestart.read", (event) => {
  event.returnValue = linuxRestart?.state ?? null;
});
ipcMain.handle("orrery:linuxRestart.restart", async (event) => {
  if (
    !linuxRestart ||
    updates.state.phase === "restarting" ||
    macUpdateWindows.active ||
    firstRun.isBusy ||
    !BrowserWindow.getAllWindows().some((win) => win.webContents === event.sender) ||
    event.senderFrame !== event.sender.mainFrame
  )
    return { ok: false, error: { code: "UPDATE", message: "No restart to finish an update is available" } };
  return { ok: true, result: (await linuxRestart.restart()) ?? null };
});
ipcMain.on("orrery:linuxUpdate.read", (event) => {
  event.returnValue = linuxReleases?.notice ?? null;
});
ipcMain.handle("orrery:linuxUpdate.act", async (event, action: unknown) => {
  const notice = linuxReleases?.notice;
  if (!notice || event.senderFrame !== event.sender.mainFrame || (action !== "open" && action !== "copy"))
    return { ok: false, error: { code: "UPDATE", message: "No release notice to act on" } };
  try {
    if (action === "copy") await clipboard.writeText(notice.installCommand);
    else await shell.openExternal(notice.releaseUrl);
  } catch {
    return {
      ok: false,
      error: {
        code: "UPDATE",
        message: action === "copy" ? "The install command could not be copied" : "The release page could not be opened",
      },
    };
  }
  return { ok: true, result: null };
});

/* ---------- deep links ---------- */

// Synchronous and draining: a link is delivered to one reader once (`./deep-link.ts`).
ipcMain.on("orrery:deepLink.take", (event) => {
  event.returnValue = deepLinks.take();
});

/** Bring the window forward. A link that opens behind the browser is a link that was lost. */
function focusWindow(): void {
  const window = BrowserWindow.getAllWindows()[0];
  if (!window) {
    createWindow();
    return;
  }
  if (window.isMinimized()) window.restore();
  window.show();
  window.focus();
}

deepLinks.subscribe((url) => {
  focusWindow();
  send("orrery:deepLink", url);
});

/**
 * macOS, for a running app — and for one that is still starting, which is why the queue
 * holds a URL rather than requiring a window. `preventDefault` is required, or Electron
 * logs the event as unhandled.
 */
app.on("open-url", (event, url) => {
  event.preventDefault();
  deepLinks.offer(url);
});

/** Windows and Linux: the second launch's command line, courtesy of the single-instance lock. */
app.on("second-instance", (_event, argv) => {
  focusWindow();
  deepLinks.offer(urlFromArgv(argv));
});

ipcMain.on("orrery:preferences.read", (event) => {
  event.returnValue = preferences.read();
});
ipcMain.handle("orrery:preferences.write", (_event, patch: unknown): BridgeResult<Preferences> => {
  try {
    assertOrdinaryStartup();
    const next = preferences.write(patch);
    applyTheme(next.theme);
    autoUpdates.refresh();
    appFiles?.setCacheBytes(next.files?.cacheBytes);
    return { ok: true, result: next };
  } catch (e) {
    return { ok: false, error: { code: "PREFERENCES", message: e instanceof Error ? e.message : String(e) } };
  }
});

/* ---------- OS notifications ---------- */

/**
 * The Electron half of `./alerts.ts` (#162). One `Notification` per tier, kept so a second
 * ask can update the one already showing instead of stacking a second behind it, and a
 * badge that carries the same one number the title bar and the sidebar show.
 *
 * Nothing here decides *whether* to post: the tier table, the 60-second gate delay and the
 * unfocused escalation are all in the module, which is Electron-free so that they can be
 * tested with fake timers.
 */
const liveAlerts = new Map<AlertTier, Notification>();

function focusedWindow(): BrowserWindow | undefined {
  return BrowserWindow.getAllWindows().find((win) => !win.isDestroyed() && win.isFocused());
}

/** Tell every open window a person clicked a notification, or that Attention should come forward. */
function activate(item: AlertItem | undefined): void {
  // The item as it is stated now if it is still open, else as it was posted (#882).
  const current = item && withFocus(alerts.current(item.id) ?? item);
  for (const win of BrowserWindow.getAllWindows()) {
    if (!win.isDestroyed()) win.webContents.send("orrery:alerts.activate", current ? { item: current } : {});
  }
}

/**
 * Whether the alert's machine is the focused one *now*, not when it was posted, and still on
 * the store the alert came from (#882). A stale alert routes nowhere: the window still comes
 * forward, but no card opens on a daemon the alert was never about.
 */
function withFocus(item: AlertItem): AlertItem | undefined {
  if (!fleetStarted) return item;
  // Read the focused connection's authority now, not as of its last state change.
  syncFocus();
  return fleet.routeAlert(item);
}

const alerts = createAlerts(
  {
    show: ({ tier, title, body, item }) => {
      if (!Notification.isSupported()) return;
      // Closed and replaced rather than mutated: `Notification.title` is writable but only
      // some platforms redraw a notification that is already on screen, and a stale count
      // is worse than a redraw.
      liveAlerts.get(tier)?.close();
      const notification = new Notification({ title, body });
      // Focus the window the person is coming back to, which is the one thing a click on a
      // notification is allowed to do — the *card* it opens is #165's route table, and
      // `activate` already carries the item a route will be built from.
      notification.on("click", () => {
        const win = BrowserWindow.getAllWindows().find((w) => !w.isDestroyed());
        win?.show();
        activate(item);
      });
      liveAlerts.set(tier, notification);
      notification.show();
    },
    dismiss: (tier) => {
      liveAlerts.get(tier)?.close();
      liveAlerts.delete(tier);
    },
    badge: (count) => {
      // `setBadgeCount` is the dock on macOS, the launcher badge on Linux, and a no-op on
      // Windows (where the taskbar wants an overlay icon there is no artwork for yet).
      if (typeof app.setBadgeCount === "function") app.setBadgeCount(count);
    },
    isFocused: () => focusedWindow() !== undefined,
    // Inside the focused window only, and never `show()`: a permission ask may take the
    // person's attention where they already are, and may not move a window at them
    // (docs/design/20-attention-and-gates.md).
    focusAttention: (item) => {
      const current = withFocus(item);
      if (current) focusedWindow()?.webContents.send("orrery:alerts.activate", { item: current });
    },
  },
  () => preferences.read().alerts,
);

ipcMain.on("orrery:alerts.update", (_event, update: AlertsUpdate, epoch: number, authority: unknown) => {
  if (epoch !== workspace.connectionTarget.epoch) return;
  // The renderer stamps a report with the grant its reads ran under. One read before or
  // during a refusal is not shown, not even after a hello on the same store grants a new
  // one: only a report read under the current grant is (#882).
  if (typeof authority !== "number" || authority !== connection.authority) return;
  focusedAlerts = update;
  focusedAlertsGrant = authority;
  publishAlerts();
});

app.on("browser-window-focus", () => alerts.focusChanged(true));
app.on("browser-window-blur", () => alerts.focusChanged(false));

/* ---------- theme ---------- */

/** The theme the window is actually showing: the preference, or the OS when it is `system`. */
function resolveTheme(pref: ThemePreference): ThemeId {
  return pref === "system" ? (nativeTheme.shouldUseDarkColors ? "dark" : "light") : pref;
}

/**
 * The window's own background, painted before the renderer has loaded a byte of CSS. It is
 * `surface-canvas` from the resolved theme via `rawTokens`, the one place in the app a token
 * is read as a literal — a CSS variable cannot reach a native window.
 */
function canvasColor(theme: ThemeId): string {
  const color = rawTokens[theme]["surface-canvas"];
  if (!color) throw new Error(`@orrery/design has no surface-canvas for theme ${theme}`);
  return color;
}

function applyTheme(pref: ThemePreference): void {
  // Chromium's `prefers-color-scheme` and the OS-drawn chrome (title bar, menus, dialogs)
  // follow themeSource, so an explicit choice reaches everything the renderer's attribute
  // cannot. The renderer sets `data-theme` for the same choice; the two never disagree.
  nativeTheme.themeSource = pref;
  const theme = resolveTheme(pref);
  const color = canvasColor(theme);
  for (const win of BrowserWindow.getAllWindows()) {
    win.setBackgroundColor(color);
    // The caption buttons are painted by the OS from the colours they were given, not from
    // the renderer's CSS, so a theme change has to reach them here too.
    if (hasTitleBarOverlay(process.platform)) win.setTitleBarOverlay(titleBarOverlay(theme));
  }
}

nativeTheme.on("updated", () => applyTheme(preferences.read().theme));

/* ---------- window ---------- */

function createWindow(): void {
  if (!macUpdateWindows.requestCreation()) return;
  const theme = resolveTheme(preferences.read().theme);
  const win = new BrowserWindow({
    width: 1200,
    height: 800,
    // No smaller than every surface can lay out in (#1559, window-chrome.ts).
    minWidth: MIN_WINDOW_SIZE.width,
    minHeight: MIN_WINDOW_SIZE.height,
    // No white flash on open in dark: the native background is the theme's canvas, and the
    // window stays hidden until the renderer has painted once.
    backgroundColor: canvasColor(theme),
    // The renderer draws the title bar; the OS keeps only its buttons (window-chrome.ts).
    ...windowChrome(process.platform, theme),
    ...windowIcon(process.platform, {
      packaged: app.isPackaged,
      resourcesPath: process.resourcesPath,
      appRoot: fileURLToPath(new URL("../..", import.meta.url)),
    }),
    show: false,
    webPreferences: {
      // `.cjs`, because a sandboxed preload is evaluated as a plain script and this package
      // is `"type": "module"` — an ESM preload is silently refused and `window.orrery` never
      // exists. `tsconfig.preload.json` is what emits it; src/preload/index.cts has the why.
      preload: fileURLToPath(new URL("../preload/index.cjs", import.meta.url)),
      contextIsolation: true,
      sandbox: true,
    },
  });
  if (remoteFiles && appFiles) followWindow(win.webContents, appFiles);
  const diagnosticsWindowId = win.webContents.id;
  const advanceDiagnosticDocument = () => {
    diagnosticWindowGenerations.set(
      diagnosticsWindowId,
      (diagnosticWindowGenerations.get(diagnosticsWindowId) ?? 0) + 1,
    );
  };
  win.webContents.on("did-start-loading", () => {
    advanceDiagnosticDocument();
    diagnostics.revokeExportAuthority();
  });
  win.webContents.on("did-navigate", () => diagnostics.rendererDisposed());
  win.webContents.on("render-process-gone", () => {
    advanceDiagnosticDocument();
    diagnostics.rendererDisposed();
  });
  win.webContents.on("did-start-loading", () => typedText.forget(diagnosticsWindowId));
  win.webContents.on("render-process-gone", () => typedText.forget(diagnosticsWindowId));
  // Closing the last window installs a downloaded update first, when automatic updates are on
  // and the same guards as an idle install pass (#566). Refused, the window closes as usual.
  win.on("close", (event) => {
    // Text still in a field is handed over first (#2684).
    const closeAgain = () => {
      if (!win.isDestroyed()) win.close();
    };
    if (typedText.deferClose(typedTextWindow(win), closeAgain)) return event.preventDefault();
    if (BrowserWindow.getAllWindows().length !== 1 || !autoUpdates.installsOnClose) return;
    event.preventDefault();
    win.hide();
    void autoUpdates.installOnClose().then(
      (launched) => {
        if (!launched && !win.isDestroyed()) win.close();
      },
      () => {
        if (!win.isDestroyed()) win.close();
      },
    );
  });
  win.on("closed", () => {
    typedText.forget(diagnosticsWindowId);
    diagnosticWindowGenerations.delete(diagnosticsWindowId);
    diagnostics.revokeExportAuthority();
    diagnostics.rendererDisposed();
  });
  macUpdateWindows.track(win);
  // `ready-to-show` alone can leave the window hidden for good under Wayland (#858).
  revealWhenReady(win, {
    onReveal: (reason) => {
      const warning = revealWarning(reason);
      if (warning) console.warn(warning);
    },
  });
  if (rendererUrl) {
    void win.loadURL(rendererUrl);
    win.webContents.openDevTools({ mode: "detach" });
  } else {
    void win.loadFile(fileURLToPath(new URL("../renderer/index.html", import.meta.url)));
  }
}

if (!primary) {
  // Another copy holds the lock and has already been handed this process's command line,
  // so quitting here is what makes the link open over there.
  app.quit();
} else {
  void app.whenReady().then(async () => {
    if (macReplacement) await macReplacement.initialize([appWriterRoot]);
    if (!ordinaryStartupAllowed()) {
      createWindow();
      if (macReplacement?.resettable) void offerUpdateProtectionReset(macReplacement);
      else
        dialog.showErrorBox(
          "Native replacement recovery is required",
          "Protected startup remains closed. Keep the app, stores and OS keychain intact for explicit recovery.",
        );
      return;
    }
    void appWriters.run(async () => {
      await diagnosticsInitializer.initialize();
      observeDiagnostic("lifecycle", "app_started");
    });
    powerMonitor.on("suspend", observeSuspend);
    powerMonitor.on("resume", observeResume);
    powerObservationMounted = true;
    applyTheme(preferences.read().theme);
    /* Registering the scheme is what makes these URLs reach this app at all. In development the
       executable is Electron itself and the app is an argument to it, which is what
       `protocolClientArgs` supplies; a packaged app is its own executable and needs none. */
    app.setAsDefaultProtocolClient(ORRERY_SCHEME, process.execPath, [
      ...(protocolClientArgs(app.isPackaged, process.argv) ?? []),
    ]);
    /* The app had no menu at all until there was something to put in one. Replacing the
       default menu also replaces the Edit menu, which on macOS is where ⌘C lives — so
       `appMenuTemplate` restates the standard roles rather than dropping them. */
    // Built again whenever the coordinator relay's switch item changes (#1903).
    rebuildMenu = () =>
      Menu.setApplicationMenu(
        Menu.buildFromTemplate(
          appMenuTemplate(
            process.platform,
            app.getName(),
            {
              openStore: () =>
                void openStore().catch((error: unknown) => {
                  dialog.showErrorBox(
                    "Store could not be opened",
                    error instanceof Error ? error.message : "Try opening the store again.",
                  );
                }),
              connectLive: () => send("orrery:daemon.show", null),
            },
            rendererUrl !== undefined,
            relayMenuItem(),
          ),
        ),
      );
    rebuildMenu();
    relayStarted = true;
    coordinatorRelay.refresh();
    // Watched machines connect beside the focused one; none of them waits on it.
    fleetStarted = true;
    refreshFleet();
    if (remoteFiles && appFiles) serveFileScheme(session.defaultSession, appFiles.files);
    appFiles?.start();
    // Without the flag nothing opens a copy, and those from before still go with their age.
    if (fileActions) fileActions.start();
    else void openedCopies.clean();
    // Not awaited: the shell paints while the daemon starts, and a call that arrives in
    // that second or two waits on `workspace.ready()` rather than going to the wrong URL.
    const startupEpoch = workspace.connectionTarget.epoch;
    void appWriters
      .run(() =>
        startFirstRunWorkspace(firstRun, {
          explicitTarget: Boolean(
            process.env.ORRERY_DAEMON_URL ||
            process.env.ORRERY_WORKSPACE ||
            preferences.read().daemonUrl ||
            workspace.connectionTarget.source === "saved",
          ),
          connectExplicit: () => workspace.connect(),
          assertCurrent: () => workspace.assertEpoch(startupEpoch),
        }),
      )
      .catch(() =>
        console.error(
          "The selected first-run workspace could not be verified or connected. Open Settings to review setup.",
        ),
      );
    createWindow();
    linuxReleases?.start();
    linuxRestart?.start();
    autoUpdates.start();
    app.on("activate", () => {
      if (BrowserWindow.getAllWindows().length === 0) createWindow();
    });
  });
}

const typedText = new TypedText();
ipcMain.on("orrery:typedText.hold", (event, held: unknown) => {
  if (event.senderFrame === event.sender.mainFrame) typedText.hold(event.sender.id, held === true);
});
ipcMain.on("orrery:typedText.handedOver", (event) => {
  if (event.senderFrame === event.sender.mainFrame) typedText.handedOver(event.sender.id);
});
const typedTextWindow = (win: BrowserWindow): TypedTextWindow => ({
  id: win.webContents.id,
  ask: () => win.webContents.send("orrery:typedText.handOver"),
});

app.on("window-all-closed", () => {
  if (process.platform !== "darwin") app.quit();
});

// Stop pushing at a process that is going. Text still in a field needs the connection this
// closes, so it is handed over first and the quit is started again (#2684).
app.on("before-quit", (event) => {
  const windows = BrowserWindow.getAllWindows().filter((win) => !win.isDestroyed());
  if (typedText.deferQuit(windows.map(typedTextWindow), () => app.quit())) return event.preventDefault();
  stopDiagnosticObservations();
  targets.cancel();
  linuxReleases?.stop();
  linuxRestart?.stop();
  autoUpdates.stop();
  serverUpdater.stop();
  connection.close();
  alerts.close();
});

/**
 * A daemon this process started has to die with it: an orphan holding a port is the thing
 * a user notices the second time they launch the app. `will-quit` is the last event before
 * the process goes, and closing the workspace is asynchronous, so the first pass defers the
 * quit and the second — after `quitting` is set — lets it through.
 *
 * Two things here are deliberate, and both are about a quit that must not be able to hang:
 *
 * - **The re-quit is on the next tick.** Calling `app.quit()` from a continuation of the
 *   very dispatch that cancelled the quit is asking Electron to start a sequence it still
 *   believes it is in; `setImmediate` puts it after that sequence has unwound.
 * - **Closing is bounded.** A daemon that will not answer `stop()` already gets a SIGKILL
 *   with its own deadline, but nothing else in this path is allowed to hold the window
 *   open either: after `SHUTDOWN_DEADLINE_MS` the app leaves anyway. An app that will not
 *   close is a worse thing to ship than a stray child process, which the OS reaps.
 *
 * A configuration save made just before the quit is bound for reopening first (#2604), within
 * `SAVE_SETTLE_MS`: it needs the daemon that is about to close.
 */
const SHUTDOWN_DEADLINE_MS = 10_000;
let quitting = false;
app.on("will-quit", (event) => {
  if (quitting) return;
  quitting = true;
  stopDiagnosticObservations();
  event.preventDefault();
  if (savedConfiguration.unsettled && ordinaryStartupAllowed() && !workspace.macUpdateReserved)
    void appWriters
      .run(() => savedConfiguration.settle())
      .catch(() => undefined)
      .then(closeForQuit);
  else closeForQuit();
});

function closeForQuit(): void {
  const deadline = new Promise<void>((resolve) => setTimeout(resolve, SHUTDOWN_DEADLINE_MS).unref?.());
  // Begin owned-child shutdown immediately, including when an RPC is stuck. A reserved
  // updater drain still keeps its child. App lifetime ownership waits for both paths.
  // The coordinator relay is withdrawn and its connection closed at once (#1903). Its credential's
  // revocation races this computer's daemon's own shutdown and may not land; it is short-lived anyway.
  void coordinatorRelay.close().catch(() => undefined);
  const workspaceClosed = workspace.close().then(
    () => true,
    () => false,
  );
  // Tunnels close after the workspace has let go of its client; nothing waits on them.
  agentSignIns.close();
  localSignIns.close();
  tailnetPresence.close();
  // Unfinished files are removed; once the writers are paused, the next start removes them instead.
  if (appFiles) appWriters.run(() => Promise.all([fileActions?.close(), appFiles.close()])).catch(() => undefined);
  void Promise.allSettled([workspaceClosed, fleet.close()]).finally(() =>
    remoteProfiles.close().catch(() => undefined),
  );
  void Promise.race([
    appWriters.pause(
      async () => {
        if (!(await workspaceClosed)) throw new Error("Workspace shutdown did not settle");
        await diagnosticsInitializer.close();
      },
      async () => macReplacement?.close(),
    ),
    deadline,
  ]).finally(() => setImmediate(() => app.quit()));
}
