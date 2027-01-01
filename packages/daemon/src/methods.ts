/** Typed daemon dispatch, including opt-in authenticated operator projections. */
import { createOperatorMutationMethods, type OperatorMutationComposition } from "./operator-mutations.js";
import { createOperatorSessionMethods } from "./operator-sessions.js";
import { z } from "zod";
import type { OperatorReadModel } from "./operator-read-model.js";
import type { ContinuationAdmissionModel, ContinuationAccess } from "./continuation-admission.js";
import {
  announcedCapabilities,
  RunsContinueParamsSchema,
  legacyVersionField,
  ContinuationsGetParamsSchema,
  ContinuationsReconcileParamsSchema,
  deploymentForReader,
  type Deployment,
  type StoreStatus,
} from "@orrery/protocol";
import type { SearchScope } from "./search-model.js";
import {
  OPERATOR_METHODS,
  OperatorTargetSchema,
  OperatorPreflightParamsSchema,
  OperatorArtifactParamsSchema,
  type OperatorPageParams,
} from "@orrery/protocol";
/**
 * The method table: one entry per protocol method, each validating its params with the
 * schema the protocol package publishes and returning a result the same package types.
 * The transport is deliberately unaware of what any method does; adding a method is one
 * entry here plus its schemas in `@orrery/protocol`.
 *
 * The read methods need a projection of a store, which a daemon may not have (`hello` alone
 * is a valid daemon, and is what `orrery serve` outside a configured workspace can offer). So
 * `MethodContext.reads` is optional and every read method starts by demanding it; a client
 * that checked `capabilities`/`methods` in the handshake never sees that error.
 *
 * The control methods (`MethodContext.control`) and the agent methods
 * (`MethodContext.agents`) are optional in the same way and for a stronger reason: a daemon
 * started with `--read-only` has no `control`, so its methods are not in this table at all
 * and `hello.methods` does not list them. "Absent" and "present but refusing" are different
 * promises, and a client that has to hide a button needs the first one.
 */
import {
  RUNS_CONTROL_SESSION_METHOD,
  RUNS_LIVE_SESSION_METHOD,
  RunsControlSessionParamsSchema,
  RunsLiveSessionParamsSchema,
  type RunsControlSessionParams,
  type RunsControlSessionResult,
  type RunsLiveSessionParams,
  type RunsLiveSessionResult,
} from "@orrery/protocol";
import {
  CONFIG_APPLY_METHOD,
  FILE_FIELDS,
  FILES_STAT_METHOD,
  ConfigApplyParamsSchema,
  type ConfigApplyParams,
  type ConfigApplyResult,
} from "@orrery/protocol";

import {
  InputsReviseParamsSchema,
  InputsReplaceRevisionParamsSchema,
  InputsRevisionPendingParamsSchema,
  RevisionBoundaryViewSchema,
} from "@orrery/protocol";
import type { RevisionInputService, RevisionAccess, RevisionBoundary } from "@orrery/engine";
import { revisionAuthority } from "./revision-input.js";
import type { SubmissionAuthority } from "@orrery/core";
import {
  RequestsSubmitParamsSchema,
  RequestsAdmissionParamsSchema,
  RequestsAdmissionsParamsSchema,
} from "@orrery/protocol";
import {
  RunsAdmitParamsSchema,
  AdmissionsFenceParamsSchema,
  AdmissionsFindParamsSchema,
  AdmissionsGetParamsSchema,
  AdmissionsReconcileParamsSchema,
} from "@orrery/protocol";
import {
  checkAdmissionScope,
  newAdmissionFence,
  type AdmissionRetryModel,
  type AdmissionAuthorities,
} from "./admission-retry.js";
import {
  eventTypeReadable,
  RUNS_RECOVER_METHOD,
  RUNS_RECOVERY_METHOD,
  RUNS_DRY_RUN_REPORT_METHOD,
  RunsDryRunReportParamsSchema,
  type RunsDryRunReportParams,
  type RunsDryRunReportResult,
  RUNS_REVIEW_EFFECT_METHOD,
  RunsRecoverParamsSchema,
  RunsRecoveryParamsSchema,
  RunsReviewEffectParamsSchema,
  type RunsRecoveryParams,
  type RunsRecoveryResult,
  type RunsReviewEffectParams,
  type RunsReviewEffectResult,
  RUNS_RESTORE_FILES_METHOD,
  RunsRestoreFilesParamsSchema,
  type RunsRestoreFilesParams,
  type RunsRestoreFilesResult,
} from "@orrery/protocol";
import type { RequestSubmissionModel } from "./request-submission.js";
import type { LiveAnswerAuthority, ExecutionResumeAuthority } from "@orrery/engine";
import type { Maintenance } from "./maintenance.js";
import { featureEnabled, isHookVia, OrreryError, type MutationActor } from "@orrery/core";
import { coordinatorToRecord, takesCoordinatorField } from "./coordinator/admit-field.js";
import {
  REMOTES_ENROLL_METHOD,
  DEVICES_LIST_METHOD,
  DEVICES_PAIR_BEGIN_METHOD,
  DEVICES_PAIR_CLAIM_METHOD,
  DEVICES_PAIR_CONFIRM_METHOD,
  DEVICES_PAIR_STATUS_METHOD,
  DEVICES_RENAME_METHOD,
  DEVICES_REVOKE_METHOD,
  DEVICES_SET_POLICY_METHOD,
  DEVICES_SET_MODE_METHOD,
  DevicesListParamsSchema,
  DevicesPairBeginParamsSchema,
  DevicesPairClaimParamsSchema,
  DevicesPairConfirmParamsSchema,
  DevicesPairStatusParamsSchema,
  DevicesRenameParamsSchema,
  DevicesRevokeParamsSchema,
  DevicesSetPolicyParamsSchema,
  DevicesSetModeParamsSchema,
  MOBILE_ARTIFACT_METHOD,
  MOBILE_RENEW_METHOD,
  MOBILE_CATALOG_METHOD,
  MOBILE_COMMAND_PREPARE_METHOD,
  MOBILE_COMMAND_SUBMIT_METHOD,
  MOBILE_COMMAND_GET_METHOD,
  MOBILE_FILE_PIECE_METHOD,
  MOBILE_FILE_STAT_METHOD,
  MOBILE_WATCH_METHOD,
  MOBILE_ATTENTION_METHOD,
  MOBILE_RUN_METHOD,
  MOBILE_RUNS_METHOD,
  MOBILE_SESSION_METHOD,
  MOBILE_PUSH_REGISTER_METHOD,
  MOBILE_PUSH_UNREGISTER_METHOD,
  MEMORY_ACCEPT_METHOD,
  MEMORY_ADD_METHOD,
  MEMORY_DIGEST_METHOD,
  MEMORY_FORGET_METHOD,
  MEMORY_REJECT_METHOD,
  MEMORY_UNDO_METHOD,
  MEMORY_DECLINE_PIN_METHOD,
  MemoryAcceptParamsSchema,
  MemoryDigestParamsSchema,
  MemoryRejectParamsSchema,
  MemoryUndoParamsSchema,
  MemoryDeclinePinParamsSchema,
  MEMORY_GET_METHOD,
  MEMORY_HISTORY_METHOD,
  MEMORY_LIST_METHOD,
  USAGE_SUMMARY_METHOD,
  UsageSummaryParamsSchema,
  type UsageSummaryParams,
  MEMORY_PIN_METHOD,
  MEMORY_SUPERSEDE_METHOD,
  MEMORY_UNPIN_METHOD,
  MemoryAddParamsSchema,
  MemoryForgetParamsSchema,
  MemoryGetParamsSchema,
  MemoryHistoryParamsSchema,
  MemoryLevelParamsSchema,
  MemoryListParamsSchema,
  MemorySupersedeParamsSchema,
  REMOTES_BINDING_METHOD,
  REMOTES_LIST_METHOD,
  REMOTES_TAILNET_BINDING_METHOD,
  RemotesBindingParamsSchema,
  RemotesEnrollParamsSchema,
  RemotesListParamsSchema,
} from "@orrery/protocol";
import type { RemotesModel } from "./delegation/remotes-model.js";
import type { MemoryModel } from "./memory-model.js";
import type { UsageModel } from "./usage-model.js";
import type { DeviceAdminAuthority, DevicePairingAuthority, DevicesModel } from "./devices-model.js";
import { mobileError, type MobileFacade, type MobileReadAuthority } from "./mobile-facade.js";
import type { MobileCommands } from "./mobile-commands.js";
import type { MobileFileMethods } from "./mobile-files.js";
import type { MobilePushRegistration } from "./push/registration.js";
import type { PeersModel } from "./peers-model.js";
import type { PeerBridgeModel } from "./delegation/peer-bridge-remote.js";
import { collaborationToRecord } from "./delegation/peer-bridge.js";
import { LOCAL_PRINCIPAL, type Principal } from "./auth/principal.js";
import {
  PEERS_MESSAGES_CANCEL_METHOD,
  PEERS_STEER_METHOD,
  PEERS_JOIN_METHOD,
  PEERS_SEND_METHOD,
  PEERS_INBOX_METHOD,
  PEERS_ACK_METHOD,
  PeersJoinParamsSchema,
  PeersSendParamsSchema,
  PeersInboxParamsSchema,
  PeersAckParamsSchema,
  PEERS_BRIDGE_PARTICIPANTS_METHOD,
  PEERS_BRIDGE_MIRROR_METHOD,
  PEERS_BRIDGE_CLOSE_MIRROR_METHOD,
  PEERS_BRIDGE_CLAIM_METHOD,
  PEERS_BRIDGE_CONFIRM_METHOD,
  PEERS_BRIDGE_RELEASE_METHOD,
  PEERS_BRIDGE_SEND_METHOD,
  PEERS_BRIDGE_COUNTERPARTS_METHOD,
  PeersBridgeParticipantsParamsSchema,
  PeersBridgeMirrorParamsSchema,
  PeersBridgeCloseMirrorParamsSchema,
  PeersBridgeClaimParamsSchema,
  PeersBridgeConfirmParamsSchema,
  PeersBridgeReleaseParamsSchema,
  PeersBridgeSendParamsSchema,
  PeersBridgeCounterpartsParamsSchema,
  PeersSteerParamsSchema,
  type PeersSteerParams,
  type PeersSteerResult,
  PEERS_MESSAGES_GET_METHOD,
  PEERS_MESSAGES_LIST_METHOD,
  PEERS_PARTICIPANTS_LIST_METHOD,
  PeersMessagesCancelParamsSchema,
  PeersMessagesGetParamsSchema,
  PeersMessagesListParamsSchema,
  PeersParticipantsListParamsSchema,
} from "@orrery/protocol";
import type { CoordinatorModel } from "./coordinator-model.js";
import type { CoordinatorRelays } from "./coordinator/relay.js";
import { relayCredential, type RelayCredentialSource } from "./coordinator/relay-credential.js";
import { authForbidden } from "./auth/errors.js";
import { principalOf } from "./auth/guard.js";
import type { PrincipalPeersCaller, PrincipalPeersModel } from "./peers-principal.js";
import type { DraftInstance } from "./workflow-drafts.js";
import type { TriggersModel } from "./triggers-model.js";
import type { TriggersControl } from "./triggers-control.js";
import { evalsMethods, type EvalsMethodsSource } from "./evals/methods.js";
import type { IntakeModel } from "./intake-model.js";
import type { HookActor, HooksModel } from "./hooks-model.js";
import {
  COORDINATOR_CANCEL_TURN_METHOD,
  COORDINATOR_SEND_METHOD,
  COORDINATOR_STOP_METHOD,
  COORDINATOR_THREADS_CLOSE_METHOD,
  COORDINATOR_THREADS_GET_METHOD,
  COORDINATOR_THREADS_LIST_METHOD,
  COORDINATOR_THREADS_OPEN_METHOD,
  COORDINATOR_TOOLS_CALL_METHOD,
  COORDINATOR_ACTIONS_DECIDE_METHOD,
  COORDINATOR_ACTIONS_LIST_METHOD,
  COORDINATOR_DAEMONS_LIST_METHOD,
  COORDINATOR_RELAY_CREDENTIAL_METHOD,
  CoordinatorRelayCredentialParamsSchema,
  type CoordinatorRelayCredentialParams,
  COORDINATOR_RELAY_OFFER_METHOD,
  COORDINATOR_RELAY_RESULT_METHOD,
  CoordinatorRelayOfferParamsSchema,
  CoordinatorRelayResultParamsSchema,
  CoordinatorDaemonsListParamsSchema,
  COORDINATOR_MANDATES_LIST_METHOD,
  COORDINATOR_MANDATES_REVOKE_METHOD,
  COORDINATOR_WATCHES_CANCEL_METHOD,
  COORDINATOR_TOOLS_LIST_METHOD,
  CoordinatorActionsDecideParamsSchema,
  CoordinatorActionsListParamsSchema,
  CoordinatorMandatesListParamsSchema,
  CoordinatorMandatesRevokeParamsSchema,
  CoordinatorWatchesCancelParamsSchema,
  CoordinatorCancelTurnParamsSchema,
  CoordinatorSendParamsSchema,
  CoordinatorStopParamsSchema,
  CoordinatorThreadsCloseParamsSchema,
  CoordinatorThreadsGetParamsSchema,
  CoordinatorThreadsListParamsSchema,
  CoordinatorThreadsOpenParamsSchema,
  CoordinatorToolsCallParamsSchema,
  CoordinatorToolsListParamsSchema,
  INTAKE_GET_METHOD,
  INTAKE_LIST_METHOD,
  IntakeGetParamsSchema,
  IntakeListParamsSchema,
  TRIGGERS_GET_METHOD,
  TRIGGERS_LIST_METHOD,
  TRIGGERS_SET_ENABLED_METHOD,
  TRIGGERS_SETTLE_EFFECT_METHOD,
  TriggersSettleEffectParamsSchema,
  TriggersSetEnabledParamsSchema,
  TriggersGetParamsSchema,
  TriggersListParamsSchema,
  HOOKS_DELIVERIES_LIST_METHOD,
  HOOKS_DELIVERIES_RETRY_METHOD,
  HOOKS_GET_METHOD,
  HOOKS_LIST_METHOD,
  HOOKS_REVOKE_METHOD,
  HOOKS_TEST_METHOD,
  HOOK_FIELDS,
  hookDeliveryForReader,
  hooksTestForReader,
  HOOKS_TRUST_METHOD,
  HooksDeliveriesListParamsSchema,
  HooksDeliveriesRetryParamsSchema,
  HooksGetParamsSchema,
  HooksListParamsSchema,
  HooksRevokeParamsSchema,
  HooksTestParamsSchema,
  HooksTrustParamsSchema,
} from "@orrery/protocol";
import { uiCatalogMethods } from "./ui/catalog-methods.js";
import { uiViewMethods } from "./ui/view-methods.js";
import { uiFeedbackMethods } from "./ui/feedback.js";
import type { UiViewService } from "./ui/view-service.js";
import { uiDataMethods, type UiDataMethodsOptions } from "./ui/data/method.js";
import { fileMethods } from "./files/methods.js";
import type { WorkspaceRead } from "./files/model.js";
import {
  SECRETS_CHECK_METHOD,
  JUDGE_STATUS_METHOD,
  JudgeStatusParamsSchema,
  judgeStatusForReader,
  type JudgeStatusParams,
  type JudgeStatusResult,
  SECRETS_LIST_METHOD,
  SecretsCheckParamsSchema,
  SecretsListParamsSchema,
  type SecretsCheckParams,
  type SecretsCheckResult,
  type SecretsListResult,
  AGENTS_LIST_METHOD,
  AGENTS_PING_METHOD,
  AGENTS_DETECT_METHOD,
  AgentsDetectParamsSchema,
  type AgentsDetectParams,
  type AgentsDetectResult,
  ARTIFACTS_GET_METHOD,
  ARTIFACTS_LIST_METHOD,
  AgentsListParamsSchema,
  AgentsPingParamsSchema,
  ArtifactsGetParamsSchema,
  ArtifactsListParamsSchema,
  CLAIMS_LIST_METHOD,
  CLAIMS_RELEASE_METHOD,
  CONFIG_GET_METHOD,
  CONFIG_SET_METHOD,
  PERMISSIONS_SAVE_JUDGED_RULE_METHOD,
  PermissionsSaveJudgedRuleParamsSchema,
  ClaimsListParamsSchema,
  ClaimsReleaseParamsSchema,
  ConfigGetParamsSchema,
  ConfigSetParamsSchema,
  DECISIONS_DECIDE_METHOD,
  DECISIONS_LIST_METHOD,
  DECISIONS_REOPEN_METHOD,
  DEPENDENCIES_LIST_METHOD,
  DEPENDENCIES_WAIVE_METHOD,
  DecisionsDecideParamsSchema,
  DecisionsListParamsSchema,
  DecisionsReopenParamsSchema,
  DependenciesListParamsSchema,
  DependenciesWaiveParamsSchema,
  HELLO_METHOD,
  hostReadingMethodsOf,
  HelloParamsSchema,
  INPUTS_ANSWER_METHOD,
  INPUTS_LIST_METHOD,
  ITEMS_LIST_METHOD,
  InputsAnswerParamsSchema,
  InputsListParamsSchema,
  ItemsListParamsSchema,
  JOURNAL_LIST_METHOD,
  JournalListParamsSchema,
  PLANS_LIST_METHOD,
  PLAN_GET_METHOD,
  PlanGetParamsSchema,
  PlansListParamsSchema,
  RISKS_LIST_METHOD,
  RISKS_UPDATE_METHOD,
  RUNS_CANCEL_METHOD,
  RUNS_EVENTS_METHOD,
  RUNS_GET_METHOD,
  RUNS_LIST_METHOD,
  RUNS_RESUME_METHOD,
  RUNS_START_METHOD,
  RisksListParamsSchema,
  RisksUpdateParamsSchema,
  RunsCancelParamsSchema,
  RunsEventsParamsSchema,
  RunsGetParamsSchema,
  RunsListParamsSchema,
  RunsResumeParamsSchema,
  RunsStartParamsSchema,
  SCHEDULE_EXPLAIN_METHOD,
  SCHEDULE_GET_METHOD,
  SUBSCRIBE_METHOD,
  DASHBOARD_WATCH_METHOD,
  DashboardWatchParamsSchema,
  ScheduleExplainParamsSchema,
  ScheduleGetParamsSchema,
  SubscribeParamsSchema,
  UNSUBSCRIBE_METHOD,
  UnsubscribeParamsSchema,
  WORKFLOWS_GET_METHOD,
  WORKFLOWS_LIST_METHOD,
  WorkflowsGetParamsSchema,
  WorkflowsListParamsSchema,
  PROTOCOL_WINDOW,
  describeProtocolRefusal,
  negotiateProtocol,
  isCompatible,
  type AgentsListParams,
  type HelloParams,
  SEARCH_METHOD,
  SearchParamsSchema,
  type SearchParams,
  type SearchResult,
  type ProtocolWindow,
  type AgentsListResult,
  type AgentsPingParams,
  type AgentsPingResult,
  type ArtifactsGetResult,
  type ArtifactsListResult,
  type ClaimsListResult,
  type ClaimsReleaseParams,
  type ClaimsReleaseResult,
  type ConfigGetParams,
  type ConfigGetResult,
  type ConfigSetParams,
  type PermissionsSaveJudgedRuleParams,
  type PermissionsSaveJudgedRuleResult,
  type ConfigSetResult,
  type DaemonCapability,
  type DecisionsDecideParams,
  type DecisionsDecideResult,
  type DecisionsListResult,
  type DecisionsReopenParams,
  type DecisionsReopenResult,
  type DependenciesListResult,
  type DependenciesWaiveParams,
  type DependenciesWaiveResult,
  type HelloResult,
  type InputsAnswerParams,
  type InputsAnswerResult,
  type InputsListResult,
  type PendingRevisionsDiscovery,
  type ItemsListResult,
  type JournalListResult,
  type PlanGetResult,
  type PlansListParams,
  type PlansListResult,
  type RisksListResult,
  type RisksUpdateParams,
  type RisksUpdateResult,
  type RunsCancelParams,
  type RunsCancelResult,
  type RunsEventsResult,
  type RunsGetResult,
  type RunsListResult,
  type RunsResumeParams,
  type RunsResumeResult,
  type RunsStartParams,
  type RunsStartResult,
  type ScheduleExplainResult,
  type ScheduleGetResult,
  type SubscribeParams,
  type SubscribeResult,
  type UnsubscribeParams,
  type UnsubscribeResult,
  type WorkflowsGetResult,
  type WorkflowsListResult,
} from "@orrery/protocol";
import type { ZodType } from "zod";
import {
  WORKFLOWS_VALIDATE_INPUTS_METHOD,
  WorkflowsValidateInputsParamsSchema,
  type WorkflowsValidateInputsParams,
  type WorkflowsValidateInputsResult,
} from "@orrery/protocol";
import type { WorkflowInputsModel } from "./workflow-inputs.js";
import type { AgentModel } from "./agent-model.js";
import type { ConfigModel } from "./config-model.js";
import type { ControlModel, OperatorDecisionTarget } from "./control.js";
import type { OperatorCommandModel } from "./operator-commands.js";
import type { CancelGuard } from "@orrery/engine";
import type { RetryAuthority } from "../../core/src/model/admission-retry.js";
import type { PlanControlModel } from "./plan-control.js";
import type { PlanModel } from "./plan-model.js";
import type { ReadModel, RunListScope } from "./read-model.js";
import type { PlanChangeSource, SubscriptionSource } from "./subscriptions.js";

