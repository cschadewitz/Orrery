/**
 * The app's only way to reach Orrery: request envelopes over the daemon's HTTP endpoint,
 * results validated against the protocol schemas. Lives in the main process (the
 * renderer talks to it over IPC via the preload bridge) and imports nothing but
 * `@orrery/protocol`, which the lint config enforces for the whole app package.
 *
 * Reads go over HTTP, one request per response. The one thing HTTP cannot do is let the
 * daemon speak first, so `subscribe()` opens a WebSocket beside it (`subscription.ts`) and
 * hands back a stream that reconnects and resumes on its own. Both halves are the same
 * daemon on the same port; a client that only reads never opens a socket.
 */
import { PROTOCOL_VERSION } from "@orrery/protocol";
import {
  REMOTES_BINDING_METHOD,
  REMOTES_TAILNET_BINDING_METHOD,
  RemotesTailnetBindingResultSchema,
  type RemotesTailnetBindingResult,
  REMOTES_ENROLL_METHOD,
  REMOTES_LIST_METHOD,
  RemotesBindingResultSchema,
  RemotesEnrollResultSchema,
  RemotesListResultSchema,
  type RemotesBindingParams,
  type RemotesBindingResult,
  type RemotesEnrollParams,
  type RemotesEnrollResult,
  type RemotesListResult,
} from "@orrery/protocol";
import { RevisionResultSchema, PendingRevisionViewSchema } from "@orrery/protocol";
import {
  EVALS_CANCEL_METHOD,
  EVALS_SUITES_GET_METHOD,
  EvalsSuitesGetResultSchema,
  type EvalsSuitesGetParams,
  EVALS_SUITES_CHOICES_METHOD,
  EvalsSuitesChoicesResultSchema,
  type EvalsSuitesChoicesParams,
  EVALS_SUITES_CHECK_METHOD,
  EvalsSuitesCheckResultSchema,
  type EvalsSuitesCheckParams,
  EVALS_CASES_FROM_RUN_METHOD,
  EvalsCasesFromRunResultSchema,
  type EvalsCasesFromRunParams,
  EVALS_SUITES_SAVE_METHOD,
  EvalsSuitesSaveResultSchema,
  type EvalsSuitesSaveParams,
  EVALS_EXPERIMENTS_GET_METHOD,
  EVALS_EXPERIMENTS_LIST_METHOD,
  EVALS_PLAN_METHOD,
  EVALS_START_METHOD,
  EVALS_SUITES_LIST_METHOD,
  EVALS_TRIALS_LIST_METHOD,
  EvalsCancelResultSchema,
  EvalsExperimentsGetResultSchema,
  EvalsExperimentsListResultSchema,
  EvalsPlanResultSchema,
  EvalsStartResultSchema,
  EvalsSuitesListResultSchema,
  EvalsTrialsListResultSchema,
  type EvalsCancelParams,
  type EvalsExperimentsGetParams,
  type EvalsExperimentsListParams,
  type EvalsPlanParams,
  type EvalsStartParams,
  type EvalsSuitesListParams,
  type EvalsTrialsListParams,
} from "@orrery/protocol";
import { UI_DATA_QUERY_METHOD, UiDataQueryResultSchema, type UiDataQueryParams } from "@orrery/protocol";
import {
  FILES_LIST_METHOD,
  FILES_READ_METHOD,
  FILES_STAT_METHOD,
  FilesListResultSchema,
  FilesReadResultSchema,
  FilesStatResultSchema,
  type FilesListParams,
  type FilesListResult,
  type FilesReadParams,
  type FilesReadResult,
  type FilesStatParams,
  type FilesStatResult,
} from "@orrery/protocol";
import {
  UI_FEEDBACK_ADD_METHOD,
  UI_FEEDBACK_LIST_METHOD,
  UI_FEEDBACK_RESOLVE_METHOD,
  UiFeedbackListResultSchema,
  UiFeedbackResultSchema,
  type UiFeedbackAddParams,
  type UiFeedbackListParams,
  type UiFeedbackResolveParams,
} from "@orrery/protocol";
import {
  UI_VIEWS_ACTIVATE_METHOD,
  UI_VIEWS_DELETE_METHOD,
  UI_VIEWS_GET_METHOD,
  UI_VIEWS_LIST_METHOD,
  UI_VIEWS_PIN_METHOD,
  UI_VIEWS_RENAME_METHOD,
  UI_VIEWS_UNPIN_METHOD,
  UiViewResultSchema,
  UiViewsDeleteResultSchema,
  UiViewsGetResultSchema,
  UiViewsListResultSchema,
  type UiViewsActivateParams,
  type UiViewsDeleteParams,
  type UiViewsGetParams,
  type UiViewsListParams,
  type UiViewsPinParams,
  type UiViewsRenameParams,
} from "@orrery/protocol";
import {
  HOOKS_DELIVERIES_RETRY_METHOD,
  HOOKS_LIST_METHOD,
  HOOKS_REVOKE_METHOD,
  HOOKS_TRUST_METHOD,
  HooksDeliveriesRetryResultSchema,
  HooksListResultSchema,
  HooksRevokeResultSchema,
  HooksTrustResultSchema,
  type HooksDeliveriesRetryParams,
  type HooksListParams,
  type HooksRevokeParams,
  type HooksTrustParams,
  PEERS_MESSAGES_CANCEL_METHOD,
  PEERS_MESSAGES_GET_METHOD,
  PEERS_MESSAGES_LIST_METHOD,
  PEERS_PARTICIPANTS_LIST_METHOD,
  PeersMessagesCancelResultSchema,
  PeersMessagesGetResultSchema,
  PeersMessagesListResultSchema,
  PeersParticipantsListResultSchema,
  type PeersMessagesCancelParams,
  type PeersMessagesGetParams,
  type PeersMessagesListParams,
  type PeersParticipantsListParams,
} from "@orrery/protocol";
import {
  DEVICES_LIST_METHOD,
  DEVICES_PAIR_BEGIN_METHOD,
  DEVICES_PAIR_CONFIRM_METHOD,
  DEVICES_RENAME_METHOD,
  DEVICES_REVOKE_METHOD,
  DEVICES_SET_MODE_METHOD,
  DeviceResultSchema,
  DevicesListResultSchema,
  DevicesPairBeginResultSchema,
  DevicesPairConfirmResultSchema,
  DevicesRevokeResultSchema,
  type DevicesListResult,
  type DevicesPairBeginParams,
  type DevicesPairBeginResult,
  type DevicesPairConfirmParams,
  type DevicesPairConfirmResult,
  type DevicesRenameParams,
  type DevicesRenameResult,
  type DevicesRevokeParams,
  type DevicesRevokeResult,
  type DevicesSetModeParams,
  type DevicesSetModeResult,
} from "@orrery/protocol";
import {
  MEMORY_ACCEPT_METHOD,
  MEMORY_DIGEST_METHOD,
  MEMORY_REJECT_METHOD,
  MEMORY_UNDO_METHOD,
  MEMORY_PIN_METHOD,
  MEMORY_DECLINE_PIN_METHOD,
  MEMORY_HISTORY_METHOD,
  MemoryHistoryResultSchema,
  MEMORY_ADD_METHOD,
  MEMORY_FORGET_METHOD,
  MEMORY_LIST_METHOD,
  MEMORY_SUPERSEDE_METHOD,
  MEMORY_UNPIN_METHOD,
  MemoryListResultSchema,
  MemoryDeclinePinResultSchema,
  type MemoryAddParams,
  type MemoryHistoryParams,
  type MemoryForgetParams,
  type MemoryListParams,
  type MemorySupersedeParams,
  type MemoryDeclinePinParams,
  type MemoryLevelParams,
  MemoryDigestResultSchema,
  MemoryEntryResultSchema,
  MemoryForgetResultSchema,
  type MemoryAcceptParams,
  type MemoryDigestParams,
  type MemoryRejectParams,
  type MemoryUndoParams,
} from "@orrery/protocol";
import { MaintenanceResultSchema, type MaintenanceParams, type MaintenanceResult } from "@orrery/protocol";
import {
  DASHBOARD_SESSIONS_LIST_METHOD,
  DASHBOARD_SESSIONS_REVOKE_METHOD,
  DASHBOARD_SIGNIN_APPROVE_METHOD,
  DASHBOARD_SIGNIN_DENY_METHOD,
  DASHBOARD_SIGNIN_PENDING_METHOD,
  DASHBOARD_STATUS_METHOD,
  DashboardSessionsListResultSchema,
  DashboardSessionsRevokeResultSchema,
  DashboardSignInApproveResultSchema,
  DashboardSignInDenyResultSchema,
  DashboardSignInPendingResultSchema,
  DashboardStatusResultSchema,
  type DashboardSessionsListResult,
  type DashboardSessionsRevokeParams,
  type DashboardSessionsRevokeResult,
  type DashboardSignInApproveParams,
  type DashboardSignInApproveResult,
  type DashboardSignInDenyParams,
  type DashboardSignInDenyResult,
  type DashboardSignInPendingResult,
  type DashboardStatusResult,
} from "@orrery/protocol";
import {
  COORDINATOR_ACTIONS_DECIDE_METHOD,
  COORDINATOR_ACTIONS_LIST_METHOD,
  COORDINATOR_DAEMONS_LIST_METHOD,
  COORDINATOR_CANCEL_TURN_METHOD,
  COORDINATOR_MANDATES_REVOKE_METHOD,
  COORDINATOR_WATCHES_CANCEL_METHOD,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_THREADS_CLOSE_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_OPEN_METHOD,
  CoordinatorActionsDecideResultSchema,
  CoordinatorActionsListResultSchema,
  CoordinatorDaemonsListResultSchema,
  CoordinatorCancelTurnResultSchema,
  CoordinatorMandatesRevokeResultSchema,
  CoordinatorWatchesCancelResultSchema,
  CoordinatorSendResultSchema,
  CoordinatorThreadResultSchema,
  CoordinatorThreadsListResultSchema,
  type CoordinatorActionsDecideParams,
  type CoordinatorActionsListParams,
  type CoordinatorCancelTurnParams,
  type CoordinatorMandatesRevokeParams,
  type CoordinatorWatchesCancelParams,
  type CoordinatorSendParams,
  type CoordinatorThreadsCloseParams,
  type CoordinatorThreadsGetParams,
  type CoordinatorThreadsListParams,
  type CoordinatorThreadsOpenParams,
  INTAKE_GET_METHOD,
  INTAKE_LIST_METHOD,
  IntakeGetResultSchema,
  IntakeListResultSchema,
  type IntakeGetParams,
  type IntakeListParams,
  TRIGGERS_GET_METHOD,
  TRIGGERS_LIST_METHOD,
  TRIGGERS_SET_ENABLED_METHOD,
  TRIGGERS_SETTLE_EFFECT_METHOD,
  TriggersSettleEffectResultSchema,
  type TriggersSettleEffectParams,
  TriggersGetResultSchema,
  TriggersListResultSchema,
  TriggersSetEnabledResultSchema,
  type TriggersGetParams,
  type TriggersListParams,
  type TriggersSetEnabledParams,
} from "@orrery/protocol";
import {
  OPERATOR_HOST_RESOURCES_METHOD,
  OperatorHostResourcesResultSchema,
  takesHostReader,
  type HostResourceSnapshot,
  type OperatorHostResourcesParams,
} from "@orrery/protocol";
import {
  ConfigApplyResultSchema,
  ConfigApplyParamsSchema,
  WorkflowsValidateInputsResultSchema,
  WorkflowsValidateInputsParamsSchema,
  OperatorPreflightResultSchema,
  OperatorPreflightParamsSchema,
  type ConfigApplyParams,
  type ConfigApplyResult,
  type WorkflowsValidateInputsParams,
  type WorkflowsValidateInputsResult,
} from "@orrery/protocol";
import type { PreflightParams, PreflightResult } from "../configuration-launch-contract.js";

