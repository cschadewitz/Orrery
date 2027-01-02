/**
 * A `window.orrery` for tests: the handshake, the run, workflow, config and plan reads, the
 * writes, the OS-alert channel and daemon notifications, answered from `fixtures.ts`,
 * `fixtures-workflows.ts`, `fixtures-config.ts` and `fixtures-plan.ts`.
 *
 * This is the seam every screen test uses. The renderer can reach exactly one thing outside
 * itself — the preload bridge — so a fake bridge is the whole of "the daemon" as far as a
 * test is concerned: no transport, no store, no timing. What a test gets to control is what
 * matters at that seam:
 *
 * - `script` replaces a method's answer (or its params handling) for one test;
 * - `fail` makes a method answer with a `ProtocolError`, which is how the real bridge reports
 *   every failure — it never rejects (see `packages/app/src/bridge.ts`);
 * - `hold` leaves a call pending so a loading state can be asserted, and hands back the
 *   release;
 * - `notify` pushes a daemon notification to whatever has subscribed;
 * - `connect` pushes a connection snapshot, which is what the main process's state machine
 *   does over the `connection` channel — the renderer no longer decides the five states,
 *   so a test that wants one says so rather than arranging a handshake to imply it;
 * - `calls` records every call in order, so a test can assert a screen asked once and not
 *   four times.
 *
 * The default handlers are not constant-returners: they page, filter and count over the
 * fixture the way the daemon's `ReadModel` does. A list screen wired to a fake that ignored
 * `limit` would pass its test and page wrongly against a real daemon.
 *
 * The bridge this implements is `packages/app/src/bridge.ts`, whole: the handshake, the
 * read methods, the notification stream, the connection, the workspace, the deep-link queue
 * and the preferences. It is typed as `OrreryBridge`
 * rather than as a shape of its own, so the day the real bridge grows a method this file
 * fails to compile instead of quietly holding a second opinion about what the bridge is.
 */
import type {
  SearchParams,
  SearchResult,
  AgentsListParams,
  AgentsListResult,
  AgentsPingParams,
  AgentsPingResult,
  ArtifactsGetParams,
  ArtifactsGetResult,
  ArtifactsListParams,
  ArtifactsListResult,
  ClaimsListParams,
  ClaimsListResult,
  ConfigGetParams,
  ConfigGetResult,
  ConfigSetParams,
  ConfigSetResult,
  ClaimsReleaseParams,
  ClaimsReleaseResult,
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
  ScheduleExplainParams,
  ScheduleExplainResult,
  ScheduleGetParams,
  ScheduleGetResult,
  RunsEventsParams,
  RunsEventsResult,
  RunsCancelParams,
  RunsCancelResult,
  RunsGetParams,
  RunsGetResult,
  RunsListParams,
  RunsListResult,
  RunSummaryView,
  RunsResumeParams,
  RunsResumeResult,
  RunsStartParams,
  RunsStartResult,
  WorkflowsGetParams,
  WorkflowsGetResult,
  WorkflowsListParams,
  WorkflowsListResult,
  MemoryAcceptParams,
  MemoryDigestParams,
  MemoryDigestResult,
  MemoryEntryResult,
  MemoryForgetResult,
  IntakeGetParams,
  IntakeGetResult,
  IntakeListParams,
  IntakeListResult,
  TriggersGetParams,
  TriggersGetResult,
  TriggersListParams,
  TriggersListResult,
  TriggersSetEnabledParams,
  TriggersSetEnabledResult,
  TriggersSettleEffectParams,
  TriggersSettleEffectResult,
} from "@orrery/protocol";
import { hostResourceFixture, isAfterRunsListCursor, runsListCursor } from "@orrery/protocol";
import type {
  AlertActivation,
  AlertsUpdate,
  BridgeResult,
  ConnectionSnapshot,
  OrreryBridge,
  RecoveryIntentOutcome,
  RecoveryIntentView,
  WorkspaceSnapshot,
} from "../../src/bridge.js";
import { DaemonClientError } from "../../src/client/daemon-client.js";
import { evalsBindingHandlers } from "../../src/main/evals-binding.js";
import type { DaemonTargetSnapshot } from "../../src/daemon-connection.js";
import { assertExpectedConnection } from "../../src/main/expected-connection.js";
import { memoryBindingHandlers, type MemoryClient } from "../../src/main/memory-binding.js";
import { uiBindingHandlers, type UiClient, type UiConnectionFacts } from "../../src/main/ui-binding.js";
import { DEFAULT_PREFERENCES, mergePreferences, type Preferences } from "../../src/preferences/schema.js";
import {
  BindingRefusal,
  decideBound,
  listBound,
  type ActionsClient,
  type BindingSource,
} from "../../src/main/coordinator-actions-binding.js";
import { uiConnectionBinding } from "../../src/ui-connection-binding.js";
import { AS_OF, CLAIMS, EVENTS, HELLO, INPUTS, RUNS, RUN_DETAILS } from "./fixtures.js";
import { AGENTS, AGENTS_LIST } from "./fixtures-agents.js";
import { KEPT_WORKFLOW_VIEWS, WORKFLOWS, WORKFLOW_VIEWS } from "./fixtures-workflows.js";
import { ARTIFACTS, ARTIFACTS_BY_ID } from "./fixtures-artifacts.js";
import { CONFIG_GET } from "./fixtures-config.js";
import {
  DECISIONS,
  DEPENDENCIES,
  EXPLANATIONS,
  JOURNAL,
  PLAN,
  PLANS,
  PLAN_ID,
  PLAN_ITEMS,
  RISKS,
  SCHEDULE,
} from "./fixtures-plan.js";

/** Params as a caller passes them: the schema defaults (`limit`, `offset`) are the daemon's job. */
type Params<T> = Partial<T>;

/** The connection binding the fake answers `hooks.list` with when a script gives none (#1946). */
export const FAKE_HOOKS_BINDING = "fake-binding";

export type FakeOrreryBridge = OrreryBridge;

export type MethodName =
  | "hello"
  | "runs.list"
  | "runs.get"
  | "runs.events"
  | "inputs.list"
  | "claims.list"
  | "artifacts.list"
  | "artifacts.get"
  | "search"
  | "workflows.list"
  | "workflows.get"
  | "agents.list"
  | "agents.ping"
  | "operator.hostResources"
  | "inputs.answer"
  | "runs.cancel"
  | "runs.resume"
  | "runs.start"
  | "runs.recovery"
  | "runs.reviewEffect"
  | "runs.restoreFiles"
  | "runs.liveSession"
  | "runs.controlSession"
  | "recoveryIntents.list"
  | "recoveryIntents.start"
  | "recoveryIntents.finish"
  | "recoveryIntents.dismiss"
  | "config.get"
  | "config.set"
  | "plans.list"
  | "plan.get"
  | "items.list"
  | "schedule.get"
  | "schedule.explain"
  | "dependencies.list"
  | "risks.list"
  | "decisions.list"
  | "journal.list"
  | "dependencies.waive"
  | "decisions.decide"
  | "decisions.reopen"
  | "risks.update"
  | "claims.release"
  | "memory.digest"
  | "memory.list"
  | "memory.history"
  | "memory.add"
  | "memory.supersede"
  | "memory.unpin"
  | "memory.forget"
  | "memory.accept"
  | "memory.reject"
  | "memory.undo"
  | "memory.pin"
  | "memory.declinePin"
  | "peers.participants.list"
  | "peers.messages.list"
  | "peers.messages.get"
  | "peers.messages.cancel"
  | "coordinator.threads.list"
  | "coordinator.threads.get"
  | "coordinator.threads.open"
  | "coordinator.threads.close"
  | "coordinator.send"
  | "coordinator.cancelTurn"
  | "coordinator.watches.cancel"
  | "coordinator.mandates.revoke"
  | "coordinator.actions.list"
  | "coordinator.actions.decide"
  | "coordinator.daemons.list"
  | "triggers.list"
  | "triggers.get"
  | "triggers.setEnabled"
  | "triggers.settleEffect"
  | "intake.list"
  | "intake.get"
  | "ui.views.list"
  | "ui.views.get"
  | "ui.views.activate"
  | "ui.views.pin"
  | "ui.views.unpin"
  | "ui.views.rename"
  | "ui.views.delete"
  | "ui.feedback.list"
  | "ui.feedback.add"
  | "ui.feedback.resolve"
  | "ui.data.query"
  | "evals.suites.list"
  | "evals.experiments.list"
  | "evals.experiments.get"
  | "evals.trials.list"
  | "evals.plan"
  | "evals.start"
  | "evals.cancel"
  | "evals.suites.get"
  | "evals.suites.choices"
  | "evals.suites.check"
  | "evals.suites.save"
  | "evals.cases.fromRun"
  | "hooks.list"
  | "hooks.trust"
  | "hooks.revoke"
  | "hooks.deliveries.retry";

type Answer<T> = BridgeResult<T> | Promise<BridgeResult<T>>;