import type { LiveInputChangeSource } from "./live-input-notifications.js";
import { templateMethods } from "./template-methods.js";
import { dashboardMethods, type DashboardFacadeSource } from "./dashboard/facade.js";
import { dashboardOwnerMethods, type DashboardOwnerSource } from "./dashboard/owner.js";
import type { DashboardSignInChangeSource } from "./subscriptions.js";
import { workflowDraftMethods } from "./workflow-draft-methods.js";
import { detectAgentCommands } from "./agent-detect.js";

export interface MethodContext {
  /**
   * What an authenticated caller may read, installed by the guard on every invocation:
   * whether it may walk every run or only one it named and the guard authorized, and whether
   * it holds `artifacts.read`. Methods that scan across runs (`search`) narrow their scan
   * with it rather than filtering afterwards.
   */
  readScope?: SearchScope;
  /**
   * Set by the guard for a caller restricted in its runs (#366): whether it may see a run. A
   * plan read that would look inside an item's run asks this first.
   */
  planRunVisible?: (runId: string) => Promise<boolean>;
  /**
   * Set by the guard for a plan-scoped caller (#366): which plans `plans.list` may build a view
   * of. The plan model filters by it before it reads a plan's snapshot.
   */
  planScope?: (plan: { id: string; key: string }) => boolean;
  /**
   * Set by the guard for `files.*` (#2539): writes one read of a workspace file to the audit log as
   * this caller. Without it no workspace file is served.
   */
  recordWorkspaceRead?: ((read: WorkspaceRead) => void) | undefined;
  /**
   * Set by the guard for `files.list` (#2544): this caller could read files of a run's workspace, so
   * they are listed for it. Without it they are withheld.
   */
  listsWorkspaceFiles?: boolean | undefined;
  /**
   * Which runs `runs.list`, `inputs.list`, `claims.list` and a store-wide `artifacts.list` may
   * show, installed by the guard for a restricted caller (#367). The read model filters
   * through it before it reads a run's log, so the list costs what the caller can see.
   */
  listScope?: RunListScope;
  /**
   * The protocols this daemon answers `hello` in (#880). Absent means this build's own
   * `PROTOCOL_WINDOW`; a test sets it to stand a daemon one major ahead of its clients.
   */
  protocolWindow?: ProtocolWindow;
  /**
   * Set only by the daemon's coordinator execution path (`startDaemon`), never from a request: for a
   * workflow draft call covered by a draft's approval (#1891), the check the draft service asks at
   * the effect boundary, inside the draft's lock, with the caller's draft as it is then
   * (`DraftCaller.instance`). It throws to refuse.
   */
  coordinatorDraftInstance?: ((draft: DraftInstance | undefined) => void) | undefined;
  /**
   * Set only by the daemon's coordinator execution path (`startDaemon`), never from a request: for a
   * view revision covered by the view's approval in a thread (#1974), the check `ui.views.save` asks
   * under the view journal's write lock before anything is written. It throws to refuse.
   */
  coordinatorWriteCheck?: (() => void) | undefined;
  /**
   * Set only by the daemon's coordinator read path (`startDaemon`), never from a request: the
   * coordinator thread a read is made for (#1890), which a principal participant's inbox and
   * acknowledge act as. The thread's owner must be the caller, checked again by the model.
   */
  coordinatorThread?: string | undefined;
  /** Guard-owned current workspace authority, rechecked after reads and under the config writer lock. */
  configurationAuthority?: (write: boolean, read?: boolean, grant?: boolean) => Promise<void>;
  /** Internal authenticated mount; never a collector constructed by the method table. */
  hostResourceRead?: (params: unknown, invocation: MethodContext) => Promise<unknown>;
  /**
   * `secrets.list` and `secrets.check` (#336), answered for the caller's current principal.
   * The transport-authenticated principal is resolved by the server, never by the table.
   */
  secretsRead?: {
    list(invocation: MethodContext): Promise<SecretsListResult>;
    check(params: SecretsCheckParams, invocation: MethodContext): Promise<SecretsCheckResult>;
  };
  /** `judge.status` (#701), answered for the caller's current principal. */
  judgeStatus?: (invocation: MethodContext) => Promise<JudgeStatusResult>;
  /**
   * `remotes.list` and `remotes.enroll` (#1206): delegation remotes enrolled by this daemon, the
   * route a first-run app workspace admits. Absent on a `--read-only` daemon.
   */
  remotes?: RemotesModel;
  /**
   * Project memory (#1397), present only while the `project-memory` flag is on: its two reads
   * always, its writes only beside `control` (never `--read-only`). Each call names the actor
   * the guard bound to it, never one from the params.
   */
  memory?: MemoryModel | undefined;
  /** The usage ledger (#345), present only while the `usage-ledger` flag is on. */
  usage?: Pick<UsageModel, "summary"> | undefined;
  /**
   * Device pairing, inventory and revocation (#472), present only while the `mobile-companion`
   * flag is on. `admin` and `pairing` resolve the caller the transport verified, as it is now:
   * the owner holding `devices.manage`, or the phone's pairing credential.
   */
  devices?:
    | {
        model: DevicesModel;
        admin(invocation: MethodContext): DeviceAdminAuthority;
        pairing(invocation: MethodContext): DevicePairingAuthority;
      }
    | undefined;
  /**
   * The mobile read facade (#472), present only while the `mobile-companion` flag is on and the
   * daemon has the sources it reads. `authority` resolves the device the transport verified, as
   * it is each time it is asked.
   */
  mobile?:
    | {
        facade: MobileFacade;
        authority(invocation: MethodContext): MobileReadAuthority;
        /** The command surface (#476, protocol 2.124), when this daemon serves it. */
        commands?: MobileCommands | undefined;
        /** A run's files (#2548, protocol 2.198), only while the `remote-files` flag is on too. */
        files?: MobileFileMethods | undefined;
        /**
         * The `mobile.invalidated` feed (protocol 2.122), for the socket: the authority of the
         * device a connection verified, and the Authorizer's check on each notification.
         */
        feed?:
          | {
              authority(principal: Principal): MobileReadAuthority;
              allows(principal: Principal, method: string, params: Record<string, unknown>): Promise<boolean>;
            }
          | undefined;
        /** Push address registration (#475, protocol 2.123). */
        push?: MobilePushRegistration | undefined;
      }
    | undefined;
  /**
   * Peer collaboration's operator reads (#377, protocol 2.100), present only while the
   * `peer-collaboration` flag is on and the daemon has a peer service. The guard checks `runs.read`
   * on the named run before a call reaches the model.
   */
  peers?: PeersModel | undefined;
  /**
   * `peers.steer` (#1854, protocol 2.103): an operator's guidance into a step's running turn through
   * the engine's live delivery. Present only with the flag on and a peer runtime; a control, so a
   * `--read-only` daemon has no such method.
   */
  peerSteer?: ((params: PeersSteerParams, principalId: string) => Promise<PeersSteerResult>) | undefined;
  /**
   * 2.104 (#1890): a coordinator thread as a principal participant. Present only with both the
   * `peer-collaboration` and `coordinator` flags on, a peer service and a coordinator service; its
   * methods are in the table only beside `peers` and control.
   */
  principalPeers?: PrincipalPeersModel | undefined;
  /** 2.102: the delegation bridge's remote end (#376), present with `peers` and control. */
  peerBridge?: PeerBridgeModel | undefined;
  /**
   * The daemon dashboard's read facade (#2004, #2005), present only while the experimental
   * `daemon-dashboard` flag is on: every `dashboard.*` method, each built from the caller's own
   * guarded reads. Absent means none of them is in the table or `hello.methods`.
   */
  dashboardReads?: DashboardFacadeSource | undefined;
  /**
   * The owner's dashboard methods (#2017, protocol 2.98): `dashboard.status`,
   * `dashboard.sessions.list` and, where the daemon writes, `dashboard.sessions.revoke`. Present
   * only with the `daemon-dashboard` flag on and token authentication.
   */
  dashboardOwner?: DashboardOwnerSource | undefined;
  /**
   * The waiting approve-in-app sign-ins' change seam (#2018, protocol 2.106), for
   * `dashboard.signin.changed`. Present only where `dashboard.signin.pending` is answered: the
   * `daemon-dashboard` flag on, token authentication, a listener carrying the dashboard and a
   * daemon that writes.
   */
  dashboardSignIns?: DashboardSignInChangeSource | undefined;
  /**
   * The coordinator (#1880), present only while the `coordinator` flag is on: its reads always,
   * its writes only beside `control` (never `--read-only`). Each call names the actor the guard
   * bound to it, never one from the params.
   */
  coordinator?: CoordinatorModel | undefined;
  /**
   * A person's own agent-designed views (#1967), present only while the `agent-ui` flag is on
   * and the daemon authenticates its callers, since a view belongs to the principal whose
   * credential saved it. Its two reads always, its writes only when the service may write
   * (never `--read-only`). Each call names the actor the guard bound to it.
   */
  ui?: UiViewService | undefined;
  /**
   * The app relays (#1903, 2.90), present only beside the coordinator service and its linked daemons:
   * the socket answers `coordinator.relay.offer` and `coordinator.relay.result` with it.
   */
  coordinatorRelays?: CoordinatorRelays | undefined;
  /**
   * The app relay's credential (#1903, 2.90, on the app's bundled daemon): with token authentication
   * and the `coordinator` flag; `coordinator.relay.credential` is mounted only where the daemon writes.
   */
  coordinatorRelayCredentials?: RelayCredentialSource | undefined;
  /** Feedback triggers' reads (#1852), present only with `feedback-triggers` on and the stores wired. */
  triggers?: TriggersModel | undefined;
  /** The intake journal's reads (#1852), present only with `feedback-triggers` on and the journal wired. */
  intake?: IntakeModel | undefined;
  /** `triggers.setEnabled` (#1852, 2.81): flag on, a control source given, and never `--read-only`. */
  triggersControl?: TriggersControl | undefined;
  /** Whether the caller holds `triggers.manage` on its credential as it stands at this call; absent, nobody does. */
  mayManageTriggers?: ((invocation: MethodContext) => boolean) | undefined;
  /** Evals (#2474), present only with the `evals` flag on and a source wired. */
  evals?: EvalsMethodsSource | undefined;
  /**
   * A view's data (#1968), present only while the `agent-ui` flag is on and the daemon stores
   * views: where `ui.data.query` reads a stored revision, the per-principal rate limit, and the
   * path by which it calls this table again as its own caller. Installed by the server, which
   * owns the guarded table; a table built without one does not answer the method.
   */
  uiData?: UiDataMethodsOptions | undefined;
  /**
   * The hook reads (#1938, protocol 2.130), present only while the `hooks` flag is on. Both are
   * reads under `config.read`, so a `--read-only` daemon answers them too.
   */
  hooks?: HooksModel | undefined;
  /**
   * Who is acting on hooks (#1944), as the guard bound the call: the principal as it is now, and
   * where its audit line goes. Installed by the server beside `hooks` when it can act.
   */
  hookActor?: ((invocation: MethodContext) => HookActor) | undefined;
  operatorMutations?: OperatorMutationComposition | undefined;
  /** Internal exact decision guard; never parsed from legacy RPC params. */
  operatorDecisionTarget?: OperatorDecisionTarget | undefined;
  /**
   * Internal (#1887): the route a live control came by, set only by `operator.controlSession`
   * before it calls the guarded `runs.controlSession`; never parsed from RPC params.
   */
  liveControlRoute?: "operator" | "coordinator" | undefined;
  /** Internal keyed cancel guard and correlation (#474); never parsed from legacy RPC params. */
  operatorCancelGuard?: CancelGuard | undefined;
  /**
   * Keyed `operator.answer` and `operator.cancel` and `operator.commandStatus` (#474): their
   * claims in the shared retry journal. Absent without one; the unkeyed aliases need none.
   */
  operatorCommands?: OperatorCommandModel | undefined;
  /**
   * The keyed commands' retry authority for an invocation: its principal and persistent
   * workspace, and a check, repeated at every step and under the run's lease, of the credential
   * as it is now, the grant and access to the command's run.
   */
  operatorCommandAuthority?:
    | ((
        invocation: MethodContext,
        permission: "inputs.answer" | "runs.control",
      ) => Promise<RetryAuthority<{ runId: string }>>)
    | undefined;
  admissionExecution?:
    ((invocation: MethodContext, runId: string) => Promise<RunsGetResult["admissionExecution"]>) | undefined;
  continuationAdmissions?: ContinuationAdmissionModel | undefined;
  continuationAccess?: ((ctx: MethodContext) => Promise<ContinuationAccess>) | undefined;
  /** Bound to the original authenticated invocation; absent without production sources. */
  operatorReads?: { methods: readonly string[]; model(ctx: MethodContext): Promise<OperatorReadModel> };
  /** Only install after protected journal, #331 claims, exact attempt dispatch and live auth are wired. */
  revisionInputs?:
    | ((invocation: MethodContext) => Promise<{
        service: Pick<RevisionInputService, "submit" | "readPending" | "replacePending">;
        access: RevisionAccess;
      }>)
    | undefined;
  /** Authenticated optional enrichment; each run is authorized before protected reads. */
  revisionBoundaries?: ((invocation: MethodContext, runId: string) => Promise<readonly RevisionBoundary[]>) | undefined;
  /** Current input-read authorization; filters rows before projecting restriction-only action IDs. */
  inputRevisionRestrictions?:
    | ((
        invocation: MethodContext,
        inputs: InputsListResult["inputs"],
        revisionRunIds: readonly string[],
      ) => Promise<{
        inputs: InputsListResult["inputs"];
        recheck(): Promise<void>;
      }>)
    | undefined;
  pendingRevisionDiscovery?:
    ((invocation: MethodContext, runIds: readonly string[]) => Promise<PendingRevisionsDiscovery>) | undefined;
  liveInputs?: LiveInputChangeSource | undefined;
  liveAnswerAuthority?: LiveAnswerAuthority;
  executionResumeAuthority?: ExecutionResumeAuthority;
  requestSubmissions?: RequestSubmissionModel | undefined;
  admissionRetries?: AdmissionRetryModel | undefined;
  admissionAuthorities?: ((ctx: MethodContext) => Promise<AdmissionAuthorities>) | undefined;
  submissionWorkspaceId?: string | undefined;
  requestSubmissionAuthority?: ((ctx: MethodContext) => Promise<SubmissionAuthority>) | undefined;
  identity?: { workspaceId: string; instanceId: string };
  /** Set only by the authenticating guard, never read from RPC params. */
  mutationActor?: MutationActor | undefined;
  /** Side-effect-free launch preflight, using the same resolver as admission. */
  workflowInputs?: WorkflowInputsModel | undefined;
  /** Server-bound per-call ownership handoff; never parsed from RPC params. */
  attributeStartedRun?: ((runId: string) => void | Promise<void>) | undefined;
  /**
   * Set only by the authenticating guard (#183): recheck, against the caller's current
   * credential, the authority a dry run of `workflowId` needs - the draft permissions, launch
   * and the workflow scope - immediately before the simulation is created.
   */
  dryRunAuthority?: ((workflowId: string) => Promise<void>) | undefined;
  /**
   * Set only by the authenticating guard (#2446): recheck, against the caller's current credential,
   * that it may read this run, for a method whose resource is not the run it names. It throws
   * `RUN_NOT_FOUND` for a hidden run, as for one that is not there.
   */
  runReadAuthority?: ((runId: string) => Promise<void>) | undefined;
  /** Orrery's own version, reported in `hello`. */
  orreryVersion: string;
  maintenance?: Maintenance | undefined;
  processId?: number | undefined;
  storeDir?: string | undefined;
  /**
   * How this daemon was installed, reported in `hello`: the managed server updater that launched
   * it (#879), or the container image it runs from (#1866, withheld below protocol 2.160).
   */
  deployment?: Deployment | undefined;
  /** The store's backend and the desktop app's SQLite switch (#339), reported in `hello`. */
  store?: StoreStatus | undefined;
  capabilities: readonly DaemonCapability[];
  /** The projection the read methods answer from. Without it they refuse; `hello` does not need it. */
  reads?: ReadModel | undefined;
  /**
   * The engine feed a subscription reads from. Present means this daemon runs a WebSocket
   * endpoint and advertises `subscribe`/`unsubscribe`; absent means it does not.
   */
  source?: SubscriptionSource | undefined;
  /**
   * The plan journal a `plan.changed` push is folded from - the store's own listener seam.
   * Present means store-wide subscriptions are woken when this process changes a plan;
   * absent means they are not, and a plan screen re-reads on its own.
   */
  planSource?: PlanChangeSource | undefined;
  /**
   * The writing half. Present means this daemon drives runs - it advertises `runs.control`,
   * answers the four control methods, and holds a lease on every run it touches. Absent is
   * `orrery serve --read-only`: the methods are not in the table and not in `hello.methods`.
   */
  control?: ControlModel | undefined;
  /**
   * The plan's writing half (#169, #88). Present exactly when `control` is - `--read-only` is
   * one switch, and a daemon that will not drive a run will not waive a dependency either -
   * but it is its own field because a plan write is not a run write: it takes no lease and
   * drives no interpreter, it journals under `PlanService`'s per-plan lock.
   */
  planControl?: PlanControlModel | undefined;
  /**
   * Handshake health and the ping that produces it. Present whenever the daemon has a
   * configured agent registry, `--read-only` or not: neither method touches a run.
   */
  agents?: AgentModel | undefined;
  /**
   * The workspace's two configuration documents (#174, #266). Present whenever the daemon
   * was started over a config directory, `--read-only` or not: `config.get` is a read, and a
   * read-only daemon answers it. `config.set` additionally needs `control` - it is in
   * `controlMethods`, so a read-only daemon does not have it at all.
   */
  config?: ConfigModel | undefined;
}