import {
  AGENTS_LIST_METHOD,
  AGENTS_PING_METHOD,
  AGENTS_DETECT_METHOD,
  AgentsDetectResultSchema,
  type AgentsDetectParams,
  type AgentsDetectResult,
  ARTIFACTS_GET_METHOD,
  ARTIFACTS_LIST_METHOD,
  AgentsListResultSchema,
  AgentsPingResultSchema,
  ArtifactsGetResultSchema,
  ArtifactsListResultSchema,
  CLAIMS_LIST_METHOD,
  CLAIMS_RELEASE_METHOD,
  CONFIG_GET_METHOD,
  CONFIG_SET_METHOD,
  ClaimsListResultSchema,
  ClaimsReleaseResultSchema,
  ConfigGetResultSchema,
  ConfigSetResultSchema,
  PERMISSIONS_SAVE_JUDGED_RULE_METHOD,
  PermissionsSaveJudgedRuleResultSchema,
  JUDGE_STATUS_METHOD,
  judgePlatformKnown,
  JudgeStatusResultSchema,
  type JudgeStatusResult,
  DECISIONS_DECIDE_METHOD,
  DECISIONS_LIST_METHOD,
  DECISIONS_REOPEN_METHOD,
  DEPENDENCIES_LIST_METHOD,
  DEPENDENCIES_WAIVE_METHOD,
  DecisionsDecideResultSchema,
  DecisionsListResultSchema,
  DecisionsReopenResultSchema,
  DependenciesListResultSchema,
  DependenciesWaiveResultSchema,
  HELLO_METHOD,
  ITEMS_LIST_METHOD,
  ItemsListResultSchema,
  JOURNAL_LIST_METHOD,
  JournalListResultSchema,
  PLANS_LIST_METHOD,
  PLAN_GET_METHOD,
  PlanGetResultSchema,
  PlansListResultSchema,
  RISKS_LIST_METHOD,
  RISKS_UPDATE_METHOD,
  RisksListResultSchema,
  RisksUpdateResultSchema,
  SCHEDULE_EXPLAIN_METHOD,
  SCHEDULE_GET_METHOD,
  ScheduleExplainResultSchema,
  ScheduleGetResultSchema,
  HelloResultSchema,
  type HelloResult,
  INPUTS_ANSWER_METHOD,
  INPUTS_LIST_METHOD,
  InputsAnswerResultSchema,
  InputsListResultSchema,
  RUNS_CANCEL_METHOD,
  RUNS_EVENTS_METHOD,
  RUNS_GET_METHOD,
  RUNS_LIST_METHOD,
  ADMISSIONS_RECONCILE_METHOD,
  AdmissionRetryResultSchema,
  RUNS_RECOVER_METHOD,
  RUNS_RECOVERY_METHOD,
  RUNS_RESUME_METHOD,
  RUNS_RESTORE_FILES_METHOD,
  RUNS_REVIEW_EFFECT_METHOD,
  RUNS_LIVE_SESSION_METHOD,
  RUNS_CONTROL_SESSION_METHOD,
  RUNS_START_METHOD,
  ResponseMessageSchema,
  RunsCancelResultSchema,
  RunsEventsResultSchema,
  RunsGetResultSchema,
  RunsListResultSchema,
  RunsRecoverResultSchema,
  RunsRecoveryResultSchema,
  RunsResumeResultSchema,
  RunsRestoreFilesResultSchema,
  RunsReviewEffectResultSchema,
  RunsLiveSessionResultSchema,
  RunsControlSessionResultSchema,
  RunsStartResultSchema,
  WORKFLOWS_GET_METHOD,
  WORKFLOWS_LIST_METHOD,
  WorkflowsGetResultSchema,
  WorkflowsListResultSchema,
  socketUrlFor,
  type AgentsListParams,
  type AgentsListResult,
  type AgentsPingParams,
  type AgentsPingResult,
  type ArtifactsGetParams,
  type ArtifactsGetResult,
  type ArtifactsListParams,
  type ArtifactsListResult,
  type ClaimsListParams,
  type ClaimsListResult,
  type ConfigGetParams,
  type ConfigGetResult,
  type ConfigSetParams,
  type ConfigSetResult,
  type PermissionsSaveJudgedRuleParams,
  type PermissionsSaveJudgedRuleResult,
  type ClaimsReleaseParams,
  type ClaimsReleaseResult,
  type DecisionsDecideParams,
  type DecisionsDecideResult,
  type DecisionsListParams,
  type DecisionsListResult,
  type DecisionsReopenParams,
  type DecisionsReopenResult,
  type DependenciesListParams,
  type DependenciesListResult,
  type DependenciesWaiveParams,
  type DependenciesWaiveResult,
  type ItemsListParams,
  type ItemsListResult,
  type JournalListParams,
  type JournalListResult,
  type PlanGetParams,
  type PlanGetResult,
  type PlansListParams,
  type PlansListResult,
  type RisksListParams,
  type RisksListResult,
  type RisksUpdateParams,
  type RisksUpdateResult,
  type ScheduleExplainParams,
  type ScheduleExplainResult,
  type ScheduleGetParams,
  type ScheduleGetResult,
  type InputsAnswerParams,
  type InputsAnswerResult,
  type InputsListParams,
  type InputsListResult,
  type ProtocolError,
  type RequestMessage,
  type RunsCancelParams,
  type RunsCancelResult,
  type RunsEventsParams,
  type RunsEventsResult,
  type RunsGetParams,
  type RunsGetResult,
  type RunsListParams,
  type RunsListResult,
  type RunsRecoverParams,
  type RunsRecoverResult,
  type RunsRecoveryParams,
  type RunsRecoveryResult,
  type RunsRestoreFilesParams,
  type RunsRestoreFilesResult,
  type RunsResumeParams,
  type RunsResumeResult,
  type RunsReviewEffectParams,
  type RunsLiveSessionParams,
  type RunsLiveSessionResult,
  type RunsControlSessionParams,
  type RunsControlSessionResult,
  type RunsReviewEffectResult,
  type RunsStartParams,
  type RunsStartResult,
  type WorkflowsGetParams,
  type WorkflowsGetResult,
  type WorkflowsListParams,
  type WorkflowsListResult,
  SEARCH_METHOD,
  SearchResultSchema,
  type SearchParams,
  type SearchResult,
} from "@orrery/protocol";
import { appHelloOffer, appSpeaks } from "./protocol-window.js";
import { type ZodType } from "zod";
import {
  assertCredentialDestination,
  authenticationCode,
  CredentialTransportUnavailable,
  type DaemonTokenSource,
} from "./auth.js";
import {
  DaemonSubscription,
  socketProtocols,
  webSocketFactory,
  type DaemonSubscriptionOptions,
  type SocketFactory,
  type SocketHandle,
  type SocketHandlers,
} from "./subscription.js";
import { observeOwnedDiagnostic, type OwnedDiagnosticObserver } from "../main/diagnostics/source-producers.js";

