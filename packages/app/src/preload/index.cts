/**
 * Preload: the narrow bridge between the sandboxed renderer and the main process. The
 * renderer never gets Node or credentials; it gets `window.orrery` with one function
 * per IPC channel the main process registers, plus the platform (for the modifier key).
 * The contract is `../bridge.ts`.
 *
 * `.cts`, not `.ts`, and that is load-bearing: a sandboxed preload is evaluated as a plain
 * script, so it must be CommonJS. `packages/app` is `"type": "module"`, so a `.js` emitted
 * here would be ESM and Electron would fail it with "Cannot use import statement outside a
 * module" — `window.orrery` never defined, every screen on a bridgeless renderer. The `.cts`
 * extension is the only thing that makes `tsc` write `dist/preload/index.cjs` as CommonJS,
 * and keeping `sandbox: true` is worth more than the module format (#198).
 *
 * The import surface is still just `electron` plus type-only imports — nothing here needs
 * Node, so nothing but this one `require` notices the format. `verbatimModuleSyntax` is on
 * repo-wide and forbids `import … from` in a file that emits CommonJS, so the value import
 * is written in the form the emit actually has; the type imports are erased either way.
 */
import type {
  AgentSignInView,
  DaemonTargetSnapshot,
  FleetSnapshot,
  HostAgentView,
  HostRepositoryView,
  HostWorkflowCopyView,
  HostWorkflowsView,
  HttpsConnectionView,
  TailnetPresenceView,
  LoginApprovalView,
  ProfileRemoval,
  ProfileResult,
  RemoteProfileView,
  ServerInspectionResultView,
  ServerSetupView,
  TailnetMachinesView,
} from "../daemon-connection.js";
// A CommonJS file under `verbatimModuleSyntax` has no other way to spell a value import,
// and emitting CommonJS is the whole point of this file — see the header.
// eslint-disable-next-line @typescript-eslint/no-require-imports
import electron = require("electron");
import type {
  AlertActivation,
  AlertsUpdate,
  BridgeResult,
  ConnectionSnapshot,
  OrreryBridge,
  WorkspaceSnapshot,
} from "../bridge.js";
import type { FileProgress, FilesBridge, KeptFileChecked, KeptFilesBridge } from "../files-bridge.js";
import type { UpdateSnapshot } from "../update-contract.js";
import type { ServerUpdateOutcome, ServerUpdateProgress, ServerUpdatePreview } from "../server-update.js";
import type { MacUpdateView } from "../mac-update-contract.js";
import type { LinuxRestartState, LinuxUpdateNotice } from "../linux-update-contract.js";
import type { StoreSwitchState } from "../store-switch-contract.js";
import type { DaemonRestartState } from "../daemon-restart-contract.js";
import type { DiagnosticsResult, DiagnosticsStatus } from "../diagnostics-contract.js";
import type { Preferences } from "../preferences/schema.js";
import type { NotificationMessage } from "@orrery/protocol";
import type { WorkflowStarter } from "../workflow-starters.js";

const { contextBridge, ipcRenderer } = electron;

/**
 * One `invoke` channel per read method; the main process's handler names match one-for-one.
 * The trailing comma in `<T,>` is not a typo: a `.cts` file is parsed with the JSX-adjacent
 * rules that make a bare `<T>` on an arrow ambiguous, and the comma is the disambiguator.
 */
let targetEpoch = (ipcRenderer.sendSync("orrery:daemon.read") as DaemonTargetSnapshot).epoch;
/** The experimental `tailnet-hosts` flag (#1225), as main reads it: agents on a server are offered only with it on. */
const tailnetHosts = ipcRenderer.sendSync("orrery:profiles.tailnetHosts") === true;
/**
 * Saved HTTPS connections (#1646): with `tailnet-https`, or the incubating `docker-images` flag
 * for a containerized daemon behind a TLS sidecar (#1863).
 */
const httpsConnections = ipcRenderer.sendSync("orrery:https.enabled") === true;
/** Whether machines' presence on the tailnet can be read (#1230, #1811): `tailnet-hosts` or `tailnet-https`. */
const tailnetPresence = ipcRenderer.sendSync("orrery:fleet.tailnetPresenceEnabled") === true;
/** Add a machine's Docker path (#1863): the incubating `docker-images` flag alone, as main reads it. */
const dockerMachines = httpsConnections && ipcRenderer.sendSync("orrery:docker.enabled") === true;
/** Files of runs (#2537): the incubating `remote-files` flag, as main reads it. */
const remoteFiles = ipcRenderer.sendSync("orrery:files.enabled") === true;

/** `expected`: the connection a sheet was opened on; main refuses the call on any other (`expected-connection.ts`). */
const call = <T,>(channel: string, params?: unknown, expected?: string): Promise<BridgeResult<T>> =>
  ipcRenderer.invoke(channel, params, targetEpoch, ...(expected === undefined ? [] : [expected])) as Promise<
    BridgeResult<T>
  >;