export interface Method<P, R> {
  params: ZodType<P>;
  handle: (params: P, ctx: MethodContext) => Promise<R> | R;
}

function reads(ctx: MethodContext): ReadModel {
  if (!ctx.reads)
    throw new OrreryError("NOT_SUPPORTED", "this daemon serves no store: it answers 'hello' only", {
      capabilities: [...ctx.capabilities],
    });
  return ctx.reads;
}

/**
 * The control model, or the reason there is none. A client that read `hello` never sees
 * this: the methods are absent from the table, so a call reaches `PROTOCOL_METHOD` first.
 * It exists for an embedder that built its own table by hand.
 */
function control(ctx: MethodContext): ControlModel {
  if (!ctx.control)
    throw new OrreryError("NOT_SUPPORTED", "this daemon is read-only: it does not drive runs", {
      capabilities: [...ctx.capabilities],
    });
  return ctx.control;
}

function config(ctx: MethodContext): ConfigModel {
  if (!ctx.config)
    throw new OrreryError("NOT_SUPPORTED", "this daemon serves no workspace configuration", {
      capabilities: [...ctx.capabilities],
    });
  return ctx.config;
}

/** The plan projection, or the reason there is none. Absent from the table when absent here. */
function plans(ctx: MethodContext): PlanModel {
  const model = reads(ctx).plans;
  if (!model)
    throw new OrreryError("NOT_SUPPORTED", "this daemon serves no plan: it answers the run methods only", {
      capabilities: [...ctx.capabilities],
    });
  return model;
}