/** Where `orrery serve` listens unless told otherwise; 6722 spells Orrery on a phone keypad. */
export const DEFAULT_DAEMON_URL = "http://127.0.0.1:6722";

const admissionMethod = (method: string) =>
  ["runs.admit", "runs.recover", "requests.submit", "operator.admitRun", "operator.submitRequest"].includes(method);
function ownData(value: unknown, key: string): unknown {
  if (!value || typeof value !== "object") return undefined;
  try {
    const descriptor = Object.getOwnPropertyDescriptor(value, key);
    return descriptor && Object.hasOwn(descriptor, "value") ? (descriptor.value as unknown) : undefined;
  } catch {
    return undefined;
  }
}

/**
 * Params as a caller passes them. The paging defaults (`limit`, `offset`) are the daemon's
 * schema's, so a screen that does not care about them says nothing about them.
 */
type Params<T> = Partial<T>;

export class DaemonClientError extends Error {
  override readonly name = "DaemonClientError";
  constructor(readonly error: ProtocolError) {
    super(`${error.code}: ${error.message}`);
  }
}

export interface DaemonClientOptions {
  /** Existing authorized operation facts only; never sends content or performs a diagnostic RPC. */
  onDiagnostic?: OwnedDiagnosticObserver;
  auth?: DaemonTokenSource;
  requireAuthentication?: boolean;
  /** Ordinary RPC failures. Hello owners publish failures after checking their lifetime. */
  onAuthFailure?: () => void;
  /** Current subscription verification only; ordinary hello probes never publish. */
  onHello?: (hello: HelloResult) => void;
  /** How the push stream opens its socket; a saved profile's comes from its tunnel. */
  socket?: SocketFactory;
}

export class DaemonClient {
  maintenance(params: MaintenanceParams): Promise<MaintenanceResult> {
    return this.call("maintenance", params, MaintenanceResultSchema);
  }
  private nextId = 1;

  constructor(
    readonly url: string = DEFAULT_DAEMON_URL,
    private readonly fetchImpl: typeof fetch = fetch,
    private readonly options: DaemonClientOptions = {},
  ) {}

  /** Main-only capture: all calls in a guarded operation use the credential discovered at its start.
   * A concurrent ordinary read may refresh the shared source, but cannot change this operation's principal.
   * Tokens stay in the client closure and are never returned through the renderer bridge.
   */
  withCapturedAuthentication(): DaemonClient {
    const token = this.options.auth?.read();
    return new DaemonClient(this.url, this.fetchImpl, {
      ...this.options,
      ...(this.options.auth ? { auth: { read: () => token, refresh: () => false } } : {}),
    });
  }

  /** The WebSocket beside the read endpoint, on the same host and port. */
  get socketUrl(): string {
    return socketUrlFor(this.url);
  }

  async call<R>(
    method: string,
    params: unknown,
    result: ZodType<R>,
    retryAuth = true,
    signal?: AbortSignal,
    publishAuthFailure = true,
  ): Promise<R> {
    const req: RequestMessage = { kind: "request", id: this.nextId++, method, params };
    for (let attempt = 0; ; attempt++) {
      let token: string | undefined;
      try {
        token = this.options.auth?.read();
      } catch (error) {
        // Nothing was sent: the transport is down, not the credential.
        if (error instanceof CredentialTransportUnavailable) throw error;
        if (publishAuthFailure) this.options.onAuthFailure?.();
        if (publishAuthFailure) this.observeError({ code: "AUTH_INVALID", message: "" });
        throw new DaemonClientError({ code: "AUTH_INVALID", message: "Daemon authentication failed" });
      }
      if (this.options.requireAuthentication && !token) {
        if (publishAuthFailure) this.observeError({ code: "AUTH_REQUIRED", message: "" });
        throw new DaemonClientError({
          code: "AUTH_REQUIRED",
          message: "Remote daemon requires an explicit credential",
        });
      }
      assertCredentialDestination(this.url, token);
      // Serialization failure is pre-dispatch and carries no uncertain-admission fact.
      const body = JSON.stringify(req);
      let res: Response;
      try {
        res = await this.fetchImpl(`${this.url}/rpc`, {
          method: "POST",
          ...(signal ? { signal } : {}),
          redirect: "manual",
          headers: { "content-type": "application/json", ...(token ? { authorization: `Bearer ${token}` } : {}) },
          body,
        });
      } catch (error) {
        // This owner knows a request was dispatched and no response was received.
        // The error object is rethrown unchanged, never examined by diagnostics.
        if (admissionMethod(method))
          observeOwnedDiagnostic(this.options.onDiagnostic, "admission", "admission_uncertain");
        throw error;
      }
      // Proxies may reject before the daemon sees the request, with HTML/plain text rather
      // than an Orrery envelope. Status is authoritative: never retry these as network blips
      // or accept an apparent successful envelope carried by a refused HTTP response.
      if (res.status >= 300 && res.status < 400) {
        void res.body?.cancel().catch(() => undefined);
        if (publishAuthFailure) this.options.onAuthFailure?.();
        if (publishAuthFailure) this.observeError({ code: "AUTH_FORBIDDEN", message: "" });
        throw new DaemonClientError({ code: "AUTH_FORBIDDEN", message: "Daemon RPC redirects are refused" });
      }
      const transportAuthError: ProtocolError | undefined =
        res.status === 401
          ? { code: token ? "AUTH_INVALID" : "AUTH_REQUIRED", message: "Daemon authentication failed" }
          : res.status === 403
            ? { code: "AUTH_FORBIDDEN", message: "Daemon access denied" }
            : undefined;
      const parsed = ResponseMessageSchema.safeParse(await res.json().catch(() => undefined));
      let error: ProtocolError;
      if (transportAuthError) {
        error =
          parsed.success && !parsed.data.ok && authenticationCode(parsed.data) ? parsed.data.error : transportAuthError;
      } else {
        if (!parsed.success) {
          if (admissionMethod(method))
            observeOwnedDiagnostic(this.options.onDiagnostic, "admission", "admission_uncertain");
          throw new DaemonClientError({
            code: "PROTOCOL_MESSAGE",
            message: "daemon sent something that is not a response",
          });
        }
        if (parsed.data.ok) {
          const validated = result.safeParse(parsed.data.result);
          if (!validated.success) {
            if (admissionMethod(method))
              observeOwnedDiagnostic(this.options.onDiagnostic, "admission", "admission_uncertain");
            throw validated.error;
          }
          if (admissionMethod(method)) {
            const receipt =
              ownData(validated.data, "state") === "resolved" ? ownData(validated.data, "result") : validated.data;
            if (ownData(receipt, "state") === "recoverable-failure")
              observeOwnedDiagnostic(this.options.onDiagnostic, "admission", "admission_recoverable_failure");
          }
          return validated.data;
        }
        error = parsed.data.error;
      }
      if (error.code === "AUTH_INVALID" && retryAuth && attempt === 0) {
        // Replaced and revoked while this request was on its way: it was refused, so nothing was done.
        if (this.replacedSince(token)) continue;
        try {
          if (this.options.auth?.refresh()) continue;
        } catch {
          // Keep the generic wire failure; filesystem errors must never expose a token.
        }
      }
      if (publishAuthFailure && (transportAuthError || error.code === "AUTH_INVALID" || error.code === "AUTH_REQUIRED"))
        this.options.onAuthFailure?.();
      if (publishAuthFailure) this.observeError(error);
      throw new DaemonClientError(error);
    }
  }

