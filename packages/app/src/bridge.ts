/**
 * The shape of `window.orrery` — the only thing the sandboxed renderer can reach. Declared
 * once here so the preload that builds it and the renderer that calls it cannot drift:
 * both import these types, neither imports the other's code.
 *
 * Every call resolves rather than rejects. An IPC rejection across the context bridge
 * arrives as a stringified `Error` with the stack of the main process, which tells the UI
 * nothing it can render; a `BridgeResult` carries the protocol's own error code instead.
 *
 * `notifications`, `connection` and `alerts.subscribe` are the exceptions to "every call is
 * a request": all three are the main process speaking first, forwarded over an IPC event
 * rather than an `invoke`. None has a `BridgeResult` because there is no call to fail — a
 * daemon that is gone shows up as the stream going quiet and as a `connection` push that
 * says so. `alerts.update` is the one call in the other direction with nothing to answer:
 * it states what is waiting, and the main process has no verdict to give back.
 */
import type { ScopedPermissionBridge } from "./scoped-permission-bridge.js";
import type { FilesBridge, KeptFilesBridge } from "./files-bridge.js";
import type { TemplateBridge } from "./template-bridge.js";
import type { WorkflowDraftBridge } from "./workflow-draft-bridge.js";
import type { DiagnosticsBridge } from "./diagnostics-contract.js";
import type { FirstRunBridge } from "./first-run-contract.js";
import type { AgentSignInView, DaemonConnectionBridge } from "./daemon-connection.js";
import type { ContainerServerView, ManagedServerView, ServerUpdateBridge } from "./server-update.js";
import type { UpdateAction, UpdateSnapshot } from "./update-contract.js";
import type { MacUpdateCommand, MacUpdateView } from "./mac-update-contract.js";
import type { LinuxRestartState, LinuxUpdateAction, LinuxUpdateNotice } from "./linux-update-contract.js";
import type { StoreSwitchState } from "./store-switch-contract.js";
import type { AgentCommandLookup } from "./agent-presets.js";
import type { DaemonRestartState } from "./daemon-restart-contract.js";
import type {
  CheckoutEvidence,
  LaunchReview,
  LaunchResponse,
  RetainedLaunch,
  PreflightParams,
  PreflightResult,
} from "./configuration-launch-contract.js";

import type { ConnectionState } from "@orrery/design";
import type { HostResourceSnapshot, OperatorHostResourcesParams } from "@orrery/protocol";
import type {
  DevicesListResult,
  DevicesPairBeginParams,
  DevicesPairBeginResult,
  DevicesPairConfirmParams,
  DevicesPairConfirmResult,
  DevicesRenameParams,
  DevicesRenameResult,
  DevicesRevokeParams,
  DevicesRevokeResult,
  DevicesSetModeParams,
  DevicesSetModeResult,
  SearchParams,
  SearchResult,
  AgentsListParams,
  AgentsListResult,
  AgentsPingParams,
  AgentsPingResult,
  AgentsDetectParams,
  AgentsDetectResult,
  ArtifactsGetParams,
  ArtifactsGetResult,
  ArtifactsListParams,
  ArtifactsListResult,
  ClaimsListParams,
  ClaimsListResult,
  ClaimsReleaseParams,
  ClaimsReleaseResult,
  ConfigGetParams,
  ConfigGetResult,
  ConfigApplyParams,
  ConfigApplyResult,
  ConfigSetParams,
  ConfigSetResult,
  PermissionsSaveJudgedRuleParams,
  PermissionsSaveJudgedRuleResult,
  JudgeStatusResult,
  RemotesBindingParams,
  RemotesBindingResult,
  RemotesEnrollParams,
  RemotesEnrollResult,
  RemotesListResult,
  DaemonCapability,
  DecisionsDecideParams,
  DecisionsDecideResult,
  DecisionsListParams,
  DecisionsListResult,
  DecisionsReopenParams,
  DecisionsReopenResult,
  DependenciesListParams,
  DependenciesListResult,
  DependenciesWaiveParams,
  DependenciesWaiveResult,
  HelloResult,
  InputsAnswerParams,
  InputsAnswerResult,
  InputsListParams,
  InputsListResult,
  ItemsListParams,
  ItemsListResult,
  JournalListParams,
  JournalListResult,
  NotificationMessage,
  PlanGetParams,
  PlanGetResult,
  PlansListParams,
  PlansListResult,
  ProtocolError,
  RisksListParams,
  RisksListResult,
  RisksUpdateParams,
  RisksUpdateResult,
  RunsCancelParams,
  RunsCancelResult,
  RunsEventsParams,
  RunsEventsResult,
  RunsGetParams,
  RunsGetResult,
  RunsListParams,
  RunsListResult,
  RunsRecoveryParams,
  RunsRecoveryResult,
  RunsRestoreFilesParams,
  RunsRestoreFilesResult,
  RunsResumeParams,
  RunsResumeResult,
  RunsReviewEffectParams,
  RunsReviewEffectResult,
  RunsLiveSessionParams,
  RunsLiveSessionResult,
  RunsControlSessionParams,
  RunsControlSessionResult,
  RunsStartParams,
  RunsStartResult,
  ScheduleExplainParams,
  ScheduleExplainResult,
  ScheduleGetParams,
  ScheduleGetResult,
  WorkflowsGetParams,
  WorkflowsGetResult,
  WorkflowsListParams,
  WorkflowsListResult,
  WorkflowsValidateInputsParams,
  WorkflowsValidateInputsResult,
} from "@orrery/protocol";
import type { Preferences, PreferencesPatch } from "./preferences/schema.js";

export type BridgeResult<T> = { ok: true; result: T } | { ok: false; error: ProtocolError };

/** A retained checkpoint-attempt intent (#357), as the renderer sees it: never its key. */
export interface RecoveryIntentView {
  id: string;
  sourceRunId: string;
  checkpoint: string;
  /** The daemon reserved the attempt and it may not exist yet: Finish reconciles, nothing starts. */
  reserved: boolean;
  /**
   * The attempt the daemon accepted for this intent, kept so it can be found after a reload or
   * a lost answer. A separate new attempt needs this intent dismissed first.
   */
  attemptRunId?: string;
}

/** The answer to Start or Finish, for the renderer. */
export type RecoveryIntentOutcome =
  | { state: "accepted"; runId: string; intent: RecoveryIntentView }
  /** The daemon is still admitting this intent; Start again asks with the same key. */
  | { state: "pending"; intent: RecoveryIntentView }
  /** The daemon reserved an attempt and did not confirm it was created; Finish reconciles it. */
  | { state: "reserved"; intent: RecoveryIntentView; message: string };

/**
 * The app-local code for a fail-closed protected-storage refusal (#857): the OS keychain or
 * Linux keyring did not provide Orrery's key, or only `basic_text` is available.
 * `details.reason` is `keyring-locked`, `no-keyring` or `unavailable`, and the
 * message already names the cause and what to do. `details.stage` says what may be claimed:
 * only `before-send` means this launch was not sent and may be retried as new; `after-send`
 * and `unconfirmed` mean a launch may exist, so the screen keeps it and offers recovery.
 */
export const PROTECTED_STORAGE_CODE = "PROTECTED_STORAGE";
export type ProtectedStorageReason = "keyring-locked" | "no-keyring" | "unavailable";
export type ProtectedStorageStage = "before-send" | "after-send" | "unconfirmed";

/**
 * The app-local code for a guided launch refused before it was retained or sent (#2595): the
 * message says why, and the draft can be changed and launched again. `details.held` names the
 * earlier start of the workflow that stands in the way, when that is the reason.
 */
export const LAUNCH_NOT_SENT_CODE = "LAUNCH_NOT_SENT";
/** `start` came from the command palette (`admissionIntents`), `launch` from Launch work (`guidedLaunch`). */
export interface HeldLaunch {
  id: string;
  kind: "start" | "launch";
}