/** Diagnostics never waits for hello and never returns exception text. */
const diagnosticCall = async <T,>(method: string, params?: unknown): Promise<DiagnosticsResult<T>> => {
  try {
    return (await ipcRenderer.invoke(`orrery:diagnostics.${method}`, params, targetEpoch)) as DiagnosticsResult<T>;
  } catch {
    return { ok: false, code: "unavailable" };
  }
};

/** Ownership survives renderer subscription replacement within this document. */
let updateGuardListener: ((locked: boolean) => boolean) | undefined;
let legacyDraftNonce: string | undefined;
let macDraftOwner: { nonce: string; generation: number; phase: "prepare" | "release" } | undefined;
let macReleased: { nonce: string; generation: number } | undefined;
function forwardMacDraft(_event: unknown, value: unknown): void {
  if (
    !value ||
    typeof value !== "object" ||
    !("nonce" in value) ||
    typeof value.nonce !== "string" ||
    !value.nonce ||
    !("generation" in value) ||
    typeof value.generation !== "number" ||
    !Number.isSafeInteger(value.generation) ||
    value.generation < 0 ||
    !("phase" in value) ||
    (value.phase !== "prepare" && value.phase !== "release")
  )
    return;
  const message: { nonce: string; generation: number; phase: "prepare" | "release" } = {
    nonce: value.nonce,
    generation: value.generation,
    phase: value.phase,
  };
  let ready = false;
  const matches = (owner: { nonce: string; generation: number } | undefined) =>
    owner?.nonce === message.nonce && owner.generation === message.generation;
  if (message.phase === "prepare") {
    if (!legacyDraftNonce && (!macDraftOwner || matches(macDraftOwner)) && !matches(macReleased)) {
      macDraftOwner = message;
      try {
        ready = updateGuardListener?.(true) === true;
      } catch {
        /* Keep the freeze owned. */
      }
    }
  } else if (matches(macDraftOwner)) {
    macDraftOwner = message;
    try {
      ready = updateGuardListener?.(false) === true;
    } catch {
      /* No positive unlock. */
    }
    if (ready) {
      macReleased = message;
      macDraftOwner = undefined;
    }
  } else if (!macDraftOwner && matches(macReleased)) ready = true;
  ipcRenderer.send("orrery:macUpdate.prepared", { ...message, ready });
}
ipcRenderer.on("orrery:macUpdate.prepare", forwardMacDraft);