  /** The source gives another credential now than the one that was sent. */
  private replacedSince(sent: string | undefined): boolean {
    try {
      const now = this.options.auth?.read();
      return now !== undefined && now !== sent;
    } catch {
      return false;
    }
  }

  private observeError(error: ProtocolError): void {
    if (error.code === "AUTH_REQUIRED")
      observeOwnedDiagnostic(this.options.onDiagnostic, "connection", "authentication_required");
    else if (error.code === "AUTH_INVALID")
      observeOwnedDiagnostic(this.options.onDiagnostic, "connection", "authentication_invalid");
    else if (error.code === "AUTH_FORBIDDEN")
      observeOwnedDiagnostic(this.options.onDiagnostic, "connection", "authorization_denied");
    else if (
      error.code === "RUN_STATE" &&
      ownData(ownData(error.details, "diagnostics"), "protectedState") === "unavailable"
    )
      observeOwnedDiagnostic(this.options.onDiagnostic, "protected_state", "protected_state_unavailable");
  }

  async hello(client: string, retryAuth = true): Promise<HelloResult> {
    // The caller owns the lifetime of a probe or post-subscribe handshake. Publishing here
    // would let a late reply mutate connection state before that caller checks its epoch.
    return this.call(
      HELLO_METHOD,
      { client, ...appHelloOffer() },
      HelloResultSchema,
      retryAuth,
      AbortSignal.timeout(10_000),
      false,
    );
  }

  runsList(params: Params<RunsListParams> = {}): Promise<RunsListResult> {
    return this.call(RUNS_LIST_METHOD, params, RunsListResultSchema);
  }

  runsGet(params: RunsGetParams): Promise<RunsGetResult> {
    return this.call(RUNS_GET_METHOD, params, RunsGetResultSchema);
  }

  runsEvents(params: Params<RunsEventsParams> & { runId: string }): Promise<RunsEventsResult> {
    // This build's event schema reads every type up to its own protocol (#357).
    return this.call(RUNS_EVENTS_METHOD, { protocol: PROTOCOL_VERSION, ...params }, RunsEventsResultSchema);
  }

  /**
   * The coordinator's threads (#1883, protocol 2.83; incubating flag `coordinator`): only while
   * `hello.methods` lists them. The daemon decides whose threads these are from the credential.
   */
  coordinatorThreadsList(params: Partial<CoordinatorThreadsListParams> = {}) {
    return this.call(COORDINATOR_THREADS_LIST_METHOD, params, CoordinatorThreadsListResultSchema);
  }
  coordinatorThreadsGet(params: Omit<CoordinatorThreadsGetParams, "limit"> & { limit?: number }) {
    return this.call(COORDINATOR_THREADS_GET_METHOD, params, CoordinatorThreadResultSchema);
  }
  coordinatorThreadsOpen(params: CoordinatorThreadsOpenParams = {}) {
    return this.call(COORDINATOR_THREADS_OPEN_METHOD, params, CoordinatorThreadResultSchema);
  }
  coordinatorThreadsClose(params: CoordinatorThreadsCloseParams) {
    return this.call(COORDINATOR_THREADS_CLOSE_METHOD, params, CoordinatorThreadResultSchema);
  }
  coordinatorSend(params: CoordinatorSendParams) {
    return this.call(COORDINATOR_SEND_METHOD, params, CoordinatorSendResultSchema);
  }
  coordinatorCancelTurn(params: CoordinatorCancelTurnParams) {
    return this.call(COORDINATOR_CANCEL_TURN_METHOD, params, CoordinatorCancelTurnResultSchema);
  }
  /**
   * The owner's cancel of one of their thread's watches (#1895, protocol 2.91): only while
   * `hello.methods` lists it. A person's call; the coordinator has no tool that makes it.
   */
  coordinatorWatchesCancel(params: CoordinatorWatchesCancelParams) {
    return this.call(COORDINATOR_WATCHES_CANCEL_METHOD, params, CoordinatorWatchesCancelResultSchema);
  }
  /**
   * The owner's end of one of their thread's mandates (#2348, protocol 2.88): only while
   * `hello.methods` lists it. A person's call; the coordinator has no tool that makes it.
   */
  coordinatorMandatesRevoke(params: CoordinatorMandatesRevokeParams) {
    return this.call(COORDINATOR_MANDATES_REVOKE_METHOD, params, CoordinatorMandatesRevokeResultSchema);
  }
  /**
   * The coordinator's action gate (#1886 over protocol 2.85, #1885): the caller's actions with
   * their exact arguments, and a person's decision on one, bound to the digest they read.
   */
  coordinatorActionsList(params: Partial<CoordinatorActionsListParams> = {}) {
    return this.call(COORDINATOR_ACTIONS_LIST_METHOD, params, CoordinatorActionsListResultSchema);
  }
  coordinatorActionsDecide(params: CoordinatorActionsDecideParams) {
    return this.call(COORDINATOR_ACTIONS_DECIDE_METHOD, params, CoordinatorActionsDecideResultSchema);
  }
  /**
   * The daemons the caller's coordinator can reach (#1898, protocol 2.89; shown by #1901): only while
   * `hello.methods` lists it. A read: each row is the daemon's own check of the link, for this caller.
   */
  coordinatorDaemonsList() {
    return this.call(COORDINATOR_DAEMONS_LIST_METHOD, {}, CoordinatorDaemonsListResultSchema);
  }
  /** Project memory's digest and answers (#1403): only while `hello.methods` lists them. */
  memoryDigest(params: MemoryDigestParams = {}) {
    return this.call(MEMORY_DIGEST_METHOD, params, MemoryDigestResultSchema);
  }
  memoryAccept(params: MemoryAcceptParams) {
    return this.call(MEMORY_ACCEPT_METHOD, params, MemoryEntryResultSchema);
  }
  memoryReject(params: MemoryRejectParams) {
    return this.call(MEMORY_REJECT_METHOD, params, MemoryForgetResultSchema);
  }
  memoryUndo(params: MemoryUndoParams) {
    return this.call(MEMORY_UNDO_METHOD, params, MemoryForgetResultSchema);
  }
  /** A person's answer to a pin suggestion (#1404): pin it, or decline it. */
  memoryPin(params: MemoryLevelParams) {
    return this.call(MEMORY_PIN_METHOD, params, MemoryEntryResultSchema);
  }
  memoryDeclinePin(params: MemoryDeclinePinParams) {
    return this.call(MEMORY_DECLINE_PIN_METHOD, params, MemoryDeclinePinResultSchema);
  }
  /** The Memory surface (#1407): the notes the caller may see, and a person's changes to them. */
  memoryList(params: MemoryListParams = {}) {
    return this.call(MEMORY_LIST_METHOD, params, MemoryListResultSchema);
  }
  /** The moves one note has made (#1407, protocol 2.190). */
  memoryHistory(params: MemoryHistoryParams) {
    return this.call(MEMORY_HISTORY_METHOD, params, MemoryHistoryResultSchema);
  }
  memoryAdd(params: MemoryAddParams) {
    return this.call(MEMORY_ADD_METHOD, params, MemoryEntryResultSchema);
  }
  memorySupersede(params: MemorySupersedeParams) {
    return this.call(MEMORY_SUPERSEDE_METHOD, params, MemoryEntryResultSchema);
  }
  memoryUnpin(params: MemoryLevelParams) {
    return this.call(MEMORY_UNPIN_METHOD, params, MemoryEntryResultSchema);
  }
  memoryForget(params: MemoryForgetParams) {
    return this.call(MEMORY_FORGET_METHOD, params, MemoryForgetResultSchema);
  }