/** One handler per method; `script` takes any subset of these. */
export interface Handlers {
  hello: () => Answer<HelloResult>;
  "runs.list": (params: Params<RunsListParams>) => Answer<RunsListResult>;
  "runs.get": (params: RunsGetParams) => Answer<RunsGetResult>;
  "runs.events": (params: Params<RunsEventsParams> & { runId: string }) => Answer<RunsEventsResult>;
  "inputs.list": (params: Params<InputsListParams>) => Answer<InputsListResult>;
  "claims.list": (params: Params<ClaimsListParams>) => Answer<ClaimsListResult>;
  "artifacts.list": (params: Params<ArtifactsListParams>) => Answer<ArtifactsListResult>;
  "artifacts.get": (params: Params<ArtifactsGetParams>) => Answer<ArtifactsGetResult>;
  "workflows.list": (params: Params<WorkflowsListParams>) => Answer<WorkflowsListResult>;
  "workflows.get": (params: WorkflowsGetParams) => Answer<WorkflowsGetResult>;
  "agents.list": (params: Params<AgentsListParams>) => Answer<AgentsListResult>;
  "agents.ping": (params: AgentsPingParams) => Answer<AgentsPingResult>;
  "operator.hostResources": (
    params: import("@orrery/protocol").OperatorHostResourcesParams,
  ) => Answer<import("@orrery/protocol").HostResourceSnapshot>;
  search: (params: Params<SearchParams> & { query: string }) => Answer<SearchResult>;
  "inputs.answer": (
    params: Params<InputsAnswerParams> & { requestId: string; optionId: string },
  ) => Answer<InputsAnswerResult>;
  "runs.cancel": (params: RunsCancelParams) => Answer<RunsCancelResult>;
  "runs.resume": (params: RunsResumeParams) => Answer<RunsResumeResult>;
  "runs.start": (params: Params<RunsStartParams> & { workflowId: string }) => Answer<RunsStartResult>;
  "runs.recovery": (
    params: import("@orrery/protocol").RunsRecoveryParams,
  ) => Answer<import("@orrery/protocol").RunsRecoveryResult>;
  "runs.reviewEffect": (
    params: import("@orrery/protocol").RunsReviewEffectParams,
  ) => Answer<import("@orrery/protocol").RunsReviewEffectResult>;
  "runs.restoreFiles": (
    params: import("@orrery/protocol").RunsRestoreFilesParams,
  ) => Answer<import("@orrery/protocol").RunsRestoreFilesResult>;
  "runs.liveSession": (
    params: import("@orrery/protocol").RunsLiveSessionParams,
  ) => Answer<import("@orrery/protocol").RunsLiveSessionResult>;
  "runs.controlSession": (
    params: import("@orrery/protocol").RunsControlSessionParams,
  ) => Answer<import("@orrery/protocol").RunsControlSessionResult>;
  "recoveryIntents.list": (params: { runId: string }) => Answer<RecoveryIntentView[]>;
  "recoveryIntents.start": (params: { runId: string; checkpoint: string }) => Answer<RecoveryIntentOutcome>;
  "recoveryIntents.finish": (params: { id: string }) => Answer<RecoveryIntentOutcome>;
  "recoveryIntents.dismiss": (params: { id: string }) => Answer<{ abandoned: boolean }>;
  "config.get": (params: Params<ConfigGetParams>) => Answer<ConfigGetResult>;
  "config.set": (params: ConfigSetParams) => Answer<ConfigSetResult>;
  "plans.list": (params: Params<PlansListParams>) => Answer<PlansListResult>;
  "plan.get": (params: PlanGetParams) => Answer<PlanGetResult>;
  "items.list": (params: Params<ItemsListParams> & { planId: string }) => Answer<ItemsListResult>;
  "schedule.get": (params: ScheduleGetParams) => Answer<ScheduleGetResult>;
  "schedule.explain": (params: ScheduleExplainParams) => Answer<ScheduleExplainResult>;
  "dependencies.list": (params: Params<DependenciesListParams> & { planId: string }) => Answer<DependenciesListResult>;
  "risks.list": (params: Params<RisksListParams> & { planId: string }) => Answer<RisksListResult>;
  "decisions.list": (params: Params<DecisionsListParams> & { planId: string }) => Answer<DecisionsListResult>;
  "journal.list": (params: Params<JournalListParams> & { planId: string }) => Answer<JournalListResult>;
  "dependencies.waive": (params: DependenciesWaiveParams) => Answer<DependenciesWaiveResult>;
  "decisions.decide": (params: DecisionsDecideParams) => Answer<DecisionsDecideResult>;
  "decisions.reopen": (params: DecisionsReopenParams) => Answer<DecisionsReopenResult>;
  "risks.update": (params: RisksUpdateParams) => Answer<RisksUpdateResult>;
  "claims.release": (params: Params<ClaimsReleaseParams> & { workItemId: string }) => Answer<ClaimsReleaseResult>;
  "memory.digest": (params: MemoryDigestParams) => Answer<MemoryDigestResult>;
  "memory.list": (
    params: import("@orrery/protocol").MemoryListParams,
  ) => Answer<import("@orrery/protocol").MemoryListResult>;
  "memory.history": (params: { id: string }) => Answer<import("@orrery/protocol").MemoryHistoryResult>;
  "memory.add": (params: import("@orrery/protocol").MemoryAddParams) => Answer<MemoryEntryResult>;
  "memory.supersede": (params: import("@orrery/protocol").MemorySupersedeParams) => Answer<MemoryEntryResult>;
  "memory.unpin": (params: import("@orrery/protocol").MemoryUnpinParams) => Answer<MemoryEntryResult>;
  "memory.forget": (params: import("@orrery/protocol").MemoryForgetParams) => Answer<MemoryForgetResult>;
  "memory.accept": (params: MemoryAcceptParams) => Answer<MemoryEntryResult>;
  "memory.reject": (params: { id: string }) => Answer<MemoryForgetResult>;
  "memory.undo": (params: { id: string }) => Answer<MemoryForgetResult>;
  "memory.pin": (params: import("@orrery/protocol").MemoryPinParams) => Answer<MemoryEntryResult>;
  "memory.declinePin": (params: { id: string }) => Answer<import("@orrery/protocol").MemoryDeclinePinResult>;
  "peers.participants.list": (
    params: import("@orrery/protocol").PeersParticipantsListParams,
  ) => Answer<import("@orrery/protocol").PeersParticipantsListResult>;
  "peers.messages.list": (
    params: import("@orrery/protocol").PeersMessagesListParams,
  ) => Answer<import("@orrery/protocol").PeersMessagesListResult>;
  "peers.messages.get": (
    params: import("@orrery/protocol").PeersMessagesGetParams,
  ) => Answer<import("@orrery/protocol").PeersMessagesGetResult>;
  "peers.messages.cancel": (
    params: import("@orrery/protocol").PeersMessagesCancelParams,
  ) => Answer<import("@orrery/protocol").PeersMessagesCancelResult>;
  "coordinator.threads.list": (
    params: Partial<import("@orrery/protocol").CoordinatorThreadsListParams>,
  ) => Answer<import("@orrery/protocol").CoordinatorThreadsListResult>;
  "coordinator.threads.get": (
    params: Omit<import("@orrery/protocol").CoordinatorThreadsGetParams, "limit"> & { limit?: number },
  ) => Answer<import("@orrery/protocol").CoordinatorThreadResult>;
  "coordinator.threads.open": (
    params: import("@orrery/protocol").CoordinatorThreadsOpenParams,
  ) => Answer<import("@orrery/protocol").CoordinatorThreadResult>;
  "coordinator.threads.close": (
    params: import("@orrery/protocol").CoordinatorThreadsCloseParams,
  ) => Answer<import("@orrery/protocol").CoordinatorThreadResult>;
  "coordinator.send": (
    params: import("@orrery/protocol").CoordinatorSendParams,
  ) => Answer<import("@orrery/protocol").CoordinatorSendResult>;
  "coordinator.cancelTurn": (
    params: import("@orrery/protocol").CoordinatorCancelTurnParams,
  ) => Answer<import("@orrery/protocol").CoordinatorCancelTurnResult>;
  "coordinator.watches.cancel": (
    params: import("@orrery/protocol").CoordinatorWatchesCancelParams,
  ) => Answer<import("@orrery/protocol").CoordinatorWatchesCancelResult>;
  "coordinator.mandates.revoke": (
    params: import("@orrery/protocol").CoordinatorMandatesRevokeParams,
  ) => Answer<import("@orrery/protocol").CoordinatorMandatesRevokeResult>;
  "coordinator.actions.list": (
    params: Partial<import("@orrery/protocol").CoordinatorActionsListParams>,
  ) => Answer<import("@orrery/protocol").CoordinatorActionsListResult>;
  "coordinator.actions.decide": (
    params: import("@orrery/protocol").CoordinatorActionsDecideParams,
  ) => Answer<import("@orrery/protocol").CoordinatorActionsDecideResult>;
  "coordinator.daemons.list": (
    params: Record<string, never>,
  ) => Answer<import("@orrery/protocol").CoordinatorDaemonsListResult>;
  "triggers.list": (params: TriggersListParams) => Answer<TriggersListResult>;
  "triggers.get": (params: TriggersGetParams) => Answer<TriggersGetResult>;
  "triggers.setEnabled": (params: TriggersSetEnabledParams) => Answer<TriggersSetEnabledResult>;
  "triggers.settleEffect": (params: TriggersSettleEffectParams) => Answer<TriggersSettleEffectResult>;
  "intake.list": (params: IntakeListParams) => Answer<IntakeListResult>;
  "intake.get": (params: IntakeGetParams) => Answer<IntakeGetResult>;
  "ui.views.list": (
    params: import("@orrery/protocol").UiViewsListParams,
  ) => Answer<import("@orrery/protocol").UiViewsListResult>;
  "ui.views.get": (
    params: import("@orrery/protocol").UiViewsGetParams,
  ) => Answer<import("@orrery/protocol").UiViewsGetResult>;
  "ui.views.activate": (
    params: import("@orrery/protocol").UiViewsActivateParams,
  ) => Answer<import("@orrery/protocol").UiViewResult>;
  "ui.views.pin": (
    params: import("@orrery/protocol").UiViewsPinParams,
  ) => Answer<import("@orrery/protocol").UiViewResult>;
  "ui.views.unpin": (
    params: import("@orrery/protocol").UiViewsPinParams,
  ) => Answer<import("@orrery/protocol").UiViewResult>;
  "ui.views.rename": (
    params: import("@orrery/protocol").UiViewsRenameParams,
  ) => Answer<import("@orrery/protocol").UiViewResult>;
  "ui.views.delete": (
    params: import("@orrery/protocol").UiViewsDeleteParams,
  ) => Answer<import("@orrery/protocol").UiViewsDeleteResult>;
  "ui.feedback.list": (
    params: import("@orrery/protocol").UiFeedbackListParams,
  ) => Answer<import("@orrery/protocol").UiFeedbackListResult>;
  "ui.feedback.add": (
    params: import("@orrery/protocol").UiFeedbackAddParams,
  ) => Answer<import("@orrery/protocol").UiFeedbackResult>;
  "ui.feedback.resolve": (
    params: import("@orrery/protocol").UiFeedbackResolveParams,
  ) => Answer<import("@orrery/protocol").UiFeedbackResult>;
  "ui.data.query": (
    params: import("@orrery/protocol").UiDataQueryParams,
  ) => Answer<import("@orrery/protocol").UiDataQueryResult>;
  "evals.suites.list": (
    params: import("@orrery/protocol").EvalsSuitesListParams,
  ) => Answer<import("@orrery/protocol").EvalsSuitesListResult>;
  "evals.experiments.list": (
    params: import("@orrery/protocol").EvalsExperimentsListParams,
  ) => Answer<import("@orrery/protocol").EvalsExperimentsListResult>;
  "evals.experiments.get": (
    params: import("@orrery/protocol").EvalsExperimentsGetParams,
  ) => Answer<import("@orrery/protocol").EvalsExperimentsGetResult>;
  "evals.trials.list": (
    params: import("@orrery/protocol").EvalsTrialsListParams,
  ) => Answer<import("@orrery/protocol").EvalsTrialsListResult>;
  "evals.plan": (
    params: import("@orrery/protocol").EvalsPlanParams,
  ) => Answer<import("@orrery/protocol").EvalsPlanResult>;
  "evals.start": (
    params: import("@orrery/protocol").EvalsStartParams,
  ) => Answer<import("@orrery/protocol").EvalsStartResult>;
  "evals.cancel": (
    params: import("@orrery/protocol").EvalsCancelParams,
  ) => Answer<import("@orrery/protocol").EvalsCancelResult>;
  "evals.suites.get": (
    params: import("@orrery/protocol").EvalsSuitesGetParams,
  ) => Answer<import("@orrery/protocol").EvalsSuitesGetResult>;
  "evals.suites.choices": (
    params: import("@orrery/protocol").EvalsSuitesChoicesParams,
  ) => Answer<import("@orrery/protocol").EvalsSuitesChoicesResult>;
  "evals.suites.check": (
    params: import("@orrery/protocol").EvalsSuitesCheckParams,
  ) => Answer<import("@orrery/protocol").EvalsSuitesCheckResult>;
  "evals.cases.fromRun": (
    params: import("@orrery/protocol").EvalsCasesFromRunParams,
  ) => Answer<import("@orrery/protocol").EvalsCasesFromRunResult>;
  "evals.suites.save": (
    params: import("@orrery/protocol").EvalsSuitesSaveParams,
  ) => Answer<import("@orrery/protocol").EvalsSuitesSaveResult>;
  /** A scripted answer may leave `binding` out: the fake adds `FAKE_HOOKS_BINDING`. */
  "hooks.list": (
    params: import("@orrery/protocol").HooksListParams,
  ) => Answer<import("@orrery/protocol").HooksListResult & { binding?: string }>;
  "hooks.trust": (
    params: import("../../src/bridge.js").HooksBound<import("@orrery/protocol").HooksTrustParams>,
  ) => Answer<import("@orrery/protocol").HooksTrustResult>;
  "hooks.revoke": (
    params: import("../../src/bridge.js").HooksBound<import("@orrery/protocol").HooksRevokeParams>,
  ) => Answer<import("@orrery/protocol").HooksRevokeResult>;
  "hooks.deliveries.retry": (
    params: import("../../src/bridge.js").HooksBound<import("@orrery/protocol").HooksDeliveriesRetryParams>,
  ) => Answer<import("@orrery/protocol").HooksDeliveriesRetryResult>;
}