/**
 * Params as a caller passes them: the schema defaults (`limit`, `offset`) are the daemon's
 * job, so a screen that does not page says nothing about paging.
 */
type Params<T> = Partial<T>;

/** A feedback-trigger act with the connection it was shown under (#1852): the `binding` its `triggers.list` read answered with. */
export type TriggersBound<P> = P & { binding: string };
/** `triggers.list` as the bridge answers it: with the binding the read was made under. */
export type TriggersListBoundResult = import("@orrery/protocol").TriggersListResult & { binding: string };
/** A hooks act with the connection it was shown under (#1946): the `binding` its `hooks.list` read answered with. */
export type HooksBound<P> = P & { binding: string };
/** `hooks.list` as the bridge answers it: with the binding the read was made under. */
export type HooksListBoundResult = import("@orrery/protocol").HooksListResult & { binding: string };

/**
 * An agent-designed view's read as the bridge answers it (#1970): with the `binding` it was read
 * under, the opaque connection (target, grant and daemon identity) of the moment
 * (`main/ui-binding.ts`). Compared for equality, never parsed.
 */
export type UiBound<R> = R & { binding: string };
/**
 * A person's act on one of their views with the connection it was shown under (#1971): the
 * `binding` of the read its row, or its confirmation, was drawn from. The main process refuses
 * the act (`CONNECTION_STALE`) unless that is still the current connection's.
 */
export type UiAct<P> = P & { binding: string };

/**
 * An agent-designed view's read as the renderer sends it (#1970): with `expected`, the binding
 * of the connection the view that asks is drawn for (`ui-connection-binding.ts`). The main
 * process refuses the read before any daemon is asked unless that is the connection of the
 * moment, so a read started while a switch is still on its way to the window is never answered
 * by the next daemon or under the next grant. Not sent to the daemon.
 */
export type UiRead<P> = P & { expected: string };

/**
 * What the main process knows about the daemon connection, as one object. The state
 * machine behind it is `src/main/connection-state.ts`; this is only its wire shape, and it
 * lives here because the preload, the renderer and the machine all have to agree on it.
 *
 * It is a *snapshot*, not a stream of transitions: a window that opens late reads the
 * current one rather than replaying a history it missed. Every optional field is absent
 * because the app does not know it yet, never because something failed — `capabilities`
 * especially, which is the daemon's own list and whose absence means writes are
 * unavailable rather than broken (docs/design/40-connection-states.md).
 */
export interface ConnectionSnapshot {
  /** Successful subscription attachments; independent of the visible quiet window. */
  generation?: number;
  /**
   * The app's current grant on this daemon (#882): absent from an authentication refusal
   * until a fresh hello grants a new number. The renderer stamps its alert report with the
   * grant its reads ran under, and the main process accepts a report only under that same
   * grant, so nothing read before a refusal is posted after the next hello.
   */
  authority?: number;
  /** One of the design system's five. `file` arrives with workspace selection (#164). */
  state: ConnectionState;
  /** ISO 8601: when the app entered this state — the indicator's elapsed/last-seen reading. */
  since: string;
  /** The event the UI is projected up to, when the stream has one (docs/design/60-implementation.md). */
  eventCursor?: number;
  /** Protocol versions for the `mismatch` rendering: "daemon 1.2 · app 1.3". */
  versions?: { app: string; daemon: string };
  /**
   * The daemon answered on the previous protocol major this app still speaks (#880). It is
   * connected and writable, and whatever the newer major added is off because the daemon
   * does not advertise it; the connection banner says so. Absent on the app's own protocol.
   */
  olderProtocol?: true;
  /** The daemon's own version, once it has answered `hello`. */
  orreryVersion?: string;
  /** What the daemon said it can do. Absent means it has not said, which is not an error. */
  capabilities?: readonly DaemonCapability[];
  /**
   * The methods this daemon answers — `hello.methods`, which is `Object.keys` of its own
   * dispatch table (ADR 0008): "a method this daemon will not answer is a method it does
   * not advertise".
   *
   * It is carried beside `capabilities` because the two are different grains and a screen
   * needs the fine one. `runs.control` says the daemon drives runs; it does not say whether
   * *this* daemon serves `config.set` (it needs a `ConfigModel` as well) or
   * `claims.release` (it needs a plan). A control asks for the method it is about to call.
   * Absent means the daemon has not answered `hello` yet, or is too old to list them, and
   * the capability is then the coarse fallback (`renderer/src/connection.ts`).
   */
  methods?: readonly string[];
  /** `hello.fileFields`: the optional `files.*` parameters this daemon takes (#2545). */
  fileFields?: readonly string[];
  /**
   * The connected server was launched by the managed server updater (#879), so the app may
   * offer to update it over the profile's SSH connection. Absent for any other daemon.
   */
  managedServer?: ManagedServerView;
  /**
   * The connected server runs in a container (#1866): the image and its digest. The app shows
   * them and offers no update, since a container is updated by pulling a newer image. Absent
   * for any other daemon, and never present together with `managedServer`.
   */
  containerServer?: ContainerServerView;
}

/** How the app arrived at the store it is showing. */
export type WorkspaceSource =
  /** `ORRERY_WORKSPACE`, or the user's home directory when nothing was said. */
  | "default"
  /** `ORRERY_DAEMON_URL`: a daemon somebody else is running, over a store this app never chose. */
  | "env"
  /** Chosen in the app — the File menu, or a banner. Always read-only (#164). */
  | "chosen";

/**
 * The store on screen. It is not part of `ConnectionSnapshot` on purpose: the connection is
 * about whether a daemon is answering, and this is about *which* store answered — a person
 * can be disconnected from a chosen store, and the banner still has to name it.
 */
export interface WorkspaceSnapshot {
  /** The directory `orrery serve` was pointed at; it reads `<path>/.orrery`. */
  path: string;
  /** True when the daemon was started `--read-only`, which is what file mode is. */
  readOnly: boolean;
  source: WorkspaceSource;
}

/**
 * One thing that wants a person, as the main process needs to see it: which tier it is
 * (the tier table in docs/design/20-attention-and-gates.md decides when it may interrupt),
 * enough words to put in a notification, and the ids a click has to come back with.
 *
 * A failure is in here beside the two waiting tiers because it is the third row of that
 * table, even though it never enters the count — `waiting` is the count, sent separately
 * for exactly that reason.
 */
/**
 * The connection a coordinator action was read on (#1886): the target epoch, the app's grant on
 * that daemon (#882) and the daemon's verified identity when it has one. Every card keeps it, and
 * a decision sends it back; see `main/coordinator-actions-binding.ts`.
 */
export interface CoordinatorActionsBinding {
  epoch: number;
  grant: number;
  workspaceId?: string;
  instanceId?: string;
}

/** `coordinator.actions.list`'s answer over the bridge: the daemon's, and the binding it was read under. */
export type CoordinatorActionsListAnswer = import("@orrery/protocol").CoordinatorActionsListResult & {
  binding: CoordinatorActionsBinding;
};

/**
 * `coordinator.actions.list`'s params over the bridge: the daemon's, and the binding of the view
 * that asks. The main process refuses the read, before it picks a daemon, unless that is exactly
 * the connection of the moment.
 */
export type BoundCoordinatorActionsListParams = Partial<import("@orrery/protocol").CoordinatorActionsListParams> & {
  expected: CoordinatorActionsBinding;
};

/**
 * A Settings › Dashboard call (#2018) with the connection its row was drawn for: the same shape
 * as a coordinator card's binding. Refused before any daemon is chosen unless it is current.
 */
export type DashboardBound<P> = P & { expected: CoordinatorActionsBinding };