  /**
   * A view's bindings, answered for this client's principal (#1970): only while
   * `hello.methods` lists it. The params name a stored revision; a client cannot send a
   * source or a filter of its own.
   */
  uiDataQuery(params: UiDataQueryParams) {
    return this.call(UI_DATA_QUERY_METHOD, params, UiDataQueryResultSchema);
  }

  /** Peer collaboration's reads (#377, experimental): only while `hello.methods` lists them. */
  peersParticipants(params: PeersParticipantsListParams) {
    return this.call(PEERS_PARTICIPANTS_LIST_METHOD, params, PeersParticipantsListResultSchema);
  }
  peersMessages(params: PeersMessagesListParams) {
    return this.call(PEERS_MESSAGES_LIST_METHOD, params, PeersMessagesListResultSchema);
  }
  peersMessage(params: PeersMessagesGetParams) {
    return this.call(PEERS_MESSAGES_GET_METHOD, params, PeersMessagesGetResultSchema);
  }
  /** `peers.messages.cancel` (2.101): an operator's cancel of the deliveries not yet received. */
  peersCancel(params: PeersMessagesCancelParams) {
    return this.call(PEERS_MESSAGES_CANCEL_METHOD, params, PeersMessagesCancelResultSchema);
  }
  /** Feedback triggers (#1852): only while `hello.methods` lists them. */
  triggersList(params: TriggersListParams = {}) {
    return this.call(TRIGGERS_LIST_METHOD, params, TriggersListResultSchema);
  }
  triggersGet(params: TriggersGetParams) {
    return this.call(TRIGGERS_GET_METHOD, params, TriggersGetResultSchema);
  }
  triggersSetEnabled(params: TriggersSetEnabledParams) {
    return this.call(TRIGGERS_SET_ENABLED_METHOD, params, TriggersSetEnabledResultSchema);
  }
  triggersSettleEffect(params: TriggersSettleEffectParams) {
    return this.call(TRIGGERS_SETTLE_EFFECT_METHOD, params, TriggersSettleEffectResultSchema);
  }
  /** The feedback a trigger's source saw (#454): envelopes, and one observation's untrusted text on request. */
  intakeList(params: IntakeListParams) {
    return this.call(INTAKE_LIST_METHOD, params, IntakeListResultSchema);
  }
  intakeGet(params: IntakeGetParams) {
    return this.call(INTAKE_GET_METHOD, params, IntakeGetResultSchema);
  }
  /**
   * Hooks (#1946, experimental flag `hooks`, protocol 2.130-2.134): the list, and the owner's acts.
   * Only while `hello.methods` lists them; a view carries ids, codes and digests, never a
   * program, its arguments, environment, an address or anything a hook wrote.
   */
  hooksList(params: HooksListParams = {}) {
    return this.call(HOOKS_LIST_METHOD, params, HooksListResultSchema);
  }
  hooksTrust(params: HooksTrustParams) {
    return this.call(HOOKS_TRUST_METHOD, params, HooksTrustResultSchema);
  }
  hooksRevoke(params: HooksRevokeParams) {
    return this.call(HOOKS_REVOKE_METHOD, params, HooksRevokeResultSchema);
  }
  hooksRetryDelivery(params: HooksDeliveriesRetryParams) {
    return this.call(HOOKS_DELIVERIES_RETRY_METHOD, params, HooksDeliveriesRetryResultSchema);
  }

  /**
   * This client's principal's own views (#1971): only while `hello.methods` lists each. A view
   * that is another principal's answers as one that does not exist. A spec arrives as plain
   * JSON; the renderer validates it before it draws anything from it.
   */
  uiViewsList(params: UiViewsListParams = {}) {
    return this.call(UI_VIEWS_LIST_METHOD, params, UiViewsListResultSchema);
  }
  uiViewsGet(params: UiViewsGetParams) {
    return this.call(UI_VIEWS_GET_METHOD, params, UiViewsGetResultSchema);
  }
  /** The person's own choices about a view. None of them writes a spec. */
  uiViewsActivate(params: UiViewsActivateParams) {
    return this.call(UI_VIEWS_ACTIVATE_METHOD, params, UiViewResultSchema);
  }
  uiViewsPin(params: UiViewsPinParams) {
    return this.call(UI_VIEWS_PIN_METHOD, params, UiViewResultSchema);
  }
  uiViewsUnpin(params: UiViewsPinParams) {
    return this.call(UI_VIEWS_UNPIN_METHOD, params, UiViewResultSchema);
  }
  uiViewsRename(params: UiViewsRenameParams) {
    return this.call(UI_VIEWS_RENAME_METHOD, params, UiViewResultSchema);
  }
  uiViewsDelete(params: UiViewsDeleteParams) {
    return this.call(UI_VIEWS_DELETE_METHOD, params, UiViewsDeleteResultSchema);
  }

  /**
   * The person's comments on one of their own views (#1972): only while `hello.methods` lists
   * each. The daemon records the author from this client's credential; the text is sent as the
   * person typed it, normalized and trimmed, and nothing here reopens a resolved comment.
   */
  uiFeedbackList(params: UiFeedbackListParams) {
    return this.call(UI_FEEDBACK_LIST_METHOD, params, UiFeedbackListResultSchema);
  }
  uiFeedbackAdd(params: UiFeedbackAddParams) {
    return this.call(UI_FEEDBACK_ADD_METHOD, params, UiFeedbackResultSchema);
  }
  uiFeedbackResolve(params: UiFeedbackResolveParams) {
    return this.call(UI_FEEDBACK_RESOLVE_METHOD, params, UiFeedbackResultSchema);
  }

  /** Evals (#2475): only while `hello.methods` lists each. A start and a cancel are a person's. */
  evalsSuitesList(params: EvalsSuitesListParams = {}) {
    return this.call(EVALS_SUITES_LIST_METHOD, params, EvalsSuitesListResultSchema);
  }
  evalsExperimentsList(params: EvalsExperimentsListParams = {}) {
    return this.call(EVALS_EXPERIMENTS_LIST_METHOD, params, EvalsExperimentsListResultSchema);
  }
  evalsExperimentsGet(params: EvalsExperimentsGetParams) {
    return this.call(EVALS_EXPERIMENTS_GET_METHOD, params, EvalsExperimentsGetResultSchema);
  }
  evalsTrialsList(params: EvalsTrialsListParams) {
    return this.call(EVALS_TRIALS_LIST_METHOD, params, EvalsTrialsListResultSchema);
  }
  evalsPlan(params: EvalsPlanParams) {
    return this.call(EVALS_PLAN_METHOD, params, EvalsPlanResultSchema);
  }
  evalsStart(params: EvalsStartParams) {
    return this.call(EVALS_START_METHOD, params, EvalsStartResultSchema);
  }
  evalsCancel(params: EvalsCancelParams) {
    return this.call(EVALS_CANCEL_METHOD, params, EvalsCancelResultSchema);
  }
  /** Writing suites (#2476). All but the save change nothing. */
  evalsSuitesGet(params: EvalsSuitesGetParams) {
    return this.call(EVALS_SUITES_GET_METHOD, params, EvalsSuitesGetResultSchema);
  }
  evalsSuitesChoices(params: EvalsSuitesChoicesParams = {}) {
    return this.call(EVALS_SUITES_CHOICES_METHOD, params, EvalsSuitesChoicesResultSchema);
  }
  evalsSuitesCheck(params: EvalsSuitesCheckParams) {
    return this.call(EVALS_SUITES_CHECK_METHOD, params, EvalsSuitesCheckResultSchema);
  }
  evalsCasesFromRun(params: EvalsCasesFromRunParams) {
    return this.call(EVALS_CASES_FROM_RUN_METHOD, params, EvalsCasesFromRunResultSchema);
  }
  evalsSuitesSave(params: EvalsSuitesSaveParams) {
    return this.call(EVALS_SUITES_SAVE_METHOD, params, EvalsSuitesSaveResultSchema);
  }