export interface BridgeCall {
  method: MethodName;
  params: unknown;
}

export interface FakeBridgeOptions {
  /** `process.platform` of the main process; `darwin` puts shortcuts on ⌘. */
  platform?: string;
  preferences?: Preferences;
  /** What `connection.read()` answers before anything has been pushed. Defaults to live. */
  connection?: ConnectionSnapshot;
  /** The store on screen. Defaults to a writable workspace, which is the ordinary case. */
  workspace?: WorkspaceSnapshot;
  /** The `orrery://` URL this window was opened for, the way a cold start delivers one (#165). */
  deepLink?: string;
  /**
   * A daemon target with a known workspace and instance, the way the desktop preload reports a
   * connected daemon. The Config surface edits only against one (#1367).
   */
  daemonTarget?: boolean;
}

/** The desktop preload's daemon target, connected and identified, for a test that edits configuration. */
export function authoritativeDaemonTarget(): NonNullable<OrreryBridge["daemonConnection"]> {
  return {
    read: () => ({
      epoch: 1,
      url: "http://localhost:7331",
      source: "bundled",
      environmentOverride: false,
      identity: { workspaceId: "workspace", instanceId: "daemon" },
    }),
    subscribe: () => () => {},
    show: () => {},
    onShow: () => () => {},
    connect: async () => ({ ok: true }),
    cancel: () => {},
    activate: () => {},
  };
}

/** The daemon in front, which a test can change the way the desktop preload reports it. */
export function movableDaemonTarget() {
  const listeners = new Set<(target: DaemonTargetSnapshot) => void>();
  const base = authoritativeDaemonTarget();
  let now = base.read();
  return {
    bridge: {
      ...base,
      read: () => now,
      subscribe: (listener: (target: DaemonTargetSnapshot) => void) => {
        listeners.add(listener);
        return () => void listeners.delete(listener);
      },
    },
    move(next: Partial<DaemonTargetSnapshot>) {
      this.moveUntold(next);
      this.tell();
    },
    /** `read` asks the main process, so it can name another daemon before the push arrives: `tell`. */
    moveUntold(next: Partial<DaemonTargetSnapshot>) {
      now = { ...now, ...next };
    },
    tell() {
      for (const listener of [...listeners]) listener(now);
    },
  };
}
export type MovableDaemonTarget = ReturnType<typeof movableDaemonTarget>;

export interface FakeBridge {
  readonly bridge: FakeOrreryBridge;
  /** Run a scripted call the way main does one that names its connection: refused on any other. */
  onExpected: <T>(expected: string | undefined, run: () => Promise<BridgeResult<T>>) => Promise<BridgeResult<T>>;
  /** Every call made through the bridge, oldest first. */
  readonly calls: readonly BridgeCall[];
  /** Put this on `window.orrery`. Returns the restore, which belongs in `afterEach`. */
  install: () => () => void;
  /** Replace what one or more methods answer, for the rest of the test. */
  script: (handlers: Partial<Handlers>) => void;
  /** Answer this method with a protocol error, the way the bridge reports a dead daemon. */
  fail: (method: MethodName, error: ProtocolError) => void;
  /** Leave every further call to this method pending; the returned function lets them finish. */
  hold: (method: MethodName) => () => void;
  /** Deliver a daemon notification to every subscriber. */
  notify: (notification: NotificationMessage) => void;
  /** Push a connection snapshot, the way the main process's state machine does. */
  connect: (snapshot: ConnectionSnapshot) => void;
  /**
   * Move the main process's own connection for the agent-ui methods (`main/ui-binding.ts`) ahead
   * of what the window is told, the way a switch of daemon or a new grant reaches main before its
   * pushed update reaches the window. The facts given replace what the window's own snapshot
   * says (`authority: undefined` is no grant); `undefined` puts main back on what the window is
   * told. A read out when it moves is refused; so is a read that names another connection than
   * main is on, before any handler runs, and an act that carries an earlier binding.
   */
  rebind: (moved: Partial<UiConnectionFacts> | undefined) => void;
  /**
   * Every `alerts.update` the renderer has sent, oldest first: what the main process would
   * have posted notifications and set the badge from (#162).
   */
  readonly alerts: readonly AlertsUpdate[];
  /** Deliver a notification click, the way the main process does when a person answers one. */
  activate: (activation: AlertActivation) => void;
  /** What `connection.read()` would answer right now. */
  readonly connection: ConnectionSnapshot;
  /** How many subscribers are listening — a screen that leaks one is a screen that leaks. */
  readonly subscribers: number;
  /** The preferences the fake is holding, after any writes a test has made. */
  readonly preferences: Preferences;
  /** Deliver an `orrery://` URL to every subscriber, the way `open-url` reaches a window. */
  link: (url: string) => void;
  /** What `workspace.read()` would answer right now. */
  readonly workspace: WorkspaceSnapshot;
  /**
   * Move the main process's own connection for the action gate (#1886) without telling the
   * renderer: what main reads while a pushed connection update is still on its way. `undefined`
   * puts main back on what the renderer is told.
   */
  mainActionsConnection: (
    moved:
      { epoch: number; grant: number | undefined; identity?: { workspaceId: string; instanceId: string } } | undefined,
  ) => void;
}

/** A daemon's refusal, thrown through the binding module the way `DaemonClientError` is. */
class DaemonRefusal extends Error {
  readonly error: ProtocolError;
  constructor(error: ProtocolError) {
    super(error.message);
    this.error = error;
  }
}

const ok = <T>(result: T): BridgeResult<T> => ({ ok: true, result });
const err = (code: string, message: string): BridgeResult<never> => ({ ok: false, error: { code, message } });

/**
 * The daemon's own defaults for the two paging methods. Written out rather than taken from
 * the Zod schemas so that a fake that drifts from the protocol fails the schema test in
 * `fake-bridge.test.ts` instead of quietly agreeing with itself.
 */
const RUNS_LIST_LIMIT = 100;
const RUNS_EVENTS_LIMIT = 200;
const ARTIFACTS_LIST_LIMIT = 200;
const ITEMS_LIST_LIMIT = 200;
const JOURNAL_LIST_LIMIT = 200;

/**
 * A live connection, built out of the same `hello` the fake answers, so the state a screen
 * sees and the handshake it could ask for cannot disagree. `capabilities` is `HELLO`'s,
 * which now includes `runs.control`: the daemon writes as of #160, so a screen test runs
 * against a daemon that takes commands. A test of what a read-only daemon looks like
 * pushes a connection whose capabilities say otherwise (#164).
 *
 * `methods` comes from the same fixture for the same reason: the main process folds
 * `hello.methods` onto the snapshot, and a control that asks "is `config.set` served"
 * (`useMethodPresent`) must be asking about the daemon this fake is.
 */
const LIVE_CONNECTION: ConnectionSnapshot = {
  state: "live",
  authority: 1,
  since: AS_OF,
  orreryVersion: HELLO.orreryVersion,
  capabilities: HELLO.capabilities,
  ...(HELLO.methods === undefined ? {} : { methods: HELLO.methods }),
};

/**
 * The workspace a test gets unless it says otherwise: a writable store the app found for
 * itself, which is what every screen but the file-mode banner is written against.
 */
const DEFAULT_WORKSPACE: WorkspaceSnapshot = { path: "/work/orrery", readOnly: false, source: "default" };

/**
 * One `runs.list` page over rows already filtered and in the daemon's order, the way the
 * daemon pages them (protocol 2.8): after the `cursor`, then from `offset`, with `nextCursor`
 * when more follow. `total` counts the filter, not the page or the cursor: that is what lets a
 * client page without asking again. A test that scripts a large history pages through this.
 */
export function runsPage(
  matches: readonly RunSummaryView[],
  cursor: string | undefined,
  offset: number,
  limit: number,
): RunsListResult {
  const after = cursor === undefined ? matches : matches.filter((r) => isAfterRunsListCursor(r, cursor));
  const runs = after.slice(offset, offset + limit);
  const more = runs.length > 0 && offset + runs.length < after.length;
  return {
    runs,
    total: matches.length,
    ...(more ? { nextCursor: runsListCursor(runs[runs.length - 1]!) } : {}),
    asOf: AS_OF,
  };
}