const bridge: OrreryBridge = {
  firstRun: {
    status: () => call("orrery:workspace.firstRun.status"),
    choose: () => call("orrery:workspace.firstRun.choose"),
    prepare: (id, agent) => call("orrery:workspace.firstRun.prepare", agent === undefined ? id : { id, agent }),
    connect: () => call("orrery:workspace.firstRun.connect"),
    prepareRecovery: () => call("orrery:workspace.firstRun.prepareRecovery"),
    reconcileRecovery: (id) => call("orrery:workspace.firstRun.reconcileRecovery", id),
    endPreviousSession: (id) => call("orrery:workspace.firstRun.endPreviousSession", id),
    reviewConfiguration: () => call("orrery:workspace.firstRun.reviewConfiguration"),
    cancelConfigurationReview: () => call("orrery:workspace.firstRun.cancelConfigurationReview"),
    bindConfiguration: (id) => call("orrery:workspace.firstRun.bindConfiguration", id),
  },
  macUpdates: {
    read: () => ipcRenderer.sendSync("orrery:macUpdate.read") as MacUpdateView,
    act: async (command) => {
      try {
        return await call("orrery:macUpdate.act", command);
      } catch {
        return { ok: false, error: { code: "UPDATE", message: "Update request is unavailable" } };
      }
    },
    subscribe: (listener) => {
      const forward = (_event: unknown, state: MacUpdateView) => listener(state);
      ipcRenderer.on("orrery:macUpdate.changed", forward);
      return () => {
        ipcRenderer.off("orrery:macUpdate.changed", forward);
      };
    },
  },
  linuxUpdates: {
    read: () => ipcRenderer.sendSync("orrery:linuxUpdate.read") as LinuxUpdateNotice | null,
    act: (action) => call("orrery:linuxUpdate.act", action),
    subscribe: (listener) => {
      const forward = (_event: unknown, notice: LinuxUpdateNotice | null) => listener(notice);
      ipcRenderer.on("orrery:linuxUpdate", forward);
      return () => {
        ipcRenderer.off("orrery:linuxUpdate", forward);
      };
    },
  },
  linuxRestart: {
    read: () => ipcRenderer.sendSync("orrery:linuxRestart.read") as LinuxRestartState | null,
    restart: () => call("orrery:linuxRestart.restart"),
    subscribe: (listener) => {
      const forward = (_event: unknown, state: LinuxRestartState | null) => listener(state);
      ipcRenderer.on("orrery:linuxRestart", forward);
      return () => {
        ipcRenderer.off("orrery:linuxRestart", forward);
      };
    },
  },
  storeSwitch: {
    read: () => ipcRenderer.sendSync("orrery:storeSwitch.read") as StoreSwitchState,
    restart: () => call("orrery:storeSwitch.restart"),
    subscribe: (listener) => {
      const forward = (_event: unknown, state: StoreSwitchState) => listener(state);
      ipcRenderer.on("orrery:storeSwitch", forward);
      return () => {
        ipcRenderer.off("orrery:storeSwitch", forward);
      };
    },
  },
  daemonRestart: {
    read: () => ipcRenderer.sendSync("orrery:daemonRestart.read") as DaemonRestartState,
    restart: (confirmation) => call("orrery:daemonRestart.restart", confirmation),
    dismiss: () => call("orrery:daemonRestart.dismiss"),
    subscribe: (listener) => {
      const forward = (_event: unknown, state: DaemonRestartState) => listener(state);
      ipcRenderer.on("orrery:daemonRestart", forward);
      return () => {
        ipcRenderer.off("orrery:daemonRestart", forward);
      };
    },
  },
  agentConnect: {
    detect: (params) => call("orrery:agentConnect.detect", params),
    // Not on Windows, where main could not end the sign-in's process tree (#1372).
    ...(process.platform === "win32"
      ? {}
      : {
          signIn: (params) => ipcRenderer.invoke("orrery:agentConnect.signIn", params) as Promise<BridgeResult<null>>,
          cancelSignIn: (kind) =>
            ipcRenderer.invoke("orrery:agentConnect.cancelSignIn", kind) as Promise<BridgeResult<null>>,
          openSignIn: (kind, attempt) =>
            ipcRenderer.invoke("orrery:agentConnect.openSignIn", kind, attempt) as Promise<BridgeResult<null>>,
          onSignInPrompt: (listener) => {
            const forward = (_event: unknown, prompt: AgentSignInView) => listener(prompt);
            ipcRenderer.on("orrery:agentConnect.signInPrompt", forward);
            return () => {
              ipcRenderer.off("orrery:agentConnect.signInPrompt", forward);
            };
          },
        }),
  },
  workflowManage: {
    review: (request) => call("orrery:workflowManage.review", request),
    act: (reviewId) => call("orrery:workflowManage.act", reviewId),
  },
  guidedLaunch: {
    snapshot: () => call("orrery:guidedLaunch.snapshot"),
    preflight: (params) => call("orrery:guidedLaunch.preflight", params),
    submit: (review) => call("orrery:guidedLaunch.submit", review),
    retained: () => call("orrery:guidedLaunch.retained"),
    load: (id) => call("orrery:guidedLaunch.load", id),
    resolve: (review) => call("orrery:guidedLaunch.resolve", review),
    recover: (params) => call("orrery:guidedLaunch.recover", params),
    abandon: (id) => call("orrery:guidedLaunch.abandon", id),
  },
  operator: { preflight: (params) => call("orrery:operator.preflight", params) },
  diagnostics: {
    status: () => diagnosticCall("status"),
    setEnabled: (enabled, scopeVersion) => diagnosticCall("setEnabled", { enabled, scopeVersion }),
    setMinutes: (minutes) => diagnosticCall("setMinutes", { minutes }),
    prepareExport: (source) => diagnosticCall("prepareExport", { source }),
    cancelExport: (handle) => diagnosticCall("cancelExport", { handle }),
    chooseDestination: (handle) => diagnosticCall("chooseDestination", { handle }),
    save: (handle, destinationToken) => diagnosticCall("save", { handle, destinationToken }),
    discardPrevious: () => diagnosticCall("discardPrevious"),
    retryCleanup: () => diagnosticCall("retryCleanup"),
    acknowledgeUnknown: (operationHandle) => diagnosticCall("acknowledgeUnknown", { operationHandle }),
    subscribe: (listener) => {
      const forward = (_event: unknown, status: DiagnosticsStatus) => listener(status);
      ipcRenderer.on("orrery:diagnostics.changed", forward);
      return () => {
        ipcRenderer.off("orrery:diagnostics.changed", forward);
      };
    },
  },
  recoveryIntents: {
    list: (params) => call("orrery:recoveryIntents.list", params),
    start: (params) => call("orrery:recoveryIntents.start", params),
    finish: (params) => call("orrery:recoveryIntents.finish", params),
    dismiss: (params) => call("orrery:recoveryIntents.dismiss", params),
  },
  admissionIntents: {
    start: (workflowId) => call("orrery:admissionIntents.start", workflowId),
    list: () => call("orrery:admissionIntents.list"),
    abandon: (id) => call("orrery:admissionIntents.abandon", id),
  },
  platform: process.platform,
  daemonConnection: {
    read: () => ipcRenderer.sendSync("orrery:daemon.read") as DaemonTargetSnapshot,
    subscribe: (listener) => {
      const forward = (_event: unknown, target: DaemonTargetSnapshot) => listener(target);
      ipcRenderer.on("orrery:daemon.target", forward);
      return () => {
        ipcRenderer.off("orrery:daemon.target", forward);
      };
    },
    activate: (epoch) => {
      targetEpoch = epoch;
    },
    show: () => ipcRenderer.send("orrery:daemon.show"),
    onShow: (listener) => {
      const forward = () => listener();
      ipcRenderer.on("orrery:daemon.show", forward);
      return () => {
        ipcRenderer.off("orrery:daemon.show", forward);
      };
    },
    connect: (target) =>
      ipcRenderer.invoke("orrery:daemon.connect", target, targetEpoch) as Promise<
        { ok: true } | { ok: false; message: string }
      >,
    cancel: () => ipcRenderer.send("orrery:daemon.cancel"),
    ...(httpsConnections
      ? {
          https: {
            list: () => ipcRenderer.invoke("orrery:https.list") as Promise<HttpsConnectionView[]>,
            save: (input: { id?: string; name: string; url: string }) =>
              ipcRenderer.invoke("orrery:https.save", input) as Promise<ProfileResult<HttpsConnectionView>>,
            remove: (id: string) => ipcRenderer.invoke("orrery:https.remove", id) as Promise<ProfileResult<null>>,
            importCredential: (id: string) =>
              ipcRenderer.invoke("orrery:https.importCredential", id) as Promise<
                ProfileResult<HttpsConnectionView | null>
              >,
            forgetCredential: (id: string) =>
              ipcRenderer.invoke("orrery:https.forgetCredential", id) as Promise<ProfileResult<HttpsConnectionView>>,
          },
        }
      : {}),
    ...(dockerMachines ? { dockerMachines: true as const } : {}),
    ...(tailnetHosts ? { tailnetHosts: true as const } : {}),
    profiles: {
      list: () => ipcRenderer.invoke("orrery:profiles.list") as Promise<RemoteProfileView[]>,
      save: (input) => ipcRenderer.invoke("orrery:profiles.save", input) as Promise<ProfileResult<RemoteProfileView>>,
      remove: (id) => ipcRenderer.invoke("orrery:profiles.remove", id) as Promise<ProfileResult<ProfileRemoval>>,
      importCredential: (id) =>
        ipcRenderer.invoke("orrery:profiles.importCredential", id) as Promise<ProfileResult<RemoteProfileView | null>>,
      forgetHostKey: (id) =>
        ipcRenderer.invoke("orrery:profiles.forgetHostKey", id) as Promise<ProfileResult<RemoteProfileView>>,
      useAutomaticSignIn: (id) =>
        ipcRenderer.invoke("orrery:profiles.useAutomaticSignIn", id) as Promise<ProfileResult<RemoteProfileView>>,
      inspectServer: (id) =>
        ipcRenderer.invoke("orrery:profiles.inspectServer", id) as Promise<ProfileResult<ServerInspectionResultView>>,
      setUpServer: (id, confirmation, options) =>
        ipcRenderer.invoke("orrery:profiles.setUpServer", id, confirmation, options) as Promise<
          ProfileResult<ServerSetupView>
        >,
      tailnetMachines: () =>
        ipcRenderer.invoke("orrery:profiles.tailnetMachines") as Promise<ProfileResult<TailnetMachinesView>>,
      onLoginApproval: (listener) => {
        const forward = (_event: unknown, approval: LoginApprovalView) => listener(approval);
        ipcRenderer.on("orrery:profiles.loginApproval", forward);
        return () => {
          ipcRenderer.off("orrery:profiles.loginApproval", forward);
        };
      },
      openLoginApproval: (id) =>
        ipcRenderer.invoke("orrery:profiles.openLoginApproval", id) as Promise<ProfileResult<null>>,
      ...(tailnetHosts
        ? {
            hostAgents: (id: string) =>
              ipcRenderer.invoke("orrery:profiles.hostAgents", id) as Promise<ProfileResult<HostAgentView[]>>,
            hostRepositories: (id: string) =>
              ipcRenderer.invoke("orrery:profiles.hostRepositories", id) as Promise<
                ProfileResult<HostRepositoryView[]>
              >,
            hostWorkflows: (id: string) =>
              ipcRenderer.invoke("orrery:profiles.hostWorkflows", id) as Promise<ProfileResult<HostWorkflowsView>>,
            copyHostWorkflow: (id: string, request: { workflow: string; sha256: string; paths: string[] }) =>
              ipcRenderer.invoke("orrery:profiles.copyHostWorkflow", id, request) as Promise<
                ProfileResult<HostWorkflowCopyView>
              >,
            installHostAgent: (id: string, agent: string) =>
              ipcRenderer.invoke("orrery:profiles.installHostAgent", id, agent) as Promise<
                ProfileResult<{ settings: string }>
              >,
            signInHostAgent: (id: string, agent: string) =>
              ipcRenderer.invoke("orrery:profiles.signInHostAgent", id, agent) as Promise<ProfileResult<null>>,
            onAgentSignIn: (listener: (prompt: AgentSignInView) => void) => {
              const forward = (_event: unknown, prompt: AgentSignInView) => listener(prompt);
              ipcRenderer.on("orrery:profiles.agentSignIn", forward);
              return () => {
                ipcRenderer.off("orrery:profiles.agentSignIn", forward);
              };
            },
            openAgentSignIn: (id: string, agent: string, attempt: string) =>
              ipcRenderer.invoke("orrery:profiles.openAgentSignIn", id, agent, attempt) as Promise<ProfileResult<null>>,
          }
        : {}),
    },
    fleet: {
      read: () => ipcRenderer.sendSync("orrery:fleet.read") as FleetSnapshot,
      subscribe: (listener) => {
        const forward = (_event: unknown, snapshot: FleetSnapshot) => listener(snapshot);
        ipcRenderer.on("orrery:fleet", forward);
        return () => {
          ipcRenderer.off("orrery:fleet", forward);
        };
      },
      watch: (id, watched) => ipcRenderer.invoke("orrery:fleet.watch", id, watched) as Promise<ProfileResult<null>>,
      ...(httpsConnections
        ? {
            watchHttps: (id: string, watched: boolean) =>
              ipcRenderer.invoke("orrery:fleet.watchHttps", id, watched) as Promise<ProfileResult<null>>,
          }
        : {}),
      ...(tailnetPresence
        ? {
            tailnetPresence: (listener: (snapshot: TailnetPresenceView) => void) => {
              const forward = (_event: unknown, snapshot: TailnetPresenceView) => listener(snapshot);
              ipcRenderer.on("orrery:fleet.tailnetPresence", forward);
              ipcRenderer.send("orrery:fleet.watchTailnetPresence", true);
              return () => {
                ipcRenderer.off("orrery:fleet.tailnetPresence", forward);
                ipcRenderer.send("orrery:fleet.watchTailnetPresence", false);
              };
            },
          }
        : {}),
    },
  },
  serverUpdate: {
    read: () => ipcRenderer.invoke("orrery:server.read") as Promise<ServerUpdatePreview | undefined>,
    approve: (approval) =>
      ipcRenderer.invoke("orrery:server.approve", approval) as Promise<{ ok: true } | { ok: false; message: string }>,
    update: (request) => ipcRenderer.invoke("orrery:server.update", request) as Promise<ServerUpdateOutcome>,
    onProgress: (listener) => {
      const forward = (_event: unknown, progress: ServerUpdateProgress) => listener(progress);
      ipcRenderer.on("orrery:server.update.progress", forward);
      return () => {
        ipcRenderer.off("orrery:server.update.progress", forward);
      };
    },
  },
  updates: {
    read: () => ipcRenderer.sendSync("orrery:update.read") as UpdateSnapshot,
    act: (action) => call("orrery:update.act", action),
    subscribe: (listener) => {
      const forward = (_event: unknown, state: UpdateSnapshot) => listener(state);
      ipcRenderer.on("orrery:update", forward);
      return () => {
        ipcRenderer.off("orrery:update", forward);
      };
    },
    prepare: (listener) => {
      updateGuardListener = listener;
      const forward = (_event: unknown, nonce: string | null) => {
        if (macDraftOwner) {
          if (nonce) ipcRenderer.send("orrery:update.prepared", { nonce, ready: false });
          return;
        }
        if (nonce !== null && typeof nonce !== "string") return;
        legacyDraftNonce = nonce ?? undefined;
        const ready = listener(nonce !== null);
        if (nonce) ipcRenderer.send("orrery:update.prepared", { nonce, ready });
      };
      ipcRenderer.on("orrery:update.prepare", forward);
      if (macDraftOwner) forwardMacDraft(undefined, macDraftOwner);
      return () => {
        ipcRenderer.off("orrery:update.prepare", forward);
        if (updateGuardListener === listener) updateGuardListener = undefined;
      };
    },
  },
  typedText: {
    hold: (held) => ipcRenderer.send("orrery:typedText.hold", held),
    onHandOver: (listener) => {
      const forward = () => {
        const done = () => ipcRenderer.send("orrery:typedText.handedOver");
        void listener().then(done, done);
      };
      ipcRenderer.on("orrery:typedText.handOver", forward);
      return () => {
        ipcRenderer.off("orrery:typedText.handOver", forward);
      };
    },
  },
  hello: () => call("orrery:hello"),
  runs: {
    list: (params = {}) => call("orrery:runs.list", params),
    get: (params) => call("orrery:runs.get", params),
    events: (params) => call("orrery:runs.events", params),
    cancel: (params) => call("orrery:runs.cancel", params),
    resume: (params) => call("orrery:runs.resume", params),
    start: (params) => call("orrery:runs.start", params),
    recovery: (params) => call("orrery:runs.recovery", params),
    reviewEffect: (params) => call("orrery:runs.reviewEffect", params),
    restoreFiles: (params) => call("orrery:runs.restoreFiles", params),
    liveSession: (params) => call("orrery:runs.liveSession", params),
    controlSession: (params) => call("orrery:runs.controlSession", params),
  },
  inputs: {
    revise: (params) => call("orrery:inputs.revise", params),
    revisionPending: (params) => call("orrery:inputs.revisionPending", params),
    replaceRevision: (params) => call("orrery:inputs.replaceRevision", params),
    list: (params = {}) => call("orrery:inputs.list", params),
    answer: (params) => call("orrery:inputs.answer", params),
  },
  memory: {
    digest: (params) => call("orrery:memory.digest", params),
    accept: (params) => call("orrery:memory.accept", params),
    reject: (params) => call("orrery:memory.reject", params),
    undo: (params) => call("orrery:memory.undo", params),
    pin: (params) => call("orrery:memory.pin", params),
    declinePin: (params) => call("orrery:memory.declinePin", params),
    list: (params) => call("orrery:memory.list", params),
    history: (params) => call("orrery:memory.history", params),
    add: (params) => call("orrery:memory.add", params),
    supersede: (params) => call("orrery:memory.supersede", params),
    unpin: (params) => call("orrery:memory.unpin", params),
    forget: (params) => call("orrery:memory.forget", params),
  },
  peers: {
    participants: (params) => call("orrery:peers.participants", params),
    messages: (params) => call("orrery:peers.messages", params),
    message: (params) => call("orrery:peers.message", params),
    cancel: (params) => call("orrery:peers.cancel", params),
  },
  coordinator: {
    list: (params = {}) => call("orrery:coordinator.threads.list", params),
    get: (params) => call("orrery:coordinator.threads.get", params),
    open: (params = {}) => call("orrery:coordinator.threads.open", params),
    close: (params) => call("orrery:coordinator.threads.close", params),
    send: (params) => call("orrery:coordinator.send", params),
    cancelTurn: (params) => call("orrery:coordinator.cancelTurn", params),
    watchesCancel: (params) => call("orrery:coordinator.watches.cancel", params),
    mandatesRevoke: (params) => call("orrery:coordinator.mandates.revoke", params),
    actionsList: (params = {}) => call("orrery:coordinator.actions.list", params),
    actionsDecide: (params) => call("orrery:coordinator.actions.decide", params),
    daemons: () => call("orrery:coordinator.daemons.list", {}),
  },
  triggers: {
    list: (params = {}) => call("orrery:triggers.list", params),
    get: (params) => call("orrery:triggers.get", params),
    setEnabled: (params) => call("orrery:triggers.setEnabled", params),
    settleEffect: (params) => call("orrery:triggers.settleEffect", params),
    intakeList: (params) => call("orrery:triggers.intakeList", params),
    intakeGet: (params) => call("orrery:triggers.intakeGet", params),
  },
  ui: {
    data: {
      query: (params) => call("orrery:ui.data.query", params),
    },
    views: {
      list: (params) => call("orrery:ui.views.list", params),
      get: (params) => call("orrery:ui.views.get", params),
      activate: (params) => call("orrery:ui.views.activate", params),
      pin: (params) => call("orrery:ui.views.pin", params),
      unpin: (params) => call("orrery:ui.views.unpin", params),
      rename: (params) => call("orrery:ui.views.rename", params),
      delete: (params) => call("orrery:ui.views.delete", params),
    },
    feedback: {
      list: (params) => call("orrery:ui.feedback.list", params),
      add: (params) => call("orrery:ui.feedback.add", params),
      resolve: (params) => call("orrery:ui.feedback.resolve", params),
    },
    coordinator: {
      send: (params) => call("orrery:ui.coordinator.send", params),
    },
  },
  evals: {
    suites: (params) => call("orrery:evals.suites", params),
    experiments: (params) => call("orrery:evals.experiments", params),
    experiment: (params) => call("orrery:evals.experiment", params),
    trials: (params) => call("orrery:evals.trials", params),
    plan: (params) => call("orrery:evals.plan", params),
    start: (params) => call("orrery:evals.start", params),
    cancel: (params) => call("orrery:evals.cancel", params),
    suite: (params) => call("orrery:evals.suite", params),
    choices: (params) => call("orrery:evals.choices", params),
    check: (params) => call("orrery:evals.check", params),
    caseFromRun: (params) => call("orrery:evals.caseFromRun", params),
    save: (params) => call("orrery:evals.save", params),
  },
  hooks: {
    list: (params = {}) => call("orrery:hooks.list", params),
    trust: (params) => call("orrery:hooks.trust", params),
    revoke: (params) => call("orrery:hooks.revoke", params),
    retryDelivery: (params) => call("orrery:hooks.deliveries.retry", params),
  },
  claims: {
    list: (params = {}) => call("orrery:claims.list", params),
    release: (params) => call("orrery:claims.release", params),
  },
  plan: {
    list: (params = {}) => call("orrery:plans.list", params),
    get: (params) => call("orrery:plan.get", params),
    items: (params) => call("orrery:items.list", params),
    schedule: (params) => call("orrery:schedule.get", params),
    explain: (params) => call("orrery:schedule.explain", params),
    dependencies: (params) => call("orrery:dependencies.list", params),
    risks: (params) => call("orrery:risks.list", params),
    decisions: (params) => call("orrery:decisions.list", params),
    journal: (params) => call("orrery:journal.list", params),
    waive: (params) => call("orrery:dependencies.waive", params),
    decide: (params) => call("orrery:decisions.decide", params),
    reopen: (params) => call("orrery:decisions.reopen", params),
    updateRisk: (params) => call("orrery:risks.update", params),
  },
  artifacts: {
    list: (params = {}) => call("orrery:artifacts.list", params),
    get: (params) => call("orrery:artifacts.get", params),
  },
  ...(remoteFiles
    ? {
        files: {
          open: (params) => call("orrery:files.open", params),
          release: (params) => call("orrery:files.release", params),
          list: (params) => call("orrery:files.list", params),
          workspaces: () => call("orrery:files.workspaces", {}),
          newer: (params) => call("orrery:files.newer", params),
          text: (params) => call("orrery:files.text", params),
          actions: {
            run: (params) => call("orrery:files.run", params),
            saveAll: (params) => call("orrery:files.saveAll", params),
            cancel: (params) => call("orrery:files.cancel", params),
            show: (params) => call("orrery:files.show", params),
            drag: (params) => ipcRenderer.send("orrery:files.drag", params, targetEpoch),
            onProgress: (listener) => {
              const forward = (_event: unknown, running: readonly FileProgress[]) => listener(running);
              ipcRenderer.on("orrery:files.progress", forward);
              return () => void ipcRenderer.off("orrery:files.progress", forward);
            },
          },
        } satisfies FilesBridge,
        keptFiles: {
          showing: (runId) => ipcRenderer.send("orrery:keptFiles.showing", runId),
          onChecked: (listener) => {
            const forward = (_event: unknown, checked: KeptFileChecked) => listener(checked);
            ipcRenderer.on("orrery:keptFiles.checked", forward);
            return () => {
              ipcRenderer.off("orrery:keptFiles.checked", forward);
            };
          },
          used: () => ipcRenderer.invoke("orrery:keptFiles.used") as Promise<BridgeResult<number>>,
          clear: () => ipcRenderer.invoke("orrery:keptFiles.clear") as Promise<BridgeResult<number>>,
        } satisfies KeptFilesBridge,
      }
    : {}),
  workflows: {
    list: (params = {}, expected) => call("orrery:workflows.list", params, expected),
    get: (params) => call("orrery:workflows.get", params),
    validateInputs: (params) => call("orrery:workflows.validateInputs", params),
  },
  search: { query: (params) => call("orrery:search", params) },
  agents: {
    list: (params = {}) => call("orrery:agents.list", params),
    ping: (params) => call("orrery:agents.ping", params),
    detect: (params = {}) => call("orrery:agents.detect", params),
  },
  hostResources: { read: (params) => call("orrery:operator.hostResources", params) },
  scopedPermissions: { call: (method, params) => call("orrery:scopedPermissions", { method, params }) },
  templates: {
    call: (method, params) => call("orrery:templates", { method, params }),
  },
  workflowDrafts: {
    call: (method, params, expected) => call("orrery:workflowDrafts", { method, params }, expected),
    starters: () => ipcRenderer.invoke("orrery:workflowStarters") as Promise<readonly WorkflowStarter[]>,
  },
  config: {
    get: (params = {}, expected) => call("orrery:config.get", params, expected),
    set: (params, expected) => call("orrery:config.set", params, expected),
    apply: (params, expected) => call("orrery:config.apply", params, expected),
    saveJudgedRule: (params) => call("orrery:permissions.saveJudgedRule", params),
    judgeStatus: () => call("orrery:judge.status", {}),
  },
  devices: {
    list: () => call("orrery:devices.list", {}),
    pairBegin: (params) => call("orrery:devices.pairBegin", params),
    pairConfirm: (params) => call("orrery:devices.pairConfirm", params),
    rename: (params) => call("orrery:devices.rename", params),
    revoke: (params) => call("orrery:devices.revoke", params),
    setMode: (params) => call("orrery:devices.setMode", params),
  },
  remotes: {
    list: () => call("orrery:remotes.list", {}),
    binding: (params) => call("orrery:remotes.binding", params),
    enroll: (params) => call("orrery:remotes.enroll", params),
    ...(tailnetHosts
      ? {
          enrollFromTailnet: ((params) => call("orrery:remotes.enrollFromTailnet", params)) satisfies NonNullable<
            NonNullable<OrreryBridge["remotes"]>["enrollFromTailnet"]
          >,
        }
      : {}),
  },
  // The daemon dashboard's owner methods (#2017, #2018): offered by the renderer only while
  // `hello.methods` lists each; the daemon decides who may. Each carries `expected`, the
  // connection its row was drawn for; the main process refuses it unless that is current.
  dashboard: {
    status: (params) => call("orrery:dashboard.status", params),
    sessions: (params) => call("orrery:dashboard.sessions.list", params),
    revokeSession: (params) => call("orrery:dashboard.sessions.revoke", params),
    pending: (params) => call("orrery:dashboard.signin.pending", params),
    approve: (params) => call("orrery:dashboard.signin.approve", params),
    deny: (params) => call("orrery:dashboard.signin.deny", params),
  },
  notifications: {
    // The one channel the main process pushes on rather than answers on. Each renderer
    // listener gets its own `ipcRenderer` listener so that unsubscribing one cannot silence
    // another, and so nothing here has to keep a registry across the context bridge.
    subscribe: (listener: (notification: NotificationMessage) => void) => {
      const forward = (_event: unknown, notification: NotificationMessage, epoch: number): void => {
        if (epoch === targetEpoch) listener(notification);
      };
      ipcRenderer.on("orrery:notification", forward);
      return () => void ipcRenderer.off("orrery:notification", forward);
    },
  },
  alerts: {
    // `send`, not `invoke`: the main process has no verdict to give back about what is
    // waiting, and a promise nobody awaits is a promise nobody notices rejecting.
    update: (update: AlertsUpdate, authority: number | undefined) =>
      ipcRenderer.send("orrery:alerts.update", update, targetEpoch, authority),
    // A third push channel, one `ipcRenderer` listener per renderer listener as above.
    subscribe: (listener: (activation: AlertActivation) => void) => {
      const forward = (_event: unknown, activation: AlertActivation): void => listener(activation);
      ipcRenderer.on("orrery:alerts.activate", forward);
      return () => void ipcRenderer.off("orrery:alerts.activate", forward);
    },
  },
  connection: {
    // Synchronous for the same reason `preferences.read` is: the status bar is drawn on the
    // renderer's first pass, and a promise would paint "reconnecting" for a frame first.
    read: () => ipcRenderer.sendSync("orrery:connection.read") as ConnectionSnapshot,
    // A second channel the main process pushes on. One `ipcRenderer` listener per renderer
    // listener, as above, so unsubscribing one cannot silence another.
    subscribe: (listener: (snapshot: ConnectionSnapshot) => void) => {
      const forward = (_event: unknown, snapshot: ConnectionSnapshot, epoch: number): void => {
        if (epoch === targetEpoch) listener(snapshot);
      };
      ipcRenderer.on("orrery:connection", forward);
      return () => void ipcRenderer.off("orrery:connection", forward);
    },
  },
  workspace: {
    // Synchronous, like the two reads above: the file-mode banner names the store on the
    // renderer's first pass, and a promise would paint an unnamed banner for a frame.
    read: () => ipcRenderer.sendSync("orrery:workspace.read") as WorkspaceSnapshot,
    subscribe: (listener: (snapshot: WorkspaceSnapshot) => void) => {
      const forward = (_event: unknown, snapshot: WorkspaceSnapshot): void => listener(snapshot);
      ipcRenderer.on("orrery:workspace", forward);
      return () => void ipcRenderer.off("orrery:workspace", forward);
    },
    open: (params = {}) => call("orrery:workspace.open", params),
    connectLive: () => call("orrery:workspace.connectLive"),
  },
  deepLink: {
    // Synchronous *and* draining: a link is delivered to one reader once, so the window
    // takes it on its first pass and subscribes for the rest.
    take: () => ipcRenderer.sendSync("orrery:deepLink.take") as string | undefined,
    subscribe: (listener: (url: string) => void) => {
      const forward = (_event: unknown, url: string): void => listener(url);
      ipcRenderer.on("orrery:deepLink", forward);
      return () => void ipcRenderer.off("orrery:deepLink", forward);
    },
  },
  preferences: {
    read: () => ipcRenderer.sendSync("orrery:preferences.read") as Preferences,
    write: (patch) => ipcRenderer.invoke("orrery:preferences.write", patch) as Promise<BridgeResult<Preferences>>,
  },
};

contextBridge.exposeInMainWorld("orrery", bridge);