  inputsRevise(params: import("@orrery/protocol").InputsReviseParams) {
    return this.call("inputs.revise", params, RevisionResultSchema);
  }
  inputsRevisionPending(params: import("@orrery/protocol").InputsRevisionPendingParams) {
    return this.call("inputs.revisionPending", params, PendingRevisionViewSchema);
  }
  inputsReplaceRevision(params: import("@orrery/protocol").InputsReplaceRevisionParams) {
    return this.call("inputs.replaceRevision", params, RevisionResultSchema);
  }
  inputsList(params: Params<InputsListParams> = {}): Promise<InputsListResult> {
    return this.call(INPUTS_LIST_METHOD, params, InputsListResultSchema);
  }

  claimsList(params: Params<ClaimsListParams> = {}): Promise<ClaimsListResult> {
    return this.call(CLAIMS_LIST_METHOD, params, ClaimsListResultSchema);
  }

  /** Artifact metadata only — the docked panel's version list and a step's chips (#159). */
  artifactsList(params: Params<ArtifactsListParams> = {}): Promise<ArtifactsListResult> {
    return this.call(ARTIFACTS_LIST_METHOD, params, ArtifactsListResultSchema);
  }

  /**
   * `search` (#255): event text and text artifacts, matched by the daemon within a limit and a
   * deadline. Ask `hello.methods` first: a daemon before protocol 2.2 does not answer it.
   */
  search(params: Params<SearchParams> & { query: string }): Promise<SearchResult> {
    return this.call(SEARCH_METHOD, params, SearchResultSchema);
  }

  /** One artifact's body, or the reason it is not being shown. */
  artifactsGet(params: Params<ArtifactsGetParams>): Promise<ArtifactsGetResult> {
    return this.call(ARTIFACTS_GET_METHOD, params, ArtifactsGetResultSchema);
  }

  /** What a file of a run is, or why it is not sent (#2533). Ask `hello.methods` first. */
  filesStat(params: FilesStatParams, signal?: AbortSignal): Promise<FilesStatResult> {
    return this.call(FILES_STAT_METHOD, params, FilesStatResultSchema, true, signal);
  }

  /** One page of the files of a run or a step (#2544). Ask `hello.methods` first. */
  filesList(params: FilesListParams, signal?: AbortSignal): Promise<FilesListResult> {
    return this.call(FILES_LIST_METHOD, params, FilesListResultSchema, true, signal);
  }

  /** One piece of exactly the version `files.stat` described. */
  filesRead(params: FilesReadParams, signal?: AbortSignal): Promise<FilesReadResult> {
    return this.call(FILES_READ_METHOD, params, FilesReadResultSchema, true, signal);
  }

  /** Every workflow the daemon has registered, as rows for a picker or a viewer list (#174). */
  workflowsList(params: Params<WorkflowsListParams> = {}): Promise<WorkflowsListResult> {
    return this.call(WORKFLOWS_LIST_METHOD, params, WorkflowsListResultSchema);
  }

  /**
   * One workflow's graph. `id` is a registered workflow's, or `parent::node` for a graph
   * written inline inside one; `version` may only be the version on disk, because that is
   * the only definition Orrery keeps.
   */
  workflowsGet(params: WorkflowsGetParams): Promise<WorkflowsGetResult> {
    return this.call(WORKFLOWS_GET_METHOD, params, WorkflowsGetResultSchema);
  }

  /**
   * Both configuration documents — `orrery.config.yaml` and the ADR 0009 permission sidecar —
   * with the schema a form renders and the effective permission policy the two add up to
   * (#174, #266).
   *
   * A read, answered by a `--read-only` daemon too. It is **not** redacted: `config.text` is
   * the file's bytes, host entries and command lines included, because a form that edits a
   * file has to show the file.
   */
  configGet(params: Params<ConfigGetParams> = {}): Promise<ConfigGetResult> {
    return this.call(CONFIG_GET_METHOD, params, ConfigGetResultSchema);
  }

  configApply(params: ConfigApplyParams): Promise<ConfigApplyResult> {
    return this.call("config.apply", ConfigApplyParamsSchema.parse(params), ConfigApplyResultSchema);
  }

  workflowsValidateInputs(params: WorkflowsValidateInputsParams): Promise<WorkflowsValidateInputsResult> {
    return this.call(
      "workflows.validateInputs",
      WorkflowsValidateInputsParamsSchema.parse(params),
      WorkflowsValidateInputsResultSchema,
    );
  }

  operatorPreflight(params: PreflightParams): Promise<PreflightResult> {
    return this.call("operator.preflight", OperatorPreflightParamsSchema.parse(params), OperatorPreflightResultSchema);
  }

  /* ---------- the plan reads (#169): what is coming and why it is not moving ---------- */

  /** Every plan in the store, each with its item counts per schedule classification. */
  plansList(params: Params<PlansListParams> = {}): Promise<PlansListResult> {
    return this.call(PLANS_LIST_METHOD, params, PlansListResultSchema);
  }

  /** One plan's header: requests, counts, risk matrix and scheduling policy. */
  planGet(params: PlanGetParams): Promise<PlanGetResult> {
    return this.call(PLAN_GET_METHOD, params, PlanGetResultSchema);
  }

  /** The schedule table, in schedule order, filtered and paged. */
  itemsList(params: Params<ItemsListParams> & { planId: string }): Promise<ItemsListResult> {
    return this.call(ITEMS_LIST_METHOD, params, ItemsListResultSchema);
  }

  /** What may run now, what waits and why, the waves and the critical path. */
  scheduleGet(params: ScheduleGetParams): Promise<ScheduleGetResult> {
    return this.call(SCHEDULE_GET_METHOD, params, ScheduleGetResultSchema);
  }

  /**
   * One item's place in the schedule, as lines. They are the scheduler's own words - the
   * same ones `orrery plan explain` prints - so the popover shows them rather than re-phrasing.
   */
  scheduleExplain(params: ScheduleExplainParams): Promise<ScheduleExplainResult> {
    return this.call(SCHEDULE_EXPLAIN_METHOD, params, ScheduleExplainResultSchema);
  }

  /** The dependency edges, each with the scheduler's live evaluation beside its stored status. */
  dependenciesList(params: Params<DependenciesListParams> & { planId: string }): Promise<DependenciesListResult> {
    return this.call(DEPENDENCIES_LIST_METHOD, params, DependenciesListResultSchema);
  }

  /** The risk register with scores and levels, plus the matrix and the plan's appetite. */
  risksList(params: Params<RisksListParams> & { planId: string }): Promise<RisksListResult> {
    return this.call(RISKS_LIST_METHOD, params, RisksListResultSchema);
  }

  /** The decisions, their matrices and the work items each one gates. */
  decisionsList(params: Params<DecisionsListParams> & { planId: string }): Promise<DecisionsListResult> {
    return this.call(DECISIONS_LIST_METHOD, params, DecisionsListResultSchema);
  }

  /** One page of the plan's audit trail, forwards or backwards by sequence number. */
  journalList(params: Params<JournalListParams> & { planId: string }): Promise<JournalListResult> {
    return this.call(JOURNAL_LIST_METHOD, params, JournalListResultSchema);
  }

  /* ---------- the plan writes (#169, #88) ---------- */

  /** Waive a dependency: a person saying this edge no longer has to hold. */
  dependenciesWaive(params: DependenciesWaiveParams): Promise<DependenciesWaiveResult> {
    return this.call(DEPENDENCIES_WAIVE_METHOD, params, DependenciesWaiveResultSchema);
  }

  /** Record a choice. `recommended` comes back beside it when the decision has a matrix. */
  decisionsDecide(params: DecisionsDecideParams): Promise<DecisionsDecideResult> {
    return this.call(DECISIONS_DECIDE_METHOD, params, DecisionsDecideResultSchema);
  }

  /** Clear a choice, and with it every dependency the choice had satisfied (#104). */
  decisionsReopen(params: DecisionsReopenParams): Promise<DecisionsReopenResult> {
    return this.call(DECISIONS_REOPEN_METHOD, params, DecisionsReopenResultSchema);
  }