function planControl(ctx: MethodContext): PlanControlModel {
  if (!ctx.planControl)
    throw new OrreryError("NOT_SUPPORTED", "this daemon is read-only: it does not write to the plan", {
      capabilities: [...ctx.capabilities],
    });
  return ctx.planControl;
}

function agents(ctx: MethodContext): AgentModel {
  if (!ctx.agents)
    throw new OrreryError("NOT_SUPPORTED", "this daemon has no agent registry", {
      capabilities: [...ctx.capabilities],
    });
  return ctx.agents;
}

/** `hello`: check the client's protocol version and describe this daemon. */
export const hello: Method<HelloParams, HelloResult> = {
  params: HelloParamsSchema,
  handle(params, ctx) {
    /* #880: the client's own version first, then the previous major it can fall back to.
       The daemon answers in the highest protocol both sides share, inside its window. */
    const window = ctx.protocolWindow ?? PROTOCOL_WINDOW;
    const offered = params.fallback ? [params.protocol, params.fallback] : [params.protocol];
    const negotiated = negotiateProtocol(offered, window);
    if (!negotiated) {
      throw new OrreryError("NOT_SUPPORTED", describeProtocolRefusal(offered, window), {
        client: params.protocol,
        ...(params.fallback ? { fallback: params.fallback } : {}),
        daemon: window.current,
        ...(window.previous ? { previous: window.previous } : {}),
      });
    }
    /* A container deployment (2.160) would fail an older client's whole parse (#1866). The
       daemon answers in its own version, so the reader is the client's: the version it says it
       reads (2.183, #2380). A client that does not say is taken at the version it offered that
       the answer is compatible with. */
    const reader =
      params.reads ?? offered.find((client) => isCompatible(client, negotiated.protocol)) ?? params.protocol;
    const deployment = ctx.deployment ? deploymentForReader(ctx.deployment, reader) : undefined;
    const methods = Object.keys(methodsFor(ctx));
    const hostReadings = hostReadingMethodsOf(methods);
    return {
      protocol: negotiated.protocol,
      ...legacyVersionField(ctx.orreryVersion),
      orreryVersion: ctx.orreryVersion,
      ...(ctx.processId === undefined ? {} : { processId: ctx.processId }),
      ...(ctx.identity ? { identity: ctx.identity } : {}),
      ...(ctx.storeDir ? { storeDir: ctx.storeDir } : {}),
      ...(deployment ? { deployment } : {}),
      ...(ctx.store ? { store: ctx.store } : {}),
      ...(ctx.agents ? { sessionSlots: ctx.agents.sessionSlotsSummary() } : {}),
      capabilities: announcedCapabilities([
        ...(Object.keys(createOperatorMutationMethods(ctx)) as DaemonCapability[]),
        ...(ctx.hostResourceRead ? ["operator.hostResources" as const] : []),
        ...OPERATOR_METHODS.filter(
          (name) => name !== "operator.hostResources" && ctx.operatorReads?.methods.includes(name),
        ),
        ...(ctx.continuationAdmissions && ctx.continuationAccess ? ["continuations.get" as const] : []),
        ...(ctx.control && ctx.continuationAdmissions && ctx.continuationAccess
          ? (["runs.continue", "continuations.reconcile"] as const)
          : []),
        ...(ctx.control && ctx.admissionRetries && ctx.admissionAuthorities
          ? (["runs.admit", "admissions.get", "admissions.reconcile"] as const)
          : []),
        ...ctx.capabilities.filter(
          (c) =>
            !c.startsWith("operator.") &&
            c !== "runs.admit" &&
            c !== "admissions.get" &&
            c !== "admissions.reconcile" &&
            c !== "runs.continue" &&
            c !== "continuations.get" &&
            c !== "continuations.reconcile" &&
            c !== "workflows.validateInputs" &&
            c !== "inputs.live" &&
            c !== "inputs.revise" &&
            c !== "inputs.revisionPending" &&
            c !== "inputs.replaceRevision",
        ),
        ...(ctx.revisionInputs ? ["inputs.revisionPending" as const] : []),
        ...(ctx.revisionInputs && ctx.control ? ["inputs.revise" as const, "inputs.replaceRevision" as const] : []),
        ...(ctx.control?.supportsLiveInputs ? ["inputs.live" as const] : []),
        ...(ctx.workflowInputs ? ["workflows.validateInputs" as const] : []),
      ]),
      methods,
      ...(methods.includes(FILES_STAT_METHOD) ? { fileFields: [...FILE_FIELDS] } : {}),
      ...(hostReadings.length > 0 ? { hostReadingMethods: hostReadings } : {}),
      ...(ctx.control && ctx.admissionRetries && ctx.admissionAuthorities
        ? { admitFields: admitFields(bridgesCollaboration(ctx)) }
        : {}),
      ...(ctx.hooks ? { hookFields: [...HOOK_FIELDS] } : {}),
    };
  },
};

/** The optional `runs.admit` fields this daemon takes (`hello.admitFields`). */
export const ADMIT_FIELDS = ["origin", "gitRef", "sensitiveVars", "protectedValues", "expectedGitRefObject"] as const;

/**
 * What `hello.admitFields` lists: `ADMIT_FIELDS`, and `coordinator` (2.87, #1893) while the
 * incubating `coordinator` flag is on. The coordinator's gateway asks the same list before it sends
 * the field, so a daemon never receives a field it does not take.
 */
export function admitFields(collaboration = false): string[] {
  return [
    ...ADMIT_FIELDS,
    ...(takesCoordinatorField() ? ["coordinator"] : []),
    ...(collaboration ? ["collaboration"] : []),
  ];
}

/**
 * Whether this daemon takes `runs.admit` `collaboration` (#376, protocol 2.102): only when it serves
 * the delegation bridge for what it records, which is with `peer-collaboration` on, a peer service,
 * this daemon's identity and control (`peers.bridge.*` are listed on the same terms).
 */
export function bridgesCollaboration(ctx: Pick<MethodContext, "peers" | "peerBridge" | "control">): boolean {
  return Boolean(ctx.peers && ctx.peerBridge && ctx.control);
}

/** `runs.list`: the run list, newest first. */
export const runsList: Method<Parameters<ReadModel["runsList"]>[0], RunsListResult> = {
  params: RunsListParamsSchema,
  handle: async (params, ctx) => {
    const page = await reads(ctx).runsList(params, ctx.listScope);
    // 2.81 (#1852): which runs a feedback trigger admitted, with the flag on.
    return ctx.triggers ? { ...page, runs: await ctx.triggers.withTriggers(page.runs) } : page;
  },
};

/** `runs.get`: one run's tree - steps, attempts, children, artifacts. */
export const runsGet: Method<Parameters<ReadModel["runsGet"]>[0], RunsGetResult> = {
  params: RunsGetParamsSchema,
  handle: async (params, ctx) => {
    const result = await reads(ctx).runsGet(params);
    if (ctx.triggers) result.run = (await ctx.triggers.withTriggers([result.run]))[0]!;
    const admissionExecution = await ctx.admissionExecution?.(ctx, params.runId);
    if (admissionExecution) result.admissionExecution = admissionExecution;
    if (!ctx.continuationAdmissions || !ctx.continuationAccess) return result;
    const expectedBoundary = await ctx.continuationAdmissions.expectedBoundary(
      params.runId,
      await ctx.continuationAccess(ctx),
    );
    return expectedBoundary ? { ...result, continuation: { expectedBoundary } } : result;
  },
};

/** `runs.events`: one page of a run's log, by sequence number, forwards or backwards. */
export const runsEvents: Method<Parameters<ReadModel["runsEvents"]>[0], RunsEventsResult> = {
  params: RunsEventsParamsSchema,
  handle: async (params, ctx) => {
    const page = await reads(ctx).runsEvents(params);
    // Withhold event types newer than the client's event schema; the cursors stay (#357).
    return { ...page, events: page.events.filter((e) => eventTypeReadable(e.type, params.protocol)) };
  },
};

/** `inputs.list`: the gates and permission asks waiting on a person. */
export const inputsList: Method<Parameters<ReadModel["inputsList"]>[0], InputsListResult> = {
  params: InputsListParamsSchema,
  handle: async (params, ctx) => {
    const result = { ...(await reads(ctx).inputsList(params, ctx.listScope)) };
    delete result.pendingRevisions;
    const revisionRunIds = params.revisionRunIds ?? (params.runId === undefined ? [] : [params.runId]);
    const clean = result.inputs.map((row) => {
      const input = { ...row };
      // Only authenticated projections may install these fields, never a legacy read model.
      delete input.revision;
      delete input.revisionActionId;
      delete input.phoneGate;
      return input;
    });
    const restricted = ctx.inputRevisionRestrictions
      ? await ctx.inputRevisionRestrictions(ctx, clean, revisionRunIds)
      : { inputs: clean, recheck: undefined };
    const boundaries = new Map<string, readonly RevisionBoundary[]>();
    const inputs = [];
    for (const input of restricted.inputs) {
      if (ctx.revisionBoundaries && input.kind === "decision" && !input.live) {
        if (!boundaries.has(input.runId)) boundaries.set(input.runId, await ctx.revisionBoundaries(ctx, input.runId));
        const matching = boundaries
          .get(input.runId)!
          .filter(
            (boundary) =>
              boundary?.target?.runId === input.runId &&
              boundary.target.stepRunId === input.stepRunId &&
              boundary.target.requestId === input.id,
          );
        // Ambiguity is not permission to choose a destination. Status and public fields
        // must agree with this exact open input; private journal fields never cross RPC.
        const boundary = matching.length === 1 ? matching[0] : undefined;
        if (boundary?.status === "waiting") {
          const view = RevisionBoundaryViewSchema.safeParse({
            target: boundary.target,
            capability: boundary.capability,
            destinationDescription: boundary.destinationDescription,
          });
          if (view.success && input.options.some((option) => option.id === view.data.capability.actionId))
            input.revision = view.data;
        }
      }
      inputs.push(input);
    }
    const pendingRevisions = ctx.pendingRevisionDiscovery
      ? await ctx.pendingRevisionDiscovery(ctx, revisionRunIds)
      : undefined;
    // Recheck all row and discovery-run visibility after every awaited enrichment. Changed
    // authority refuses the whole response, including protected metadata and omission counts.
    await restricted.recheck?.();
    return {
      ...result,
      inputs,
      waiting: inputs.length,
      ...(pendingRevisions ? { pendingRevisions } : {}),
    };
  },
};

/** `claims.list`: who owns which work item, and whether that run is still alive. */
export const claimsList: Method<Parameters<ReadModel["claimsList"]>[0], ClaimsListResult> = {
  params: ClaimsListParamsSchema,
  handle: (params, ctx) => reads(ctx).claimsList(params, ctx.listScope),
};

/** `artifacts.list`: the artifact index, filtered - a run's, a name's versions, a step's. */
export const artifactsList: Method<Parameters<ReadModel["artifactsList"]>[0], ArtifactsListResult> = {
  params: ArtifactsListParamsSchema,
  handle: (params, ctx) => reads(ctx).artifactsList(params, ctx.listScope),
};

/** `artifacts.get`: one artifact with its body, or the reason the body is not shown. */
export const artifactsGet: Method<Parameters<ReadModel["artifactsGet"]>[0], ArtifactsGetResult> = {
  params: ArtifactsGetParamsSchema,
  handle: (params, ctx) => reads(ctx).artifactsGet(params),
};

/**
 * `search` (#255): event text and text artifacts, newest run first, within a limit and a
 * deadline. The guard supplies `readScope` for an authenticated caller, so the scan never
 * opens a run or an artifact that caller could not read.
 */
export const search: Method<SearchParams, SearchResult> = {
  params: SearchParamsSchema,
  handle: (params, ctx) => reads(ctx).search(params, ctx.readScope),
};

/** `workflows.list`: every workflow this daemon has registered, as rows. */
export const workflowsList: Method<Parameters<ReadModel["workflowsList"]>[0], WorkflowsListResult> = {
  params: WorkflowsListParamsSchema,
  handle: (params, ctx) => reads(ctx).workflowsList(params),
};

/** `workflows.get`: one workflow's graph - nodes, their fields, edges, nested graphs. */
export const workflowsGet: Method<Parameters<ReadModel["workflowsGet"]>[0], WorkflowsGetResult> = {
  params: WorkflowsGetParamsSchema,
  handle: (params, ctx) => reads(ctx).workflowsGet(params),
};

/**
 * `config.get`: both configuration documents, the schema a form renders, and the effective
 * permission policy the two of them add up to (#174, #266).
 *
 * A read, so a `--read-only` daemon answers it. **It redacts nothing**: `config.text` is the
 * bytes of `orrery.config.yaml`, ssh hosts, command lines and environment names included. A
 * form that edits a file has to show the file, and a redacted text written back would
 * destroy what it hid. This read requires current config.read authority.
 */
export const configGet: Method<ConfigGetParams, ConfigGetResult> = {
  params: ConfigGetParamsSchema,
  handle: (params, ctx) =>
    config(ctx).get(
      ctx.configurationAuthority && (() => ctx.configurationAuthority!(false)),
      params.flatSchema !== false,
    ),
};

// ------------------------------------------------------------- the plan reads

/** `plans.list`: every plan in the store, with its item counts per classification. */
export const plansList: Method<PlansListParams, PlansListResult> = {
  params: PlansListParamsSchema,
  handle: (_params, ctx) => plans(ctx).plansList(ctx.planScope),
};