/** A decision over the bridge: the daemon's params, and the binding of the card it was made on. */
export type BoundCoordinatorActionsDecideParams = import("@orrery/protocol").CoordinatorActionsDecideParams & {
  binding: CoordinatorActionsBinding;
};

export interface AlertItem {
  /** The input's id, or the run's for a failure: what a repeat of the same alert is keyed by. */
  id: string;
  tier: "permission" | "gate" | "failure" | "action" | "notice";
  /** What the notification says, in one line. Already sentence case. */
  title: string;
  body: string;
  /** The run it is about; absent for a coordinator action that names none. */
  runId?: string;
  /**
   * A coordinator action waiting for a decision (#1886), or a notification the coordinator sent
   * with `notify_user` (#1895, a `notice`, which names no action): the thread it is in.
   */
  coordinator?: { threadId: string; actionId?: string };
  /** Set for the two waiting tiers; a failure is the run itself. */
  inputId?: string;
  /** ISO 8601: when the ask was made. The gate delay is measured from it, not from arrival. */
  since: string;
  /**
   * The machine it is on (#882), set by the main process. `focused` is decided again when a
   * person clicks: an alert from a machine that is not focused opens Machines, never a route
   * on whichever daemon happens to be focused. `workspaceId` is the store the alert was
   * verified on; a click is dropped once that machine no longer reaches that store. `grant`
   * is the authority the alert was read under (the focused connection's grant, or a watched
   * machine's), and a click is dropped once that grant is gone, even on the same store.
   */
  machine?: { key: string; name: string; focused: boolean; workspaceId?: string; grant?: number };
}

/** Everything open, as one statement. Absent items have gone away. */
export interface AlertsUpdate {
  /** `InputsListResult.waiting` verbatim — the one number in the app, never recounted here. */
  waiting: number;
  items: readonly AlertItem[];
}

/** What came back when a person clicked a notification. */
export interface AlertActivation {
  /** The alert they clicked, when it is still known; absent once it has been answered. */
  item?: AlertItem;
}