  /** Move a risk along its lifecycle; accepting one releases the items it held. */
  risksUpdate(params: RisksUpdateParams): Promise<RisksUpdateResult> {
    return this.call(RISKS_UPDATE_METHOD, params, RisksUpdateResultSchema);
  }

  /**
   * Take a work item away from the run that claimed it. Refused while that run could still
   * resume unless `force`; `ClaimView.owner.releasable` predicts which it will be, so the
   * confirmation can say so before the call rather than after it.
   */
  claimsRelease(params: Params<ClaimsReleaseParams> & { workItemId: string }): Promise<ClaimsReleaseResult> {
    return this.call(CLAIMS_RELEASE_METHOD, params, ClaimsReleaseResultSchema);
  }

  /* ---------- the control methods: the calls that write ---------- */

  /**
   * Answer a gate or a permission ask. The answer is an option *id*; `always` also writes
   * the standing rule into the workspace sidecar and the result says what was written.
   *
   * Slow on purpose when `resume` is left at its default: the daemon re-drives the run
   * under its lease and answers once the run parks again or finishes, so this call is open
   * for as long as the run is moving. Nothing here times it out — the notification stream
   * is what a screen watches meanwhile.
   */
  inputsAnswer(
    params: Params<InputsAnswerParams> & { requestId: string; optionId: string },
  ): Promise<InputsAnswerResult> {
    return this.call(INPUTS_ANSWER_METHOD, params, InputsAnswerResultSchema);
  }

  /** Re-drive a parked run. Answers when it parks again or finishes, never mid-flight. */
  async runsResume(params: RunsResumeParams): Promise<RunsResumeResult> {
    try {
      return await this.call(RUNS_RESUME_METHOD, params, RunsResumeResultSchema);
    } catch (error) {
      observeOwnedDiagnostic(this.options.onDiagnostic, "resume", "resume_failed");
      throw error;
    }
  }

  /**
   * What recovering a stopped run would do (#357): the options, the checkpoints, the steps
   * whose effect is uncertain, and what has drifted since. A read, served from store facts.
   */
  runsRecovery(params: RunsRecoveryParams): Promise<RunsRecoveryResult> {
    return this.call(RUNS_RECOVERY_METHOD, params, RunsRecoveryResultSchema);
  }

  /** Record a person's review of a step whose side effect is uncertain: run it again, or abandon it. */
  runsReviewEffect(params: RunsReviewEffectParams): Promise<RunsReviewEffectResult> {
    return this.call(RUNS_REVIEW_EFFECT_METHOD, params, RunsReviewEffectResultSchema);
  }

  /** Restore an interrupted step's files to its Claude Code file checkpoint (#1139). */
  runsRestoreFiles(params: RunsRestoreFilesParams): Promise<RunsRestoreFilesResult> {
    return this.call(RUNS_RESTORE_FILES_METHOD, params, RunsRestoreFilesResultSchema);
  }

  /** A running step's live agent session and what it reports (#1144). A read that asks the agent. */
  runsLiveSession(params: RunsLiveSessionParams): Promise<RunsLiveSessionResult> {
    return this.call(RUNS_LIVE_SESSION_METHOD, params, RunsLiveSessionResultSchema);
  }

  /** One live control on a running step's agent session (#1144). A write. */
  runsControlSession(params: RunsControlSessionParams): Promise<RunsControlSessionResult> {
    return this.call(RUNS_CONTROL_SESSION_METHOD, params, RunsControlSessionResultSchema);
  }

  /**
   * Start a checkpoint attempt of a failed run through retry-safe admission. The same
   * `idempotencyKey` answers with the same attempt, so a caller that lost the answer sends
   * the call again with the key it already used rather than a new one.
   */
  runsRecover(params: RunsRecoverParams): Promise<RunsRecoverResult> {
    return this.call(RUNS_RECOVER_METHOD, params, RunsRecoverResultSchema);
  }

  /**
   * Finish a checkpoint attempt whose receipt was a recoverable failure: `admissions.reconcile`,
   * for a checkpoint receipt only, creates the attempt it reserved, or keeps failing if that
   * reservation was retired. The
   * answer is flattened to `runs.recover`'s own shape so one reader handles both.
   */
  async runsRecoverReconcile(params: {
    operationId: string;
    expectedScope?: { principalId: string; workspaceId: string };
  }): Promise<RunsRecoverResult> {
    // `kind` makes the daemon refuse any other receipt before it reconciles anything (#357).
    const answer = await this.call(
      ADMISSIONS_RECONCILE_METHOD,
      { ...params, kind: "run.recover" },
      AdmissionRetryResultSchema,
    );
    if (answer.state === "in-progress") return answer;
    const receipt = answer.result && typeof answer.result === "object" ? answer.result : {};
    return RunsRecoverResultSchema.parse({ ...receipt, operationId: answer.operationId });
  }

  /** Stop a run, with the reason recorded on `run.cancelled`. */
  runsCancel(params: RunsCancelParams): Promise<RunsCancelResult> {
    return this.call(RUNS_CANCEL_METHOD, params, RunsCancelResultSchema);
  }

  /**
   * Start a run of a registered workflow (#178). `vars` is merged over the workflow's own,
   * exactly as `orrery run --var` merges them; the palette's picker sends none, so a run
   * started from the app runs on the workflow's defaults.
   *
   * It answers as soon as the run exists — `runId` and the summary — rather than when the
   * run finishes, so the caller navigates to a run that is already moving.
   */
  runsStart(params: Params<RunsStartParams> & { workflowId: string }): Promise<RunsStartResult> {
    return this.call(RUNS_START_METHOD, params, RunsStartResultSchema);
  }

  /**
   * Write one configuration document. `expectedRevision` is the `revision` of the view this
   * edit was made against; a daemon whose bytes have moved answers `CONFIG_STALE` rather
   * than overwriting whatever landed in between. Exactly one of `text` and `patch`, and
   * `patch` is the one that keeps the YAML's comments.
   */
  configSet(params: ConfigSetParams): Promise<ConfigSetResult> {
    return this.call(CONFIG_SET_METHOD, params, ConfigSetResultSchema);
  }

  /**
   * Save a plain-language rule a person wrote or accepted (protocol 2.12, #701). The daemon
   * appends it to the permission sidecar after every hand-written rule; it allows nothing on
   * its own, only what a judge decides it covers, one call at a time.
   */
  permissionsSaveJudgedRule(params: PermissionsSaveJudgedRuleParams): Promise<PermissionsSaveJudgedRuleResult> {
    return this.call(PERMISSIONS_SAVE_JUDGED_RULE_METHOD, params, PermissionsSaveJudgedRuleResultSchema);
  }

  /**
   * Where the plain-language rule judge's setup stands (protocol 2.12, #701): read-only. A daemon
   * from 2.170 on is told which protocol this app reads; an earlier one refuses that parameter.
   */
  async judgeStatus(): Promise<JudgeStatusResult> {
    const { protocol } = await this.hello("orrery-app/judge-status");
    const params = judgePlatformKnown(protocol) ? { protocol: PROTOCOL_VERSION } : {};
    return this.call(JUDGE_STATUS_METHOD, params, JudgeStatusResultSchema);
  }

  /**
   * Paired phones and the pairings still open (protocol 2.120, #472; experimental flag
   * `mobile-companion`). Every devices method needs `devices.manage`, which only the owner
   * preset holds; a daemon with the flag off does not list them in `hello.methods`.
   */
  devicesList(): Promise<DevicesListResult> {
    return this.call(DEVICES_LIST_METHOD, {}, DevicesListResultSchema);
  }

  /** Open a pairing. The result's payload holds a bearer token: it is shown as a QR code and never logged. */
  devicesPairBegin(params: DevicesPairBeginParams): Promise<DevicesPairBeginResult> {
    return this.call(DEVICES_PAIR_BEGIN_METHOD, params, DevicesPairBeginResultSchema);
  }

  /** Confirm a claimed pairing with the six-digit code the owner compared on both screens. */
  devicesPairConfirm(params: DevicesPairConfirmParams): Promise<DevicesPairConfirmResult> {
    return this.call(DEVICES_PAIR_CONFIRM_METHOD, params, DevicesPairConfirmResultSchema);
  }

  devicesRename(params: DevicesRenameParams): Promise<DevicesRenameResult> {
    return this.call(DEVICES_RENAME_METHOD, params, DeviceResultSchema);
  }