/** `plan.get`: one plan's header - requests, counts, matrix and policy. */
export const planGet: Method<Parameters<PlanModel["planGet"]>[0], PlanGetResult> = {
  params: PlanGetParamsSchema,
  handle: (params, ctx) => plans(ctx).planGet(params),
};

/** `items.list`: the schedule table, in schedule order, filtered and paged. */
export const itemsList: Method<Parameters<PlanModel["itemsList"]>[0], ItemsListResult> = {
  params: ItemsListParamsSchema,
  handle: (params, ctx) => plans(ctx).itemsList(params),
};

/** `schedule.get`: what may run now, what waits and why, the waves and the critical path. */
export const scheduleGet: Method<Parameters<PlanModel["scheduleGet"]>[0], ScheduleGetResult> = {
  params: ScheduleGetParamsSchema,
  handle: (params, ctx) => plans(ctx).scheduleGet(params),
};

/** `schedule.explain`: one item's place in the schedule, in `core`'s own words. */
export const scheduleExplain: Method<Parameters<PlanModel["scheduleExplain"]>[0], ScheduleExplainResult> = {
  params: ScheduleExplainParamsSchema,
  handle: (params, ctx) => plans(ctx).scheduleExplain(params, ctx.planRunVisible),
};

/** `dependencies.list`: the edges, with the scheduler's live evaluation of each. */
export const dependenciesList: Method<Parameters<PlanModel["dependenciesList"]>[0], DependenciesListResult> = {
  params: DependenciesListParamsSchema,
  handle: (params, ctx) => plans(ctx).dependenciesList(params),
};

/** `risks.list`: the register with scores and levels, plus the matrix and the appetite. */
export const risksList: Method<Parameters<PlanModel["risksList"]>[0], RisksListResult> = {
  params: RisksListParamsSchema,
  handle: (params, ctx) => plans(ctx).risksList(params),
};

/** `decisions.list`: the decisions, their matrices, and the items each one gates. */
export const decisionsList: Method<Parameters<PlanModel["decisionsList"]>[0], DecisionsListResult> = {
  params: DecisionsListParamsSchema,
  handle: (params, ctx) => plans(ctx).decisionsList(params),
};

/** `journal.list`: one page of the plan's audit trail, forwards or backwards. */
export const journalList: Method<Parameters<PlanModel["journalList"]>[0], JournalListResult> = {
  params: JournalListParamsSchema,
  handle: (params, ctx) => plans(ctx).journalList(params),
};

/** Launch preflight is read-only, but requires launch authority before resolving a workflow. */
export const workflowsValidateInputs: Method<WorkflowsValidateInputsParams, WorkflowsValidateInputsResult> = {
  params: WorkflowsValidateInputsParamsSchema,
  handle: (params, ctx) => {
    if (!ctx.workflowInputs) throw new OrreryError("NOT_SUPPORTED", "this daemon serves no workflow preflight");
    return ctx.workflowInputs.validateInputs(params);
  },
};

// ----------------------------------------------------------------- the writes

/** `inputs.answer`: record a person's answer to an open gate or permission ask, and continue. */
export const inputsAnswer: Method<InputsAnswerParams, InputsAnswerResult> = {
  params: InputsAnswerParamsSchema,
  handle: (params, ctx) =>
    control(ctx).answerInput(params, ctx.mutationActor, ctx.liveAnswerAuthority, ctx.operatorDecisionTarget),
};

/** `runs.resume`: re-drive a parked run here until it parks again or finishes. */
export const runsResume: Method<RunsResumeParams, RunsResumeResult> = {
  params: RunsResumeParamsSchema,
  handle: (params, ctx) => control(ctx).resumeRun(params, ctx.executionResumeAuthority),
};

/** `runs.cancel`: close a run and the children it is waiting on. */
export const runsCancel: Method<RunsCancelParams, RunsCancelResult> = {
  params: RunsCancelParamsSchema,
  handle: (params, ctx) => control(ctx).cancelRun(params, ctx.mutationActor, ctx.operatorCancelGuard),
};

/** `runs.liveSession` (#1144): a running step's live session and its diagnostics. */
export const runsLiveSession: Method<RunsLiveSessionParams, RunsLiveSessionResult> = {
  params: RunsLiveSessionParamsSchema,
  handle: (params, ctx) => control(ctx).liveSession(params),
};

/** `runs.controlSession` (#1144): one live control on a running step's session. */
export const runsControlSession: Method<RunsControlSessionParams, RunsControlSessionResult> = {
  params: RunsControlSessionParamsSchema,
  handle: (params, ctx) => control(ctx).controlSession(params, ctx.mutationActor, ctx.liveControlRoute),
};

/** `runs.recovery` (#357): how this run could be recovered. Read-only. */
/** `runs.dryRunReport` (#183): what a dry run did. A read. */
export const runsDryRunReport: Method<RunsDryRunReportParams, RunsDryRunReportResult> = {
  params: RunsDryRunReportParamsSchema,
  handle: (params, ctx) => reads(ctx).runsDryRunReport(params),
};

export const runsRecovery: Method<RunsRecoveryParams, RunsRecoveryResult> = {
  params: RunsRecoveryParamsSchema,
  handle: (params, ctx) =>
    reads(ctx).runsRecovery(params, ctx.mutationActor?.principalId, ctx.readScope?.artifacts ?? true),
};

/** `runs.reviewEffect` (#357): an operator's review of a step that may have acted and never finished. */
export const runsReviewEffect: Method<RunsReviewEffectParams, RunsReviewEffectResult> = {
  params: RunsReviewEffectParamsSchema,
  handle: (params, ctx) => control(ctx).reviewEffect(params, ctx.mutationActor),
};

/** `runs.restoreFiles` (#1139): restore the files Claude's edits changed in an interrupted step. */
export const runsRestoreFiles: Method<RunsRestoreFilesParams, RunsRestoreFilesResult> = {
  params: RunsRestoreFilesParamsSchema,
  handle: (params, ctx) => control(ctx).restoreFiles(params, ctx.mutationActor),
};

/** `runs.start`: a workflow and its vars. No request, no work item, no documents - by decision. */
export const runsStart: Method<RunsStartParams, RunsStartResult> = {
  params: RunsStartParamsSchema,
  handle: async (params, ctx) => {
    if (!ctx.admissionRetries || !ctx.admissionAuthorities) {
      if (params.idempotencyKey !== undefined)
        throw new OrreryError("NOT_SUPPORTED", "Retry admission is not configured");
      return control(ctx).startRun(params, ctx.attributeStartedRun, ctx.mutationActor);
    }
    const { idempotencyKey, ...command } = params;
    const admitted = await ctx.admissionRetries.admit(
      command,
      idempotencyKey === undefined ? {} : { idempotencyKey },
      await (await ctx.admissionAuthorities(ctx)).direct(),
    );
    if (admitted.state !== "accepted")
      throw new OrreryError("RUN_STATE", "Run admission requires reconciliation", { ...admitted });
    return control(ctx).settleAdmitted(admitted.runId);
  },
};

/**
 * `config.set`: write `orrery.config.yaml` or the ADR 0009 permission sidecar (#174, #266).
 *
 * A write, so a `--read-only` daemon does not have it. It takes no run lease and appends no
 * event: a configuration file is not a run, and a `config.set` while a run is in flight
 * disturbs nothing.
 *
 * Saving does not activate the document. An explicitly wired config.apply validates and
 * installs a generation for future launches; existing runs keep their admitted choices.
 */
export const configApply: Method<ConfigApplyParams, ConfigApplyResult> = {
  params: ConfigApplyParamsSchema,
  handle: (params, ctx) =>
    config(ctx).apply(params, ctx.configurationAuthority && (() => ctx.configurationAuthority!(true, false))),
};

export const configSet: Method<ConfigSetParams, ConfigSetResult> = {
  params: ConfigSetParamsSchema,
  handle: (params, ctx) =>
    config(ctx).set(
      params,
      ctx.configurationAuthority && (() => ctx.configurationAuthority!(true)),
      // A change to judged rules is standing policy, as through `permissions.saveJudgedRule` (#701).
      ctx.configurationAuthority && (() => ctx.configurationAuthority!(true, true, true)),
    ),
};

/**
 * `permissions.saveJudgedRule` (protocol 2.12, #701): save a plain-language rule to the
 * permission sidecar. A write of standing policy, so it needs `permissions.grant` and
 * `config.write`, and `config.read` because its answer describes the sidecar (whether an equal
 * rule is on file, its place and its end); all three are rechecked under the sidecar's lock.
 */
export const permissionsSaveJudgedRule: Method<PermissionsSaveJudgedRuleParams, PermissionsSaveJudgedRuleResult> = {
  params: PermissionsSaveJudgedRuleParamsSchema,
  handle: (params, ctx) =>
    config(ctx).saveJudgedRule(
      params,
      ctx.configurationAuthority && (() => ctx.configurationAuthority!(true, true, true)),
    ),
};

// ------------------------------------------------------------ the plan writes

/** `dependencies.waive`: a person saying this edge no longer has to hold. */
export const dependenciesWaive: Method<DependenciesWaiveParams, DependenciesWaiveResult> = {
  params: DependenciesWaiveParamsSchema,
  handle: (params, ctx) => planControl(ctx).waiveDependency(params),
};

/** `decisions.decide`: record a human choice and reconcile what it unblocks. */
export const decisionsDecide: Method<DecisionsDecideParams, DecisionsDecideResult> = {
  params: DecisionsDecideParamsSchema,
  handle: (params, ctx) => planControl(ctx).decide(params),
};

/** `decisions.reopen`: clear a choice, and with it the dependencies it satisfied (#104). */
export const decisionsReopen: Method<DecisionsReopenParams, DecisionsReopenResult> = {
  params: DecisionsReopenParamsSchema,
  handle: (params, ctx) => planControl(ctx).reopen(params),
};

/** `risks.update`: move a risk along its lifecycle; accepting one releases what it held. */
export const risksUpdate: Method<RisksUpdateParams, RisksUpdateResult> = {
  params: RisksUpdateParamsSchema,
  handle: (params, ctx) => planControl(ctx).updateRisk(params),
};

/**
 * `claims.release`: take a work item away from the run that claimed it (#88).
 *
 * Answered by `ControlModel`, not `PlanControlModel`: it is in `CONTROL_METHODS` on the wire
 * and it touches no plan, so gating it on one made a control daemon over a plan-less store
 * refuse a method its own `hello` had promised (#169).
 */
export const claimsRelease: Method<ClaimsReleaseParams, ClaimsReleaseResult> = {
  params: ClaimsReleaseParamsSchema,
  handle: (params, ctx) => control(ctx).releaseClaim(params),
};

// ---------------------------------------------------------------- the agents

/**
 * `agents.list`: every configured agent's handshake health, and what is claimed right now.
 *
 * Its pool fields (#1237) are configuration and this daemon's load on each remote, which
 * `agents.read` alone does not cover: they are built only for a caller that also holds
 * `config.read`, checked against its current credential through the guard's
 * `configurationAuthority`. A context without that authority sees none (fails closed).
 */
export const agentsList: Method<AgentsListParams, AgentsListResult> = {
  params: AgentsListParamsSchema,
  handle: async (_params, ctx) => agents(ctx).agentsList({ pools: await mayReadConfiguration(ctx) }),
};

/** Whether the caller may read configuration now: false on a refusal, or with no guard to ask. */
async function mayReadConfiguration(ctx: MethodContext): Promise<boolean> {
  if (!ctx.configurationAuthority) return false;
  try {
    await ctx.configurationAuthority(false, true);
    return true;
  } catch (e) {
    const code = (e as { code?: unknown }).code;
    if (code === "AUTH_FORBIDDEN" || code === "AUTH_REQUIRED" || code === "AUTH_INVALID") return false;
    throw e;
  }
}

/** `agents.ping`: handshake with one agent from this process, record it, push `agent.changed`. */
export const agentsPing: Method<AgentsPingParams, AgentsPingResult> = {
  params: AgentsPingParamsSchema,
  handle: (params, ctx) => agents(ctx).ping(params),
};

/**
 * A connection's subscription state is the connection's, so these two are answered by the
 * socket transport (socket.ts) before dispatch ever sees them. They are in the table so that
 * `hello.methods` can advertise them, and so a client that tries them over `/rpc` - which has
 * nowhere to push to - is told exactly that instead of "unknown method".
 */
function socketOnly(name: string): never {
  throw new OrreryError(
    "NOT_SUPPORTED",
    `'${name}' needs a connection to push on: call it over the WebSocket endpoint`,
    {
      method: name,
    },
  );
}

export const subscribe: Method<SubscribeParams, SubscribeResult> = {
  params: SubscribeParamsSchema,
  handle: () => socketOnly(SUBSCRIBE_METHOD),
};

export const unsubscribe: Method<UnsubscribeParams, UnsubscribeResult> = {
  params: UnsubscribeParamsSchema,
  handle: () => socketOnly(UNSUBSCRIBE_METHOD),
};

// eslint-disable-next-line @typescript-eslint/no-explicit-any -- the table is heterogeneous; each entry is typed at its definition.
export type MethodTable = Record<string, Method<any, unknown>>;