import type { GuidedLaunchSnapshot, ProtectedGuidedLaunch } from "./guided-launch-bridge.js";
import type { WorkflowManageOutcome, WorkflowManageRequest, WorkflowManageReview } from "./workflow-manage-contract.js";
export interface OrreryBridge {
  /** Files of a run (#2533). Absent unless the app runs with the `remote-files` flag. */
  files?: FilesBridge;
  /** Those of them kept on this computer (#2546). There when `files` is. */
  keptFiles?: KeptFilesBridge;
  firstRun?: FirstRunBridge;
  macUpdates?: {
    read(): MacUpdateView;
    act(command: MacUpdateCommand): Promise<BridgeResult<MacUpdateView>>;
    subscribe(listener: (state: MacUpdateView) => void): () => void;
  };
  /** The Linux `.deb`'s release notice (#888); `null` when there is nothing newer. */
  linuxUpdates?: {
    read(): LinuxUpdateNotice | null;
    act(action: LinuxUpdateAction): Promise<BridgeResult<null>>;
    subscribe(listener: (notice: LinuxUpdateNotice | null) => void): () => void;
  };
  /**
   * The `.deb` was upgraded beneath this app (#905); `null` when the installed package is this
   * version. `restart` hands the store to the installed version and starts it.
   */
  linuxRestart?: {
    read(): LinuxRestartState | null;
    restart(): Promise<BridgeResult<LinuxRestartState | null>>;
    subscribe(listener: (state: LinuxRestartState | null) => void): () => void;
  };
  /** "Switch to SQLite" and back for the app's own workspace (#339): main decides and runs it. */
  storeSwitch?: {
    read(): StoreSwitchState;
    restart(): Promise<BridgeResult<StoreSwitchState>>;
    subscribe(listener: (state: StoreSwitchState) => void): () => void;
  };
  /**
   * "Restart daemon now" after a change that needs a restart (#1368): main decides whether the
   * connected daemon is the app's to restart and runs it. `restart` takes only the opaque token of
   * a `confirm` main issued; main keeps what it was bound to (the exact daemon and the work).
   */
  daemonRestart?: {
    read(): DaemonRestartState;
    restart(confirmation?: string): Promise<BridgeResult<DaemonRestartState>>;
    dismiss(): Promise<BridgeResult<DaemonRestartState>>;
    subscribe(listener: (state: DaemonRestartState) => void): () => void;
  };
  /**
   * "Connect an agent" (#1371): whether a command resolves on this computer, read without running
   * it. A hint for the person; the daemon's own Test connection is the check that counts.
   */
  agentConnect?: {
    detect(params: { command: string }): Promise<BridgeResult<AgentCommandLookup>>;
    /**
     * Run the agent's own device-code sign-in on this computer (#1372), for a preset that offers
     * one. Answers once the agent reports success, or with why it did not. Main builds the command
     * from the preset; the prompt arrives through `onSignInPrompt`, and the page opens only through
     * `openSignIn` with that prompt's attempt.
     */
    signIn?(params: {
      kind: string;
      command: string;
      values: Readonly<Record<string, string>>;
    }): Promise<BridgeResult<null>>;
    /** Stop this window's sign-in for that preset, if one is waiting. */
    cancelSignIn?(kind: string): Promise<BridgeResult<null>>;
    /** Open the sign-in page of this window's waiting attempt. */
    openSignIn?(kind: string, attempt: string): Promise<BridgeResult<null>>;
    /** The sign-in page's host and the code to enter, for this window's sign-ins only. */
    onSignInPrompt?(listener: (prompt: AgentSignInView) => void): () => void;
  };
  guidedLaunch?: {
    snapshot(): Promise<BridgeResult<GuidedLaunchSnapshot>>;
    preflight(
      params: PreflightParams,
    ): Promise<BridgeResult<{ preflight: PreflightResult; checkout: CheckoutEvidence }>>;
    submit(review: LaunchReview): Promise<BridgeResult<{ intent: RetainedLaunch; response: LaunchResponse }>>;
    retained(): Promise<BridgeResult<readonly RetainedLaunch[]>>;
    load(id: string): Promise<BridgeResult<ProtectedGuidedLaunch>>;
    resolve(review: LaunchReview): Promise<BridgeResult<RetainedLaunch | undefined>>;
    recover(params: { id: string; action: "inspect" | "reconcile" }): Promise<BridgeResult<LaunchResponse>>;
    abandon(id: string): Promise<BridgeResult<{ abandoned: boolean }>>;
  };
  /**
   * Rename or delete a workflow (#1378): a review held in main, bound to the target it was read
   * on, and an act that names only that review. Absent where this app cannot bind one.
   */
  workflowManage?: {
    review(request: WorkflowManageRequest): Promise<BridgeResult<WorkflowManageReview>>;
    act(reviewId: string): Promise<BridgeResult<WorkflowManageOutcome>>;
  };
  diagnostics?: DiagnosticsBridge;
  /** Coherent launch reads; absence is an ordinary unavailable app seam. */
  operator?: {
    preflight(params: PreflightParams): Promise<BridgeResult<PreflightResult>>;
  };
  /** Durable palette intent ownership lives in main, never renderer memory or localStorage. */
  admissionIntents?: {
    start(workflowId: string): Promise<BridgeResult<{ runId: string }>>;
    list(): Promise<BridgeResult<{ id: string; workflowId: string }[]>>;
    abandon(id: string): Promise<BridgeResult<{ abandoned: boolean }>>;
  };
  /**
   * Checkpoint attempts (#357). The intent (scope, source run, checkpoint, retry key, reserved
   * receipt) is kept in main's encrypted journal, never renderer memory, so navigation, reload
   * and restart reuse it. `start` asks with the retained key, `finish` reconciles a reserved
   * receipt and never starts another attempt, and `dismiss` (after a confirmation) abandons an
   * unresolved intent or forgets a started one so a separate attempt can begin.
   */
  recoveryIntents?: {
    list(params: { runId: string }): Promise<BridgeResult<RecoveryIntentView[]>>;
    start(params: { runId: string; checkpoint: string }): Promise<BridgeResult<RecoveryIntentOutcome>>;
    finish(params: { id: string }): Promise<BridgeResult<RecoveryIntentOutcome>>;
    dismiss(params: { id: string }): Promise<BridgeResult<{ abandoned: boolean }>>;
  };
  daemonConnection?: DaemonConnectionBridge;
  /** Update the connected managed server over its profile's SSH connection (#879). */
  serverUpdate?: ServerUpdateBridge;
  updates: {
    read(): UpdateSnapshot;
    act(action: UpdateAction): Promise<BridgeResult<UpdateSnapshot>>;
    subscribe(listener: (state: UpdateSnapshot) => void): () => void;
    prepare(listener: (locked: boolean) => boolean): () => void;
  };
  /** Text that is only in a field so far (#2684): main waits for it before the window closes. */
  typedText?: {
    hold(held: boolean): void;
    /** `listener` hands the text over, and resolves once its owner has an answer. */
    onHandOver(listener: () => Promise<void>): () => void;
  };
  /** `process.platform` of the main process: `darwin` puts shortcuts on ⌘, everything else on Ctrl. */
  readonly platform: string;
  /** The daemon handshake: protocol version, Orrery version and the daemon's capabilities. */
  hello: () => Promise<BridgeResult<HelloResult>>;
  runs: {
    /** The run list, newest first, filtered and paged. */
    list: (params?: Params<RunsListParams>) => Promise<BridgeResult<RunsListResult>>;
    /** One run whole: steps, attempts, children, artifacts. */
    get: (params: RunsGetParams) => Promise<BridgeResult<RunsGetResult>>;
    /** One page of a run's log, by sequence number, forwards or backwards. */
    events: (params: Params<RunsEventsParams> & { runId: string }) => Promise<BridgeResult<RunsEventsResult>>;
    /** Stop a run, with the reason recorded on `run.cancelled`. A write. */
    cancel: (params: RunsCancelParams) => Promise<BridgeResult<RunsCancelResult>>;
    /**
     * Start a run of a registered workflow (#178). A write, and the app's caller is the
     * palette's **Start a run**: a picker of `workflows.list` and no vars at all, because
     * the vars form the design asks for is not specified yet and a form that guessed at a
     * workflow's inputs would invent them (RULES.md rule 12). A run started from here runs
     * on the workflow's own `vars`.
     *
     * It answers when the run exists rather than when it finishes, so the caller can
     * navigate to `orrery://run/<id>` and watch the rest arrive on the stream.
     */
    start: (params: Params<RunsStartParams> & { workflowId: string }) => Promise<BridgeResult<RunsStartResult>>;
    /**
     * Re-drive a parked run under this daemon's lease. It answers when the run parks again
     * or finishes, not when it starts moving, so a caller that wants the steps in between
     * watches the notification stream while the call is open. A write.
     */
    resume: (params: RunsResumeParams) => Promise<BridgeResult<RunsResumeResult>>;
    /**
     * Operator recovery (#357), present in an app that knows the methods. Each is still
     * offered only when `hello.methods` lists it: a daemon before protocol 2.5 has none.
     * `recovery` is a read and `reviewEffect` records a side-effect review. Starting a
     * checkpoint attempt goes through `recoveryIntents`, whose key lives in main.
     */
    recovery?: (params: RunsRecoveryParams) => Promise<BridgeResult<RunsRecoveryResult>>;
    reviewEffect?: (params: RunsReviewEffectParams) => Promise<BridgeResult<RunsReviewEffectResult>>;
    /** Restore an interrupted step's files to its Claude Code file checkpoint (#1139). */
    restoreFiles?: (params: RunsRestoreFilesParams) => Promise<BridgeResult<RunsRestoreFilesResult>>;
    /**
     * Live session controls (#1144), present in an app that knows the methods and offered only
     * when `hello.methods` lists each: `liveSession` reads a running step's agent session and
     * its diagnostics, `controlSession` applies one control (a write).
     */
    liveSession?: (params: RunsLiveSessionParams) => Promise<BridgeResult<RunsLiveSessionResult>>;
    controlSession?: (params: RunsControlSessionParams) => Promise<BridgeResult<RunsControlSessionResult>>;
  };
  /**
   * Project memory's review (#1403, experimental flag `project-memory`): present in an app that
   * knows the methods, and offered only while `hello.methods` lists each. Every call names the
   * connection its screen is drawn for and answers with the one it ran under
   * (`main/memory-binding.ts`): a read as `expected`, a change as `binding`.
   */
  memory?: {
    digest: (
      params: UiRead<import("@orrery/protocol").MemoryDigestParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryDigestResult>>>;
    accept: (
      params: UiAct<import("@orrery/protocol").MemoryAcceptParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryEntryResult>>>;
    reject: (
      params: UiAct<import("@orrery/protocol").MemoryRejectParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryForgetResult>>>;
    undo: (
      params: UiAct<import("@orrery/protocol").MemoryUndoParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryForgetResult>>>;
    /** A pin suggestion's answers (#1404): pin the note, or decline the suggestion. */
    pin: (
      params: UiAct<import("@orrery/protocol").MemoryPinParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryEntryResult>>>;
    declinePin: (
      params: UiAct<import("@orrery/protocol").MemoryDeclinePinParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryDeclinePinResult>>>;
    /** The Memory surface's read and writes (#1407): every note the caller may see, and a person's changes. */
    list: (
      params: UiRead<import("@orrery/protocol").MemoryListParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryListResult>>>;
    /** The moves one note has made (protocol 2.190). */
    history: (
      params: UiRead<import("@orrery/protocol").MemoryHistoryParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryHistoryResult>>>;
    add: (
      params: UiAct<import("@orrery/protocol").MemoryAddParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryEntryResult>>>;
    supersede: (
      params: UiAct<import("@orrery/protocol").MemorySupersedeParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryEntryResult>>>;
    unpin: (
      params: UiAct<import("@orrery/protocol").MemoryUnpinParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryEntryResult>>>;
    forget: (
      params: UiAct<import("@orrery/protocol").MemoryForgetParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").MemoryForgetResult>>>;
  };
  /**
   * Peer collaboration's reads (#377, experimental flag `peer-collaboration`): present in an app
   * that knows the methods, and offered only while `hello.methods` lists each.
   */
  peers?: {
    participants: (
      params: import("@orrery/protocol").PeersParticipantsListParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").PeersParticipantsListResult>>;
    messages: (
      params: import("@orrery/protocol").PeersMessagesListParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").PeersMessagesListResult>>;
    message: (
      params: import("@orrery/protocol").PeersMessagesGetParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").PeersMessagesGetResult>>;
    /** `peers.messages.cancel` (2.101): an operator's cancel, offered only while `hello.methods` lists it. */
    cancel: (
      params: import("@orrery/protocol").PeersMessagesCancelParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").PeersMessagesCancelResult>>;
  };
  /**
   * The coordinator's threads on the focused daemon (#1883, incubating flag `coordinator`):
   * present in an app that knows the methods, and offered only while `hello.methods` lists each.
   * Agent text in a thread is data: the renderer draws it inert.
   */
  coordinator?: {
    list: (
      params?: Partial<import("@orrery/protocol").CoordinatorThreadsListParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").CoordinatorThreadsListResult>>;
    /** One bounded page; `limit` defaults to the daemon's. Read on with `cursor: nextCursor`. */
    get: (
      params: Omit<import("@orrery/protocol").CoordinatorThreadsGetParams, "limit"> & { limit?: number },
    ) => Promise<BridgeResult<import("@orrery/protocol").CoordinatorThreadResult>>;
    open: (
      params?: import("@orrery/protocol").CoordinatorThreadsOpenParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").CoordinatorThreadResult>>;
    close: (
      params: import("@orrery/protocol").CoordinatorThreadsCloseParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").CoordinatorThreadResult>>;
    send: (
      params: import("@orrery/protocol").CoordinatorSendParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").CoordinatorSendResult>>;
    cancelTurn: (
      params: import("@orrery/protocol").CoordinatorCancelTurnParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").CoordinatorCancelTurnResult>>;
    /**
     * `coordinator.watches.cancel` (#1895, protocol 2.91): the owner ends one of their thread's
     * watches. Offered only while `hello.methods` lists it; absent from an app that predates it.
     */
    watchesCancel?: (
      params: import("@orrery/protocol").CoordinatorWatchesCancelParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").CoordinatorWatchesCancelResult>>;
    /**
     * `coordinator.mandates.revoke` (#2348, protocol 2.88): the owner ends one of their thread's
     * mandates. Offered only while `hello.methods` lists it; absent from an app that predates it.
     */
    mandatesRevoke?: (
      params: import("@orrery/protocol").CoordinatorMandatesRevokeParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").CoordinatorMandatesRevokeResult>>;
    /**
     * The caller's actions with their exact arguments (#1886, protocol 2.85), and the connection
     * they were read on. A read names the binding of the view that asks (`expected`), and is
     * refused unless that is the connection of the moment. Arguments are the agent's data: the
     * renderer draws them inert, as text.
     */
    actionsList: (
      params?: Partial<BoundCoordinatorActionsListParams>,
    ) => Promise<BridgeResult<CoordinatorActionsListAnswer>>;
    /**
     * Approve (naming the digest the card showed) or deny one action, on the connection the card
     * was read on: the main process refuses it, before choosing a daemon, if that moved.
     */
    actionsDecide: (
      params: BoundCoordinatorActionsDecideParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").CoordinatorActionsDecideResult>>;
    /**
     * `coordinator.daemons.list` (#1898, protocol 2.89; shown by #1901): the daemons this caller's
     * coordinator can reach, each as the focused daemon checked it. Offered only while
     * `hello.methods` lists it; absent from an app that predates it.
     */
    daemons?: () => Promise<BridgeResult<import("@orrery/protocol").CoordinatorDaemonsListResult>>;
  };
  /**
   * Feedback triggers (#1852, experimental flag `feedback-triggers`): the reads, pause/resume/cancel and the intake reads,
   * offered only while `hello.methods` lists each.
   */
  triggers?: {
    /**
     * One page of bindings; `params.cursor` is the page before's `nextCursor`. With `binding`: the
     * opaque connection (target, grant and daemon identity) the page was read under. Keep it with
     * what is shown; `setEnabled` sends it back, and the main process refuses the act
     * (`CONNECTION_STALE`) unless it is still the current connection's.
     */
    list: (params?: import("@orrery/protocol").TriggersListParams) => Promise<BridgeResult<TriggersListBoundResult>>;
    /**
     * One binding's detail, with the `binding` of the list read it is shown beside: refused
     * (`CONNECTION_STALE`) before dispatch, and again on the reply, unless that is still the current
     * connection's, so a detail from another daemon or grant is never combined with the list.
     */
    get: (
      params: TriggersBound<import("@orrery/protocol").TriggersGetParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").TriggersGetResult>>;
    /** Pause, resume or pause-and-cancel, with the `binding` of the read the row came from. */
    setEnabled: (
      params: TriggersBound<import("@orrery/protocol").TriggersSetEnabledParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").TriggersSetEnabledResult>>;
    /** Stop an effect left open for a person (protocol 2.180), bound as `setEnabled` is. */
    settleEffect: (
      params: TriggersBound<import("@orrery/protocol").TriggersSettleEffectParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").TriggersSettleEffectResult>>;
    /**
     * The feedback one binding's source saw (`intake.list`, `intake.get`, protocol 2.80), bound to
     * the list's connection as `get` is. The text `intakeGet` returns with `payload` is untrusted
     * data, to be shown as plain text and never acted on.
     */
    intakeList: (
      params: TriggersBound<import("@orrery/protocol").IntakeListParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").IntakeListResult>>;
    intakeGet: (
      params: TriggersBound<import("@orrery/protocol").IntakeGetParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").IntakeGetResult>>;
  };
  /**
   * Agent-designed views (#1970, incubating flag `agent-ui`): present in an app that knows the
   * methods, and offered only while `hello.methods` lists each. A view's data is answered by
   * the focused daemon for the person looking; the app sends a stored revision's id and never a
   * query of its own.
   */
  ui?: {
    data: {
      /**
       * With `binding`: the opaque connection (target, grant and daemon identity) the answer was
       * read under. The main process refuses an answer read across a switch of daemon or a new
       * grant (`CONNECTION_STALE`) rather than hand it to a window now on another, and refuses
       * a read whose `expected` binding is not the connection of the moment before it asks any
       * daemon. Draw an answer only when its `binding` is the `expected` it was asked under.
       */
      query: (
        params: UiRead<import("@orrery/protocol").UiDataQueryParams>,
      ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").UiDataQueryResult>>>;
    };
    /**
     * The person's own views (#1971). The reads, and the five choices that are theirs alone:
     * which revision they see, pinned or not, the name, and deleting. There is no `save` here:
     * the app does not write a spec.
     *
     * Each read names the binding of the connection its screen is drawn for (`expected`) and is
     * refused before any daemon is asked unless that is the connection of the moment; it answers
     * with the `binding` it was read under, which is shown only when it is the one expected.
     * Keep it with what is shown: each
     * choice sends back the binding of the read its control was drawn from, and the main process
     * refuses the choice (`CONNECTION_STALE`) unless it is still the current connection's, so a
     * choice made on one daemon or under one grant never lands on another.
     */
    views: {
      list: (
        params: UiRead<import("@orrery/protocol").UiViewsListParams>,
      ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").UiViewsListResult>>>;
      get: (
        params: UiRead<import("@orrery/protocol").UiViewsGetParams>,
      ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").UiViewsGetResult>>>;
      activate: (
        params: UiAct<import("@orrery/protocol").UiViewsActivateParams>,
      ) => Promise<BridgeResult<import("@orrery/protocol").UiViewResult>>;
      pin: (
        params: UiAct<import("@orrery/protocol").UiViewsPinParams>,
      ) => Promise<BridgeResult<import("@orrery/protocol").UiViewResult>>;
      unpin: (
        params: UiAct<import("@orrery/protocol").UiViewsPinParams>,
      ) => Promise<BridgeResult<import("@orrery/protocol").UiViewResult>>;
      rename: (
        params: UiAct<import("@orrery/protocol").UiViewsRenameParams>,
      ) => Promise<BridgeResult<import("@orrery/protocol").UiViewResult>>;
      delete: (
        params: UiAct<import("@orrery/protocol").UiViewsDeleteParams>,
      ) => Promise<BridgeResult<import("@orrery/protocol").UiViewsDeleteResult>>;
    };
    /**
     * The person's own comments on one of their views (#1972, protocol 2.143). `list` reads
     * them; `add` and `resolve` are the person's own acts and are offered only while
     * `hello.methods` lists each. The author is whoever the daemon authenticated: no params say
     * who wrote a comment, and there is no call that reopens one.
     *
     * `list` names the binding of the connection its panel is drawn for (`expected`), is refused
     * before any daemon is asked unless that is the connection of the moment, and answers with
     * the `binding` it was read under. `add` sends the binding its draft was
     * begun under and `resolve` the binding of the read that showed the comment; the main
     * process refuses either (`CONNECTION_STALE`) unless it is still the current connection's.
     */
    feedback: {
      list: (
        params: UiRead<import("@orrery/protocol").UiFeedbackListParams>,
      ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").UiFeedbackListResult>>>;
      add: (
        params: UiAct<import("@orrery/protocol").UiFeedbackAddParams>,
      ) => Promise<BridgeResult<import("@orrery/protocol").UiFeedbackResult>>;
      resolve: (
        params: UiAct<import("@orrery/protocol").UiFeedbackResolveParams>,
      ) => Promise<BridgeResult<import("@orrery/protocol").UiFeedbackResult>>;
    };
    /**
     * Ask the coordinator to revise (#1974): the person's own message to the coordinator thread a
     * view belongs to, exactly `coordinator.send`. It carries the binding of the view it names,
     * and the main process refuses it (`CONNECTION_STALE`) unless that is still the current
     * connection's. Offered only while `hello.methods` lists `coordinator.send`; absent from an
     * app that predates it.
     */
    coordinator?: {
      send: (
        params: UiAct<import("@orrery/protocol").CoordinatorSendParams>,
      ) => Promise<BridgeResult<import("@orrery/protocol").CoordinatorSendResult>>;
    };
  };
  /**
   * Evals (#2475, incubating flag `evals`): present in an app that knows the methods, and each
   * offered only while `hello.methods` lists it. Bound as `ui.views` is: a read names the connection
   * its screen is drawn for (`expected`) and answers with the `binding` it ran under; `start` sends
   * back the binding of the plan the person was shown, and `cancel` that of the experiment.
   */
  evals?: {
    suites: (
      params: UiRead<import("@orrery/protocol").EvalsSuitesListParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").EvalsSuitesListResult>>>;
    experiments: (
      params: UiRead<import("@orrery/protocol").EvalsExperimentsListParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").EvalsExperimentsListResult>>>;
    experiment: (
      params: UiRead<import("@orrery/protocol").EvalsExperimentsGetParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").EvalsExperimentsGetResult>>>;
    trials: (
      params: UiRead<import("@orrery/protocol").EvalsTrialsListParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").EvalsTrialsListResult>>>;
    plan: (
      params: UiRead<import("@orrery/protocol").EvalsPlanParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").EvalsPlanResult>>>;
    start: (
      params: UiAct<import("@orrery/protocol").EvalsStartParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").EvalsStartResult>>;
    cancel: (
      params: UiAct<import("@orrery/protocol").EvalsCancelParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").EvalsCancelResult>>;
    /** Writing suites (#2476, protocol 2.177). `check` and `caseFromRun` change nothing. */
    suite: (
      params: UiRead<import("@orrery/protocol").EvalsSuitesGetParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").EvalsSuitesGetResult>>>;
    choices: (
      params: UiRead<object>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").EvalsSuitesChoicesResult>>>;
    check: (
      params: UiRead<import("@orrery/protocol").EvalsSuitesCheckParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").EvalsSuitesCheckResult>>>;
    caseFromRun: (
      params: UiRead<import("@orrery/protocol").EvalsCasesFromRunParams>,
    ) => Promise<BridgeResult<UiBound<import("@orrery/protocol").EvalsCasesFromRunResult>>>;
    save: (
      params: UiAct<import("@orrery/protocol").EvalsSuitesSaveParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").EvalsSuitesSaveResult>>;
  };
  /**
   * Hooks (#1946, experimental flag `hooks`, protocol 2.130-2.134): present in an app that knows
   * the methods, and each offered only while `hello.methods` lists it. A daemon with the flag
   * off lists none, and the app then shows nothing of hooks.
   */
  hooks?: {
    /**
     * With `binding`: the opaque connection (target, grant and daemon identity) the list was read
     * under. Keep it with what is shown; each act below sends it back, and the main process refuses
     * the act (`CONNECTION_STALE`) unless it is still the current connection's.
     */
    list: (params?: import("@orrery/protocol").HooksListParams) => Promise<BridgeResult<HooksListBoundResult>>;
    /** Without `reviewed`, trusts nothing and answers the review; with it, trusts exactly that. */
    trust: (
      params: HooksBound<import("@orrery/protocol").HooksTrustParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").HooksTrustResult>>;
    revoke: (
      params: HooksBound<import("@orrery/protocol").HooksRevokeParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").HooksRevokeResult>>;
    retryDelivery: (
      params: HooksBound<import("@orrery/protocol").HooksDeliveriesRetryParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").HooksDeliveriesRetryResult>>;
  };
  inputs: {
    revise?: (
      params: import("@orrery/protocol").InputsReviseParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").RevisionResult>>;
    revisionPending?: (
      params: import("@orrery/protocol").InputsRevisionPendingParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").PendingRevisionView>>;
    replaceRevision?: (
      params: import("@orrery/protocol").InputsReplaceRevisionParams,
    ) => Promise<BridgeResult<import("@orrery/protocol").RevisionResult>>;
    /** The gates and permission asks waiting on a person. */
    list: (params?: Params<InputsListParams>) => Promise<BridgeResult<InputsListResult>>;
    /**
     * Answer one of them, by option *id* — a label may be reworded between the ask and the
     * answer, and the id is what the run branches on. `always` also writes the standing
     * rule the answer justifies into the workspace sidecar, and the result says exactly
     * what was written, so a button can promise "Orrery will not ask again" honestly or not
     * at all (`PermissionRecordView`, ADR 0009).
     *
     * A write: absent from a daemon started `--read-only`, which is why a caller asks
     * `useWritability()` first rather than finding out by failing.
     */
    answer: (
      params: Params<InputsAnswerParams> & { requestId: string; optionId: string },
    ) => Promise<BridgeResult<InputsAnswerResult>>;
  };
  claims: {
    /** Who owns which work item, and whether that run is still alive. */
    list: (params?: Params<ClaimsListParams>) => Promise<BridgeResult<ClaimsListResult>>;
    /**
     * Take a work item away from the run that claimed it (#88). A write, and a destructive
     * one: it is refused while the owner could still resume unless `force`, and
     * `ClaimView.owner.releasable` says which it will be *before* the call, so the
     * confirmation can be honest rather than the error being the first news.
     */
    release: (
      params: Params<ClaimsReleaseParams> & { workItemId: string },
    ) => Promise<BridgeResult<ClaimsReleaseResult>>;
  };
  /**
   * The plan (#169) — what is coming, why it is not moving, and what it waits for.
   *
   * Every call names a `planId`: the daemon serves a store, not a person, so it has no
   * default plan and `plan.list()` is how a surface finds one. `schedule.explain` is the one
   * that returns prose, and the prose is `core`'s own — render it, do not re-phrase it.
   */
  plan: {
    list: (params?: Params<PlansListParams>) => Promise<BridgeResult<PlansListResult>>;
    get: (params: PlanGetParams) => Promise<BridgeResult<PlanGetResult>>;
    items: (params: Params<ItemsListParams> & { planId: string }) => Promise<BridgeResult<ItemsListResult>>;
    schedule: (params: ScheduleGetParams) => Promise<BridgeResult<ScheduleGetResult>>;
    explain: (params: ScheduleExplainParams) => Promise<BridgeResult<ScheduleExplainResult>>;
    dependencies: (
      params: Params<DependenciesListParams> & { planId: string },
    ) => Promise<BridgeResult<DependenciesListResult>>;
    risks: (params: Params<RisksListParams> & { planId: string }) => Promise<BridgeResult<RisksListResult>>;
    decisions: (params: Params<DecisionsListParams> & { planId: string }) => Promise<BridgeResult<DecisionsListResult>>;
    journal: (params: Params<JournalListParams> & { planId: string }) => Promise<BridgeResult<JournalListResult>>;
    /** Waive a dependency. A write. */
    waive: (params: DependenciesWaiveParams) => Promise<BridgeResult<DependenciesWaiveResult>>;
    /** Record a choice; `recommended` comes back beside it when there is a matrix. A write. */
    decide: (params: DecisionsDecideParams) => Promise<BridgeResult<DecisionsDecideResult>>;
    /** Clear a choice and the dependencies it satisfied (#104). A write. */
    reopen: (params: DecisionsReopenParams) => Promise<BridgeResult<DecisionsReopenResult>>;
    /** Move a risk along its lifecycle. A write. */
    updateRisk: (params: RisksUpdateParams) => Promise<BridgeResult<RisksUpdateResult>>;
  };
  artifacts: {
    /**
     * Artifact metadata, never bodies: the versions of one name, or everything one step
     * produced. A run with forty artifacts would otherwise ship megabytes to draw a
     * version list (#159).
     */
    list: (params?: Params<ArtifactsListParams>) => Promise<BridgeResult<ArtifactsListResult>>;
    /**
     * One artifact's body, addressed by `artifactId` or by (`runId`, `name`, `version?`).
     * A binary or oversized body comes back as `omitted` with the reason in words rather
     * than as an error — it exists, it is simply not being shown.
     */
    get: (params: Params<ArtifactsGetParams>) => Promise<BridgeResult<ArtifactsGetResult>>;
  };
  workflows: {
    /**
     * Every workflow the daemon has registered, as rows: the viewer's list and, later, the
     * run-start picker (#178). A read, answered by a `--read-only` daemon too — a workflow
     * is a file the daemon has already parsed, and reading it touches no run.
     *
     * `expected`: the connection the answer is for, as on `config.get`.
     */
    list: (params?: Params<WorkflowsListParams>, expected?: string) => Promise<BridgeResult<WorkflowsListResult>>;
    /**
     * One workflow's graph: nodes with their per-type fields, edges, and the graphs written
     * inline inside a `loop`, a `parallel` or a `subworkflow` — each with the
     * `parent::node` id the engine addresses it by, so the viewer may draw the nested graph
     * it was given or fetch the same one again when a collapsed node is expanded.
     *
     * Without `version` this is the definition on disk. With one it is that version, from disk
     * or from the copy Orrery keeps of every version a run started on (#179); a version in
     * neither place answers `WORKFLOW_VERSION_NOT_FOUND` rather than a graph that is not the
     * one that ran.
     */
    get: (params: WorkflowsGetParams) => Promise<BridgeResult<WorkflowsGetResult>>;
    validateInputs?: (params: WorkflowsValidateInputsParams) => Promise<BridgeResult<WorkflowsValidateInputsResult>>;
  };
  /**
   * `search` (#255): substring search over event text and text artifact contents, answered
   * by the daemon within a limit and a deadline. The palette's search section calls it when
   * the daemon lists the method; hits are places (run and seq, or run, name and version).
   */
  search: {
    query: (params: Params<SearchParams> & { query: string }) => Promise<BridgeResult<SearchResult>>;
  };
  agents: {
    /**
     * Every configured agent with its handshake health, and what is claimed right now.
     * A read: health is in the daemon's memory rather than in a log, so an agent nothing
     * has contacted answers `unknown` rather than being missing (#222).
     */
    list: (params?: Params<AgentsListParams>) => Promise<BridgeResult<AgentsListResult>>;
    /**
     * Test one agent's connection (#1361): the daemon spawns it, completes the ACP handshake,
     * closes it and records the health, which it also pushes as `agent.changed`. No run is
     * started. A failed handshake answers `ok: true` with `result.ok: false` and the error, so
     * the card can say why; an agent that uses secret references is not started at all.
     *
     * Optional so an older preload is a missing button rather than a broken one; the card asks
     * `hello.methods` for `agents.ping` as well.
     */
    ping?: (params: AgentsPingParams) => Promise<BridgeResult<AgentsPingResult>>;
    /**
     * Whether a preset's or a configured agent's command resolves on the daemon's machine (#1370),
     * by id and never by path, looked at and never run, so a
     * remote daemon answers for its own host rather than this computer. Optional like `ping`;
     * callers ask `hello.methods` for `agents.detect` as well.
     */
    detect?: (params?: AgentsDetectParams) => Promise<BridgeResult<AgentsDetectResult>>;
  };
  /**
   * The focused daemon's advisory machine snapshot (#492), through `operator.hostResources`.
   * Optional so an older preload is a missing panel; callers also need the daemon to list the
   * capability, which it does only for a credential holding `host.telemetry.read`.
   */
  hostResources?: {
    read: (params: OperatorHostResourcesParams) => Promise<BridgeResult<HostResourceSnapshot>>;
  };
  /**
   * The workspace's configuration, as two documents: `orrery.config.yaml` and the ADR 0009
   * permission sidecar `orrery.permissions.json` (#174, #266). Plumbing only today — the
   * Configuration and Agents surfaces (#175, #176) are what call it.
   */
  config: {
    /**
     * Both documents, each with its own path, its own `revision` and its raw `text`; the
     * schema description a form draws its fields from; and the effective permission policy
     * per agent, in evaluation order, with each rule labelled by the document it came from.
     *
     * A read, so a `--read-only` daemon answers it. **Nothing is redacted**: `text` is the
     * bytes of the config file. A form that edits a file has to show the file, and a
     * redacted text written back would destroy what it hid.
     *
     * `expected`, here and on `set` and `apply`: the connection the asking screen was opened on
     * (`ui-connection-binding.ts`). Main refuses the call on any other, before asking a daemon.
     */
    get: (params?: Params<ConfigGetParams>, expected?: string) => Promise<BridgeResult<ConfigGetResult>>;
    /**
     * Write one of them. `expectedRevision` is what was read; a stale one is refused with
     * `CONFIG_STALE` rather than overwritten. Send `patch` from a form — it edits the YAML
     * document in place and keeps its comments — and `text` from an editor pane.
     * `validateOnly` asks the same questions and writes nothing.
     *
     * A write: absent from a daemon started `--read-only`, so a caller asks
     * `useWritability()` first rather than finding out by failing.
     */
    set: (params: ConfigSetParams, expected?: string) => Promise<BridgeResult<ConfigSetResult>>;
    /** Saved and active remain separate guarded operations. */
    apply?: (params: ConfigApplyParams, expected?: string) => Promise<BridgeResult<ConfigApplyResult>>;
    /**
     * Save a plain-language rule to the permission sidecar (protocol 2.12, #701). A write of
     * standing policy: offered only when the daemon lists `permissions.saveJudgedRule`.
     */
    saveJudgedRule?: (
      params: PermissionsSaveJudgedRuleParams,
    ) => Promise<BridgeResult<PermissionsSaveJudgedRuleResult>>;
    /**
     * Where the plain-language rule judge's setup stands (protocol 2.12, #701): the judge the
     * configuration names, whether its key is there, the caller's grants and the budget.
     * Read-only; offered only when the daemon lists `judge.status`.
     */
    judgeStatus?: () => Promise<BridgeResult<JudgeStatusResult>>;
  };
  /**
   * Delegation remotes (protocol 2.13, #1206): the configured remotes with their enrollment, and
   * enrollment through the daemon that owns the workspace, which is the route a workspace set up
   * in first-run admits. Offered only when the daemon lists `remotes.list` and `remotes.enroll`.
   */
  remotes?: {
    list: () => Promise<BridgeResult<RemotesListResult>>;
    /**
     * One remote with the binding an enrollment of it is checked against (#1229): the form shows
     * this remote and sends the binding as `expect`. Only on a daemon that lists `remotes.binding`.
     */
    binding: (params: RemotesBindingParams) => Promise<BridgeResult<RemotesBindingResult>>;
    enroll: (params: RemotesEnrollParams) => Promise<BridgeResult<RemotesEnrollResult>>;
    /**
     * The same enrollment with the host keys this computer's tailnet advertises for the remote's
     * host (#1229), read by main at the moment of the request; refused when there are none.
     * Absent unless the experimental `tailnet-hosts` flag is on.
     */
    enrollFromTailnet?: (
      params: Omit<RemotesEnrollParams, "hostKeys" | "expect"> & { expect: string },
    ) => Promise<BridgeResult<RemotesEnrollResult & { advertised: { machine: string; fingerprints: string[] } }>>;
  };
  /**
   * Paired phones (protocol 2.120, #472; experimental flag `mobile-companion`): pair with a QR
   * code and a compared six-digit code, list, rename, revoke and allow commands. Offered only when the daemon
   * lists `devices.list`; each call needs `devices.manage`, which only the owner preset holds.
   */
  devices?: {
    list: () => Promise<BridgeResult<DevicesListResult>>;
    pairBegin: (params: DevicesPairBeginParams) => Promise<BridgeResult<DevicesPairBeginResult>>;
    pairConfirm: (params: DevicesPairConfirmParams) => Promise<BridgeResult<DevicesPairConfirmResult>>;
    rename: (params: DevicesRenameParams) => Promise<BridgeResult<DevicesRenameResult>>;
    revoke: (params: DevicesRevokeParams) => Promise<BridgeResult<DevicesRevokeResult>>;
    /**
     * Allow a device commands or make it read-only again, keeping its artifact-body grant
     * (`devices.setMode`, #476, protocol 2.171). Offered only while the daemon lists it.
     */
    setMode: (params: DevicesSetModeParams) => Promise<BridgeResult<DevicesSetModeResult>>;
  };
  /**
   * The daemon dashboard's owner methods (#2017, #2018; experimental flag `daemon-dashboard`):
   * present in an app that knows them, and offered by Settings › Dashboard only while
   * `hello.methods` lists each. The daemon decides who may: `status`, `sessions` and `pending`
   * need `config.read`, `revoke` and `deny` `config.write`, and `approve` `permissions.grant` and
   * `config.write`. No answer carries a token. Each call carries `expected`, the connection the
   * row was drawn for, and is refused (`CONNECTION_STALE`) before any daemon is chosen unless that
   * is the connection of the moment; see `main/dashboard-binding.ts`.
   */
  dashboard?: {
    status: (params: DashboardBound<object>) => Promise<BridgeResult<import("@orrery/protocol").DashboardStatusResult>>;
    sessions: (
      params: DashboardBound<object>,
    ) => Promise<BridgeResult<import("@orrery/protocol").DashboardSessionsListResult>>;
    revokeSession: (
      params: DashboardBound<import("@orrery/protocol").DashboardSessionsRevokeParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").DashboardSessionsRevokeResult>>;
    pending: (
      params: DashboardBound<object>,
    ) => Promise<BridgeResult<import("@orrery/protocol").DashboardSignInPendingResult>>;
    approve: (
      params: DashboardBound<import("@orrery/protocol").DashboardSignInApproveParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").DashboardSignInApproveResult>>;
    deny: (
      params: DashboardBound<import("@orrery/protocol").DashboardSignInDenyParams>,
    ) => Promise<BridgeResult<import("@orrery/protocol").DashboardSignInDenyResult>>;
  };
  /** Optional until the integration owner registers the typed template IPC dispatcher. */
  templates?: TemplateBridge;
  scopedPermissions?: ScopedPermissionBridge;
  /** Workflow drafts (#180) for the visual editor. Optional: absent, the workflow viewer stays read-only. */
  workflowDrafts?: WorkflowDraftBridge;
  notifications: {
    /**
     * Daemon-initiated messages: run and step transitions, coalesced agent output, inputs
     * opening and closing, and the raw log. Returns the unsubscribe — a screen that keeps
     * one past its own lifetime keeps repainting something nobody is looking at.
     *
     * The envelope arrives unparsed. `parseNotification` in `@orrery/protocol` turns it into
     * the discriminated union a renderer switches on; an envelope this version does not know
     * is a newer daemon's, and dropping it is the compatible thing to do.
     */
    subscribe: (listener: (notification: NotificationMessage) => void) => () => void;
  };
  /**
   * OS notifications, the dock badge and what a person did with one (#162).
   *
   * **`alerts`, not `notifications`**: that name is already the daemon's push stream, and
   * the two are opposite directions. This one is the app talking to the operating system
   * about the person, and the main process owns it because `Notification`, the dock badge
   * and window focus are all on that side of the bridge.
   *
   * The renderer is the one that knows what is waiting — it holds `inputs.list` and the
   * pushes that move it — so it states that, whole, and the main process decides what to
   * post from it. Nothing is counted twice and there is no second fold of the same data.
   */
  alerts: {
    /**
     * What is open right now, and the daemon's own count of it. Sent on every change; the
     * main process diffs it, so re-sending the same set posts nothing.
     */
    update: (update: AlertsUpdate, authority: number | undefined) => void;
    /**
     * The person clicked a notification. Today every activation opens Attention; the
     * `item` on it is the card's identity, which is what turns into an `orrery://` route
     * when the route table lands (#165).
     */
    subscribe: (listener: (activation: AlertActivation) => void) => () => void;
  };
  /**
   * The connection state machine's output. One state for the whole app, decided in the main
   * process — which is the only place that can see the socket, the bundled daemon's exit and
   * the handshake at once — and pushed here, rather than probed per screen.
   */
  connection: {
    /**
     * Synchronous for the same reason `preferences.read` is: the chrome renders the status
     * bar on its first pass, and a promise would paint "reconnecting" for a frame first.
     */
    read: () => ConnectionSnapshot;
    /** Every change, until the returned unsubscribe is called. */
    subscribe: (listener: (snapshot: ConnectionSnapshot) => void) => () => void;
  };
  /**
   * Which store is on screen, and how to point the app at another one (#164).
   *
   * File mode is not a second store path — ADR 0008 forbids the renderer reading a store
   * directly — so `open` starts `orrery serve --read-only` over the chosen directory and
   * everything else carries on as it was: the same client, the same protocol, with the
   * control methods absent from `hello` and therefore from every button.
   * `src/main/workspace.ts` performs the switch.
   */
  workspace: {
    /** Synchronous, like `connection.read`: the file-mode banner names the path on the first paint. */
    read: () => WorkspaceSnapshot;
    /** Every switch, until the returned unsubscribe is called. */
    subscribe: (listener: (snapshot: WorkspaceSnapshot) => void) => () => void;
    /**
     * Open a store read-only. Without a path the main process asks for one, because a
     * dialog may only be opened there; a cancelled dialog answers the workspace unchanged.
     */
    open: (params?: { path?: string }) => Promise<BridgeResult<WorkspaceSnapshot>>;
    /** The file-mode banner's **Connect to a daemon**: back to the writable default. */
    connectLive: () => Promise<BridgeResult<WorkspaceSnapshot>>;
  };
  /**
   * `orrery://` URLs from outside the app: a pasted link, another tool, a second launch. The
   * main process folds the three ways an OS delivers one into this (`main/deep-link.ts`);
   * the renderer resolves them through its route table, which is the only resolver.
   */
  deepLink: {
    /**
     * The URL this window was opened for, if it was opened for one. Read once and
     * synchronously, before subscribing — a link is delivered once, so a reload must not
     * replay it and drag a person back to a place they have left.
     */
    take: () => string | undefined;
    /** Every URL that arrives while this window is open. */
    subscribe: (listener: (url: string) => void) => () => void;
  };
  /** The app's own preferences (theme, per-surface density) — the main process owns the file. */
  preferences: {
    /**
     * Synchronous on purpose: the renderer sets `data-theme` before it mounts anything, and a
     * round trip through a promise would paint the OS theme for a frame first.
     */
    read: () => Preferences;
    /** Merge a patch over what is on disk (`theme` replaces, `density` merges by surface). */
    write: (patch: PreferencesPatch) => Promise<BridgeResult<Preferences>>;
  };
}