const defaults: Handlers = {
  hello: () => ok(HELLO),

  "runs.list": (params) => {
    const wanted = params.status;
    const matches = RUNS.filter(
      (r) =>
        (!wanted?.length || wanted.includes(r.status)) &&
        (params.requestId === undefined || r.requestId === params.requestId) &&
        (params.workItemId === undefined || r.workItem?.id === params.workItemId) &&
        (params.parentRunId === undefined || r.parentRunId === params.parentRunId) &&
        (!params.roots || r.parentRunId === undefined) &&
        (params.workflowId === undefined || r.workflowId === params.workflowId) &&
        (params.createdFrom === undefined || Date.parse(r.createdAt) >= Date.parse(params.createdFrom)) &&
        (params.runIds === undefined || params.runIds.includes(r.id)),
    );
    const offset = params.offset ?? 0;
    const limit = params.limit ?? RUNS_LIST_LIMIT;
    return ok(runsPage(matches, params.cursor, offset, limit));
  },

  "runs.get": ({ runId }) => {
    const detail = RUN_DETAILS[runId];
    return detail ? ok(detail) : err("RUN_NOT_FOUND", `no run ${runId}`);
  },

  "runs.events": (params) => {
    if (params.after !== undefined && params.before !== undefined) {
      return err("PROTOCOL_MESSAGE", "give either 'after' or 'before', not both");
    }
    const all = EVENTS[params.runId] ?? [];
    const lastSeq = all.length ? all[all.length - 1]!.seq : 0;
    const typed = params.types?.length ? all.filter((e) => params.types!.includes(e.type)) : all;
    const limit = params.limit ?? RUNS_EVENTS_LIMIT;

    // `before` takes the events *immediately* before the cursor, so it slices from the end.
    const window =
      params.before !== undefined
        ? typed.filter((e) => e.seq < params.before!).slice(-limit)
        : typed.filter((e) => params.after === undefined || e.seq > params.after).slice(0, limit);

    const first = window[0];
    const last = window[window.length - 1];
    const hasMore =
      params.before !== undefined
        ? first !== undefined && typed.some((e) => e.seq < first.seq)
        : last !== undefined && typed.some((e) => e.seq > last.seq);

    return ok({
      events: window,
      ...(last ? { nextCursor: last.seq } : {}),
      ...(first ? { prevCursor: first.seq } : {}),
      hasMore,
      lastSeq,
      asOf: AS_OF,
    });
  },

  "inputs.list": (params) => {
    const inputs = INPUTS.filter(
      (i) =>
        (params.runId === undefined || i.runId === params.runId) &&
        (!params.kind?.length || params.kind.includes(i.kind)),
    );
    // `waiting` is the title bar's one number, and the daemon sends it so nobody recounts.
    return ok({ inputs: [...inputs], waiting: inputs.length, asOf: AS_OF });
  },

  "claims.list": (params) =>
    ok({
      claims: CLAIMS.filter(
        (c) =>
          (params.runId === undefined || c.owner.runId === params.runId) &&
          (params.workItemId === undefined || c.workItemId === params.workItemId),
      ),
      asOf: AS_OF,
    }),

  // No fixture corpus: a test that wants hits scripts them (`search` in `script`).
  search: () => ok({ hits: [], scannedRuns: 0, asOf: AS_OF }),

  "artifacts.list": (params) => {
    const matches = ARTIFACTS.filter(
      (a) =>
        (params.runId === undefined || a.runId === params.runId) &&
        (params.name === undefined || a.view.name === params.name) &&
        (params.kind === undefined || a.view.kind === params.kind) &&
        (params.producedByStepRunId === undefined || a.view.producedByStepRunId === params.producedByStepRunId),
    );
    const offset = params.offset ?? 0;
    const limit = params.limit ?? ARTIFACTS_LIST_LIMIT;
    // Metadata only, never a body, and `total` counts the filter rather than the page —
    // both of which are the daemon's contract (#159) and not conveniences of this fake.
    return ok({
      artifacts: matches.slice(offset, offset + limit).map((a) => a.view),
      total: matches.length,
      asOf: AS_OF,
    });
  },

  "artifacts.get": (params) => {
    // The protocol refines this: an id, or a run and a name — one or the other.
    if ((params.artifactId !== undefined) === (params.runId !== undefined && params.name !== undefined)) {
      return err("PROTOCOL_MESSAGE", "address an artifact by 'artifactId', or by 'runId' and 'name'");
    }
    let found: (typeof ARTIFACTS)[number] | undefined;
    if (params.artifactId !== undefined) {
      found = ARTIFACTS_BY_ID.get(params.artifactId);
    } else {
      const named = ARTIFACTS.filter((a) => a.runId === params.runId && a.view.name === params.name);
      // Absent `version` means the latest of that name in that run — the list is oldest
      // version first, so that is the last of them.
      found =
        params.version === undefined ? named[named.length - 1] : named.find((a) => a.view.version === params.version);
    }
    if (!found) return err("ARTIFACT_NOT_FOUND", "no such artifact");
    return ok({
      artifact: found.view,
      ...(found.text !== undefined ? { text: found.text } : {}),
      ...(found.omitted !== undefined ? { omitted: found.omitted } : {}),
      asOf: AS_OF,
    });
  },

  // The registered workflows only. The two graphs written inline inside `sdlc`'s `parallel`
  // are fetchable by their `parent::node::branch` ids but are not rows: a nested graph is
  // part of its parent's file and has no life of its own in a picker.
  "workflows.list": () => ok({ workflows: [...WORKFLOWS], asOf: AS_OF }),

  "workflows.get": ({ id, version }) => {
    const workflow = WORKFLOW_VIEWS[id];
    if (!workflow) return err("WORKFLOW_NOT_FOUND", `workflow '${id}' not registered`);
    // The daemon's rule, not a convenience of this fake: a version is the one on disk or one a
    // run started on and the store kept (#179), and anything else is refused by name.
    if (version !== undefined && version !== workflow.version) {
      const kept = KEPT_WORKFLOW_VIEWS.find((view) => view.id === id && view.version === version);
      return kept
        ? ok({ workflow: kept, asOf: AS_OF })
        : err("WORKFLOW_VERSION_NOT_FOUND", `workflow '${id}' version ${version} is neither stored nor on disk`);
    }
    return ok({ workflow, asOf: AS_OF });
  },

  // `agents.list` takes no parameters: every configured agent comes back, contacted or not,
  // and the daemon does no filtering for the surface to mirror here.
  "agents.list": () => ok(AGENTS_LIST),

  // Host resources (#492): the shared healthy fixture. Not in `HELLO.capabilities`, so only a
  // test that offers the capability reads it.
  "operator.hostResources": () => ok(hostResourceFixture()),

  // Test connection (#1361): every fixture agent answers the handshake, the way a daemon whose
  // agents all start would. Not in `HELLO.methods`, so only a test that lists it presses it.
  "agents.ping": ({ agentId }) => {
    const agent = AGENTS.find((a) => a.id === agentId);
    if (!agent) return err("AGENT_NOT_FOUND", `no agent '${agentId}'`);
    const { lastError: _gone, ...rest } = agent;
    return ok({
      agent: {
        ...rest,
        state: "ok",
        lastHandshakeAt: AS_OF,
        lastSeenAt: AS_OF,
        roundTripMs: 90,
        consecutiveFailures: 0,
      },
      ok: true,
      roundTripMs: 90,
      asOf: AS_OF,
    });
  },

  /* The three that write. They answer and change nothing: the fixture store is a constant,
     and a fake that quietly removed an answered input would hide the thing a screen test
     is actually about — whether the screen moved on without being told to. A test that
     wants the input gone scripts `inputs.list` to say so, or pushes `input.answered`.

     `permission` is absent unless a test asks for it, exactly as the daemon leaves it
     absent unless `always` was sent, so nothing promises "Orrery will not ask again" by
     default. */
  "inputs.answer": (params) => {
    const input = INPUTS.find((i) => i.id === params.requestId);
    if (!input) return err("INPUT_NOT_FOUND", `no open input ${params.requestId}`);
    return ok({ requestId: params.requestId, runId: input.runId, answer: params.optionId, asOf: AS_OF });
  },

  "runs.cancel": ({ runId }) => {
    const run = RUNS.find((r) => r.id === runId);
    return run ? ok({ run: { ...run, status: "cancelled" }, asOf: AS_OF }) : err("RUN_NOT_FOUND", `no run ${runId}`);
  },

  // Answered once the run has parked again, so the status is a settled one and never
  // `running` — which is what the protocol says and what a screen is written against.
  "runs.resume": ({ runId }) => {
    const run = RUNS.find((r) => r.id === runId);
    return run ? ok({ run: { ...run, status: "succeeded" }, asOf: AS_OF }) : err("RUN_NOT_FOUND", `no run ${runId}`);
  },

  /* Answers as the daemon does: the moment the run exists, with its id and a summary that
     is `running` and has no outcome yet. The id is derived from the workflow so a test can
     assert where the palette navigated without scripting a handler. */
  /* Recovery (#357) is not in the fixture daemon's `hello.methods`, so nothing calls these
     unless a test lists the methods and scripts the answers. */
  "runs.recovery": () => err("NOT_SUPPORTED", "no recovery in the fixture daemon"),
  "runs.reviewEffect": () => err("NOT_SUPPORTED", "no recovery in the fixture daemon"),
  "runs.restoreFiles": () => err("NOT_SUPPORTED", "no recovery in the fixture daemon"),
  /* Live session controls (#1144) are not in the fixture daemon's `hello.methods` either. */
  "runs.liveSession": () => ok({ session: null, asOf: AS_OF }),
  "runs.controlSession": () => err("NOT_SUPPORTED", "no live sessions in the fixture daemon"),
  // Main's journal of unresolved checkpoint attempts: empty unless a test scripts one.
  "recoveryIntents.list": () => ok([]),
  "recoveryIntents.start": () => err("NOT_SUPPORTED", "no recovery in the fixture daemon"),
  "recoveryIntents.finish": () => err("NOT_SUPPORTED", "no recovery in the fixture daemon"),
  "recoveryIntents.dismiss": () => ok({ abandoned: true }),

  "runs.start": ({ workflowId }) => {
    const workflow = WORKFLOWS.find((w) => w.id === workflowId);
    if (!workflow) return err("WORKFLOW_NOT_FOUND", `no workflow ${workflowId}`);
    return ok({
      runId: `run-started-${workflow.id}`,
      run: {
        id: `run-started-${workflow.id}`,
        name: workflow.name,
        workflowId: workflow.id,
        workflowVersion: workflow.version,
        status: "running",
        createdAt: AS_OF,
        startedAt: AS_OF,
      },
      asOf: AS_OF,
    });
  },

  "config.get": () => ok(CONFIG_GET),

  /* `config.set` answers and changes nothing, for the same reason the three above do. What
     it does model is the one refusal a form has to handle: a revision that is not the one
     on the fixture is `CONFIG_STALE`, so a screen test can drive "somebody edited this
     underneath you" without scripting anything. A test that wants the write to land sends
     the fixture's revision; a test that wants it refused sends anything else. */
  "config.set": (params) => {
    const current = params.document === "config" ? CONFIG_GET.config : CONFIG_GET.permissions;
    if (params.expectedRevision !== current.revision)
      return err("CONFIG_STALE", `${current.path} has changed since you read it`);
    const document = params.text === undefined ? current : { ...current, text: params.text };
    return ok({
      document,
      written: params.validateOnly !== true,
      ...(params.validateOnly ? { validation: { errors: [] } } : {}),
      asOf: AS_OF,
    });
  },

  /* The plan reads (#169). Every one names a `planId`, because the daemon has no default
     plan — `plans.list` is how a surface finds one — and every one of these refuses an
     unknown id rather than answering about the only plan there happens to be. */

  "plans.list": () => ok({ plans: [...PLANS], asOf: AS_OF }),

  "plan.get": ({ planId }) =>
    planId === PLAN_ID ? ok({ plan: PLAN, asOf: AS_OF }) : err("PLAN_NOT_FOUND", `no plan ${planId}`),

  "items.list": (params) => {
    if (params.planId !== PLAN_ID) return err("PLAN_NOT_FOUND", `no plan ${params.planId}`);
    const text = params.text?.trim().toLowerCase();
    const matches = PLAN_ITEMS.filter(
      (i) =>
        (!params.status?.length || params.status.includes(i.status as never)) &&
        (!params.classification?.length || params.classification.includes(i.classification)) &&
        (params.requestId === undefined || i.requestId === params.requestId) &&
        (!text || i.slug.toLowerCase().includes(text) || i.title.toLowerCase().includes(text)),
    );
    const offset = params.offset ?? 0;
    const limit = params.limit ?? ITEMS_LIST_LIMIT;
    // In schedule order, and `total` counts the filter rather than the page — both of which
    // are the daemon's contract and not conveniences of this fake.
    return ok({ items: matches.slice(offset, offset + limit), total: matches.length, asOf: AS_OF });
  },

  "schedule.get": ({ planId }) =>
    planId === PLAN_ID ? ok({ schedule: SCHEDULE, asOf: AS_OF }) : err("PLAN_NOT_FOUND", `no plan ${planId}`),

  "schedule.explain": ({ planId, workItemId }) => {
    if (planId !== PLAN_ID) return err("PLAN_NOT_FOUND", `no plan ${planId}`);
    // The daemon takes an id or a slug, so the fake does too.
    const slug = PLAN_ITEMS.find((i) => i.id === workItemId || i.slug === workItemId)?.slug;
    const lines = slug === undefined ? undefined : EXPLANATIONS[slug];
    return lines ? ok({ lines: [...lines], asOf: AS_OF }) : err("PLAN_INVALID", `no work item ${workItemId}`);
  },

  "dependencies.list": (params) => {
    if (params.planId !== PLAN_ID) return err("PLAN_NOT_FOUND", `no plan ${params.planId}`);
    const from = PLAN_ITEMS.find((i) => i.id === params.workItemId || i.slug === params.workItemId)?.id;
    return ok({
      dependencies: DEPENDENCIES.filter(
        (d) =>
          (params.workItemId === undefined || d.from === from) &&
          (!params.status?.length || params.status.includes(d.status)),
      ),
      asOf: AS_OF,
    });
  },

  "risks.list": (params) => {
    if (params.planId !== PLAN_ID) return err("PLAN_NOT_FOUND", `no plan ${params.planId}`);
    const affecting = PLAN_ITEMS.find((i) => i.id === params.workItemId || i.slug === params.workItemId)?.id;
    return ok({
      risks: RISKS.filter(
        (r) =>
          (!params.status?.length || params.status.includes(r.status)) &&
          (params.workItemId === undefined || r.affects.some((a) => a.id === affecting)),
      ),
      matrix: PLAN.riskMatrix,
      appetite: PLAN.policy.riskAppetite,
      asOf: AS_OF,
    });
  },

  "decisions.list": (params) =>
    params.planId === PLAN_ID
      ? ok({
          decisions: DECISIONS.filter((d) => !params.status?.length || params.status.includes(d.status)),
          asOf: AS_OF,
        })
      : err("PLAN_NOT_FOUND", `no plan ${params.planId}`),

  "journal.list": (params) => {
    if (params.planId !== PLAN_ID) return err("PLAN_NOT_FOUND", `no plan ${params.planId}`);
    if (params.after !== undefined && params.before !== undefined)
      return err("PROTOCOL_MESSAGE", "give either 'after' or 'before', not both");
    const typed = params.types?.length ? JOURNAL.filter((e) => params.types!.includes(e.type)) : JOURNAL;
    const limit = params.limit ?? JOURNAL_LIST_LIMIT;
    // `before` takes the entries *immediately* before the cursor, so it slices from the end.
    const window =
      params.before !== undefined
        ? typed.filter((e) => e.seq < params.before!).slice(-limit)
        : typed.filter((e) => params.after === undefined || e.seq > params.after).slice(0, limit);
    const first = window[0];
    const last = window[window.length - 1];
    return ok({
      entries: window,
      ...(last ? { nextCursor: last.seq } : {}),
      ...(first ? { prevCursor: first.seq } : {}),
      hasMore:
        params.before !== undefined
          ? first !== undefined && typed.some((e) => e.seq < first.seq)
          : last !== undefined && typed.some((e) => e.seq > last.seq),
      lastSeq: JOURNAL[JOURNAL.length - 1]!.seq,
      asOf: AS_OF,
    });
  },

  /* The plan writes. Like the run controls above, they answer and change nothing: the
     fixture is a constant, and a fake that quietly re-bucketed an item would hide the thing
     a screen test is actually about — whether the screen repainted because it was told to. */

  "dependencies.waive": ({ dependencyId, rationale }) => {
    const dependency = DEPENDENCIES.find((d) => d.id === dependencyId);
    if (!dependency) return err("PLAN_INVALID", `no dependency ${dependencyId}`);
    return ok({
      dependency: {
        ...dependency,
        status: "waived",
        evaluation: { state: "waived", detail: rationale ? `waived: ${rationale}` : "waived" },
        ...(rationale ? { resolution: rationale } : {}),
        resolvedAt: AS_OF,
      },
      asOf: AS_OF,
    });
  },

  "decisions.decide": ({ key, option, rationale }) => {
    const decision = DECISIONS.find((d) => d.key === key || d.id === key);
    if (!decision) return err("PLAN_INVALID", `no decision ${key}`);
    const options = decision.options.map((o) => o.key);
    if (!options.includes(option))
      return err("PLAN_INVALID", `'${option}' is not an option of decision '${decision.key}': ${options.join(", ")}`);
    // Deciding stores the matrix's result, so it is no longer a preview (#173).
    const { resultIsPreview: _preview, ...stored } = decision;
    return ok({
      decision: {
        ...stored,
        status: "decided",
        chosen: option,
        decidedBy: "human",
        decidedAt: AS_OF,
        ...(rationale ? { rationale } : {}),
      },
      choice: option,
      asOf: AS_OF,
    });
  },

  "decisions.reopen": ({ key }) => {
    const decision = DECISIONS.find((d) => d.key === key || d.id === key);
    if (!decision) return err("PLAN_INVALID", `no decision ${key}`);
    return ok({
      decision: { ...decision, status: "open" },
      // What reopening costs: the dependencies it had satisfied are open again, so the items
      // they gate stop being dispatchable.
      reopenedDependencyIds: DEPENDENCIES.filter(
        (d) => d.target.kind === "decision" && d.target.decisionId === decision.id,
      ).map((d) => d.id),
      asOf: AS_OF,
    });
  },

  "risks.update": ({ key, status }) => {
    const risk = RISKS.find((r) => r.key === key || r.id === key);
    if (!risk) return err("PLAN_INVALID", `no risk ${key}`);
    const open = ["open", "mitigating", "realized"].includes(status);
    return ok({
      risk: { ...risk, status, open, ...(open ? {} : { closedAt: AS_OF }) },
      asOf: AS_OF,
    });
  },

  // Refused while the owner could still resume unless `force`, exactly as the daemon does —
  // so a confirmation that trusted `owner.releasable` and a call that did not would disagree
  // here rather than in front of a person.
  "claims.release": ({ workItemId, force }) => {
    const claim = CLAIMS.find((c) => c.workItemId === workItemId);
    if (!claim) return err("CLAIM_NOT_FOUND", `work item ${workItemId} is not claimed`);
    if (!claim.owner.releasable && !force)
      return err(
        "RUN_STATE",
        `work item ${workItemId} is claimed by run ${claim.owner.runId}, which is ${claim.owner.status}, not finished: resume or cancel that run, or release with force`,
      );
    const item = PLAN_ITEMS.find((i) => i.id === workItemId || i.slug === claim.workItem?.slug);
    return ok({
      claim,
      ...(item?.status === "in-progress"
        ? {
            note: `${workItemId} is still in-progress${item.runId ? ` (run ${item.runId})` : ""}; the plan scheduler treats it as running until that status changes`,
          }
        : {}),
      asOf: AS_OF,
    });
  },

  // Project memory (#1403, incubating): an empty digest and no notes to answer. Not in
  // `HELLO.methods`, so Attention shows no memory section unless a test lists the methods.
  "memory.digest": () => ok({ since: AS_OF, until: AS_OF, admitted: [], waiting: [], asOf: AS_OF }),
  "memory.list": () => ok({ entries: [], asOf: AS_OF }),
  "memory.history": ({ id }) => ok({ id, moves: [], earlier: 0, asOf: AS_OF }),
  "memory.add": () => err("MEMORY_INVALID", "this fake keeps no memory"),
  "memory.supersede": ({ id }) => err("MEMORY_INVALID", `no memory entry ${id}`),
  "memory.unpin": ({ id }) => err("MEMORY_INVALID", `no memory entry ${id}`),
  "memory.forget": ({ id }) => err("MEMORY_INVALID", `no memory entry ${id}`),
  "memory.accept": ({ id }) => err("MEMORY_INVALID", `no memory entry ${id}`),
  "memory.reject": ({ id }) => err("MEMORY_INVALID", `no memory entry ${id}`),
  "memory.undo": ({ id }) => err("MEMORY_INVALID", `no memory entry ${id}`),
  "memory.pin": ({ id }) => err("MEMORY_INVALID", `no memory entry ${id}`),
  "memory.declinePin": ({ id }) => err("MEMORY_INVALID", `no memory entry ${id}`),
  // Peer collaboration (#377, experimental): nobody collaborates. Not in `HELLO.methods`, so no
  // Messages tab or step strip shows unless a test lists the methods.
  "peers.participants.list": () => ok({ participants: [], observedAt: AS_OF }),
  "peers.messages.list": () => ok({ messages: [] }),
  "peers.messages.get": () => err("PEER_NOT_FOUND", "no such peer or message"),
  "peers.messages.cancel": () => err("PEER_NOT_FOUND", "no such peer or message"),

  // The coordinator (#1883, incubating): no threads. Not in `HELLO.methods`, so the panel says it
  // is not available here unless a test lists the methods and scripts the answers.
  "coordinator.threads.list": () => ok({ threads: [], total: 0, asOf: AS_OF }),
  "coordinator.threads.get": ({ threadId }) => ({
    ok: false,
    error: {
      code: "COORDINATOR_INVALID",
      message: `no coordinator thread ${threadId}`,
      details: { threadId, reason: "not-found" },
    },
  }),
  "coordinator.threads.open": () => err("NOT_SUPPORTED", "no coordinator in the fixture daemon"),
  "coordinator.threads.close": ({ threadId }) => err("COORDINATOR_INVALID", `no coordinator thread ${threadId}`),
  "coordinator.send": ({ threadId }) => err("COORDINATOR_INVALID", `no coordinator thread ${threadId}`),
  "coordinator.cancelTurn": ({ threadId }) => err("COORDINATOR_INVALID", `no coordinator thread ${threadId}`),
  // A watch's cancel (#1895, 2.91): not in `HELLO.methods`, so no thread offers it.
  "coordinator.watches.cancel": ({ threadId }) => err("COORDINATOR_INVALID", `no coordinator thread ${threadId}`),
  // A mandate's end (#2348, 2.88): likewise.
  "coordinator.mandates.revoke": ({ threadId }) => err("COORDINATOR_INVALID", `no coordinator thread ${threadId}`),
  // The action gate (#1886): nothing proposed. Not in `HELLO.methods` either.
  "coordinator.actions.list": () => ok({ actions: [], total: 0, asOf: AS_OF }),
  "coordinator.actions.decide": ({ threadId }) => err("COORDINATOR_INVALID", `no coordinator thread ${threadId}`),
  // Linked daemons (#1901): none. Not in `HELLO.methods`, so no thread header lists them.
  "coordinator.daemons.list": () => ok({ daemons: [], asOf: AS_OF }),
  // Feedback triggers (#1852, experimental): nothing enrolled. Not in `HELLO.methods`, so the
  // Runs surface shows no Triggers view unless a test lists the methods.
  "triggers.list": () => ok({ triggers: [], asOf: AS_OF }),
  "triggers.get": ({ bindingId }) => err("TRIGGER_NOT_FOUND", `no feedback trigger ${bindingId}`),
  "triggers.setEnabled": ({ bindingId }) => err("TRIGGER_NOT_FOUND", `no feedback trigger ${bindingId}`),
  "triggers.settleEffect": ({ bindingId }) => err("TRIGGER_NOT_FOUND", `no feedback trigger ${bindingId}`),
  "intake.list": () => ok({ events: [], asOf: AS_OF }),
  "intake.get": ({ eventId }) => err("TRIGGER_NOT_FOUND", `no feedback event ${eventId}`),

  // Agent-designed views (#1971, incubating): a person with no views yet. Not in
  // `HELLO.methods`, so there is no Views surface unless a test lists the methods;
  // `fixtures-views.ts` scripts a store of views over these.
  "ui.views.list": () =>
    ok({ views: [], quotas: { views: 100, drafts: 20, revisions: 50, draftDays: 14 }, asOf: AS_OF }),
  "ui.views.get": ({ viewId }) => noView(viewId),
  "ui.views.activate": ({ viewId }) => noView(viewId),
  "ui.views.pin": ({ viewId }) => noView(viewId),
  "ui.views.unpin": ({ viewId }) => noView(viewId),
  "ui.views.rename": ({ viewId }) => noView(viewId),
  "ui.views.delete": ({ viewId }) => noView(viewId),
  "ui.feedback.list": ({ viewId }) => noView(viewId),
  "ui.feedback.add": ({ viewId }) => noView(viewId),
  "ui.feedback.resolve": ({ viewId }) => noView(viewId),
  "ui.data.query": ({ viewId }) => noView(viewId),

  // Evals (#2475, incubating): no suites and no experiments. Not in `HELLO.methods`, so there is no
  // Evals surface unless a test lists the methods; `fixtures-evals.ts` scripts a store over these.
  "evals.suites.list": () => ok({ suites: [] }),
  "evals.experiments.list": () => ok({ experiments: [], unreadable: [] }),
  "evals.experiments.get": ({ experimentId }) => noExperiment(experimentId),
  "evals.trials.list": ({ experimentId }) => noExperiment(experimentId),
  "evals.plan": ({ suiteId }) => err("EVAL_INVALID", `there is no suite "${suiteId}" in evals/`),
  "evals.start": ({ suiteId }) => err("EVAL_INVALID", `there is no suite "${suiteId}" in evals/`),
  "evals.cancel": ({ experimentId }) => noExperiment(experimentId),
  "evals.suites.get": ({ file }) => err("EVAL_INVALID", `there is no suite file ${file} in evals/`),
  "evals.suites.choices": () => ok({ workflows: [], templates: [], packs: [], agents: [], roles: [] }),
  "evals.suites.check": () => ok({ savable: true, problems: [], warnings: [], omittedProblems: 0, workflows: [] }),
  "evals.suites.save": ({ file }) => err("EVAL_INVALID", `${file} was not saved`),
  "evals.cases.fromRun": () => err("RUN_NOT_FOUND", "run not found"),

  // Hooks (#1946, experimental flag `hooks`): none declared. Not in `HELLO.methods`, so Settings shows no
  // hooks section unless a test lists the methods.
  "hooks.list": () => ok({ hooks: [], asOf: AS_OF }),
  "hooks.trust": () => err("PROTOCOL_METHOD", "hooks.trust is not offered"),
  "hooks.revoke": () => err("PROTOCOL_METHOD", "hooks.revoke is not offered"),
  "hooks.deliveries.retry": () => err("PROTOCOL_METHOD", "hooks.deliveries.retry is not offered"),
};