  /** Revoke an enrolled device, or cancel a pairing that has not finished, by its enrollment id. */
  devicesRevoke(params: DevicesRevokeParams): Promise<DevicesRevokeResult> {
    return this.call(DEVICES_REVOKE_METHOD, params, DevicesRevokeResultSchema);
  }

  /**
   * Set an enrolled device's mode alone (#476, `devices.setMode`, protocol 2.171): `commands` lets
   * it cancel runs and answer continue-or-stop gates, each confirmed on the iPhone with Face ID or
   * passcode (other gates stay on the desktop). The daemon keeps the artifact-body grant it holds, in the same transaction. Called
   * only while `hello.methods` lists it; a daemon without it is never sent `devices.setPolicy` in
   * its place.
   */
  devicesSetMode(params: DevicesSetModeParams): Promise<DevicesSetModeResult> {
    return this.call(DEVICES_SET_MODE_METHOD, params, DeviceResultSchema);
  }

  /**
   * The daemon dashboard's owner reads and acts (#2017, #2018; experimental flag `daemon-dashboard`),
   * each offered by the renderer only while `hello.methods` lists it: whether the dashboard is
   * served and where, its open browser sessions and their revocation, and the browsers waiting for
   * approve-in-app sign-in with approval and denial. No answer carries a token.
   */
  dashboardStatus(): Promise<DashboardStatusResult> {
    return this.call(DASHBOARD_STATUS_METHOD, {}, DashboardStatusResultSchema);
  }

  dashboardSessionsList(): Promise<DashboardSessionsListResult> {
    return this.call(DASHBOARD_SESSIONS_LIST_METHOD, {}, DashboardSessionsListResultSchema);
  }

  dashboardSessionsRevoke(params: DashboardSessionsRevokeParams): Promise<DashboardSessionsRevokeResult> {
    return this.call(DASHBOARD_SESSIONS_REVOKE_METHOD, params, DashboardSessionsRevokeResultSchema);
  }

  dashboardSignInPending(): Promise<DashboardSignInPendingResult> {
    return this.call(DASHBOARD_SIGNIN_PENDING_METHOD, {}, DashboardSignInPendingResultSchema);
  }

  dashboardSignInApprove(params: DashboardSignInApproveParams): Promise<DashboardSignInApproveResult> {
    return this.call(DASHBOARD_SIGNIN_APPROVE_METHOD, params, DashboardSignInApproveResultSchema);
  }

  dashboardSignInDeny(params: DashboardSignInDenyParams): Promise<DashboardSignInDenyResult> {
    return this.call(DASHBOARD_SIGNIN_DENY_METHOD, params, DashboardSignInDenyResultSchema);
  }

  /** The workspace's delegation remotes and what each enrollment record says (protocol 2.13, #1206). */
  remotesList(): Promise<RemotesListResult> {
    return this.call(REMOTES_LIST_METHOD, {}, RemotesListResultSchema);
  }

  /**
   * One remote as the daemon resolves it now, with the binding `remotesEnroll`'s `expect` is
   * checked against (#1229). Only on a daemon that lists `remotes.binding`.
   */
  remotesBinding(params: RemotesBindingParams): Promise<RemotesBindingResult> {
    return this.call(REMOTES_BINDING_METHOD, params, RemotesBindingResultSchema);
  }

  /**
   * The same, with the tailnet node the remote is bound to (#1229, protocol 2.21): the only read
   * a daemon answers for a bound remote. Only on a daemon that lists `remotes.tailnetBinding`.
   */
  remotesTailnetBinding(params: RemotesBindingParams): Promise<RemotesTailnetBindingResult> {
    return this.call(REMOTES_TAILNET_BINDING_METHOD, params, RemotesTailnetBindingResultSchema);
  }

  /**
   * The remote as an enrollment is reviewed (#1229): `remotes.tailnetBinding` where the daemon
   * answers it, so a remote bound to a tailnet node comes with its node; otherwise
   * `remotes.binding`, which a daemon that can bind remotes refuses for a bound one.
   */
  async remotesReview(params: RemotesBindingParams): Promise<RemotesTailnetBindingResult> {
    try {
      return await this.remotesTailnetBinding(params);
    } catch (error) {
      if (!(error instanceof DaemonClientError) || error.error.code !== "PROTOCOL_METHOD") throw error;
      return this.remotesBinding(params);
    }
  }

  /**
   * Enroll one of them through the daemon that owns the workspace (protocol 2.13, #1206): pins the
   * host keys the person gave and proves, or has the remote issue, the credential. A write.
   */
  remotesEnroll(params: RemotesEnrollParams): Promise<RemotesEnrollResult> {
    return this.call(REMOTES_ENROLL_METHOD, params, RemotesEnrollResultSchema);
  }

  /** Every configured agent's handshake health, with what is claimed right now beside it. */
  agentsList(params: Params<AgentsListParams> = {}): Promise<AgentsListResult> {
    return this.call(AGENTS_LIST_METHOD, params, AgentsListResultSchema);
  }

  /**
   * Handshake with one agent from the daemon and record the result (#1361). A failed
   * handshake is a result, not an error: `ok: false` with the reason.
   */
  agentsPing(params: AgentsPingParams): Promise<AgentsPingResult> {
    return this.call(AGENTS_PING_METHOD, params, AgentsPingResultSchema);
  }

  /**
   * An advisory snapshot of the daemon's own machine (#490, #492): CPU, memory, swap and disk
   * headroom. Answered only to a credential that holds `host.telemetry.read`; a daemon refuses a
   * second read within five seconds of the last one, which is an error here, not a reading. A
   * daemon whose `hello` lists the method in `hostReadingMethods` is told which protocol this app
   * reads, so a Windows or macOS one sends its CPU and memory (#1819); any other refuses that parameter.
   */
  async operatorHostResources({ target }: OperatorHostResourcesParams): Promise<HostResourceSnapshot> {
    const hello = await this.hello("orrery-app/host-resources");
    const params = takesHostReader(hello, OPERATOR_HOST_RESOURCES_METHOD)
      ? { target, protocol: PROTOCOL_VERSION }
      : { target };
    return this.call(OPERATOR_HOST_RESOURCES_METHOD, params, OperatorHostResourcesResultSchema);
  }

  /** Whether presets' or configured agents' commands resolve on the daemon's machine (#1370); nothing runs. */
  agentsDetect(params: AgentsDetectParams = {}): Promise<AgentsDetectResult> {
    return this.call(AGENTS_DETECT_METHOD, params, AgentsDetectResultSchema);
  }

  /**
   * A connection of its own to this daemon's socket (#1903, the coordinator relay), carrying this
   * client's credential exactly as the push stream does, over the same transport. Nothing is sent on
   * it: the caller speaks for itself and closes it. Throws, with nothing opened, when the credential
   * may not go to this destination.
   */
  openSocket(handlers: SocketHandlers): SocketHandle {
    const token = this.options.auth?.read();
    if (this.options.requireAuthentication && !token)
      throw new DaemonClientError({ code: "AUTH_REQUIRED", message: "Remote daemon requires an explicit credential" });
    assertCredentialDestination(this.socketUrl, token);
    return (this.options.socket ?? webSocketFactory)(
      this.socketUrl,
      handlers,
      token ? socketProtocols(token) : undefined,
    );
  }

  /**
   * Open a push stream. Connects immediately and keeps itself connected: the returned
   * subscription reconnects with backoff and resubscribes from the last sequence number it
   * saw, so the caller gets a stream with gaps in *time* and none in content. Call `close()`
   * on it when the screen behind it goes away.
   */
  subscribe(opts: Omit<DaemonSubscriptionOptions, "url" | "auth">): DaemonSubscription {
    return new DaemonSubscription({
      ...opts,
      url: this.socketUrl,
      verify: async (isCurrent) => {
        const hello = await this.hello("orrery-app/subscription", false);
        if (!isCurrent()) return undefined;
        this.options.onHello?.(hello);
        if (!appSpeaks(hello.protocol)) {
          throw new DaemonClientError({ code: "PROTOCOL_VERSION", message: "Daemon protocol mismatch" });
        }
        return hello.identity;
      },
      ...(this.options.auth ? { auth: { tokens: this.options.auth } } : {}),
      ...(this.options.socket ? { socket: this.options.socket } : {}),
    });
  }
}