/** Everything a daemon with a store answers, before its capabilities are taken into account. */
export const methods: MethodTable = {
  [HELLO_METHOD]: hello,
  [RUNS_LIST_METHOD]: runsList,
  [RUNS_GET_METHOD]: runsGet,
  [RUNS_EVENTS_METHOD]: runsEvents,
  [INPUTS_LIST_METHOD]: inputsList,
  [CLAIMS_LIST_METHOD]: claimsList,
  [ARTIFACTS_LIST_METHOD]: artifactsList,
  [ARTIFACTS_GET_METHOD]: artifactsGet,
  [WORKFLOWS_LIST_METHOD]: workflowsList,
  [WORKFLOWS_GET_METHOD]: workflowsGet,
  [SEARCH_METHOD]: search,
  [RUNS_RECOVERY_METHOD]: runsRecovery,
  [RUNS_DRY_RUN_REPORT_METHOD]: runsDryRunReport,
};

/**
 * The configuration methods, kept apart from both tables above because they turn on a
 * different fact: a `ConfigModel`, which a daemon serving a store outside a workspace has
 * not got. `config.get` needs only that; `config.set` needs a control model too, so it is
 * absent from a `--read-only` daemon exactly like the other writes.
 */
export const configMethods: MethodTable = { [CONFIG_GET_METHOD]: configGet };
export const configControlMethods: MethodTable = {
  [CONFIG_SET_METHOD]: configSet,
  [PERMISSIONS_SAVE_JUDGED_RULE_METHOD]: permissionsSaveJudgedRule,
};

/**
 * The nine plan reads, kept apart so a daemon projecting runs alone leaves them out whole.
 * `ReadModel.plans` is what decides, and `hello.methods` says which way it went.
 */
export const planMethods: MethodTable = {
  [PLANS_LIST_METHOD]: plansList,
  [PLAN_GET_METHOD]: planGet,
  [ITEMS_LIST_METHOD]: itemsList,
  [SCHEDULE_GET_METHOD]: scheduleGet,
  [SCHEDULE_EXPLAIN_METHOD]: scheduleExplain,
  [DEPENDENCIES_LIST_METHOD]: dependenciesList,
  [RISKS_LIST_METHOD]: risksList,
  [DECISIONS_LIST_METHOD]: decisionsList,
  [JOURNAL_LIST_METHOD]: journalList,
};

/**
 * The five writing methods that need no plan, kept apart so `--read-only` is one omission and
 * not five.
 *
 * `claims.release` is one of them (#169): `handshake.ts` has always listed it in
 * `CONTROL_METHODS`, it needs only `Orchestrator.releaseClaim` and the run projection, and a
 * control daemon over a store with no plan in it must answer every method the `runs.control`
 * capability it advertises names.
 */
export const controlMethods: MethodTable = {
  [INPUTS_ANSWER_METHOD]: inputsAnswer,
  [RUNS_RESUME_METHOD]: runsResume,
  [RUNS_CANCEL_METHOD]: runsCancel,
  [RUNS_LIVE_SESSION_METHOD]: runsLiveSession,
  [RUNS_CONTROL_SESSION_METHOD]: runsControlSession,
  [RUNS_START_METHOD]: runsStart,
  [RUNS_REVIEW_EFFECT_METHOD]: runsReviewEffect,
  [RUNS_RESTORE_FILES_METHOD]: runsRestoreFiles,
  [CLAIMS_RELEASE_METHOD]: claimsRelease,
};

/** The four plan-writing methods, omitted by `--read-only` alongside the five above. */
export const planControlMethods: MethodTable = {
  [DEPENDENCIES_WAIVE_METHOD]: dependenciesWaive,
  [DECISIONS_DECIDE_METHOD]: decisionsDecide,
  [DECISIONS_REOPEN_METHOD]: decisionsReopen,
  [RISKS_UPDATE_METHOD]: risksUpdate,
};

/**
 * `agents.detect` (#1370): whether a preset's or a configured agent's command resolves on this
 * machine, looked at and never run. Only ids the daemon knows; no caller-chosen path.
 */
export const agentsDetect: Method<AgentsDetectParams, AgentsDetectResult> = {
  params: AgentsDetectParamsSchema,
  handle: (params, ctx) => {
    const model = agents(ctx);
    return detectAgentCommands(params, (id) => model.detectable(id));
  },
};

export const agentMethods: MethodTable = {
  [AGENTS_LIST_METHOD]: agentsList,
  [AGENTS_PING_METHOD]: agentsPing,
  [AGENTS_DETECT_METHOD]: agentsDetect,
};

/**
 * What a daemon in this context actually answers - `hello` alone when it serves no store,
 * the plan reads only when the read model was given a plan service, the subscription methods
 * only when it was given an engine feed to fan out, the control and plan-control methods only
 * when it was given the models that write, and the agent methods only when it has a registry.
 *
 * `hello.methods` is `Object.keys` of this, so the six facts stay one fact: a method this
 * daemon will not answer is a method it does not advertise.
 */