/** What every view method answers for a view that is not the caller's, or not there at all. */
function noExperiment(experimentId: string): BridgeResult<never> {
  return {
    ok: false,
    error: { code: "EXPERIMENT_INVALID", message: `no experiment ${experimentId}`, details: { reason: "missing" } },
  };
}
function noView(viewId: string): BridgeResult<never> {
  return {
    ok: false,
    error: { code: "UI_VIEW_INVALID", message: `no view ${viewId}`, details: { reason: "missing" } },
  };
}

/**
 * The connection binding the fake's agent-ui reads answer with while nothing has moved: no
 * daemon target on the bridge (epoch 0, no identity) and the first grant, as the main process
 * makes it (`ui-connection-binding.ts`). A test that installs a target has that target's.
 */
export const FAKE_UI_BINDING = uiConnectionBinding(0, 1)!;

/** The connection binding the fake's `triggers.list` answers with, as the main process would. */
export const FAKE_TRIGGERS_BINDING = "fake-connection";
const STALE_TRIGGERS = {
  ok: false as const,
  error: { code: "CONNECTION_STALE", message: "The connection changed since this was shown." },
};

/** A fake `window.orrery`. Nothing is installed until `install()` is called. */
export function fakeBridge(options: FakeBridgeOptions = {}): FakeBridge {
  const handlers: Handlers = { ...defaults };
  const calls: BridgeCall[] = [];
  const listeners = new Set<(notification: NotificationMessage) => void>();
  const held = new Map<MethodName, Promise<void>>();
  const connections = new Set<(snapshot: ConnectionSnapshot) => void>();
  const links = new Set<(url: string) => void>();
  const workspaces = new Set<(snapshot: WorkspaceSnapshot) => void>();
  const activations = new Set<(activation: AlertActivation) => void>();
  const alerts: AlertsUpdate[] = [];
  let preferences = options.preferences ?? DEFAULT_PREFERENCES;
  let connection = options.connection ?? LIVE_CONNECTION;
  let workspace = options.workspace ?? DEFAULT_WORKSPACE;
  /* Taken once, like the real bridge: a deep link is delivered to one reader, so a window
     that reads it and then reloads must not find it waiting a second time. */
  let pendingLink = options.deepLink;

  /** The main process's half of a workspace switch: set it, then push it. */
  const setWorkspace = (next: WorkspaceSnapshot): BridgeResult<WorkspaceSnapshot> => {
    workspace = next;
    for (const listener of [...workspaces]) listener(next);
    return ok(next);
  };

  /** Record the call, wait out any hold, then answer. One place, so `calls` can never miss one. */
  async function call<K extends MethodName>(method: K, params: Parameters<Handlers[K]>[0]): Promise<unknown> {
    calls.push({ method, params });
    await held.get(method);
    return (handlers[method] as (p: unknown) => Answer<unknown>)(params);
  }

  /**
   * The connection of the moment, as the main process reads it for the action gate (#1886): the
   * target's epoch and identity, and the grant: an absent `authority` is no grant, as it is there.
   * Read from what the renderer is told, unless a test has moved main ahead of it.
   */
  let mainMoved:
    { epoch: number; grant: number | undefined; identity?: { workspaceId: string; instanceId: string } } | undefined;
  const actionsBinding: BindingSource = {
    epoch: () => (mainMoved ? mainMoved.epoch : (bridge.daemonConnection?.read().epoch ?? 0)),
    grant: () => (mainMoved ? mainMoved.grant : connection.authority),
    identity: () => (mainMoved ? mainMoved.identity : (bridge.daemonConnection?.read().identity ?? undefined)),
  };
  /** The daemon behind the binding: the handlers, a refusal thrown the way `DaemonClient` throws one. */
  const daemonActions = (): ActionsClient => {
    const through = async <T>(answer: Promise<unknown>): Promise<T> => {
      const result = (await answer) as BridgeResult<T>;
      if (!result.ok) throw new DaemonRefusal(result.error);
      return result.result;
    };
    return {
      coordinatorActionsList: (params) => through(call("coordinator.actions.list", params)),
      coordinatorActionsDecide: (params) => through(call("coordinator.actions.decide", params)),
    };
  };
  /** `handle`'s answer: a refusal, the daemon's or the binding's, is an answer, never a rejection. */
  const bound = async <T>(run: () => Promise<T>): Promise<BridgeResult<T>> => {
    try {
      return ok(await run());
    } catch (e) {
      if (e instanceof DaemonRefusal || e instanceof BindingRefusal) return { ok: false, error: e.error };
      throw e;
    }
  };
  /** `handle`'s check of a call that names its connection, the real module (`main/expected-connection.ts`). */
  const onExpected = async <T>(
    expected: string | undefined,
    run: () => Promise<BridgeResult<T>>,
  ): Promise<BridgeResult<T>> => {
    try {
      assertExpectedConnection(() => {
        const identity = actionsBinding.identity();
        return { epoch: actionsBinding.epoch(), authority: actionsBinding.grant(), ...(identity ? { identity } : {}) };
      }, expected);
    } catch (e) {
      if (e instanceof DaemonClientError) return { ok: false, error: e.error };
      throw e;
    }
    return run();
  };
  /* The main process's half of the agent-ui fence, the real module (`main/ui-binding.ts`): a read
     names the connection its screen is drawn for and is refused, before any handler runs, unless
     main is on that one; it answers with the binding it ran under and is refused when that moved
     meanwhile; an act is refused, before any handler runs, unless it carries the current one.
     Main's connection is what the window is told (the target on the bridge and the snapshot's
     grant) unless a test has moved main ahead of it (`rebind`). */
  let uiMoved: Partial<UiConnectionFacts> | undefined;
  /** A daemon's answer as `DaemonClient` gives it: the result, or the refusal thrown. */
  const answered = async <T>(answer: Answer<unknown> | Promise<unknown>): Promise<T> => {
    const result = (await answer) as BridgeResult<T>;
    if (!result.ok) throw new DaemonClientError(result.error);
    return result.result;
  };
  /** A read reaches its handler through `call`: recorded only once main has let it through. */
  const daemonRead =
    <K extends MethodName>(method: K) =>
    (params?: unknown): Promise<never> =>
      answered(call(method, (params ?? {}) as Parameters<Handlers[K]>[0]));
  /** An act was recorded as the screen sent it (`uiAct`); the handler never sees the binding. */
  const daemonAct =
    <K extends MethodName>(method: K) =>
    async (params: unknown): Promise<never> => {
      await held.get(method);
      return answered((handlers[method] as (p: unknown) => Answer<unknown>)(params));
    };
  const uiClient = {
    uiDataQuery: daemonRead("ui.data.query"),
    uiViewsList: daemonRead("ui.views.list"),
    uiViewsGet: daemonRead("ui.views.get"),
    uiViewsActivate: daemonAct("ui.views.activate"),
    uiViewsPin: daemonAct("ui.views.pin"),
    uiViewsUnpin: daemonAct("ui.views.unpin"),
    uiViewsRename: daemonAct("ui.views.rename"),
    uiViewsDelete: daemonAct("ui.views.delete"),
    uiFeedbackList: daemonRead("ui.feedback.list"),
    uiFeedbackAdd: daemonAct("ui.feedback.add"),
    uiFeedbackResolve: daemonAct("ui.feedback.resolve"),
    coordinatorSend: daemonAct("coordinator.send"),
  } as unknown as UiClient;
  const memoryClient = {
    memoryDigest: daemonRead("memory.digest"),
    memoryList: daemonRead("memory.list"),
    memoryHistory: daemonRead("memory.history"),
    memoryAccept: daemonAct("memory.accept"),
    memoryReject: daemonAct("memory.reject"),
    memoryUndo: daemonAct("memory.undo"),
    memoryPin: daemonAct("memory.pin"),
    memoryDeclinePin: daemonAct("memory.declinePin"),
    memoryAdd: daemonAct("memory.add"),
    memorySupersede: daemonAct("memory.supersede"),
    memoryUnpin: daemonAct("memory.unpin"),
    memoryForget: daemonAct("memory.forget"),
  } as unknown as MemoryClient;
  const boundToConnection = {
    connection: () => {
      const target = bridge.daemonConnection?.read();
      return {
        epoch: target?.epoch ?? 0,
        authority: connection.authority,
        ...(target?.identity ? { identity: target.identity } : {}),
        ...uiMoved,
      };
    },
  };
  const uiBound = uiBindingHandlers({ ...boundToConnection, client: () => uiClient });
  const evalsBound = evalsBindingHandlers({
    ...boundToConnection,
    client: () => ({
      evalsSuitesList: daemonRead("evals.suites.list"),
      evalsExperimentsList: daemonRead("evals.experiments.list"),
      evalsExperimentsGet: daemonRead("evals.experiments.get"),
      evalsTrialsList: daemonRead("evals.trials.list"),
      evalsPlan: daemonRead("evals.plan"),
      evalsStart: daemonAct("evals.start"),
      evalsCancel: daemonAct("evals.cancel"),
      evalsSuitesGet: daemonRead("evals.suites.get"),
      evalsSuitesChoices: daemonRead("evals.suites.choices"),
      evalsSuitesCheck: daemonRead("evals.suites.check"),
      evalsCasesFromRun: daemonRead("evals.cases.fromRun"),
      evalsSuitesSave: daemonAct("evals.suites.save"),
    }),
  });
  /* Project memory behind the same fence, the real module too (`main/memory-binding.ts`). */
  const memoryBound = memoryBindingHandlers({ ...boundToConnection, client: () => memoryClient });
  /** `handle`'s answer in `main/index.ts`: a refusal, the daemon's or the binding's, is an answer. */
  const uiAnswer = async <T>(run: () => Promise<T>): Promise<BridgeResult<T>> => {
    try {
      return ok(await run());
    } catch (e) {
      if (e instanceof DaemonClientError) return { ok: false, error: e.error };
      throw e;
    }
  };
  /** `calls` records the act as the screen sent it, binding and all. */
  const uiAct = <P, T>(method: MethodName, params: P, run: (params: P) => Promise<T>): Promise<BridgeResult<T>> => {
    calls.push({ method, params });
    return uiAnswer(() => run(params));
  };

  const bridge: FakeOrreryBridge = {
    platform: options.platform ?? "darwin",
    updates: {
      read: () => ({ phase: "unavailable", current: "0.0.0" }),
      act: () => Promise.resolve({ ok: true, result: { phase: "unavailable", current: "0.0.0" } }),
      subscribe: () => () => undefined,
      prepare: () => () => undefined,
    },
    hello: () => call("hello", undefined) as Promise<BridgeResult<HelloResult>>,
    workspace: {
      read: () => workspace,
      subscribe: (listener) => {
        workspaces.add(listener);
        return () => workspaces.delete(listener);
      },
      // The real thing starts a read-only daemon over the chosen store; here it is the
      // observable half of that — the snapshot the banner and the status bar read.
      open: (params = {}) =>
        Promise.resolve(setWorkspace({ path: params.path ?? workspace.path, readOnly: true, source: "chosen" })),
      connectLive: () => Promise.resolve(setWorkspace(DEFAULT_WORKSPACE)),
    },
    deepLink: {
      take: () => {
        const url = pendingLink;
        pendingLink = undefined;
        return url;
      },
      subscribe: (listener) => {
        links.add(listener);
        return () => links.delete(listener);
      },
    },
    preferences: {
      read: () => preferences,
      write: (patch) => {
        preferences = mergePreferences(preferences, patch);
        return Promise.resolve(ok(preferences));
      },
    },
    runs: {
      list: (params = {}) => call("runs.list", params) as Promise<BridgeResult<RunsListResult>>,
      get: (params) => call("runs.get", params) as Promise<BridgeResult<RunsGetResult>>,
      events: (params) => call("runs.events", params) as Promise<BridgeResult<RunsEventsResult>>,
      cancel: (params) => call("runs.cancel", params) as Promise<BridgeResult<RunsCancelResult>>,
      resume: (params) => call("runs.resume", params) as Promise<BridgeResult<RunsResumeResult>>,
      start: (params) => call("runs.start", params) as Promise<BridgeResult<RunsStartResult>>,
      recovery: (params) =>
        call("runs.recovery", params) as Promise<BridgeResult<import("@orrery/protocol").RunsRecoveryResult>>,
      reviewEffect: (params) =>
        call("runs.reviewEffect", params) as Promise<BridgeResult<import("@orrery/protocol").RunsReviewEffectResult>>,
      restoreFiles: (params) =>
        call("runs.restoreFiles", params) as Promise<BridgeResult<import("@orrery/protocol").RunsRestoreFilesResult>>,
      liveSession: (params) =>
        call("runs.liveSession", params) as Promise<BridgeResult<import("@orrery/protocol").RunsLiveSessionResult>>,
      controlSession: (params) =>
        call("runs.controlSession", params) as Promise<
          BridgeResult<import("@orrery/protocol").RunsControlSessionResult>
        >,
    },
    recoveryIntents: {
      list: (params) => call("recoveryIntents.list", params) as Promise<BridgeResult<RecoveryIntentView[]>>,
      start: (params) => call("recoveryIntents.start", params) as Promise<BridgeResult<RecoveryIntentOutcome>>,
      finish: (params) => call("recoveryIntents.finish", params) as Promise<BridgeResult<RecoveryIntentOutcome>>,
      dismiss: (params) => call("recoveryIntents.dismiss", params) as Promise<BridgeResult<{ abandoned: boolean }>>,
    },
    inputs: {
      list: (params = {}) => call("inputs.list", params) as Promise<BridgeResult<InputsListResult>>,
      answer: (params) => call("inputs.answer", params) as Promise<BridgeResult<InputsAnswerResult>>,
    },
    hooks: {
      list: async (params = {}) => {
        const answer = (await call("hooks.list", params)) as BridgeResult<
          import("@orrery/protocol").HooksListResult & { binding?: string }
        >;
        return answer.ok ? { ok: true, result: { binding: FAKE_HOOKS_BINDING, ...answer.result } } : answer;
      },
      trust: (params) =>
        call("hooks.trust", params) as Promise<BridgeResult<import("@orrery/protocol").HooksTrustResult>>,
      revoke: (params) =>
        call("hooks.revoke", params) as Promise<BridgeResult<import("@orrery/protocol").HooksRevokeResult>>,
      retryDelivery: (params) =>
        call("hooks.deliveries.retry", params) as Promise<
          BridgeResult<import("@orrery/protocol").HooksDeliveriesRetryResult>
        >,
    },
    memory: {
      digest: (params) => uiAnswer(() => memoryBound.digest(params)),
      accept: (params) => uiAct("memory.accept", params, memoryBound.accept),
      reject: (params) => uiAct("memory.reject", params, memoryBound.reject),
      undo: (params) => uiAct("memory.undo", params, memoryBound.undo),
      pin: (params) => uiAct("memory.pin", params, memoryBound.pin),
      declinePin: (params) => uiAct("memory.declinePin", params, memoryBound.declinePin),
      list: (params) => uiAnswer(() => memoryBound.list(params)),
      history: (params) => uiAnswer(() => memoryBound.history(params)),
      add: (params) => uiAct("memory.add", params, memoryBound.add),
      supersede: (params) => uiAct("memory.supersede", params, memoryBound.supersede),
      unpin: (params) => uiAct("memory.unpin", params, memoryBound.unpin),
      forget: (params) => uiAct("memory.forget", params, memoryBound.forget),
    },
    peers: {
      participants: (params) =>
        call("peers.participants.list", params) as Promise<
          BridgeResult<import("@orrery/protocol").PeersParticipantsListResult>
        >,
      messages: (params) =>
        call("peers.messages.list", params) as Promise<
          BridgeResult<import("@orrery/protocol").PeersMessagesListResult>
        >,
      message: (params) =>
        call("peers.messages.get", params) as Promise<BridgeResult<import("@orrery/protocol").PeersMessagesGetResult>>,
      cancel: (params) =>
        call("peers.messages.cancel", params) as Promise<
          BridgeResult<import("@orrery/protocol").PeersMessagesCancelResult>
        >,
    },
    coordinator: {
      list: (params = {}) =>
        call("coordinator.threads.list", params) as Promise<
          BridgeResult<import("@orrery/protocol").CoordinatorThreadsListResult>
        >,
      get: (params) =>
        call("coordinator.threads.get", params) as Promise<
          BridgeResult<import("@orrery/protocol").CoordinatorThreadResult>
        >,
      open: (params = {}) =>
        call("coordinator.threads.open", params) as Promise<
          BridgeResult<import("@orrery/protocol").CoordinatorThreadResult>
        >,
      close: (params) =>
        call("coordinator.threads.close", params) as Promise<
          BridgeResult<import("@orrery/protocol").CoordinatorThreadResult>
        >,
      send: (params) =>
        call("coordinator.send", params) as Promise<BridgeResult<import("@orrery/protocol").CoordinatorSendResult>>,
      cancelTurn: (params) =>
        call("coordinator.cancelTurn", params) as Promise<
          BridgeResult<import("@orrery/protocol").CoordinatorCancelTurnResult>
        >,
      watchesCancel: (params) =>
        call("coordinator.watches.cancel", params) as Promise<
          BridgeResult<import("@orrery/protocol").CoordinatorWatchesCancelResult>
        >,
      mandatesRevoke: (params) =>
        call("coordinator.mandates.revoke", params) as Promise<
          BridgeResult<import("@orrery/protocol").CoordinatorMandatesRevokeResult>
        >,
      // The main process's half (#1886): the real binding module, so a list carries the binding it
      // was read under and a decision on a moved target or grant never reaches a handler.
      actionsList: (params = {}) => bound(() => listBound(actionsBinding, daemonActions, params)),
      actionsDecide: (params) => bound(() => decideBound(actionsBinding, daemonActions, params)),
      daemons: () =>
        call("coordinator.daemons.list", {}) as Promise<
          BridgeResult<import("@orrery/protocol").CoordinatorDaemonsListResult>
        >,
    },
    triggers: {
      // Answered with the connection binding the main process adds (`main/triggers-binding.ts`).
      list: (params = {}) =>
        (call("triggers.list", params) as Promise<BridgeResult<TriggersListResult>>).then((result) =>
          result.ok ? { ok: true as const, result: { ...result.result, binding: FAKE_TRIGGERS_BINDING } } : result,
        ),
      // As the main process does (`main/triggers-binding.ts`): a detail read needs the list's binding,
      // which the daemon never sees.
      get: ({ binding, ...params }) =>
        binding === FAKE_TRIGGERS_BINDING
          ? (call("triggers.get", params) as Promise<BridgeResult<TriggersGetResult>>)
          : Promise.resolve(STALE_TRIGGERS),
      setEnabled: (params) => call("triggers.setEnabled", params) as Promise<BridgeResult<TriggersSetEnabledResult>>,
      settleEffect: ({ binding, ...params }) =>
        binding === FAKE_TRIGGERS_BINDING
          ? (call("triggers.settleEffect", params) as Promise<BridgeResult<TriggersSettleEffectResult>>)
          : Promise.resolve(STALE_TRIGGERS),
      intakeList: ({ binding, ...params }) =>
        binding === FAKE_TRIGGERS_BINDING
          ? (call("intake.list", params) as Promise<BridgeResult<IntakeListResult>>)
          : Promise.resolve(STALE_TRIGGERS),
      intakeGet: ({ binding, ...params }) =>
        binding === FAKE_TRIGGERS_BINDING
          ? (call("intake.get", params) as Promise<BridgeResult<IntakeGetResult>>)
          : Promise.resolve(STALE_TRIGGERS),
    },
    ui: {
      data: {
        query: (params) => uiAnswer(() => uiBound.dataQuery(params)),
      },
      views: {
        list: (params) => uiAnswer(() => uiBound.viewsList(params)),
        get: (params) => uiAnswer(() => uiBound.viewsGet(params)),
        activate: (params) => uiAct("ui.views.activate", params, uiBound.viewsActivate),
        pin: (params) => uiAct("ui.views.pin", params, uiBound.viewsPin),
        unpin: (params) => uiAct("ui.views.unpin", params, uiBound.viewsUnpin),
        rename: (params) => uiAct("ui.views.rename", params, uiBound.viewsRename),
        delete: (params) => uiAct("ui.views.delete", params, uiBound.viewsDelete),
      },
      feedback: {
        list: (params) => uiAnswer(() => uiBound.feedbackList(params)),
        add: (params) => uiAct("ui.feedback.add", params, uiBound.feedbackAdd),
        resolve: (params) => uiAct("ui.feedback.resolve", params, uiBound.feedbackResolve),
      },
      /* Ask the coordinator to revise (#1974): recorded as `coordinator.send`, binding and all. */
      coordinator: {
        send: (params) => uiAct("coordinator.send", params, uiBound.coordinatorSend),
      },
    },
    evals: {
      suites: (params) => uiAnswer(() => evalsBound.suites(params)),
      experiments: (params) => uiAnswer(() => evalsBound.experiments(params)),
      experiment: (params) => uiAnswer(() => evalsBound.experiment(params)),
      trials: (params) => uiAnswer(() => evalsBound.trials(params)),
      plan: (params) => uiAnswer(() => evalsBound.plan(params)),
      start: (params) => uiAct("evals.start", params, evalsBound.start),
      cancel: (params) => uiAct("evals.cancel", params, evalsBound.cancel),
      suite: (params) => uiAnswer(() => evalsBound.suite(params)),
      choices: (params) => uiAnswer(() => evalsBound.choices(params)),
      check: (params) => uiAnswer(() => evalsBound.check(params)),
      caseFromRun: (params) => uiAnswer(() => evalsBound.caseFromRun(params)),
      save: (params) => uiAct("evals.suites.save", params, evalsBound.save),
    },
    claims: {
      list: (params = {}) => call("claims.list", params) as Promise<BridgeResult<ClaimsListResult>>,
      release: (params) => call("claims.release", params) as Promise<BridgeResult<ClaimsReleaseResult>>,
    },
    plan: {
      list: (params = {}) => call("plans.list", params) as Promise<BridgeResult<PlansListResult>>,
      get: (params) => call("plan.get", params) as Promise<BridgeResult<PlanGetResult>>,
      items: (params) => call("items.list", params) as Promise<BridgeResult<ItemsListResult>>,
      schedule: (params) => call("schedule.get", params) as Promise<BridgeResult<ScheduleGetResult>>,
      explain: (params) => call("schedule.explain", params) as Promise<BridgeResult<ScheduleExplainResult>>,
      dependencies: (params) => call("dependencies.list", params) as Promise<BridgeResult<DependenciesListResult>>,
      risks: (params) => call("risks.list", params) as Promise<BridgeResult<RisksListResult>>,
      decisions: (params) => call("decisions.list", params) as Promise<BridgeResult<DecisionsListResult>>,
      journal: (params) => call("journal.list", params) as Promise<BridgeResult<JournalListResult>>,
      waive: (params) => call("dependencies.waive", params) as Promise<BridgeResult<DependenciesWaiveResult>>,
      decide: (params) => call("decisions.decide", params) as Promise<BridgeResult<DecisionsDecideResult>>,
      reopen: (params) => call("decisions.reopen", params) as Promise<BridgeResult<DecisionsReopenResult>>,
      updateRisk: (params) => call("risks.update", params) as Promise<BridgeResult<RisksUpdateResult>>,
    },
    artifacts: {
      list: (params = {}) => call("artifacts.list", params) as Promise<BridgeResult<ArtifactsListResult>>,
      get: (params) => call("artifacts.get", params) as Promise<BridgeResult<ArtifactsGetResult>>,
    },
    workflows: {
      list: (params = {}, expected) =>
        onExpected(expected, () => call("workflows.list", params) as Promise<BridgeResult<WorkflowsListResult>>),
      get: (params) => call("workflows.get", params) as Promise<BridgeResult<WorkflowsGetResult>>,
    },
    search: { query: (params) => call("search", params) as Promise<BridgeResult<SearchResult>> },
    agents: {
      list: (params = {}) => call("agents.list", params) as Promise<BridgeResult<AgentsListResult>>,
      ping: (params) => call("agents.ping", params) as Promise<BridgeResult<AgentsPingResult>>,
    },
    hostResources: {
      read: (params) =>
        call("operator.hostResources", params) as Promise<
          BridgeResult<import("@orrery/protocol").HostResourceSnapshot>
        >,
    },
    config: {
      get: (params = {}, expected) =>
        onExpected(expected, () => call("config.get", params) as Promise<BridgeResult<ConfigGetResult>>),
      set: (params, expected) =>
        onExpected(expected, () => call("config.set", params) as Promise<BridgeResult<ConfigSetResult>>),
    },
    notifications: {
      subscribe: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    },
    alerts: {
      update: (update) => {
        alerts.push(update);
      },
      subscribe: (listener) => {
        activations.add(listener);
        return () => activations.delete(listener);
      },
    },
    connection: {
      read: () => connection,
      subscribe: (listener) => {
        connections.add(listener);
        return () => connections.delete(listener);
      },
    },
  };
  if (options.daemonTarget) bridge.daemonConnection = authoritativeDaemonTarget();

  return {
    bridge,
    calls,
    install() {
      const had = Object.getOwnPropertyDescriptor(window, "orrery");
      Object.defineProperty(window, "orrery", { configurable: true, writable: true, value: bridge });
      return () => {
        if (had) Object.defineProperty(window, "orrery", had);
        else delete (window as { orrery?: unknown }).orrery;
      };
    },
    script(overrides) {
      Object.assign(handlers, overrides);
    },
    fail(method, error) {
      // An error answer satisfies every method's return type, but TypeScript cannot see that
      // through an indexed write keyed by a union, so the table is widened for this one line.
      (handlers as unknown as Record<MethodName, () => BridgeResult<never>>)[method] = () => ({ ok: false, error });
    },
    hold(method) {
      let release = (): void => {};
      held.set(
        method,
        new Promise<void>((resolve) => {
          release = () => {
            held.delete(method);
            resolve();
          };
        }),
      );
      return () => release();
    },
    notify(notification) {
      for (const listener of [...listeners]) listener(notification);
    },
    rebind(moved) {
      uiMoved = moved;
    },
    connect(snapshot) {
      connection = snapshot;
      for (const listener of [...connections]) listener(snapshot);
    },
    onExpected,
    mainActionsConnection(moved) {
      mainMoved = moved;
    },
    get alerts() {
      return alerts;
    },
    activate(activation) {
      for (const listener of [...activations]) listener(activation);
    },
    get connection() {
      return connection;
    },
    link(url) {
      for (const listener of [...links]) listener(url);
    },
    get workspace() {
      return workspace;
    },
    get subscribers() {
      return listeners.size;
    },
    get preferences() {
      return preferences;
    },
  };
}