export function methodsFor(ctx: MethodContext): MethodTable {
  const operator = ctx.operatorReads;
  const table: MethodTable = ctx.reads ? { ...methods } : { [HELLO_METHOD]: hello };
  if (ctx.secretsRead) {
    const secrets = ctx.secretsRead;
    table[SECRETS_LIST_METHOD] = { params: SecretsListParamsSchema, handle: (_p, call) => secrets.list(call) };
    table[SECRETS_CHECK_METHOD] = {
      params: SecretsCheckParamsSchema,
      handle: (p: SecretsCheckParams, call) => secrets.check(p, call),
    };
  }
  if (ctx.judgeStatus) {
    const status = ctx.judgeStatus;
    table[JUDGE_STATUS_METHOD] = {
      params: JudgeStatusParamsSchema,
      handle: async (p: JudgeStatusParams, call) => judgeStatusForReader(await status(call), p.protocol),
    };
  }
  if (ctx.remotes) {
    const remotes = ctx.remotes;
    table[REMOTES_LIST_METHOD] = { params: RemotesListParamsSchema, handle: async () => remotes.list() };
    table[REMOTES_BINDING_METHOD] = {
      params: RemotesBindingParamsSchema,
      handle: async (p: z.infer<typeof RemotesBindingParamsSchema>) => remotes.binding(p),
    };
    // #1229 (2.21): with the experimental flag only, like the bindings it reads.
    if (featureEnabled("tailnet-hosts"))
      table[REMOTES_TAILNET_BINDING_METHOD] = {
        params: RemotesBindingParamsSchema,
        handle: async (p: z.infer<typeof RemotesBindingParamsSchema>) => remotes.tailnetBinding(p),
      };
    table[REMOTES_ENROLL_METHOD] = {
      params: RemotesEnrollParamsSchema,
      // The caller, as the guard authenticated it: a coordinator link's owner (#1899).
      handle: (p: z.infer<typeof RemotesEnrollParamsSchema>, call) =>
        remotes.enroll(p, call.mutationActor?.principalId),
    };
  }
  // A run's files as bytes (#2534, 2.193): with the incubating flag only.
  if (ctx.reads && featureEnabled("remote-files"))
    Object.assign(table, fileMethods(ctx.reads.files, ctx.reads.fileList));
  // Agent-designed UI (#1965, 2.140): with the incubating flag only. Both are reads that touch
  // no store, so a `--read-only` daemon answers them too.
  if (ctx.reads && featureEnabled("agent-ui")) Object.assign(table, uiCatalogMethods());
  // A person's own views (#1967, 2.141): only where a view service was constructed.
  if (ctx.ui) Object.assign(table, uiViewMethods(ctx.ui));
  // A person's comments on their own views (#1972, 2.143): the same service, the same journal.
  if (ctx.ui) Object.assign(table, uiFeedbackMethods(ctx.ui));
  // `ui.data.query` (#1968, 2.142): a read, so a `--read-only` daemon answers it. Every binding
  // is read through this table again as the caller, never from a model here.
  if (ctx.reads && ctx.uiData && featureEnabled("agent-ui")) Object.assign(table, uiDataMethods(ctx.uiData));
  if (ctx.hooks) {
    const hooks = ctx.hooks;
    table[HOOKS_LIST_METHOD] = {
      params: HooksListParamsSchema,
      // Definitions are configuration; a last outcome only from a run the caller may read.
      handle: (p: z.infer<typeof HooksListParamsSchema>, call) => hooks.list(p, call.planRunVisible),
    };
    table[HOOKS_GET_METHOD] = {
      params: HooksGetParamsSchema,
      handle: (p: z.infer<typeof HooksGetParamsSchema>, call) => hooks.get(p, call.planRunVisible),
    };
    // 2.134: a read; a run's deliveries only from a run the caller may read, as a last outcome.
    table[HOOKS_DELIVERIES_LIST_METHOD] = {
      params: HooksDeliveriesListParamsSchema,
      handle: async ({ assurance, ...p }: z.infer<typeof HooksDeliveriesListParamsSchema>, call) => {
        const result = await hooks.deliveries(p, call.planRunVisible);
        return { ...result, deliveries: result.deliveries.map((d) => hookDeliveryForReader(d, assurance)) };
      },
    };
    // 2.132-2.134: the owner's acts, never on a --read-only daemon (no `control`).
    if (ctx.control && hooks.acting && ctx.hookActor) {
      const actor = ctx.hookActor;
      table[HOOKS_TRUST_METHOD] = {
        params: HooksTrustParamsSchema,
        handle: (p: z.infer<typeof HooksTrustParamsSchema>, call) => hooks.trust(p, actor(call)),
      };
      table[HOOKS_REVOKE_METHOD] = {
        params: HooksRevokeParamsSchema,
        handle: (p: z.infer<typeof HooksRevokeParamsSchema>, call) => hooks.revoke(p, actor(call)),
      };
      // A test runs the real program: only where an authoritative writable-roots check is wired.
      if (hooks.testing)
        table[HOOKS_TEST_METHOD] = {
          params: HooksTestParamsSchema,
          handle: async (p: z.infer<typeof HooksTestParamsSchema>, call) => {
            actor(call);
            return hooksTestForReader(await hooks.test(p, call.planRunVisible), p.assurance);
          },
        };
      table[HOOKS_DELIVERIES_RETRY_METHOD] = {
        params: HooksDeliveriesRetryParamsSchema,
        handle: async (p: z.infer<typeof HooksDeliveriesRetryParamsSchema>, call) => {
          actor(call);
          const result = await hooks.retry(p, call.planRunVisible);
          return { ...result, delivery: hookDeliveryForReader(result.delivery, undefined) };
        },
      };
    }
  }
  if (ctx.usage) {
    const usage = ctx.usage;
    table[USAGE_SUMMARY_METHOD] = {
      params: UsageSummaryParamsSchema,
      handle: (p: UsageSummaryParams, call) => usage.summary(p, call.planRunVisible),
    };
  }
  if (ctx.memory) {
    const memory = ctx.memory;
    table[MEMORY_LIST_METHOD] = {
      params: MemoryListParamsSchema,
      handle: (p: z.infer<typeof MemoryListParamsSchema>, call) => memory.list(p, call.mutationActor),
    };
    table[MEMORY_GET_METHOD] = {
      params: MemoryGetParamsSchema,
      handle: (p: z.infer<typeof MemoryGetParamsSchema>, call) => memory.get(p, call.mutationActor),
    };
    table[MEMORY_DIGEST_METHOD] = {
      params: MemoryDigestParamsSchema,
      handle: (p: z.infer<typeof MemoryDigestParamsSchema>, call) => memory.digest(p, call.mutationActor),
    };
    table[MEMORY_HISTORY_METHOD] = {
      params: MemoryHistoryParamsSchema,
      handle: (p: z.infer<typeof MemoryHistoryParamsSchema>, call) => memory.history(p, call.mutationActor),
    };
    if (ctx.control) {
      table[MEMORY_ADD_METHOD] = {
        params: MemoryAddParamsSchema,
        handle: (p: z.infer<typeof MemoryAddParamsSchema>, call) => memory.add(p, call.mutationActor),
      };
      table[MEMORY_SUPERSEDE_METHOD] = {
        params: MemorySupersedeParamsSchema,
        handle: (p: z.infer<typeof MemorySupersedeParamsSchema>, call) => memory.supersede(p, call.mutationActor),
      };
      table[MEMORY_PIN_METHOD] = {
        params: MemoryLevelParamsSchema,
        handle: (p: z.infer<typeof MemoryLevelParamsSchema>, call) => memory.pin(p, call.mutationActor),
      };
      table[MEMORY_UNPIN_METHOD] = {
        params: MemoryLevelParamsSchema,
        handle: (p: z.infer<typeof MemoryLevelParamsSchema>, call) => memory.unpin(p, call.mutationActor),
      };
      table[MEMORY_FORGET_METHOD] = {
        params: MemoryForgetParamsSchema,
        handle: (p: z.infer<typeof MemoryForgetParamsSchema>, call) => memory.forget(p, call.mutationActor),
      };
      table[MEMORY_ACCEPT_METHOD] = {
        params: MemoryAcceptParamsSchema,
        handle: (p: z.infer<typeof MemoryAcceptParamsSchema>, call) => memory.accept(p, call.mutationActor),
      };
      table[MEMORY_REJECT_METHOD] = {
        params: MemoryRejectParamsSchema,
        handle: (p: z.infer<typeof MemoryRejectParamsSchema>, call) => memory.reject(p, call.mutationActor),
      };
      table[MEMORY_UNDO_METHOD] = {
        params: MemoryUndoParamsSchema,
        handle: (p: z.infer<typeof MemoryUndoParamsSchema>, call) => memory.undo(p, call.mutationActor),
      };
      table[MEMORY_DECLINE_PIN_METHOD] = {
        params: MemoryDeclinePinParamsSchema,
        handle: (p: z.infer<typeof MemoryDeclinePinParamsSchema>, call) => memory.declinePin(p, call.mutationActor),
      };
    }
  }
  if (ctx.devices) {
    const devices = ctx.devices;
    const model = devices.model;
    const admin = (call: MethodContext) => devices.admin(call);
    const pairing = (call: MethodContext) => devices.pairing(call);
    table[DEVICES_PAIR_BEGIN_METHOD] = {
      params: DevicesPairBeginParamsSchema,
      handle: (p: z.infer<typeof DevicesPairBeginParamsSchema>, call) => model.pairBegin(p, admin(call)),
    };
    table[DEVICES_PAIR_CLAIM_METHOD] = {
      params: DevicesPairClaimParamsSchema,
      handle: (p: z.infer<typeof DevicesPairClaimParamsSchema>, call) => model.pairClaim(p, pairing(call)),
    };
    table[DEVICES_PAIR_CONFIRM_METHOD] = {
      params: DevicesPairConfirmParamsSchema,
      handle: (p: z.infer<typeof DevicesPairConfirmParamsSchema>, call) => model.pairConfirm(p, admin(call)),
    };
    table[DEVICES_PAIR_STATUS_METHOD] = {
      params: DevicesPairStatusParamsSchema,
      handle: (p: z.infer<typeof DevicesPairStatusParamsSchema>, call) => model.pairStatus(p, pairing(call)),
    };
    table[DEVICES_LIST_METHOD] = { params: DevicesListParamsSchema, handle: (_p, call) => model.list(admin(call)) };
    table[DEVICES_RENAME_METHOD] = {
      params: DevicesRenameParamsSchema,
      handle: (p: z.infer<typeof DevicesRenameParamsSchema>, call) => model.rename(p, admin(call)),
    };
    table[DEVICES_REVOKE_METHOD] = {
      params: DevicesRevokeParamsSchema,
      handle: (p: z.infer<typeof DevicesRevokeParamsSchema>, call) => model.revoke(p, admin(call)),
    };
    table[DEVICES_SET_POLICY_METHOD] = {
      params: DevicesSetPolicyParamsSchema,
      handle: (p: z.infer<typeof DevicesSetPolicyParamsSchema>, call) => model.setPolicy(p, admin(call)),
    };
    table[DEVICES_SET_MODE_METHOD] = {
      params: DevicesSetModeParamsSchema,
      handle: (p: z.infer<typeof DevicesSetModeParamsSchema>, call) => model.setMode(p, admin(call)),
    };
  }
  if (ctx.mobile) {
    const mobile = ctx.mobile;
    const facade = mobile.facade;
    const authority = (call: MethodContext) => mobile.authority(call);
    // Parameters are read by the facade, after it has established who is asking, and a refusal
    // of them is its fixed error: nothing of a caller's input is echoed back.
    const params = z.unknown();
    table[MOBILE_SESSION_METHOD] = { params, handle: (p, call) => facade.session(p, authority(call)) };
    table[MOBILE_RUNS_METHOD] = { params, handle: (p, call) => facade.runs(p, authority(call)) };
    table[MOBILE_RUN_METHOD] = { params, handle: (p, call) => facade.oneRun(p, authority(call)) };
    table[MOBILE_ATTENTION_METHOD] = { params, handle: (p, call) => facade.attention(p, authority(call)) };
    table[MOBILE_ARTIFACT_METHOD] = { params, handle: (p, call) => facade.artifact(p, authority(call)) };
    table[MOBILE_RENEW_METHOD] = { params, handle: (p, call) => facade.renew(p, authority(call)) };
    // The command surface (protocol 2.124): registered only where it is served, so with the flag
    // off, or on a daemon without the shared keyed services, the methods do not exist.
    const commands = mobile.commands;
    if (commands) {
      table[MOBILE_CATALOG_METHOD] = { params, handle: (p, call) => commands.catalog(p, authority(call)) };
      table[MOBILE_COMMAND_PREPARE_METHOD] = { params, handle: (p, call) => commands.prepare(p, authority(call)) };
      table[MOBILE_COMMAND_SUBMIT_METHOD] = { params, handle: (p, call) => commands.submit(p, authority(call)) };
      table[MOBILE_COMMAND_GET_METHOD] = { params, handle: (p, call) => commands.get(p, authority(call)) };
    }
    const files = mobile.files;
    if (files) {
      table[MOBILE_FILE_STAT_METHOD] = { params, handle: (p, call) => files.stat(p, authority(call)) };
      table[MOBILE_FILE_PIECE_METHOD] = { params, handle: (p, call) => files.piece(p, authority(call)) };
    }
    // The feed's lifetime is a connection's, so the socket answers `mobile.watch` (socket.ts).
    // Anywhere else there is nowhere to push to, and the call is refused with a fixed error.
    table[MOBILE_WATCH_METHOD] = {
      params,
      handle: (_p, call) => {
        authority(call).current();
        throw mobileError("PROTOCOL_MESSAGE");
      },
    };
    const push = mobile.push;
    if (push) {
      table[MOBILE_PUSH_REGISTER_METHOD] = { params, handle: (p, call) => push.register(p, authority(call)) };
      table[MOBILE_PUSH_UNREGISTER_METHOD] = { params, handle: (p, call) => push.unregister(p, authority(call)) };
    }
  }
  if (ctx.peers) {
    const peers = ctx.peers;
    table[PEERS_PARTICIPANTS_LIST_METHOD] = {
      params: PeersParticipantsListParamsSchema,
      handle: (p: z.infer<typeof PeersParticipantsListParamsSchema>) => peers.participants(p),
    };
    table[PEERS_MESSAGES_LIST_METHOD] = {
      params: PeersMessagesListParamsSchema,
      handle: (p: z.infer<typeof PeersMessagesListParamsSchema>) => peers.messages(p),
    };
    table[PEERS_MESSAGES_GET_METHOD] = {
      params: PeersMessagesGetParamsSchema,
      handle: (p: z.infer<typeof PeersMessagesGetParamsSchema>) => peers.message(p),
    };
    // 2.101: an operator's cancel, audited as a mutation, and a write, so a `--read-only` daemon
    // has no such method. Loopback compatibility speaks for the local principal, as every other
    // control method does with no authenticated actor.
    if (ctx.control) {
      table[PEERS_MESSAGES_CANCEL_METHOD] = {
        params: PeersMessagesCancelParamsSchema,
        handle: (p: z.infer<typeof PeersMessagesCancelParamsSchema>, call) =>
          peers.cancel(p, call.mutationActor?.principalId ?? LOCAL_PRINCIPAL.id),
      };
      // 2.103: an operator's guidance into a step's running turn, audited as a mutation here and
      // by the engine's live delivery audit as the attempt it was (#1854).
      if (ctx.peerSteer) {
        const steer = ctx.peerSteer;
        table[PEERS_STEER_METHOD] = {
          params: PeersSteerParamsSchema,
          handle: (p: z.infer<typeof PeersSteerParamsSchema>, call) =>
            steer(p, call.mutationActor?.principalId ?? LOCAL_PRINCIPAL.id),
        };
      }
      // 2.104: a coordinator thread as a principal participant (#1890). The caller is the guard's,
      // the thread the daemon's own coordinator path named (an approved action's `via`, or the read
      // it makes for a thread); nothing in the params says who participates.
      if (ctx.principalPeers) {
        const principals = ctx.principalPeers;
        const caller = (call: MethodContext): PrincipalPeersCaller => ({
          principalId: call.mutationActor?.principalId,
          // A hook's `via` (2.135) is never a coordinator thread's: it names no participant.
          via: isHookVia(call.mutationActor?.via) ? undefined : call.mutationActor?.via,
          thread: call.coordinatorThread,
        });
        table[PEERS_JOIN_METHOD] = {
          params: PeersJoinParamsSchema,
          handle: (p: z.infer<typeof PeersJoinParamsSchema>, call) => principals.join(p, caller(call)),
        };
        table[PEERS_SEND_METHOD] = {
          params: PeersSendParamsSchema,
          handle: (p: z.infer<typeof PeersSendParamsSchema>, call) => principals.send(p, caller(call)),
        };
        table[PEERS_INBOX_METHOD] = {
          params: PeersInboxParamsSchema,
          handle: (p: z.infer<typeof PeersInboxParamsSchema>, call) => principals.inbox(p, caller(call)),
        };
        table[PEERS_ACK_METHOD] = {
          params: PeersAckParamsSchema,
          handle: (p: z.infer<typeof PeersAckParamsSchema>, call) => principals.ack(p, caller(call)),
        };
      }
      // 2.102: the delegation bridge's remote end (#376). A parent daemon's bridge mirrors this
      // run's participants on its side and its own here; every call is a control of the delegated
      // run, and the model lets the caller act only as one of the mirrors it registered itself.
      if (ctx.peerBridge) {
        const bridge = ctx.peerBridge;
        const who = (call: { mutationActor?: { principalId: string } | undefined }) =>
          call.mutationActor?.principalId ?? LOCAL_PRINCIPAL.id;
        table[PEERS_BRIDGE_PARTICIPANTS_METHOD] = {
          params: PeersBridgeParticipantsParamsSchema,
          handle: (p: z.infer<typeof PeersBridgeParticipantsParamsSchema>, call) => bridge.participants(p, who(call)),
        };
        table[PEERS_BRIDGE_MIRROR_METHOD] = {
          params: PeersBridgeMirrorParamsSchema,
          handle: (p: z.infer<typeof PeersBridgeMirrorParamsSchema>, call) => bridge.mirror(p, who(call)),
        };
        table[PEERS_BRIDGE_CLOSE_MIRROR_METHOD] = {
          params: PeersBridgeCloseMirrorParamsSchema,
          handle: (p: z.infer<typeof PeersBridgeCloseMirrorParamsSchema>, call) => bridge.closeMirror(p, who(call)),
        };
        table[PEERS_BRIDGE_CLAIM_METHOD] = {
          params: PeersBridgeClaimParamsSchema,
          handle: (p: z.infer<typeof PeersBridgeClaimParamsSchema>, call) => bridge.claim(p, who(call)),
        };
        table[PEERS_BRIDGE_CONFIRM_METHOD] = {
          params: PeersBridgeConfirmParamsSchema,
          handle: (p: z.infer<typeof PeersBridgeConfirmParamsSchema>, call) => bridge.confirm(p, who(call)),
        };
        table[PEERS_BRIDGE_RELEASE_METHOD] = {
          params: PeersBridgeReleaseParamsSchema,
          handle: (p: z.infer<typeof PeersBridgeReleaseParamsSchema>, call) => bridge.release(p, who(call)),
        };
        table[PEERS_BRIDGE_SEND_METHOD] = {
          params: PeersBridgeSendParamsSchema,
          handle: (p: z.infer<typeof PeersBridgeSendParamsSchema>, call) => bridge.send(p, who(call)),
        };
        table[PEERS_BRIDGE_COUNTERPARTS_METHOD] = {
          params: PeersBridgeCounterpartsParamsSchema,
          handle: (p: z.infer<typeof PeersBridgeCounterpartsParamsSchema>, call) => bridge.counterparts(p, who(call)),
        };
      }
    }
  }
  if (ctx.dashboardReads) Object.assign(table, dashboardMethods(ctx.dashboardReads));
  if (ctx.dashboardOwner) Object.assign(table, dashboardOwnerMethods(ctx.dashboardOwner, Boolean(ctx.control)));
  // Its invalidations (#2007) are the connection's, like a subscription: the socket answers
  // `dashboard.watch`, and it is in the table so `hello.methods` lists it and `/rpc` says why not.
  if (ctx.dashboardReads && ctx.source)
    table[DASHBOARD_WATCH_METHOD] = {
      params: DashboardWatchParamsSchema,
      handle: () => socketOnly(DASHBOARD_WATCH_METHOD),
    };
  // The app relay (#1903, 2.90) is the connection's, like a subscription: the socket answers both
  // methods, and they are in the table so `hello.methods` lists them and `/rpc` says why not.
  if (ctx.coordinator && ctx.coordinatorRelays) {
    table[COORDINATOR_RELAY_OFFER_METHOD] = {
      params: CoordinatorRelayOfferParamsSchema,
      handle: () => socketOnly(COORDINATOR_RELAY_OFFER_METHOD),
    };
    table[COORDINATOR_RELAY_RESULT_METHOD] = {
      params: CoordinatorRelayResultParamsSchema,
      handle: () => socketOnly(COORDINATOR_RELAY_RESULT_METHOD),
    };
  }
  // The relay's credential (#1903): issued with the caller's own credential, which the guard bound.
  if (ctx.coordinatorRelayCredentials && ctx.control) {
    const source = ctx.coordinatorRelayCredentials;
    table[COORDINATOR_RELAY_CREDENTIAL_METHOD] = {
      params: CoordinatorRelayCredentialParamsSchema,
      handle: (params: CoordinatorRelayCredentialParams, call: MethodContext) => {
        const principal = principalOf(call)?.principal;
        return relayCredential(source, params, {
          principalId: principal?.id ?? "",
          credentialId: principal?.credentialId,
        });
      },
    };
  }
  if (ctx.coordinator) {
    const coordinator = ctx.coordinator;
    table[COORDINATOR_THREADS_LIST_METHOD] = {
      params: CoordinatorThreadsListParamsSchema,
      handle: (p: z.infer<typeof CoordinatorThreadsListParamsSchema>, call) => coordinator.list(p, call.mutationActor),
    };
    table[COORDINATOR_THREADS_GET_METHOD] = {
      params: CoordinatorThreadsGetParamsSchema,
      handle: (p: z.infer<typeof CoordinatorThreadsGetParamsSchema>, call) => coordinator.get(p, call.mutationActor),
    };
    table[COORDINATOR_TOOLS_LIST_METHOD] = {
      params: CoordinatorToolsListParamsSchema,
      handle: (p: z.infer<typeof CoordinatorToolsListParamsSchema>, call) =>
        coordinator.toolsList(p, call.mutationActor),
    };
    table[COORDINATOR_ACTIONS_LIST_METHOD] = {
      params: CoordinatorActionsListParamsSchema,
      handle: (p: z.infer<typeof CoordinatorActionsListParamsSchema>, call) =>
        coordinator.actionsList(p, call.mutationActor),
    };
    // Linked daemons (#1898, 2.89): a read, answered only by the service.
    if (coordinator.daemonsList) {
      const daemonsList = coordinator.daemonsList.bind(coordinator);
      table[COORDINATOR_DAEMONS_LIST_METHOD] = {
        params: CoordinatorDaemonsListParamsSchema,
        handle: (p: z.infer<typeof CoordinatorDaemonsListParamsSchema>, call) => daemonsList(p, call.mutationActor),
      };
    }
    table[COORDINATOR_MANDATES_LIST_METHOD] = {
      params: CoordinatorMandatesListParamsSchema,
      handle: (p: z.infer<typeof CoordinatorMandatesListParamsSchema>, call) =>
        coordinator.mandatesList(p, call.mutationActor),
    };
    if (ctx.control) {
      table[COORDINATOR_THREADS_OPEN_METHOD] = {
        params: CoordinatorThreadsOpenParamsSchema,
        handle: (p: z.infer<typeof CoordinatorThreadsOpenParamsSchema>, call) =>
          coordinator.open(p, call.mutationActor),
      };
      table[COORDINATOR_THREADS_CLOSE_METHOD] = {
        params: CoordinatorThreadsCloseParamsSchema,
        handle: (p: z.infer<typeof CoordinatorThreadsCloseParamsSchema>, call) =>
          coordinator.close(p, call.mutationActor),
      };
      table[COORDINATOR_SEND_METHOD] = {
        params: CoordinatorSendParamsSchema,
        handle: (p: z.infer<typeof CoordinatorSendParamsSchema>, call) => coordinator.send(p, call.mutationActor),
      };
      table[COORDINATOR_CANCEL_TURN_METHOD] = {
        params: CoordinatorCancelTurnParamsSchema,
        handle: (p: z.infer<typeof CoordinatorCancelTurnParamsSchema>, call) =>
          coordinator.cancelTurn(p, call.mutationActor),
      };
      table[COORDINATOR_STOP_METHOD] = {
        params: CoordinatorStopParamsSchema,
        handle: (_p, call) => coordinator.stop(call.mutationActor),
      };
      table[COORDINATOR_TOOLS_CALL_METHOD] = {
        params: CoordinatorToolsCallParamsSchema,
        handle: (p: z.infer<typeof CoordinatorToolsCallParamsSchema>, call) =>
          coordinator.toolsCall(p, call.mutationActor),
      };
      table[COORDINATOR_ACTIONS_DECIDE_METHOD] = {
        params: CoordinatorActionsDecideParamsSchema,
        handle: (p: z.infer<typeof CoordinatorActionsDecideParamsSchema>, call) =>
          coordinator.actionsDecide(p, call.mutationActor),
      };
      table[COORDINATOR_MANDATES_REVOKE_METHOD] = {
        params: CoordinatorMandatesRevokeParamsSchema,
        handle: (p: z.infer<typeof CoordinatorMandatesRevokeParamsSchema>, call) =>
          coordinator.mandatesRevoke(p, call.mutationActor),
      };
      // Watches (#1895, 2.91): the owner's cancel from the thread view.
      table[COORDINATOR_WATCHES_CANCEL_METHOD] = {
        params: CoordinatorWatchesCancelParamsSchema,
        handle: (p: z.infer<typeof CoordinatorWatchesCancelParamsSchema>, call) =>
          coordinator.watchesCancel(p, call.mutationActor),
      };
    }
  }
  if (ctx.triggers) {
    const triggers = ctx.triggers;
    table[TRIGGERS_LIST_METHOD] = {
      params: TriggersListParamsSchema,
      handle: (p: z.infer<typeof TriggersListParamsSchema>) => triggers.list(p),
    };
    table[TRIGGERS_GET_METHOD] = {
      params: TriggersGetParamsSchema,
      handle: (p: z.infer<typeof TriggersGetParamsSchema>) => triggers.get(p),
    };
  }
  if (ctx.evals) Object.assign(table, evalsMethods(ctx.evals));
  if (ctx.triggersControl && ctx.control) {
    const control = ctx.triggersControl;
    table[TRIGGERS_SET_ENABLED_METHOD] = {
      params: TriggersSetEnabledParamsSchema,
      handle: (p: z.infer<typeof TriggersSetEnabledParamsSchema>) => control.setEnabled(p),
    };
    const settleEffect = control.settleEffect;
    if (settleEffect)
      table[TRIGGERS_SETTLE_EFFECT_METHOD] = {
        params: TriggersSettleEffectParamsSchema,
        handle: (p: z.infer<typeof TriggersSettleEffectParamsSchema>, call) =>
          settleEffect(p, () => {
            if (!ctx.mayManageTriggers?.(call)) throw authForbidden();
          }),
      };
  }
  if (ctx.intake) {
    const intake = ctx.intake;
    table[INTAKE_LIST_METHOD] = {
      params: IntakeListParamsSchema,
      handle: (p: z.infer<typeof IntakeListParamsSchema>) => intake.list(p),
    };
    table[INTAKE_GET_METHOD] = {
      params: IntakeGetParamsSchema,
      handle: (p: z.infer<typeof IntakeGetParamsSchema>, call) => intake.get(p, call),
    };
  }
  if (ctx.hostResourceRead) {
    table["operator.hostResources"] = {
      params: z.unknown(),
      handle: (p, call) => ctx.hostResourceRead!(p, call),
    };
  }
  if (operator) {
    const available: MethodTable = {
      "operator.discover": {
        params: z.strictObject({}),
        handle: async (_p, call) => (await operator.model(call)).discover(),
      },
      // Collection routing is authorized inside the model BEFORE its schema diagnostics.
      "operator.page": {
        params: z.unknown(),
        handle: async (p, call) => (await operator.model(call)).page(p as OperatorPageParams),
      },
      "operator.config": {
        params: z.strictObject({ target: OperatorTargetSchema }),
        handle: async (p, call) => (await operator.model(call)).config(p.target),
      },
      "operator.preflight": {
        params: OperatorPreflightParamsSchema,
        handle: async (p, call) => (await operator.model(call)).preflight(p),
      },
      "operator.artifact": {
        params: OperatorArtifactParamsSchema,
        handle: async (p, call) => (await operator.model(call)).artifact(p),
      },
    };
    for (const name of operator.methods) if (available[name]) table[name] = available[name]!;
  }
  if (ctx.reads?.plans) Object.assign(table, planMethods);
  if (ctx.source) {
    table[SUBSCRIBE_METHOD] = subscribe;
    table[UNSUBSCRIBE_METHOD] = unsubscribe;
  }
  if (ctx.control) Object.assign(table, controlMethods);
  if (ctx.control && ctx.requestSubmissions && ctx.requestSubmissionAuthority) {
    const model = ctx.requestSubmissions;
    const authority = ctx.requestSubmissionAuthority;
    Object.assign(table, {
      "requests.submit": {
        params: RequestsSubmitParamsSchema,
        handle: async (params, invocation) => {
          const { idempotencyKey, ...command } = params;
          return model.submit(
            command,
            await authority(invocation),
            idempotencyKey === undefined ? {} : { idempotencyKey },
          );
        },
      },
      "requests.reconcile": {
        params: RequestsAdmissionParamsSchema,
        handle: async (params, invocation) =>
          model.reconcile(params.admissionId, await authority(invocation), invocation.executionResumeAuthority),
      },
      "requests.admission": {
        params: RequestsAdmissionParamsSchema,
        handle: async (params, invocation) => model.inspect(params.admissionId, await authority(invocation)),
      },
      "requests.admissions": {
        params: RequestsAdmissionsParamsSchema,
        handle: async (_params, invocation) => model.list(await authority(invocation)),
      },
    } satisfies MethodTable);
  }
  if (ctx.control && ctx.admissionRetries && ctx.admissionAuthorities) {
    const model = ctx.admissionRetries,
      authorities = ctx.admissionAuthorities;
    table["runs.admit"] = {
      params: RunsAdmitParamsSchema,
      handle: async (params, invocation) => {
        const { idempotencyKey, expectedScope, coordinator: stated, collaboration: group, ...rest } = params;
        // A record of the coordinator the admission came through (#1893), never authority.
        const coordinator = coordinatorToRecord(stated, invocation.mutationActor, ctx.identity?.workspaceId);
        // The parent's collaboration group the delegation bridge serves this run for (#376).
        const collaboration = collaborationToRecord(group, {
          takes: bridgesCollaboration(ctx),
          workspaceId: ctx.identity?.workspaceId,
          origin: rest.origin,
        });
        const command = {
          ...rest,
          ...(coordinator ? { coordinator } : {}),
          ...(collaboration ? { collaboration } : {}),
        };
        const authority = await authorities(invocation);
        await checkAdmissionScope(expectedScope, authority);
        return model.admit(command, idempotencyKey === undefined ? {} : { idempotencyKey }, await authority.direct());
      },
    };
    if (model.supportsCheckpoints)
      table[RUNS_RECOVER_METHOD] = {
        params: RunsRecoverParamsSchema,
        handle: async (params, invocation) => {
          const { idempotencyKey, expectedScope, ...command } = params;
          const authority = await authorities(invocation);
          await checkAdmissionScope(expectedScope, authority);
          const response = await model.recover(
            command,
            idempotencyKey === undefined ? {} : { idempotencyKey },
            authority,
          );
          return response.state === "resolved" ? { ...response.result, operationId: response.operationId } : response;
        },
      };
    table["admissions.get"] = {
      params: AdmissionsGetParamsSchema,
      handle: async (params, invocation) => {
        const authority = await authorities(invocation);
        await checkAdmissionScope(params.expectedScope, authority);
        return model.inspect(params.operationId, authority);
      },
    };
    table["admissions.find"] = {
      params: AdmissionsFindParamsSchema,
      handle: async (params, invocation) => {
        const authority = await authorities(invocation);
        await checkAdmissionScope(params.expectedScope, authority);
        return model.find(params.idempotencyKey, authority);
      },
    };
    table["admissions.fence"] = {
      params: AdmissionsFenceParamsSchema,
      handle: async (params, invocation) => {
        const authority = await authorities(invocation);
        await checkAdmissionScope(params.expectedScope, authority);
        return model.fence(params.idempotencyKey, params.workflowId, authority);
      },
    };
    table["admissions.reconcile"] = {
      params: AdmissionsReconcileParamsSchema,
      handle: async (params, invocation) => {
        const authority = await authorities(invocation);
        await checkAdmissionScope(params.expectedScope, authority);
        return model.reconcile(params.operationId, authority, newAdmissionFence(ctx.maintenance), params.kind);
      },
    };
  }
  if (ctx.continuationAdmissions && ctx.continuationAccess) {
    const model = ctx.continuationAdmissions;
    const access = ctx.continuationAccess;
    table["continuations.get"] = {
      params: ContinuationsGetParamsSchema,
      handle: async (params, invocation) => model.inspect(params.continuationId, await access(invocation)),
    };
    if (ctx.control) {
      table["runs.continue"] = {
        params: RunsContinueParamsSchema,
        handle: async (params, invocation) => model.admit(params.command, params.retry, await access(invocation)),
      };
      table["continuations.reconcile"] = {
        params: ContinuationsReconcileParamsSchema,
        handle: async (params, invocation) => model.reconcile(params.continuationId, await access(invocation)),
      };
    }
  }
  if (ctx.revisionInputs) {
    const authenticated = ctx.revisionInputs;
    table["inputs.revisionPending"] = {
      params: InputsRevisionPendingParamsSchema,
      handle: async (params, invocation) => (await authenticated(invocation)).service.readPending(params.target),
    };
    if (ctx.control) {
      table["inputs.revise"] = {
        params: InputsReviseParamsSchema,
        handle: async (params, invocation) => {
          const { service, access } = await authenticated(invocation);
          return service.submit(params.command, params.retry, revisionAuthority(access));
        },
      };
      table["inputs.replaceRevision"] = {
        params: InputsReplaceRevisionParamsSchema,
        handle: async (params, invocation) => {
          const { service, access } = await authenticated(invocation);
          return service.replacePending(params.command, params.retry, revisionAuthority(access));
        },
      };
    }
  }
  if (ctx.workflowInputs) table[WORKFLOWS_VALIDATE_INPUTS_METHOD] = workflowsValidateInputs;
  if (ctx.planControl) Object.assign(table, planControlMethods);
  if (ctx.agents) Object.assign(table, agentMethods);
  if (ctx.config) {
    Object.assign(table, configMethods);
    if (ctx.config.canApply && ctx.identity) {
      Object.assign(table, templateMethods(Boolean(ctx.control)));
      Object.assign(table, workflowDraftMethods(Boolean(ctx.control)));
    }
    // Reading the configuration is a read; writing it is a write, and a read-only daemon
    // has no `control`. Two facts, one `if`, so the two can never drift apart.
    if (ctx.control) {
      Object.assign(table, configControlMethods);
      if (ctx.config.canApply) table[CONFIG_APPLY_METHOD] = configApply;
    }
  }
  Object.assign(table, createOperatorMutationMethods(ctx));
  Object.assign(table, createOperatorSessionMethods(ctx));
  return ctx.maintenance ? ctx.maintenance.wrap(table) : table;
}
