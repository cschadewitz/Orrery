/**
 * Orchestrator - the workflow interpreter.
 *
 * One run = one token walking the graph from `start` to an `end` node.
 * Concurrency comes from `parallel` nodes, which spawn child runs. Every state
 * transition is an event; a run can be resumed from its log at any time.
 */
import { createHash } from "node:crypto";
import { MEMORY_CONSOLIDATION_VAR, type AdmittedMemory } from "./memory/consolidation-run.js";
import { attachAgentReports, attachHookTelemetry } from "./hook-telemetry-ingest.js";
import type { MemoryBriefSource } from "./memory/service.js";
import {
  memoryToolsServer,
  type MemoryProposal,
  type MemorySearchRun,
  type MemoryToolsSource,
} from "./memory/memory-tools.js";
import { ConfigurationGenerations, type GenerationMaterial } from "./configuration-generation.js";
import { configuredGenerationSecrets, launchProvenance } from "./configuration-provenance.js";

import {
  AgentRegistry,
  askJudgeNote,
  LocalHost,
  isAbsoluteCommand,
  mcpServerDefinitionDigest,
  openAcpSession,
  resolveMcpServerCommand,
  secretHostBinding,
  startupTermination,
  toolHookCoverage,
  uncoveredToolCallClasses,
  type AgentHost,
  type LocalMcpServer,
  type CapabilityUse,
  type CapabilityUseCheck,
  type AgentSession,
  type OpenSessionOptions,
  type OpenSessionSubagent,
  type SecretUse,
  type TurnCollaboration,
} from "@orrery/agents";
import { applyModel, currentModel, selectedModel } from "./session-model.js";
import {
  type CapabilityIssue,
  type CapabilityManifest,
  type ResolvedMcpServer,
  describeError,
  isOrreryError,
  elicitationOf,
  parseElicitationAnswer,
  evaluateCondition,
  effectAbandoned,
  evaluateExpression,
  mayHaveActed,
  needsEffectReview,
  fileRestoreRefusal,
  type FileRestore,
  newId,
  OrreryError,
  isBinaryMediaType,
  outgoing,
  pendingHumanInputs,
  reduceRunSummary,
  renderTemplate,
  RiskMatrixConfigSchema,
  retryBudget,
  RUN_SUMMARY_EVENT_TYPES,
  runSummary,
  sha256,
  silentLogger,
  systemClock,
  TemplateRegistry,
  unlistedWorkflowKind,
  validateWorkflowInputs,
  WorkflowRegistry,
  capabilityManifestKey,
  redactCapabilityManifest,
  type AgentSelector,
  type AgentNode,
  type AgentSpec,
  type CapabilityScope,
  type DryRun,
  type EffectReviewDecision,
  type Artifact,
  type ArtifactRef,
  type RunOverrides,
  type RunCheckpoint,
  type RunOrigin,
  type RunCoordinator,
  type RunCollaboration,
  type EvalTrial,
  type ResolvedNodeCollaboration,
  type ArtifactSpec,
  type Clock,
  type Edge,
  type HumanInputRequest,
  type Logger,
  type MutationActor,
  type NodeDef,
  type OrreryEvent,
  type OrreryEventInput,
  type RemoteDaemonSpec,
  type RunState,
  type RunSummary,
  type StepLimits,
  type StepResult,
  type StepRun,
  type WorkflowDefinition,
  type WorkflowGraph,
  type Workspace,
  type SecretRef,
  type GitRefAllowance,
} from "@orrery/core";
import {
  EvalTrialSchema,
  RunOneOffSchema,
  oneOffRevision,
  oneOffWorkflowId,
  oneOffWorkflowsEnabled,
  type RunOneOff,
  type RunTurnLimit,
  featureEnabled,
  featureTurnOn,
  ONE_OFF_WORKFLOWS_FLAG,
  PEER_LIMIT_CEILINGS,
  PEER_COLLABORATION_FLAG,
  resolveNodeCollaboration,
  peerRunScopeId,
  type PeerCloseReason,
  MEMORY_MARK_LABEL_CHARS,
  MEMORY_MARK_LINE_CHARS,
  reduceRun,
  type OrreryConfig,
} from "@orrery/core";
import { firstAttemptOf } from "./executors/agent-step.js";
import type { PeerStepParticipant, PeerStepSeam } from "./peers/lifecycle.js";
import { peerSelectionKey } from "./peers/refusals.js";
import { createLiveDelivery, type LiveAuditEntry, type LiveDelivery, type LiveOutcome } from "./peers/live-delivery.js";
import { restoreStepFiles } from "./file-restore.js";
import {
  DEFAULT_LEASE_TTL_MS,
  executionEvents,
  ProtectedEventStore,
  redactExecutionValue,
  unavailable,
  describeLease,
  keepLease,
  lapsed,
  ownsLease,
  RunMemo,
  ofEachRun,
  type EventFilter,
  type EventListener,
  type EventRange,
  type ExecutionInputs,
  type HeldLease,
  type Lease,
  type Stores,
  type WorkItemClaim,
} from "@orrery/store";
import { BinaryHoldsSecret, describeBinaryArtifact } from "./binary-artifact.js";
import { prepareAdmissionExecution, type AdmissionExecutionRuntime } from "./admission-execution.js";
import { correlateRequestAdmission } from "./program/request-admission-event.js";
import { builtinExecutors } from "./executors/index.js";
import {
  NodeExecutorRegistry,
  paused,
  type ArtifactProvenanceInput,
  type ResolvedArtifact,
  type StepContext,
  type StepOutcome,
} from "./executors/types.js";
import {
  abortableHumanInput,
  askHumanInput,
  autoHumanInput,
  PausingHumanInput,
  isHumanInputPending,
  type HumanInputPort,
} from "./human-input.js";
import { PlanService } from "./plan/service.js";
import { recoverReleasedWorkItem } from "./program/work-items.js";
import { RunContext } from "./run-context.js";
import {
  assertTurnLimit,
  countedSession,
  StepTurns,
  turnLimitState,
  turnLimitStopped,
  type TurnLimitState,
} from "./turn-limit.js";
import { runMediaKeeper } from "./run-media.js";
import type { HookToolGate } from "./hooks/tool-gate.js";
import type { LiveHumanInput, LiveInputBinding, ExecutionResumeAuthority, ExecutionActivity } from "./live-input.js";
import { protectExecutionInputs } from "./execution-inputs.js";
import { checkpointSeed, resumeBlocked } from "./checkpoint-attempt.js";
import {
  gitRefAllowanceValid,
  gitRefMoved,
  isBaseBranchMissing,
  gitRefRefusal,
  LocalWorkspaceProvider,
  type WorkspaceProvider,
} from "./workspace/provider.js";
import {
  agentInstructions,
  capabilityRefusal,
  deliveryIssues,
  nodeCapabilityScope,
  preflightCapabilities,
  preflightSecretInputs,
  preflightSecretReferences,
  readSkillForDelivery,
  resolveNodeCapabilities,
  SKILL_DELIVERY_MAX_BYTES,
  SKILL_DELIVERY_MAX_FILES,
  skillDeliveryBudget,
  skillResourceUri,
} from "./capabilities.js";
import type * as acp from "@agentclientprotocol/sdk";
import { SessionSlots, type ConfiguredSessionLimits, type SessionSlot, type SessionSlotCaps } from "./session-slots.js";
import { LiveSessions } from "./live-sessions.js";
import { stepCompletingGate } from "./lifecycle/completion-gates.js";
import { poolDrainingMembers } from "./pool-draining.js";
import { gateEvent } from "./lifecycle/event.js";
import { appendPromptHookContext, gateRefusal } from "./lifecycle/gate-outcomes.js";
import { retainedGateReason, type LifecycleGateRunner } from "./lifecycle/gates.js";

/** Opens an agent session; defaults to ACP over stdio (local or ssh). Integrations can substitute other transports. */
/**
 * Where a session is opened for (#883): the run, and the configuration generation the run is
 * bound to, with the remotes that generation configures. A delegating session resolves its
 * remote from these, never from whatever generation is current when it opens.
 */
export interface SessionOrigin {
  runId: string;
  generationId?: string;
  remotes?: readonly RemoteDaemonSpec[];
  /**
   * The pool a pool agent's session was chosen from (#1237), set only when the member was
   * picked for this open. The delegating session then also checks, before it returns, that the
   * member has the agent's workflow, so the step can go to another member instead of being
   * refused there at admission. A retry bound to its member by a receipt has none: it goes back
   * to the run already admitted there, even when the workflow has left that member's catalog.
   */
  pool?: string;
  /**
   * With `pool`: throws `DELEGATION_REFUSED` (reason `member-draining`) once the member picked
   * for this open has begun draining (#1237). The delegating session asks it immediately
   * before the first admission of new work is written to the member (for a protected task,
   * after its hello), and refuses the step there if it throws, with nothing sent. Never set
   * for a bound retry.
   */
  checkPick?: () => void;
  /**
   * The `review` settings of the generation the run is bound to (#701), present exactly when
   * `generationId` is. A session's plain-rule judge is prepared from these, never from boot config.
   */
  review?: OrreryConfig["review"];
  /**
   * Set when the run's prompts come from elsewhere (#1152): `delegation`, a run another daemon
   * created here (`run.origin`). A session may have the judge advise on such a prompt.
   */
  incoming?: "delegation";
  /** Aborts when the run is cancelled, so work done to open the session stops with it. */
  signal?: AbortSignal;
}
export type SessionFactory = (options: OpenSessionOptions & { origin?: SessionOrigin }) => Promise<AgentSession>;

const cancelledBeforeOpen = new WeakSet<object>();
/**
 * The error a session factory throws when the run was cancelled before it opened the agent at
 * all (#701: during judge preparation). It is no handshake, so it is not counted against the
 * agent's health; every other error from the factory still is.
 */
export function sessionCancelledBeforeOpen(message: string): OrreryError {
  const error = new OrreryError("CANCELLED", message);
  cancelledBeforeOpen.add(error);
  return error;
}

/** What one session's tool hooks are built from (#1939, experimental flag `hooks`). */
export interface ToolHookSessionScope {
  readonly rc: RunContext;
  readonly agent: AgentSpec;
  readonly hostId: string;
  /**
   * The host's type (`local`, `ssh`, …) and the session's working directory there (#1947). On an
   * SSH host the directory is on that host: a gate built from this scope makes the calls' paths
   * relative to it (`HookToolGateOptions.agentHost`), while its hooks run on the daemon's host.
   */
  readonly hostType: string;
  readonly cwd: string;
  /** The step the session works on now: a pooled session moves from step to step. */
  readonly step: () => StepRun;
}

/**
 * Hooks (#1950, experimental flag `hooks`): what this process holds of one run for a hook asked about
 * it (`Orchestrator.hookRun`): the definition it is pinned to, the generation it was admitted under
 * and the run's own redaction (its protected inputs and the secret values its sessions read).
 */
export interface HookAdmittingRun {
  readonly definition: WorkflowDefinition;
  readonly generation?: GenerationMaterial | undefined;
  readonly parentRunId?: string | undefined;
  redactSecrets<T>(value: T): T;
}

export interface OrchestratorOptions {
  /** Trusted current authority for bounded first attachment of admitted roots. */
  admissionExecution?: AdmissionExecutionRuntime;
  revisionRuntime?: {
    /** Reserve exactly the declared next attempt before scheduling; refuse ambiguous replay. */
    reserveStep(rc: RunContext, nodeId: string): Promise<string | undefined>;
    forStep(rc: RunContext, step: StepRun): Pick<StepContext, "declareRevision" | "revisionInput">;
  };
  stores: Stores;
  agents: AgentRegistry;
  workflows: WorkflowRegistry;
  templates: TemplateRegistry;
  executors?: NodeExecutorRegistry;
  humanInput?: HumanInputPort;
  /** Daemon-owned callbacks; execution authority lifetime is independent of any UI connection. */
  liveInput?: {
    port: LiveHumanInput;
    executionSignal(runId: string): AbortSignal;
    /** Whether the run was attached under a verified authority at all; absent means every run was. */
    executionVerified?(runId: string): boolean;
    prepareExecution?(runId: string): Promise<void>;
    releaseExecution?(runId: string): void;
    withResumeAuthority?(
      runId: string,
      authority: ExecutionResumeAuthority | undefined,
      operation: () => Promise<RunState>,
    ): Promise<RunState>;
  };
  workspaceProvider?: WorkspaceProvider;
  sessionFactory?: SessionFactory;
  /**
   * The session cap of the remote daemon a delegating agent (`type: orrery-daemon`) goes to,
   * by its `remotes[]` id (#884): undefined is unlimited. Asked on every pass over the slot
   * queue; call `sessionSlots.pump()` when an answer changes.
   */
  remoteSessionCap?: (remoteId: string) => number | undefined;
  /**
   * Pools (#1237, experimental flag `tailnet-hosts`): the `remotes[]` id an earlier attempt of
   * this delegation went to, from the delegating daemon's own record (its receipt), or
   * undefined when it has none. A pool step that has one goes back there, never to another
   * member, so reattach, gates, cancellation and artifacts stay with the worker that has them.
   */
  delegatedMember?: (runId: string, delegationId: string) => string | undefined;
  /**
   * The configured pools (#1237), for a run with no configuration generation. A run bound to a
   * generation always takes that generation's pools.
   */
  remotePools?: () => OrreryConfig["pools"];
  /**
   * The server-verified use check for secret references (#336): resolves when the run may use
   * every one of `uses` now, throws when not. Asked at every session open, immediately before
   * the host reads anything. Without it, a launch whose agent steps use a secret reference is
   * refused, and so is any session that would deliver one.
   */
  secretUse?: (request: { runId: string; uses: SecretUse[] }) => Promise<void>;
  /**
   * The owner's `tool.pre` and `permission.request` hooks for one session (#1939, experimental flag
   * `hooks`): asked at every session open, with the run, the agent and the step the session's call
   * is in now. `undefined`, or a gate with no hook (`active` false), changes nothing. Nothing in
   * `orrery serve` sets it yet: dispatching hooks is turned on separately.
   */
  toolHooks?: ((scope: ToolHookSessionScope) => HookToolGate | undefined) | undefined;
  /**
   * The server-verified use check for catalog MCP servers (#337): resolves when the run may be
   * given every one of `uses` now, throws when not. Asked at every session open that would
   * give an agent one. Without it, a launch whose agent steps select a catalog server is
   * refused, and so is any session that would be given one.
   */
  capabilityUse?: CapabilityUseCheck;
  /**
   * Daemon-wide session ceiling (#873) for an orchestrator built without configuration
   * generations. With generations, the current generation's `limits.maxAgentSessions` wins.
   * Absent means unlimited.
   */
  maxAgentSessions?: number;
  /** Likewise `limits.agentSlotWaitMs`: how long a step may wait for a slot. Absent: no deadline. */
  agentSlotWaitMs?: number;
  /** Planning layer; created over `stores` when omitted. */
  plan?: PlanService;
  clock?: Clock;
  logger?: Logger;
  /**
   * How often an `artifact-present` agent step checks the host for its deliverables, in ms.
   * Default 1.5 s, which suits a remote host where every check is a process; a test whose
   * host answers at once can shorten it.
   */
  artifactWatchPollMs?: number;
  /** Single-writer lease per run; see `runLease` for what the defaults mean. */
  lease?: RunLeaseOptions;
  /**
   * The injection point for a dry run (#183): this orchestrator drives only simulated runs.
   * Every run it creates carries the tag on `run.created`, and it refuses to drive a run that
   * does not, while an orchestrator without it refuses to drive or recover one that does. Built
   * by `startDryRun` (dry-run.ts), together with the executors and ports that keep it inside Orrery.
   */
  dryRun?: DryRun;
}

export interface RunLeaseOptions {
  /**
   * How long a run's lease survives without a heartbeat, in ms. Default 60 s. It has to be
   * comfortably longer than the gap between heartbeats *and* than any pause the event loop
   * might take, because a lease that lapses under a live interpreter is exactly the
   * two-writer situation it exists to prevent.
   */
  ttlMs?: number;
  /** Heartbeat interval, in ms. Default `ttlMs / 3`. */
  renewMs?: number;
  /**
   * Identity of this attachment, shared by every run it drives. Defaults to a fresh id per
   * Orchestrator; set it when a process must be able to reclaim its own leases after a
   * restart (a daemon with a stable instance id).
   */
  holder?: string;
}

/** A lease together with whether it may be taken over without an operator saying so. */
export type HeldRunLease = Lease & { runId: string; lapsed: boolean };

/**
 * The keeper of an attached run's lease, plus whether a heartbeat has already found the lease
 * gone. `held` answers the same question, but `lost` is latched by `onLost` and so survives
 * whatever the keeper does next; an interpreter reads it once it has a context to stop (#267).
 */
type AttachedLease = HeldLease & { readonly lost: boolean };

/** A work-item claim together with the state of the run that holds it. */
export type HeldClaim = WorkItemClaim & { owner: RunSummary["status"] | "missing" };

/** Called as each downstream agent session opens; see `Orchestrator.onAgentSessionOpened`. */
export type AgentSessionOpenedListener = (info: { runId: string; agentId: string; session: AgentSession }) => void;

export interface StartRunOptions {
  /** Server-owned Request admission metadata; never part of workflow vars or wire launch params. */
  requestAdmissionId?: string;
  /** Trusted admission journal only; never accepted by wire schemas. */
  admissionRunId?: string;
  directAdmissionId?: string;
  /** Only trusted in-process callers supply actor metadata; transports bind it server-side. */
  actor?: MutationActor;
  workflowId?: string;
  /**
   * A nested graph of a running workflow (in-process only). `capabilities` is the enclosing
   * workflow's scope (#335): the graph is part of that file, so it runs under it, exactly as
   * `walkInline` reconstructs it on resume.
   */
  inline?: { graph: WorkflowGraph; id: string; version?: string; capabilities?: CapabilityScope | undefined };
  vars?: Record<string, unknown>;
  /** Trusted captured-launch attribution; never accepted from wire launch params. */
  itemWorkflowSource?: "config.program.itemWorkflow";
  workspace?: Workspace;
  requestId?: string;
  workItemId?: string;
  parentRunId?: string;
  parentStepRunId?: string;
  /** A delegated run's parent workspace, run and step (#883); recorded on `run.created`. */
  origin?: RunOrigin;
  /** The coordinator thread and action the run was admitted through (#1893); recorded on `run.created`. */
  coordinator?: RunCoordinator;
  /** The parent's collaboration group a delegated run joins (#376); recorded on `run.created`. */
  collaboration?: RunCollaboration;
  /**
   * Trusted in-process only, never accepted by a wire schema: the eval trial a root run is (#2465,
   * incubating flag `evals`); recorded on `run.created`. A child run takes its parent's.
   */
  evalTrial?: EvalTrial;
  /**
   * Trusted in-process only, never accepted by a wire schema: the one-off graph a root run is (#2444,
   * incubating flag `one-off-workflows`); recorded on `run.created`. It must be the graph being
   * started, under the id of the coordinator action it was approved as.
   */
  oneOff?: RunOneOff;
  /**
   * A named git ref (a fully qualified branch or tag) a root run works from (#883). The workspace
   * provider checks it before admission and fetches it into the run's own checkout; the run's
   * `workspace.rootProvisioning` records the ref and the commit it named.
   */
  gitRef?: string;
  /**
   * The object a durable admission pinned for `gitRef` when it checked it (#883). The ref is
   * still checked (allowed, advertised), and the run is refused unless it names this object;
   * provisioning fetches exactly it. Absent, the check made here is the pin.
   */
  gitRefObject?: string;
  /**
   * `gitRef` and the object it must name, when trusted composition allows it for this one run
   * beyond the workspace's `allowedRefs` (#1852): the direct admission's `gitRefAllowance`, never
   * a caller's field. A run is created from it only with `gitRefObject` equal to its object.
   */
  allowedGitRef?: GitRefAllowance;
  /** Trusted in-process only: the commit an eval trial's own checkout starts from (#2471). */
  baseCommit?: string;
  /**
   * Trusted in-process only, and only to check a launch: a definition Orrery wrote itself and has not
   * recorded yet (#2472). `startRun` refuses it.
   */
  unrecorded?: WorkflowDefinition;
  /**
   * Launch vars to protect as if the workflow declared them `sensitive` (#363): a delegating
   * daemon names its prompt variable when the task holds a value its own run protects.
   */
  sensitiveVars?: readonly string[];
  /**
   * Values to redact wherever they appear in this run (#363): the original protected values in
   * a delegated task, so the worker redacts each one and not only the whole task.
   */
  protectedValues?: readonly string[];
  /**
   * Per-run selection (#186): role -> agent, model, item workflow, template pack. Validated
   * before `run.created` is appended and recorded in it, so a replay resolves the same agents.
   */
  overrides?: RunOverrides;
  /**
   * How many agent turns this run and every child run below it may take before a person is asked
   * whether it goes on (#2443, incubating `one-off-workflows`): a root run only. Children inherit it,
   * and so does a checkpoint attempt, with its source's count. Recorded on `run.created`.
   */
  turnLimit?: RunTurnLimit;
  /**
   * Launch this version of `workflowId` rather than the one on disk (#330): the definition the
   * workflow-version store kept for it, or the loaded one when it is at this version and has
   * never been stored. Any other version is `WORKFLOW_VERSION_NOT_FOUND`, never the latest.
   */
  workflowVersion?: string;
  /**
   * The `revision` a preflight (`workflows.validateInputs`) returned. The selected definition
   * must still have it, or the launch is refused as `WORKFLOW_INVALID` before anything is
   * written - so a client never validates one definition and starts another.
   */
  expectedWorkflowRevision?: string;
  /**
   * Trusted in-process only: create this run as a checkpoint attempt (#357) with this id,
   * starting from `seed`, its launch inputs' sensitivity inherited from the source's `inputs`.
   * See `startCheckpointAttempt`.
   */
  checkpoint?: { runId: string; seed: RunCheckpoint; inputs?: ExecutionInputs | undefined };
}

/** Starting a checkpoint attempt of a failed run (#357). */
export interface CheckpointAttemptOptions {
  /** The failed run to recover. */
  runId: string;
  /** The checkpoint: a step run id, or a node id that names exactly one. The latest usable one when absent. */
  checkpoint?: string | undefined;
  /** Who starts it; a run that recorded its creator is recovered only by that principal. */
  actor?: MutationActor | undefined;
  /** Trusted admission journal only (see CheckpointAdmissionService). */
  admissionRunId?: string | undefined;
  directAdmissionId?: string | undefined;
}

/**
 * The execution-store record of the `n`th checkpoint attempt (from 1) started from a run (#357).
 * Records are write-once, so each attempt takes the next number.
 */
export const checkpointAttemptKey = (sourceRunId: string, n: number): string =>
  `checkpoint-attempt:${sourceRunId}:${n}`;

/** A reserved checkpoint attempt that was retired before it was created (#357). */
const checkpointRetiredKey = (attemptRunId: string): string => `checkpoint-attempt-retired:${attemptRunId}`;
export async function checkpointReservationRetired(
  stores: Pick<Stores, "execution">,
  attemptRunId: string,
): Promise<boolean> {
  return (await stores.execution.getGeneration(checkpointRetiredKey(attemptRunId))) !== undefined;
}

/** The checkpoint attempts started from a run, oldest first. */
export async function checkpointAttempts(
  stores: Pick<Stores, "execution">,
  sourceRunId: string,
): Promise<{ runId: string; checkpointStepRunId: string }[]> {
  const found: { runId: string; checkpointStepRunId: string }[] = [];
  for (let n = 1; ; n++) {
    const record = (await stores.execution.getGeneration(checkpointAttemptKey(sourceRunId, n))) as
      { runId?: unknown; checkpointStepRunId?: unknown } | undefined;
    if (record === undefined) return found;
    if (typeof record.runId !== "string" || typeof record.checkpointStepRunId !== "string") throw unavailable();
    found.push({ runId: record.runId, checkpointStepRunId: record.checkpointStepRunId });
  }
}

export const INLINE_SEP = "::";

/**
 * The deterministic content digest of a definition (#330): SHA-256 over its JSON with object
 * keys sorted and `undefined` members dropped, so the copy on disk and the copy the
 * workflow-version store round-trips hash alike. Version text alone is not identity - a file
 * can change without its `version` changing - so this is what a preflight hands a client and
 * what admission and the same-version collision check compare.
 */
export function workflowRevision(def: WorkflowDefinition): string {
  return `sha256:${sha256(canonicalJson(def))}`;
}

/**
 * The definition an inline id (`root::loopNode`, `root::parallelNode::branch`) names inside its
 * root definition, built the way the interpreter builds it, so its `workflowRevision` is the one
 * an inline run recorded. Pure: it reads nothing, so a read-only recovery preview can use it.
 */
export function inlineWorkflowDefinition(root: WorkflowDefinition, workflowId: string): WorkflowDefinition {
  const [, ...path] = workflowId.split(INLINE_SEP);
  let graph: WorkflowGraph = root;
  for (let i = 0; i < path.length; i++) {
    const node: NodeDef | undefined = graph.nodes[path[i]!];
    if (!node)
      throw new OrreryError("WORKFLOW_NOT_FOUND", `inline workflow ${workflowId}: node '${path[i]}' not found`);
    if (node.type === "loop") {
      if (!("graph" in node.body))
        throw new OrreryError("WORKFLOW_NOT_FOUND", `inline workflow ${workflowId}: loop body is a reference`);
      graph = node.body.graph;
    } else if (node.type === "parallel") {
      if (node.forEach) {
        if (!node.forEach.body || !("graph" in node.forEach.body))
          throw new OrreryError("WORKFLOW_NOT_FOUND", `inline workflow ${workflowId}: forEach body is a reference`);
        graph = node.forEach.body.graph;
      } else {
        const branch = path[++i];
        const ref = branch !== undefined ? node.branches?.[branch] : undefined;
        if (!ref || !("graph" in ref))
          throw new OrreryError("WORKFLOW_NOT_FOUND", `inline workflow ${workflowId}: branch '${branch}' not found`);
        graph = ref.graph;
      }
    } else
      throw new OrreryError(
        "WORKFLOW_NOT_FOUND",
        `inline workflow ${workflowId}: node '${path[i]}' has no nested graph`,
      );
  }
  // A nested graph is part of its root's file, so it runs under the root's workflow scope (#335).
  return inlineDefinition(workflowId, graph, root.version, root.capabilities);
}

function inlineDefinition(
  id: string,
  graph: WorkflowGraph,
  version: string,
  capabilities?: CapabilityScope,
): WorkflowDefinition {
  return {
    id,
    name: id,
    version,
    vars: {},
    inputs: {},
    start: graph.start,
    nodes: graph.nodes,
    edges: graph.edges,
    ...(capabilities ? { capabilities } : {}),
  };
}

/**
 * Refuse to re-attempt a run's last step when it may have acted and nobody has reviewed it, or an
 * operator abandoned it (#357). An abandon decision is a denial on its own: it holds even when
 * the cancellation that should follow it never landed.
 */
function assertLastStepReviewed(state: RunState): void {
  const last = state.steps[state.stepOrder.at(-1) ?? ""];
  if (last && effectAbandoned(last))
    throw new OrreryError(
      "EFFECT_ABANDONED",
      `step '${last.nodeId}' (${last.id}) of run ${state.run.id} was abandoned after side-effect review and must not run again. ` +
        `Record the same review again to finish ending the run ('orrery recovery review ${state.run.id} ${last.id} --abandon'), or start a new run.`,
      { runId: state.run.id, stepRunId: last.id, nodeId: last.nodeId },
    );
  if (last && needsEffectReview(last))
    throw new OrreryError(
      "EFFECT_REVIEW_REQUIRED",
      `step '${last.nodeId}' (${last.id}) of run ${state.run.id} started and never finished, and it may have changed the workspace or external systems. ` +
        `Check what it did, then mark it to run again or abandon the run ('orrery recovery review ${state.run.id} ${last.id} --run-again|--abandon').`,
      { runId: state.run.id, stepRunId: last.id, nodeId: last.nodeId },
    );
}

/**
 * Where the exact definition a dry run's run walked is kept (#183): the execution store,
 * write-once, by run id. Outside the workflow-version store, so no launch path reads it.
 */
export const dryRunDefinitionKey = (runId: string): string => `dry-run-definition:${runId}`;

/**
 * A dry run is driven only by a dry-run orchestrator, and that orchestrator drives nothing else
 * (#183): resuming a simulated run on the ordinary one would hand its fixture artifacts to real
 * agents, and the reverse would simulate a real run's remaining steps.
 */
function assertDryRunMatches(runId: string, recorded: DryRun | undefined, driver: DryRun | undefined): void {
  if (recorded && !driver)
    throw new OrreryError("RUN_STATE", `run ${runId} is a dry run; only its dry run can drive it`, { runId });
  if (!recorded && driver)
    throw new OrreryError("RUN_STATE", `run ${runId} is not a dry run; a dry run drives only simulated runs`, {
      runId,
    });
}

function versionCollision(def: WorkflowDefinition): OrreryError {
  return new OrreryError(
    "WORKFLOW_INVALID",
    `workflow '${def.id}' version ${def.version} differs from the definition already recorded for that version; ` +
      "a recorded version is immutable, so change the workflow's version",
    { id: def.id, version: def.version },
  );
}

function canonicalJson(value: unknown): string {
  if (value === null || typeof value !== "object") return JSON.stringify(value) ?? "null";
  if (Array.isArray(value)) return `[${value.map((v) => (v === undefined ? "null" : canonicalJson(v))).join(",")}]`;
  const entries = Object.entries(value as Record<string, unknown>)
    .filter(([, v]) => v !== undefined)
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${canonicalJson(v)}`).join(",")}}`;
}

/** What a step that forks an earlier step's session opens (#1140): see `Orchestrator.prepareFork`. */
export interface StepFork {
  /** The fork's own checkout. */
  workspace: Workspace;
  /** The agent and host that ran the source session, which keep its transcript. */
  agentId: string;
  hostId: string;
  /** The session factory's `fork`; absent when the source step began with no history. */
  open?: { sessionId: string; at?: string; sourceCwd: string; sourceAdditionalDirectories: readonly string[] };
  /** `agent.session.opened`'s `fork`. */
  record: { fromStepRunId: string; fromSessionId: string; at?: string; point: "start" | "end"; empty?: true };
}

/** A memory tool's opt-in was turned off while its write waited: nothing was written. */
class MemoryToolOff extends Error {}

/**
 * What a caller of `Orchestrator.answer` adds under the run's lease (#474): a check that runs
 * after the engine's own and before `human.answered` is appended, and the retry journal
 * operation recorded on that event so a retried command can find its own answer.
 */
export interface AnswerGuard {
  commandId?: string | undefined;
  beforeAnswer?: ((request: HumanInputRequest, state: RunState) => Promise<void>) | undefined;
}

/**
 * What a caller of `Orchestrator.cancel` adds (#474): a check of its current authority at the
 * mutation boundary, and the retry journal operation recorded on the run's `run.cancelled` so
 * a retried command can find its own cancellation.
 */
export interface CancelGuard {
  /** Recorded on the named run only, never on the children a cancel reaches. */
  commandId?: string | undefined;
  /**
   * Runs immediately before the cancellation takes effect: under the run's lease before
   * `run.cancelled` is appended for a parked run, and before the abort of a run driven here.
   * A parked run's children are cancelled before it, so the check runs before each of them too: a
   * refusal stops the cancel there. Aborting a run driven here decides its whole tree at once, so
   * what follows that abort is not checked again.
   */
  beforeCancel?: (() => Promise<void>) | undefined;
}

export class Orchestrator {
  runtimeActivity?: ExecutionActivity;
  get attachedExecutionCount(): number {
    return this.running.size;
  }
  private readonly leaseKeepers = new Set<HeldLease>();
  get leaseActivityCount(): number {
    return this.leaseKeepers.size;
  }
  admissionExecution: AdmissionExecutionRuntime | undefined;
  generations: ConfigurationGenerations | undefined;
  generationHumanInput: ((generation: GenerationMaterial) => HumanInputPort) | undefined;
  generationWorkspaceProvider: ((generation: GenerationMaterial) => WorkspaceProvider) | undefined;
  private readonly contextGenerations = new WeakMap<RunContext, GenerationMaterial>();
  private async admissionGeneration(
    opts: StartRunOptions,
    supplied?: GenerationMaterial,
  ): Promise<GenerationMaterial | undefined> {
    const selected = supplied ?? this.generations?.current;
    if (!opts.parentRunId) return selected;
    const first = (await this.stores.events.readRange(opts.parentRunId, { limit: 1 }))[0];
    const id = first?.type === "run.created" ? first.payload.provenance?.configGeneration : undefined;
    if (!id) return supplied;
    if (!this.generations) throw unavailable();
    if (supplied && supplied.snapshot.id !== id)
      throw new OrreryError("CONFIG_STALE", "child generation differs from parent");
    return this.generations.restore(id);
  }
  /** Which runs are asking for something, by their logs: most ended long ago and never ask again. */
  private readonly asking = new RunMemo<boolean>(() => this.stores.events);
  readonly stores: Stores;
  readonly agents: AgentRegistry;
  readonly workflows: WorkflowRegistry;
  readonly templates: TemplateRegistry;
  readonly executors: NodeExecutorRegistry;
  humanInput: HumanInputPort;
  /**
   * Run trees whose every question goes to a port of their own and never to a person (#2471): an
   * eval trial's, by its root run. Neither the configured port nor live input is asked for them.
   */
  readonly treeHumanInput = new Map<string, HumanInputPort>();
  liveInput: OrchestratorOptions["liveInput"];
  workspaceProvider: WorkspaceProvider;
  sessionFactory: SessionFactory;
  remoteSessionCap: ((remoteId: string) => number | undefined) | undefined;
  private readonly delegatedMember: ((runId: string, delegationId: string) => string | undefined) | undefined;
  /** Slots granted by picking a pool member for this open (#1237), not a bound retry's member. */
  private readonly poolPicks = new WeakSet<SessionSlot>();
  private readonly remotePools: (() => OrreryConfig["pools"]) | undefined;
  /**
   * The use check for secret references (#336). Settable so an embedder can wire its
   * authority once it exists (the daemon builds it after the orchestrator); a launch that
   * would use a reference is refused while it is unset.
   */
  secretUse: OrchestratorOptions["secretUse"];
  /** The owner's tool hooks per session (#1939); settable like `secretUse`. */
  toolHooks: OrchestratorOptions["toolHooks"];
  /** The use check for catalog MCP servers (#337); settable for the same reason. */
  capabilityUse: OrchestratorOptions["capabilityUse"];
  /**
   * Composes a step's project memory brief (#1396). Set by `orrery serve` with project memory on
   * (experimental flag `project-memory`); unset, no step is given one and prompts are as before.
   */
  memoryBrief: MemoryBriefSource | undefined;
  /**
   * The lifecycle gates decision points ask (#1932, docs/hooks.md). Set by bootstrap only with the
   * experimental flag `hooks` on; unset, no gate is asked and every step starts as before.
   */
  lifecycleGates: LifecycleGateRunner | undefined;
  /**
   * Refuses to drive a run on this workflow, asked before anything of a launch is written and before
   * an existing run goes on (#2600). Set by bootstrap with the experimental flag `hooks` on, and
   * cleared by `orrery serve` once it asks the owner's gate hooks itself.
   */
  refuseRun: ((workflow: WorkflowDefinition, generation?: GenerationMaterial) => OrreryError | undefined) | undefined;
  /**
   * Answers a step's project memory tools: `memory_search` (#1398), `memory_mark` and
   * `memory_propose` (#1401). Set by `orrery serve` with project memory on; unset, no session is
   * offered them, and each is offered only where the source says the run may use it.
   */
  memoryTools: MemoryToolsSource | undefined;
  /**
   * Peer collaboration (#373; experimental flag `peer-collaboration`): turns an agent step whose
   * node selects `collaboration` into a peer participant for as long as the step holds it. Set by
   * `orrery serve` with the flag on; unset, a collaborating step runs as if it selected nothing
   * (a direct `orrery run` refuses such a workflow at launch instead).
   */
  peers: PeerStepSeam | undefined;
  /**
   * Every live delivery attempt into a step's running turn (#1854), peer and operator alike: ids,
   * counts and outcomes, never the text. Set by `orrery serve` to the daemon's audit log.
   */
  peerLiveAudit: ((entry: LiveAuditEntry) => void) | undefined;
  /**
   * Each running step's participant, by step run (#373), and its live delivery when its node
   * opted in to in-turn steering (#1854).
   */
  private readonly peerSteps = new Map<
    string,
    { runId: string; participant: PeerStepParticipant; live?: LiveDelivery | undefined }
  >();
  /**
   * Told when a run that carries a Request stops in a final state, on every path that drives it:
   * a first run, a resume after an answer, a retry (#2808). It runs under the run's lease; a
   * process that lost the lease does not call it. `ProgramService` sets it to mirror the run onto
   * its Request, so a request answered through the daemon settles as one answered from the
   * command line does, and project memory consolidates it (#1402). A failure is logged, never the
   * run's. A parked run cancelled without being driven is not told: its canceller settles it.
   */
  requestRunFinished: ((state: RunState) => Promise<void>) | undefined;
  /**
   * Reserves what an agent step of a memory consolidation (#1402) may spend, in US dollars, or
   * answers undefined for no cap: asked before each agent step of a consolidation run, or of a
   * run below one, with the consolidation's own run. The step is capped at the reservation
   * (`limits.maxBudgetUsd`, the lower cap holding), refused before it starts when nothing is
   * left, and refused for an agent that cannot enforce a cap. It throws to refuse the step
   * outright, as for a consolidation turned off since it was admitted. The reservation is released when
   * the step lets its session go, or at once when no session opened. Set by `orrery serve` with
   * consolidation wired.
   */
  consolidationBudget:
    | ((consolidation: {
        runId: string;
        stepRunId: string;
        launch: unknown;
        admitted: AdmittedMemory;
      }) => Promise<{ maxBudgetUsd: number; release: () => void } | undefined>)
    | undefined;
  readonly plan: PlanService;
  readonly clock: Clock;
  readonly logger: Logger;
  /**
   * Who this orchestrator is, as far as the lease store is concerned. One id for the whole
   * instance: a run it is already driving is re-acquired rather than blocked, so nested
   * `runChild` calls and a resumed attach never deadlock against themselves.
   */
  readonly leaseHolder: string;
  private readonly leaseTtlMs: number;
  private readonly leaseRenewMs: number | undefined;
  private readonly artifactWatchPollMs: number | undefined;

  private readonly revisionRuntime: OrchestratorOptions["revisionRuntime"];
  /** Set only on a dry-run orchestrator (#183); see `OrchestratorOptions.dryRun`. */
  readonly dryRun: DryRun | undefined;
  private readonly live = new Map<string, RunContext>();
  /** Launches whose `run.admit` gate is being asked now (#1950): nothing of the run is written yet. */
  private readonly admitting = new Map<string, HookAdmittingRun>();
  /** Sessions a person can steer while their step runs (#1144). */
  readonly liveSessions = new LiveSessions();
  /** Cancels that wait for a run that is just attaching to have a context (#2665). */
  private readonly awaitingContext = new Map<string, Set<() => void>>();
  /**
   * Contexts whose interpreter has begun to drive them. Until then a run is only being prepared, which
   * may still be refused with nothing written, so an abort alone would not end it (#2665).
   */
  private readonly driven = new WeakSet<RunContext>();
  /** Cancels that have not ended yet, by run: each aborts a context that run gets meanwhile (#2665). */
  private readonly standingCancels = new Map<string, Set<StandingCancel>>();
  /** Cancels that are closing a run nobody drives here, by the holder of their lease (#2665). */
  private readonly closing = new Map<string, Promise<void>>();
  private readonly running = new Map<string, Promise<RunState>>();
  /**
   * Reduced states of runs that have reached a terminal status. A terminal run's log does not grow
   * again, so its projection is worth keeping: `visibleArtifacts()` walks the whole parent/child
   * tree on every condition and prompt render, and without this each walk re-read and re-parsed
   * every completed child's log. Any append for a run drops its entry (see the subscription in the
   * constructor), so the cache cannot outlive a run that is somehow restarted in this process.
   * Bounded FIFO - a long-lived orchestrator would otherwise hold every run it ever touched.
   */
  private readonly terminalStates = new Map<string, RunState>();
  /** Per-run pooled sessions. `current.step` is the step using the session right now, so events from a long-lived session are attributed correctly. */
  private readonly sessions = new Map<
    string,
    {
      session: AgentSession;
      current: { step: StepRun };
      close: () => Promise<void>;
      returnSlot: () => Promise<void>;
      /** `capabilityManifestKey` of what the session was opened with (#335). */
      capabilities: string;
      /** Steps holding it right now: an incompatible step retires it only once this is 0 (#363). */
      active: number;
      /** Taken out of the pool: close it when the last step holding it lets go. */
      retiring?: { stepRunId: string };
      /** Its slot is being given up, so a waiting step does not count it as held for good. */
      slotClosing: () => void;
    }
  >();
  private readonly maxAgentSessions: number | undefined;
  private readonly agentSlotWaitMs: number | undefined;
  /**
   * Open agent sessions against the optional caps (#873). Unlimited unless configured; see
   * `session-slots.ts`. Read by the daemon for `hello` and `agents.list`.
   */
  readonly sessionSlots: SessionSlots = new SessionSlots(() => this.configuredSessionLimits());
  private readonly sessionOpenedListeners = new Set<AgentSessionOpenedListener>();

  constructor(o: OrchestratorOptions) {
    this.admissionExecution = o.admissionExecution;
    this.revisionRuntime = o.revisionRuntime;
    this.dryRun = o.dryRun;
    this.stores = {
      ...o.stores,
      events:
        o.stores.events instanceof ProtectedEventStore
          ? o.stores.events
          : new ProtectedEventStore(o.stores.events, o.stores.execution, o.stores.workflows),
    };
    this.agents = o.agents;
    this.workflows = o.workflows;
    this.templates = o.templates;
    this.executors = o.executors ?? builtinExecutors();
    this.liveInput = o.liveInput;
    this.humanInput = o.humanInput ?? o.liveInput?.port ?? autoHumanInput();
    this.workspaceProvider = o.workspaceProvider ?? new LocalWorkspaceProvider(process.cwd());
    this.sessionFactory = o.sessionFactory ?? openAcpSession;
    this.remoteSessionCap = o.remoteSessionCap;
    this.delegatedMember = o.delegatedMember;
    this.remotePools = o.remotePools;
    this.secretUse = o.secretUse;
    this.toolHooks = o.toolHooks;
    this.capabilityUse = o.capabilityUse;
    this.maxAgentSessions = o.maxAgentSessions;
    this.agentSlotWaitMs = o.agentSlotWaitMs;
    this.clock = o.clock ?? systemClock;
    this.logger = o.logger ?? silentLogger;
    this.leaseHolder = o.lease?.holder ?? newId("orc", this.clock.now());
    this.leaseTtlMs = o.lease?.ttlMs ?? DEFAULT_LEASE_TTL_MS;
    this.leaseRenewMs = o.lease?.renewMs;
    this.artifactWatchPollMs = o.artifactWatchPollMs;
    this.plan =
      o.plan ??
      new PlanService({ stores: this.stores, clock: this.clock, logger: this.logger.child({ component: "plan" }) });
    this.stopListening = this.stores.events.subscribe((e) => void this.terminalStates.delete(e.runId));
  }

  private readonly stopListening: () => void;

  /**
   * Stop listening to the event store. Only for a short-lived orchestrator over a long-lived
   * store - a dry run's (#183) - once nothing it drives is running: its terminal-state cache
   * would otherwise be notified of every later event for the life of the process.
   */
  detach(): void {
    this.stopListening();
    this.terminalStates.clear();
  }

  /** Set once `halt` was called: what every later attempt to drive a run is refused with. */
  private halted: OrreryError | undefined;
  /** Whoever waits for a run this process drives, to refuse when it halts. */
  private readonly awaitingRuns = new Set<(error: OrreryError) => void>();
  /** Closes each agent session whose process may still run, for `halt`. */
  private readonly openAgents = new Set<() => Promise<void>>();

  /**
   * Stop driving every run where it stands (#2597): the process is about to end. From here on no
   * interpreter writes to its run's log or starts a step, so a turn that ends only because the
   * process is closing is never recorded as finished work. The logs then read as after a kill, and
   * the runs are recovered the same way. Whoever waits for a run is refused, so none of them holds
   * the shutdown up. The agents end too: one left running would go on changing the workspace with
   * nobody to answer to, also beside the run's next attempt. For good: an orchestrator that halted
   * drives nothing again.
   */
  halt(): void {
    if (this.halted) return;
    this.halted = new OrreryError("RUN_STATE", "the daemon is stopping; the run stays as it is and can be resumed");
    for (const rc of this.live.values()) rc.halted = true;
    for (const refuse of [...this.awaitingRuns]) refuse(this.halted);
    this.awaitingRuns.clear();
    // Last: what a closing session still reports finds its run halted. A failed close is logged by the session.
    for (const close of this.openAgents) void close().catch(() => undefined);
  }

  private untilHalted<T>(work: Promise<T>): Promise<T> {
    return new Promise<T>((resolve, reject) => {
      this.awaitingRuns.add(reject);
      void work.then(resolve, reject).finally(() => this.awaitingRuns.delete(reject));
    });
  }

  /**
   * Stop driving `rc`'s whole run tree without writing (#2597): the authority it runs under ended
   * while an agent's question was open. Told "cancelled", the agent would end its turn, and the step
   * would count as finished with its question never answered.
   */
  private interruptTree(rc: RunContext): OrreryError {
    const error = new OrreryError(
      "RUN_STATE",
      "execution authority expired while a question was open; resume explicitly with current launch authority",
      { runId: rc.id, executionResumeRequired: true },
    );
    if (this.halted) return this.halted;
    const root = (context: RunContext): string => {
      let id = context.id;
      for (let at: RunContext | undefined = context; at; at = this.live.get(id)) {
        if (!at.state.run.parentRunId) break;
        id = at.state.run.parentRunId;
      }
      return id;
    };
    const top = root(rc);
    // Every one before the first abort, so no parent reads a child's stop as its own to record.
    const tree = [...this.live.values()].filter((context) => root(context) === top);
    for (const context of tree) context.interrupted ??= error;
    for (const context of tree) context.interrupt(error);
    return error;
  }

  /**
   * Wait for the answer to an ask an agent's turn holds open. When the run's authority ends
   * meanwhile, or had ended before, the run stops here instead of the agent hearing "cancelled".
   */
  private async heldAsk<T>(rc: RunContext, live: LiveInputBinding | undefined, ask: () => Promise<T>): Promise<T> {
    // A run never attached under a verified authority keeps the conservative cancellation.
    if (!live || this.liveInput?.executionVerified?.(rc.id) === false) return ask();
    const authority = this.liveInput!.executionSignal(rc.id);
    if (authority.aborted) throw this.interruptTree(rc);
    const lost = () => void this.interruptTree(rc);
    authority.addEventListener("abort", lost, { once: true });
    try {
      const answer = await ask();
      if (rc.halted) return await new Promise<never>(() => undefined);
      if (rc.interrupted) throw rc.interrupted;
      return answer;
    } finally {
      authority.removeEventListener("abort", lost);
    }
  }

  // ---------------------------------------------------------------- public API

  /** Side-effect-free admission used by Request submission before its first persistent write. */
  async validateStartRun(
    opts: StartRunOptions,
    supplied?: GenerationMaterial,
  ): Promise<{
    definition: WorkflowDefinition;
    vars: Record<string, unknown>;
    generation?: GenerationMaterial;
    /** The object `gitRef` named when checked; provisioning refuses if the ref has moved since. */
    gitRefObject?: string;
  }> {
    if (
      opts.requestAdmissionId !== undefined &&
      (!opts.requestAdmissionId || !opts.requestId || !opts.actor || opts.parentRunId)
    )
      throw new OrreryError("RUN_STATE", "request admission correlation is unavailable");
    if (opts.turnLimit !== undefined) {
      if (!oneOffWorkflowsEnabled())
        throw new OrreryError(
          "NOT_SUPPORTED",
          `a run's turn limit needs ${featureTurnOn(ONE_OFF_WORKFLOWS_FLAG)}, and ${featureTurnOn("coordinator")}`,
        );
      if (opts.parentRunId || opts.checkpoint || this.dryRun)
        throw new OrreryError("RUN_STATE", "only a root run that is no recovery or dry run is given a turn limit");
      assertTurnLimit(opts.turnLimit.max);
    }
    const generation = await this.admissionGeneration(opts, supplied);
    // Admission (#330): select, check the preflight revision, check the selection and the
    // launch vars - all before anything is written, provisioned or appended, so a refused
    // launch leaves no definition, workspace, run, agent or child behind.
    const def = opts.inline
      ? this.inlineDefinition(opts.inline.id, opts.inline.graph, opts.inline.version ?? "1", opts.inline.capabilities)
      : (opts.unrecorded ??
        (await this.selectDefinition(opts.workflowId!, opts.workflowVersion, generation?.workflows)));
    // One Orrery wrote for its own use starts only for that use (#2472), whoever names its id. A new
    // kind is refused everywhere until its own start is let through here. A person's workflow under
    // such an id is let through only as the very definition that is registered: another one recorded
    // under the same id may be Orrery's.
    const unlisted = unlistedWorkflowKind(def.id);
    const registry = generation?.workflows ?? this.generations?.current.workflows ?? this.workflows;
    if (
      unlisted &&
      !(unlisted === "eval-prompt" && opts.evalTrial) &&
      !(unlisted === "one-off" && opts.oneOff) &&
      !opts.unrecorded &&
      !(registry.has(def.id) && workflowRevision(registry.get(def.id)) === workflowRevision(def))
    )
      throw new OrreryError(
        "NOT_SUPPORTED",
        `workflow '${def.id}' was made by Orrery for one use and starts no other way`,
      );
    if (opts.oneOff) this.assertOneOffLaunch(opts, def);
    if (opts.expectedWorkflowRevision !== undefined && opts.expectedWorkflowRevision !== workflowRevision(def))
      throw new OrreryError(
        "WORKFLOW_INVALID",
        `workflow '${def.id}' changed since its inputs were validated; validate them again before starting`,
      );
    if (opts.overrides)
      this.validateOverrides(def, opts.overrides, generation?.agents, generation?.workflows, generation?.templates);
    // Every agent step's MCP servers and skills resolve and can be delivered, under this run's
    // role overrides, before anything is written (#335).
    preflightCapabilities((generation?.agents ?? this.agents).withOverrides(opts.overrides), def, {
      catalog: this.capabilityUse !== undefined,
    });
    // A step whose agent uses a secret reference needs a use check to run (#336).
    if (!this.secretUse)
      preflightSecretReferences((generation?.agents ?? this.agents).withOverrides(opts.overrides), def);
    const inputs = validateWorkflowInputs(def, opts.vars ?? {});
    if (!inputs.validation.ok) {
      const { errors, warnings } = inputs.validation;
      const listed = errors.slice(0, 3).map((e) => `${e.path}: ${e.message}`);
      throw new OrreryError(
        "WORKFLOW_INPUT_INVALID",
        `workflow '${def.id}' inputs are invalid: ${listed.join("; ")}${errors.length > 3 ? `; and ${errors.length - 3} more` : ""}`,
        { errors, warnings },
      );
    }
    // A step's `secretEnv` names a configured secret bound to its agent's host (#363).
    preflightSecretInputs(
      (generation?.agents ?? this.agents).withOverrides(opts.overrides),
      def,
      inputs.vars,
      this.secretUse !== undefined,
    );
    const refused = this.refuseRun?.(def, generation);
    if (refused) throw refused;
    if (opts.gitRefObject !== undefined && (opts.gitRef === undefined || !/^[a-f0-9]{40,64}$/.test(opts.gitRefObject)))
      throw new OrreryError("RUN_STATE", "a pinned git ref object needs its ref");
    if (
      opts.allowedGitRef !== undefined &&
      (!gitRefAllowanceValid(opts.allowedGitRef) ||
        opts.allowedGitRef.ref !== opts.gitRef ||
        (opts.gitRefObject !== undefined && opts.gitRefObject !== opts.allowedGitRef.object))
    )
      throw new OrreryError("RUN_STATE", "a git ref allowance covers only the run's own ref and the object it names");
    if (opts.gitRef !== undefined) {
      // Only a root run with no inherited or supplied workspace gets a checkout of its own.
      if (opts.workspace || opts.parentRunId || opts.workItemId || opts.requestId || opts.inline || opts.checkpoint)
        throw gitRefRefusal(opts.gitRef, "only a root run with a workspace of its own takes a ref");
      const provider =
        generation && this.generationWorkspaceProvider
          ? this.generationWorkspaceProvider(generation)
          : this.workspaceProvider;
      if (!provider.checkRef)
        throw gitRefRefusal(opts.gitRef, `the '${provider.name}' workspace does not give runs a checkout of a ref`);
      const gitRefObject = await provider.checkRef(opts.gitRef, opts.allowedGitRef);
      if (opts.gitRefObject !== undefined && gitRefObject !== opts.gitRefObject)
        throw gitRefMoved(opts.gitRef, "it moved after the run was admitted; admit the run again");
      return { definition: def, vars: inputs.vars, ...(generation ? { generation } : {}), gitRefObject };
    }
    // A root run that gets a checkout of its own starts from the base branch. Said before anything is
    // reserved for the run (#2673): once it is, a failure can only be reported as one to reconcile.
    if (!this.dryRun && !opts.evalTrial && !opts.workspace && !opts.parentRunId && !opts.workItemId && !opts.inline) {
      const provider =
        generation && this.generationWorkspaceProvider
          ? this.generationWorkspaceProvider(generation)
          : this.workspaceProvider;
      await provider.baseCommit?.().catch((error: unknown) => {
        if (isBaseBranchMissing(error)) throw error;
      });
    }
    return { definition: def, vars: inputs.vars, ...(generation ? { generation } : {}) };
  }

  /** Create a run (emits run.created) without executing it. */
  async startRun(opts: StartRunOptions, supplied?: GenerationMaterial): Promise<string> {
    if (opts.unrecorded) throw new OrreryError("RUN_STATE", "a workflow that is not recorded can only be checked");
    const associatedRequest = opts.requestId ? await this.stores.requests.get(opts.requestId) : undefined;
    const item = opts.workItemId ? await this.stores.workItems.get(opts.workItemId) : undefined;
    if (opts.requestId && !associatedRequest) throw new OrreryError("RUN_STATE", "associated Request is unavailable");
    if (opts.workItemId && (!item || !(await this.stores.requests.get(item.requestId))))
      throw new OrreryError("RUN_STATE", "associated work item is unavailable");
    if (associatedRequest && item && item.requestId !== associatedRequest.id)
      throw new OrreryError("RUN_STATE", "Request and work item associations do not match");
    // A dry run (#183) is bound to no Request or work item and checks out nothing: it must not
    // show up in their projections, nor touch a workspace.
    if (this.dryRun && (opts.requestId || opts.workItemId || opts.gitRef !== undefined || opts.admissionRunId))
      throw new OrreryError("NOT_SUPPORTED", "a dry run is bound to no Request, work item, git ref or admission");
    if (opts.evalTrial) this.assertTrialLaunch(opts);
    const { definition: def, vars, generation, gitRefObject } = await this.validateStartRun(opts, supplied);
    const provenance = generation
      ? launchProvenance(generation, def, vars, opts.vars ?? {}, opts.overrides, opts.itemWorkflowSource)
      : undefined;
    if (generation) {
      if (!this.generations) throw unavailable();
      await this.generations.restore(generation.snapshot.id);
    }
    if (
      opts.admissionRunId &&
      (!/^run_[a-f0-9-]{36}$/.test(opts.admissionRunId) ||
        !opts.actor ||
        opts.parentRunId ||
        // An eval trial's reservation is in its experiment's journal, and is no admission (#2471).
        (!opts.directAdmissionId && !opts.requestAdmissionId && !opts.evalTrial) ||
        (opts.directAdmissionId && opts.requestAdmissionId))
    )
      throw new OrreryError("RUN_STATE", "Invalid reserved admission identity");
    if (
      opts.checkpoint &&
      (opts.parentRunId || opts.inline || (opts.admissionRunId && opts.admissionRunId !== opts.checkpoint.runId))
    )
      throw new OrreryError("RUN_STATE", "a checkpoint attempt is a top-level run with its own reserved id");
    const runId = opts.admissionRunId ?? opts.checkpoint?.runId ?? newId("run", this.clock.now());
    if (
      opts.checkpoint &&
      ((await this.stores.events.readRange(runId, { limit: 1 })).length ||
        (await this.stores.execution.getInputs(runId)))
    )
      throw new OrreryError("RUN_STATE", "this checkpoint attempt was already prepared");
    if (
      opts.admissionRunId &&
      ((await this.stores.events.readRange(runId, { limit: 1 })).length ||
        (await this.stores.execution.getInputs(runId)))
    )
      throw new OrreryError("RUN_STATE", "Reserved admission was already prepared; reconcile its original receipt");
    // A child with an explicit workspace still has to validate its parent's sealed
    // sensitivity state before copying vars. Missing overlays must never downgrade it.
    const parentFirst = opts.parentRunId
      ? (await this.stores.events.readRange(opts.parentRunId, { limit: 1 }))[0]
      : undefined;
    // Every run of an eval trial's tree is that trial's (#2465): the parent's log says so, not the caller.
    const evalTrial = parentFirst?.type === "run.created" ? parentFirst.payload.evalTrial : opts.evalTrial;
    const parentInputs = opts.parentRunId ? await this.stores.execution.getInputs(opts.parentRunId) : undefined;
    if (parentFirst?.type === "run.created" && parentFirst.payload.executionInputsStored && !parentInputs)
      throw unavailable();
    // The `run.admit` gate (#1940): after every read-only check, before anything of the run is written.
    await this.runAdmitGate(opts, def, vars, runId, parentInputs, generation);
    // Resolve the historical provider before committing any run-specific private input.
    // An unavailable reconstruction is an admission refusal, not an orphaned run record.
    const selectedWorkspaceProvider = opts.workspace
      ? undefined
      : generation && this.generationWorkspaceProvider
        ? this.generationWorkspaceProvider(generation)
        : this.workspaceProvider;
    // Record only after every admission/inherited-integrity check, before public run creation.
    // A dry run's definition (#183) never enters the workflow-version store: that store is where
    // live admission and version discovery look, and a simulated draft must never be selectable.
    // Its runs resolve it from the dry run's own registry. Instead, the exact definition each of
    // its runs walks - root, inline graph or registered child - is kept privately under the run,
    // before its `run.created`: a run whose snapshot did not land does not exist.
    const workflowStored = this.dryRun ? false : await this.recordDefinition(def);
    if (this.dryRun) await this.stores.execution.putGeneration(dryRunDefinitionKey(runId), def);
    // A checkpoint attempt keeps everything its source treated as sensitive, overlays included.
    let protectedInputs = protectExecutionInputs(
      runId,
      def,
      vars,
      opts.checkpoint?.inputs ?? parentInputs,
      opts.sensitiveVars,
      opts.protectedValues,
    );
    const configuredSecrets = generation ? configuredGenerationSecrets(generation) : [];
    if (configuredSecrets.length)
      protectedInputs = {
        ...(protectedInputs ?? { runId, workflowId: def.id, workflowVersion: def.version, vars, sensitiveNames: [] }),
        secrets: [...(protectedInputs?.secrets ?? []), ...configuredSecrets],
      };
    // The turn limit (#2443): the run's own, its parent's, or its checkpoint source's with the count
    // that run left. It is in the private record, so a run that has one always has that record.
    const inheritedLimit = opts.checkpoint?.inputs?.turnLimit ?? parentInputs?.turnLimit;
    const turnLimit =
      opts.turnLimit !== undefined
        ? { max: opts.turnLimit.max, countRunId: runId, treeRunId: runId }
        : inheritedLimit && { ...inheritedLimit, ...(opts.checkpoint ? { treeRunId: runId } : {}) };
    // Authenticate actor and lineage even for public application inputs.
    // A step's `secretEnv` reads its secret's id from the launch record (#363), so a run that has
    // one keeps that record even when nothing else needs it.
    const launchSelectsSecrets = agentInstructions(def).some((step) => step.secretEnv !== undefined);
    if (
      !protectedInputs &&
      (opts.actor || opts.parentRunId || generation || opts.checkpoint || launchSelectsSecrets || turnLimit)
    )
      protectedInputs = {
        runId,
        workflowId: def.id,
        workflowVersion: def.version,
        vars,
        sensitiveNames: [],
        secrets: [],
      };
    if (protectedInputs)
      await this.stores.execution.putInputs({ ...protectedInputs, ...(turnLimit ? { turnLimit } : {}) });
    const request = opts.requestId ? await this.stores.requests.get(opts.requestId) : undefined;
    const workItem = opts.workItemId ? await this.stores.workItems.get(opts.workItemId) : undefined;
    const workspace =
      opts.workspace ??
      (await selectedWorkspaceProvider!.provision({
        runId,
        workflowId: def.id,
        request,
        workItem,
        parent: opts.parentRunId ? (await this.executionState(opts.parentRunId)).run.workspace : undefined,
        ...(opts.gitRef !== undefined ? { gitRef: opts.gitRef, gitRefObject } : {}),
        ...(opts.allowedGitRef !== undefined ? { allowedGitRef: opts.allowedGitRef } : {}),
        ...(opts.baseCommit !== undefined ? { baseCommit: opts.baseCommit } : {}),
      }));
    if (opts.baseCommit !== undefined && workspace.rootProvisioning?.baseCommit !== opts.baseCommit)
      throw new OrreryError("RUN_STATE", "the workspace provider did not check out the commit this run was pinned to");
    // A provider that ignored the ref, or the pin, must not leave the run on some other checkout.
    if (
      opts.gitRef !== undefined &&
      (workspace.rootProvisioning?.ref !== opts.gitRef || workspace.rootProvisioning.refObject !== gitRefObject)
    )
      throw gitRefRefusal(opts.gitRef, "the workspace provider did not check it out");
    const created: Extract<OrreryEventInput, { type: "run.created" }> = {
      type: "run.created",
      runId,
      payload: {
        ...(opts.actor ? { actor: opts.actor } : {}),
        workflowId: def.id,
        workflowVersion: def.version,
        ...(provenance ? { provenance } : {}),
        workspace,
        vars,
        ...(protectedInputs ? { executionInputsStored: true as const } : {}),
        ...(opts.requestId ? { requestId: opts.requestId } : {}),
        ...(opts.workItemId ? { workItemId: opts.workItemId } : {}),
        ...(opts.parentRunId ? { parentRunId: opts.parentRunId } : {}),
        ...(opts.parentStepRunId ? { parentStepRunId: opts.parentStepRunId } : {}),
        ...(opts.overrides ? { overrides: opts.overrides } : {}),
        ...(workflowStored ? { workflowStored: true as const } : {}),
        ...(opts.checkpoint ? { checkpoint: opts.checkpoint.seed } : {}),
        ...(opts.origin ? { origin: { ...opts.origin } } : {}),
        ...(opts.coordinator ? { coordinator: { ...opts.coordinator } } : {}),
        ...(opts.collaboration ? { collaboration: { ...opts.collaboration } } : {}),
        ...(this.dryRun ? { dryRun: { ...this.dryRun } } : {}),
        // On the tree's own root only: the runs below it draw on the same count (#2443).
        ...(turnLimit && !opts.parentRunId ? { turnLimit: { max: turnLimit.max } } : {}),
        ...(evalTrial ? { evalTrial: { ...evalTrial } } : {}),
        ...(opts.oneOff ? { oneOff: { ...opts.oneOff } } : {}),
      },
    };
    await this.stores.events.append(
      opts.requestAdmissionId
        ? await correlateRequestAdmission(created, opts.requestAdmissionId, this.stores.execution)
        : opts.directAdmissionId
          ? { ...created, payload: { ...created.payload, directAdmissionId: opts.directAdmissionId } }
          : created,
    );
    return runId;
  }

  /**
   * Refuse a launch that may not be an eval trial (#2465). Bound to no Request or work item: it
   * would show up in their projections, and a Request that ends is learned from.
   */
  private assertTrialLaunch(opts: StartRunOptions): void {
    // An attempt recovering a trial is that trial again, whatever the flag says by now.
    if (!opts.checkpoint && !featureEnabled("evals"))
      throw new OrreryError("NOT_SUPPORTED", `eval trials need ${featureTurnOn("evals")}`);
    if (this.dryRun) throw new OrreryError("NOT_SUPPORTED", "a dry run is not an eval trial");
    if (opts.parentRunId) throw new OrreryError("RUN_STATE", "a child run takes its parent's eval trial");
    if (opts.requestId || opts.workItemId)
      throw new OrreryError("NOT_SUPPORTED", "an eval trial is bound to no Request or work item");
    if (!EvalTrialSchema.safeParse(opts.evalTrial).success)
      throw new OrreryError("RUN_STATE", "the eval trial is malformed");
  }

  /**
   * Refuse a launch that may not be a one-off graph's (#2444): what was approved is this graph, for
   * this coordinator action, as a run of its own.
   */
  private assertOneOffLaunch(opts: StartRunOptions, def: WorkflowDefinition): void {
    // An attempt recovering a one-off run is that run again, whatever the flag says by now.
    if (!opts.checkpoint && !oneOffWorkflowsEnabled())
      throw new OrreryError(
        "NOT_SUPPORTED",
        `one-off workflows need ${featureTurnOn("one-off-workflows")} and ${featureTurnOn("coordinator")}`,
      );
    if (this.dryRun) throw new OrreryError("NOT_SUPPORTED", "a dry run is not a one-off workflow");
    if (opts.inline || opts.parentRunId || opts.requestId || opts.workItemId || opts.origin || opts.evalTrial)
      throw new OrreryError("NOT_SUPPORTED", "a one-off workflow runs only as a run of its own");
    const parsed = RunOneOffSchema.safeParse(opts.oneOff);
    const { start, nodes, edges, vars, inputSchema } = def;
    const revision = oneOffRevision({ start, nodes, edges, vars, ...(inputSchema ? { inputSchema } : {}) });
    const id = opts.checkpoint ? def.id : opts.coordinator && oneOffWorkflowId(opts.coordinator.actionId, revision);
    if (!parsed.success || parsed.data.graphRevision !== revision || id !== def.id)
      throw new OrreryError("RUN_STATE", "this is not the one-off workflow that was approved");
  }

  /**
   * Drive ordinary runs or first-attach admitted roots. Repeated inflight/terminal calls
   * are safe; an admitted root with a prior start requires explicit resume/continuation.
   */
  run(runId: string): Promise<RunState> {
    return this.runAttachment(runId, false);
  }

  private runAttachment(runId: string, recovery: boolean): Promise<RunState> {
    const inflight = this.running.get(runId);
    if (inflight) return inflight;
    if (this.halted) return Promise.reject(this.halted);
    const release = this.runtimeActivity?.enter("execution");
    // Driving a run re-attaches to every unfinished run below it. Refuse before any of them is
    // touched, rather than letting one refuse mid-way and fail the container step waiting on it.
    const p = this.untilHalted(
      this.assertDriver(runId)
        .then(() => this.assertEffectsReviewed(runId))
        .then(() => this.executeLeased(runId, recovery))
        .then(() => this.retireStoppedContext(runId))
        .then((projected) => {
          if (isTerminal(projected)) this.cacheTerminalState(runId, projected);
          return projected;
        })
        .finally(() => {
          this.running.delete(runId);
          this.live.delete(runId);
          release?.();
        }),
    );
    this.running.set(runId, p);
    return p;
  }

  /**
   * Retire a stopped interpreter's context, and close a run that was cancelled while that
   * interpreter was already on its way out (#1545). Its projection is what the attachment answers.
   *
   * `cancel` aborts a live run's context and returns: the interpreter reads the abort and ends
   * the run cancelled. But the context stayed live after the interpreter's last abort check,
   * through parking at a gate (`run.paused` written, sessions closed, the lease released) and
   * until the attachment settled. A cancel in that window was answered as done and read by
   * nobody, and the run stayed parked. So the context leaves `live` here, in the same turn as
   * the abort is read, before anything is awaited: from then on a cancel takes the parked-run
   * path itself. An abort that arrived before that is carried out the same way, under the lease.
   */
  private async retireStoppedContext(runId: string): Promise<RunState> {
    const rc = this.live.get(runId);
    this.live.delete(runId);
    if (!rc) return this.getState(runId);
    if (!rc.abort.signal.aborted || rc.leaseLost || isTerminal(rc.state)) return rc.publicState();
    try {
      // The winning cancel's own check already ran before its abort; only its correlation goes on.
      // Not `cancel`: that would wait for this attachment, which is waiting here.
      await this.cancelNow(
        runId,
        String(rc.abort.signal.reason ?? "cancelled"),
        rc.cancelActor,
        rc.cancelCommandId ? { commandId: rc.cancelCommandId } : undefined,
      );
    } catch (e) {
      // Taken by another interpreter in between: it is that one's run to close now.
      rc.logger.warn("could not close a run cancelled while it was parking", { error: describeError(e) });
    }
    return this.getState(runId);
  }

  /**
   * Refuse what `refuseRun` would refuse once `runId`, or a parent waiting on it, goes on (#2600):
   * for a caller about to record something, such as an answer, that only makes sense if it does.
   */
  async assertMayContinue(runId: string): Promise<void> {
    if (!this.refuseRun) return;
    let id: string | undefined = runId;
    while (id !== undefined) {
      const first: OrreryEvent | undefined = (await this.stores.events.readRange(id, { limit: 1 }))[0];
      if (first?.type !== "run.created") return;
      const created: Extract<OrreryEvent, { type: "run.created" }>["payload"] = first.payload;
      const definition = await this.definitionFor(
        created.workflowId,
        created.workflowVersion,
        created.workflowStored === true,
      );
      const generation = created.provenance
        ? await this.generations?.restore(created.provenance.configGeneration)
        : undefined;
      const refused = this.refuseRun(definition, generation);
      if (refused) throw refused;
      id = created.parentRunId;
    }
  }

  /** Refuse a run this orchestrator must not drive (#183), before anything else is touched. */
  private async assertDriver(runId: string): Promise<void> {
    const first = (await this.stores.events.readRange(runId, { limit: 1 }))[0];
    if (first?.type === "run.created") assertDryRunMatches(runId, first.payload.dryRun, this.dryRun);
  }

  async startAndRun(opts: StartRunOptions): Promise<RunState> {
    return this.run(await this.startRun(opts));
  }

  /**
   * Create (not drive) a checkpoint attempt of a failed run (#357): a new top-level run on the
   * source's pinned workflow and recorded configuration, with its launch inputs and workspace,
   * that reuses the steps up to the checkpoint and routes on from it. Refused with
   * `RECOVERY_BLOCKED` and the preview's reasons when the checkpoint is not usable. Taken under
   * the source's lease, and one attempt per source at a time: attempts share its workspace.
   */
  async startCheckpointAttempt(opts: CheckpointAttemptOptions): Promise<string> {
    const sourceRunId = opts.runId;
    // A dry run's steps and artifacts are fixtures (#183): nothing real may start from them.
    const created = (await this.stores.events.readRange(sourceRunId, { limit: 1 }))[0];
    if (created?.type === "run.created" && created.payload.dryRun)
      throw new OrreryError("RUN_STATE", `run ${sourceRunId} is a dry run and cannot be recovered`, {
        runId: sourceRunId,
      });
    if (this.running.has(sourceRunId) || this.live.has(sourceRunId))
      throw new OrreryError("RUN_LEASED", `run ${sourceRunId} is being driven in this process`, { runId: sourceRunId });
    const holder = newId("orc", this.clock.now());
    const lease = await this.stores.leases.acquire({
      resource: runLeaseResource(sourceRunId),
      holder,
      ttlMs: this.leaseTtlMs,
      note: "checkpoint attempt",
    });
    if (!ownsLease(lease, holder))
      throw new OrreryError(
        "RUN_LEASED",
        `run ${sourceRunId} is being interpreted by pid ${lease.pid} on ${lease.host}: recover it once that stops`,
        { runId: sourceRunId, ...describeLease(lease) },
      );
    try {
      return await this.stores.leases.withOwnership(lease, async () => {
        const attempts = await checkpointAttempts(this.stores, sourceRunId);
        const prior = attempts.at(-1);
        const own = opts.admissionRunId !== undefined && prior?.runId === opts.admissionRunId;
        if (opts.admissionRunId !== undefined && (await checkpointReservationRetired(this.stores, opts.admissionRunId)))
          throw new OrreryError(
            "RUN_STATE",
            `checkpoint attempt ${opts.admissionRunId} was retired before it was created`,
            {
              runId: sourceRunId,
              attemptRunId: opts.admissionRunId,
            },
          );
        if (prior && !own) {
          if ((await this.stores.events.lastSeq(prior.runId)) !== undefined) {
            const summary = await this.getSummary(prior.runId);
            if (!isTerminalStatus(summary.status))
              throw new OrreryError(
                "RUN_STATE",
                `checkpoint attempt ${prior.runId} of run ${sourceRunId} has not finished; recover from it, or wait`,
                { runId: sourceRunId, attemptRunId: prior.runId },
              );
          } else if (!(await checkpointReservationRetired(this.stores, prior.runId)))
            // Reserved but never created (interrupted): its admission may still create it, so
            // it keeps the workspace until that admission completes or the reservation is retired.
            throw new OrreryError(
              "RUN_STATE",
              `checkpoint attempt ${prior.runId} of run ${sourceRunId} was reserved and not created; reconcile its admission, or retire it with 'orrery recovery retire ${sourceRunId} ${prior.runId}'`,
              { runId: sourceRunId, attemptRunId: prior.runId },
            );
        }
        const { seed, source } = await checkpointSeed(this.stores, sourceRunId, {
          checkpoint: opts.checkpoint,
          principalId: opts.actor?.principalId,
          leaseHolder: holder,
          newStepId: () => newId("step", this.clock.now()),
        });
        const first = (await this.stores.events.readRange(sourceRunId, { limit: 1 }))[0];
        if (first?.type !== "run.created") throw unavailable();
        const inputs = await this.stores.execution.getInputs(sourceRunId);
        if (first.payload.executionInputsStored && !inputs) throw unavailable();
        const provenance = source.run.provenance;
        let generation: GenerationMaterial | undefined;
        if (provenance) {
          if (!this.generations) throw unavailable();
          generation = await this.generations.restore(provenance.configGeneration);
        }
        const runId = opts.admissionRunId ?? newId("run", this.clock.now());
        // Named before the run exists, so a crash in between still keeps a second attempt out.
        // An admission recovering its own reserved attempt finds it already named.
        if (!own)
          await this.stores.execution.putGeneration(checkpointAttemptKey(sourceRunId, attempts.length + 1), {
            runId,
            sourceRunId,
            checkpointStepRunId: seed.stepRunId,
          });
        return this.startRun(
          {
            ...(opts.actor ? { actor: opts.actor } : {}),
            workflowId: source.run.workflowId,
            workflowVersion: source.run.workflowVersion,
            ...(provenance ? { expectedWorkflowRevision: provenance.workflow.revision } : {}),
            vars: structuredClone(inputs?.vars ?? first.payload.vars),
            workspace: structuredClone(source.run.workspace),
            ...(source.run.requestId ? { requestId: source.run.requestId } : {}),
            ...(source.run.workItemId ? { workItemId: source.run.workItemId } : {}),
            ...(source.run.overrides ? { overrides: structuredClone(source.run.overrides) } : {}),
            ...(source.run.evalTrial ? { evalTrial: { ...source.run.evalTrial } } : {}),
            ...(source.run.oneOff ? { oneOff: { ...source.run.oneOff } } : {}),
            ...(opts.admissionRunId ? { admissionRunId: opts.admissionRunId } : {}),
            ...(opts.directAdmissionId ? { directAdmissionId: opts.directAdmissionId } : {}),
            checkpoint: { runId, seed, inputs },
          },
          generation,
        );
      });
    } finally {
      await this.stores.leases.release(lease).catch(() => undefined);
    }
  }

  /**
   * Retire a checkpoint attempt that was reserved and never created (an interruption between
   * the two), so another attempt of its source may start (#357). Only the source's latest
   * reservation, and only while it has no log; afterwards its admission can never create it.
   */
  async retireCheckpointReservation(sourceRunId: string, attemptRunId: string): Promise<void> {
    const holder = newId("orc", this.clock.now());
    const lease = await this.stores.leases.acquire({
      resource: runLeaseResource(sourceRunId),
      holder,
      ttlMs: this.leaseTtlMs,
      note: "retire checkpoint reservation",
    });
    if (!ownsLease(lease, holder))
      throw new OrreryError(
        "RUN_LEASED",
        `run ${sourceRunId} is being interpreted by pid ${lease.pid} on ${lease.host}`,
        {
          runId: sourceRunId,
          ...describeLease(lease),
        },
      );
    try {
      await this.stores.leases.withOwnership(lease, async () => {
        const latest = (await checkpointAttempts(this.stores, sourceRunId)).at(-1);
        if (latest?.runId !== attemptRunId)
          throw new OrreryError(
            "RUN_STATE",
            `${attemptRunId} is not the latest checkpoint attempt of run ${sourceRunId}`,
            {
              runId: sourceRunId,
              attemptRunId,
            },
          );
        if ((await this.stores.events.lastSeq(attemptRunId)) !== undefined)
          throw new OrreryError(
            "RUN_STATE",
            `checkpoint attempt ${attemptRunId} was created; it is a run, not a reservation`,
            {
              runId: sourceRunId,
              attemptRunId,
            },
          );
        // Private inputs without run.created: creation may have begun. Ambiguous, not a reservation.
        if (await this.stores.execution.getInputs(attemptRunId))
          throw new OrreryError(
            "RUN_STATE",
            `checkpoint attempt ${attemptRunId} has execution inputs and no log: its creation may have begun, so it cannot be retired; reconcile its admission`,
            { runId: sourceRunId, attemptRunId },
          );
        if (!(await checkpointReservationRetired(this.stores, attemptRunId)))
          await this.stores.execution.putGeneration(checkpointRetiredKey(attemptRunId), { sourceRunId });
      });
    } finally {
      await this.stores.leases.release(lease).catch(() => undefined);
    }
  }

  /**
   * End a run, wherever it stands. One that is just starting here, or that another cancel here is
   * closing, has no context to abort and a lease that is taken for a moment (#2665): wait that out and
   * cancel again, or it would run on. A run driven elsewhere is refused at once.
   */
  async cancel(runId: string, reason?: string, actor?: MutationActor, guard?: CancelGuard): Promise<void> {
    const now = () => this.cancelNow(runId, reason, actor, guard);
    // Nothing may be told to the run before the caller's own check has passed.
    if (guard?.beforeCancel) return this.cancelOnceFree(runId, now);
    return this.cancelStanding(runId, now, () => this.cancelOnceFree(runId, now));
  }

  /**
   * Have a cancel of `runId` stand for as long as `work` takes: a context the run gets in that time is
   * aborted by `beginDriving` before the run goes on, whatever `work` is waiting for just then.
   */
  private async cancelStanding(runId: string, now: () => Promise<void>, work: () => Promise<void>): Promise<void> {
    const standing: StandingCancel = { now };
    const all = this.standingCancels.get(runId) ?? new Set();
    this.standingCancels.set(runId, all.add(standing));
    try {
      await work();
    } catch (error) {
      // Refused too late to matter if the run has been told, unless it is no longer ours to end.
      if (!standing.begun || standing.told?.leaseLost) throw error;
    } finally {
      all.delete(standing);
      if (!all.size && this.standingCancels.get(runId) === all) this.standingCancels.delete(runId);
    }
    await standing.begun;
  }

  /** The context of a run that is driven here, and whose lease was not taken away. */
  private drivenHere(runId: string): RunContext | undefined {
    const rc = this.live.get(runId);
    return rc && this.driven.has(rc) && !rc.leaseLost ? rc : undefined;
  }

  private async cancelOnceFree(runId: string, now: () => Promise<void>): Promise<void> {
    for (;;) {
      try {
        return await now();
      } catch (error) {
        if (!isOrreryError(error, "RUN_LEASED") || error.details?.runId !== runId) throw error;
        if (!this.drivenHere(runId) && !(await this.heldForNow(runId, error))) throw error;
        if (this.halted) throw error;
      }
    }
  }

  /** The attachment here that refused a cancel of `runId`. Not one whose lease somebody else has by now. */
  private attachmentHolding(runId: string, refused: OrreryError): Promise<RunState> | undefined {
    const lost = this.live.get(runId)?.leaseLost && refused.details?.holder !== this.leaseHolder;
    return lost ? undefined : this.running.get(runId);
  }

  /**
   * Wait for the lease that refused a cancel of `runId`, if this process holds it only for now: it is
   * attaching to the run, or another cancel here is closing it. False when that took too long, or
   * when it is held elsewhere and was not given back since.
   */
  private async heldForNow(runId: string, refused: OrreryError): Promise<boolean> {
    const attachment = this.attachmentHolding(runId, refused);
    if (attachment) {
      const waiting = this.awaitingContext.get(runId) ?? new Set();
      this.awaitingContext.set(runId, waiting);
      let told = () => {};
      const loaded = new Promise<void>((resolve) => (told = resolve));
      waiting.add(told);
      const over = await settledInTime(Promise.race([loaded, attachment]));
      waiting.delete(told);
      if (!waiting.size && this.awaitingContext.get(runId) === waiting) this.awaitingContext.delete(runId);
      return over;
    }
    // By who holds the lease, never by its note: that may be the name of a workflow.
    const closing = this.closing.get(String(refused.details?.holder));
    if (closing) return settledInTime(closing);
    const now = await this.stores.leases.get(runLeaseResource(runId));
    return now?.holder !== refused.details?.holder;
  }

  private async cancelNow(
    runId: string,
    reason: string | undefined,
    actor: MutationActor | undefined,
    guard: CancelGuard | undefined,
  ): Promise<void> {
    const rc = this.drivenHere(runId);
    if (rc) {
      // AbortController keeps the first reason; retain the same winning actor as well.
      if (rc.abort.signal.aborted) return;
      if (guard?.beforeCancel) {
        await guard.beforeCancel();
        // The context may have moved on while the check was awaited: start again from it.
        if (this.drivenHere(runId) !== rc || rc.abort.signal.aborted)
          return this.cancelNow(runId, reason, actor, guard);
      }
      rc.cancelActor = actor;
      rc.cancelCommandId = guard?.commandId;
      rc.abort.abort(reason ?? "cancelled");
      for (const s of Object.values(rc.state.steps)) for (const c of s.childRunIds) await this.cancel(c, reason, actor);
    } else {
      const state = await this.getState(runId);
      if (isTerminal(state)) return;
      // A parked run tree: cancel the children it is waiting on, then close its own open step. The
      // children go first, so each is guarded as this run is.
      const childGuard = guard?.beforeCancel ? { beforeCancel: guard.beforeCancel } : undefined;
      for (const s of Object.values(state.steps))
        for (const c of s.childRunIds) await this.cancel(c, reason, actor, childGuard);
      // Closing a run we are not driving is still writing to its log, so it goes through the
      // same lease: cancelling a run another process is interpreting has to be refused there,
      // not raced into the log (that process would keep appending afterwards).
      const holder = newId("orc", this.clock.now());
      let closed = () => {};
      // Before the lease is asked for, so whoever it refuses finds it.
      this.closing.set(holder, new Promise<void>((resolve) => (closed = resolve)));
      try {
        await this.closeParked(runId, holder, reason, actor, guard);
      } finally {
        this.closing.delete(holder);
        closed();
      }
    }
  }

  /** Write that a run nobody drives here was cancelled, as `holder` of its lease. */
  private async closeParked(
    runId: string,
    holder: string,
    reason: string | undefined,
    actor: MutationActor | undefined,
    guard: CancelGuard | undefined,
  ): Promise<void> {
    const lease = await this.stores.leases.acquire({
      resource: runLeaseResource(runId),
      holder,
      ttlMs: this.leaseTtlMs,
      note: "cancel",
    });
    if (!ownsLease(lease, holder))
      throw new OrreryError(
        "RUN_LEASED",
        `run ${runId} is being interpreted by pid ${lease.pid} on ${lease.host}: cancel it there, or take the lease with 'orrery leases break ${runId} --force'`,
        { runId, ...describeLease(lease) },
      );
    try {
      await this.stores.leases.withOwnership(lease, async () => {
        const events = await executionEvents(await this.stores.events.read(runId), this.stores.execution);
        const fresh = reduceRun(events);
        if (isTerminal(fresh)) return;
        // The caller's last word under the run's lease, before anything of this run is written.
        await guard?.beforeCancel?.();
        for (const s of openSteps(fresh))
          await this.stores.events.append({ type: "step.cancelled", runId, payload: { stepRunId: s.id } });
        await this.stores.events.append({
          type: "run.cancelled",
          runId,
          payload: {
            ...(reason ? { reason } : {}),
            ...(actor ? { actor } : {}),
            ...(guard?.commandId ? { commandId: guard.commandId } : {}),
          },
        });
      });
    } finally {
      await this.stores.leases.release(lease);
    }
  }

  /** Projected state of a run. Treat it as read-only: a live or terminal run's projection is shared. */
  async getState(runId: string): Promise<RunState> {
    const live = this.live.get(runId);
    if (live) return live.publicState();
    const cached = this.terminalStates.get(runId);
    if (cached) return cached;
    const events = await this.stores.events.read(runId);
    if (events.length === 0) throw new OrreryError("RUN_NOT_FOUND", `run ${runId} not found`);
    const state = reduceRun(events);
    if (isTerminal(state)) this.cacheTerminalState(runId, state);
    return state;
  }

  /** Exact interpreter-only state. Public callers must use getState/run. */
  private async executionState(runId: string): Promise<RunState> {
    const live = this.live.get(runId);
    if (live) return live.state;
    const events = await this.stores.events.read(runId);
    if (!events.length) throw new OrreryError("RUN_NOT_FOUND", `run ${runId} not found`);
    const first = events[0];
    const inputs = await this.stores.execution.getInputs(runId);
    if (first?.type === "run.created" && first.payload.executionInputsStored && !inputs) throw unavailable();
    return reduceRun(await executionEvents(events, this.stores.execution));
  }

  private cacheTerminalState(runId: string, state: RunState): void {
    if (this.terminalStates.size >= TERMINAL_STATE_CACHE_SIZE) {
      const oldest = this.terminalStates.keys().next();
      if (!oldest.done) this.terminalStates.delete(oldest.value);
    }
    this.terminalStates.set(runId, state);
  }

  events(runId: string): Promise<OrreryEvent[]> {
    return this.stores.events.read(runId);
  }
  /** One page of a run's log. A reader that pages - the timeline, a resuming subscription - takes this, not `events`. */
  eventsRange(runId: string, range?: EventRange): Promise<OrreryEvent[]> {
    return this.stores.events.readRange(runId, range);
  }
  /** The run's highest `seq`, or `undefined` when the store has no such run. */
  lastSeq(runId: string): Promise<number | undefined> {
    return this.stores.events.lastSeq(runId);
  }
  subscribe(listener: EventListener, filter?: EventFilter): () => void {
    return this.stores.events.subscribe(listener, filter);
  }
  /**
   * Every downstream agent session as it opens, in process. `agent.session.opened` records
   * that it happened; this hands over the live session, for a caller that needs its state -
   * the ACP facade reads `configOptions` to learn which models an agent offers (#189).
   */
  onAgentSessionOpened(listener: AgentSessionOpenedListener): () => void {
    this.sessionOpenedListeners.add(listener);
    return () => this.sessionOpenedListeners.delete(listener);
  }
  listRuns(): Promise<string[]> {
    return this.stores.events.listRuns();
  }

  /**
   * One summary per run in the store, oldest first. Unlike `getState` per id
   * this never replays a run's step or agent events, so listing stays cheap as
   * logs grow.
   */
  async listRunSummaries(): Promise<RunSummary[]> {
    const out: RunSummary[] = [];
    for (const id of await this.listRuns()) out.push(await this.getSummary(id));
    return out;
  }

  async getSummary(runId: string): Promise<RunSummary> {
    const live = this.live.get(runId);
    if (live) return runSummary(live.publicState());
    const events = await this.stores.events.readTypes(runId, RUN_SUMMARY_EVENT_TYPES);
    if (events.length === 0) throw new OrreryError("RUN_NOT_FOUND", `run ${runId} not found`);
    return reduceRunSummary(events);
  }

  // ------------------------------------------------------------ human input

  /**
   * Human-input requests still waiting for an answer: in one run and its descendants, or in
   * every run of the store. Store-wide, `include` skips a run before its state is replayed
   * (#367: a restricted reader's listing costs the runs it can see).
   */
  async pendingInputs(runId?: string, include?: (runId: string) => Promise<boolean>): Promise<HumanInputRequest[]> {
    const out: HumanInputRequest[] = [];
    const seen = new Set<string>();
    const visit = async (id: string, descend: boolean) => {
      if (seen.has(id)) return;
      seen.add(id);
      let state: RunState;
      try {
        state = await this.getState(id);
      } catch (e) {
        // A child a parent's log points at, whose own log is gone (a rolled-back store) is
        // asking nobody anything. The same tolerance `runTree` has: one missing log must not
        // take down the answer for every other run.
        if (e instanceof OrreryError && e.code === "RUN_NOT_FOUND") return;
        throw e;
      }
      out.push(...pendingHumanInputs(state));
      if (descend) for (const s of Object.values(state.steps)) for (const c of s.childRunIds) await visit(c, true);
    };
    if (runId) await visit(runId, true);
    else {
      const included: string[] = [];
      for (const id of await this.listRuns()) if (!include || (await include(id))) included.push(id);
      const asking = await ofEachRun(included, async (id) => {
        // By the log alone: the state of a run that is going follows its log a moment later.
        const asks = await this.asking.get(id, async () => {
          const events = await this.stores.events.read(id);
          return events.length > 0 && pendingHumanInputs(reduceRun(events)).length > 0;
        });
        return asks ? [id] : [];
      });
      for (const id of asking.flat()) await visit(id, false);
    }
    return out;
  }

  /**
   * Record a human's answer in the run's event log. The run must be parked
   * (`run.paused`, see PausingHumanInput); it is not continued here - call
   * `resume()` afterwards. Throws RUN_STATE if the request is not pending, the
   * run is live in some process, or the answer is not one of the options.
   *
   * `note` is free text the person wrote beside the answer. It is recorded on
   * `human.answered` and nothing reads it back: no executor branches on it, and
   * `answerFromPreviousAttempt` picks up the answer alone when the run resumes.
   */
  async answer(
    requestId: string,
    answer: string,
    runId?: string,
    note?: string,
    afterAnswer?: (request: HumanInputRequest, state: RunState) => Promise<void>,
    actor?: MutationActor,
    guard?: AnswerGuard,
  ): Promise<HumanInputRequest> {
    const candidate = (runId ? pendingHumanInputs(await this.getState(runId)) : await this.pendingInputs()).find(
      (h) => h.id === requestId,
    );
    if (!candidate) throw new OrreryError("RUN_STATE", `no pending human input '${requestId}'`, { requestId });
    // Each mutation has its own holder, including concurrent calls on this instance.
    const holder = newId("orc", this.clock.now());
    const lease = await this.stores.leases.acquire({ resource: runLeaseResource(candidate.runId), holder });
    if (!ownsLease(lease, holder)) throw new OrreryError("RUN_LEASED", `run ${candidate.runId} is being modified`);
    try {
      return await this.stores.leases.withOwnership(lease, () =>
        this.answerOwned(requestId, answer, candidate.runId, note, afterAnswer, actor, guard),
      );
    } finally {
      await this.stores.leases.release(lease);
    }
  }

  private async answerOwned(
    requestId: string,
    answer: string,
    runId: string,
    note?: string,
    afterAnswer?: (request: HumanInputRequest, state: RunState) => Promise<void>,
    actor?: MutationActor,
    guard?: AnswerGuard,
  ): Promise<HumanInputRequest> {
    // Read the durable log under ownership; a cached paused context may precede another answer.
    const events = await executionEvents(await this.stores.events.read(runId), this.stores.execution);
    const fresh = reduceRun(events);
    const request = pendingHumanInputs(fresh).find((h) => h.id === requestId);
    if (!request) throw new OrreryError("RUN_STATE", `no pending human input '${requestId}'`, { requestId });
    const state = fresh;
    if (request.kind === "permission")
      throw new OrreryError("RUN_STATE", "tool permission callbacks cannot be answered from a parked log", {
        liveInputState: "expired",
      });
    // Nor an agent's question (#1133): the turn that asked it does not outlive its session.
    if (elicitationOf(request.context))
      throw new OrreryError("RUN_STATE", "an agent's question cannot be answered from a parked log", {
        liveInputState: "expired",
      });
    if (state.run.status !== "paused")
      throw new OrreryError(
        "RUN_STATE",
        `run ${request.runId} is ${state.run.status}, not paused: answer it through the process running it`,
        { runId: request.runId, status: state.run.status },
      );
    // An answer is an option's id, never its label: a label may be reworded, and what
    // is recorded here is compared against the options again when the run is re-driven.
    const ids = request.options.map((o) => o.id);
    const created = events.find((event) => event.type === "run.created");
    // Preserve pre-versioning restoration; a missing recorded definition refuses before answering.
    const definition = await this.definitionFor(
      state.run.workflowId,
      state.run.workflowVersion,
      created?.type === "run.created" && created.payload.workflowStored === true,
    );
    const source = definition.nodes[state.steps[request.stepRunId]?.nodeId ?? ""];
    if ((source?.type === "gate" || source?.type === "decision") && source.revision?.actionId === answer)
      throw new OrreryError("NOT_SUPPORTED", "Use Request changes with explicit corrective input for this branch");
    if (ids.length && !ids.includes(answer)) {
      const protectedInputs = await this.stores.execution.getInputs(runId);
      throw new OrreryError(
        "RUN_STATE",
        protectedInputs ? "the answer is not an offered option" : `'${answer}' is not one of: ${ids.join(", ")}`,
        {
          requestId,
          ...(protectedInputs ? {} : { options: ids }),
        },
      );
    }
    // Under the run's lease, after every check of its own and before the append: the caller's
    // last word on the exact request it showed and its current authority (#474).
    await guard?.beforeAnswer?.(request, state);
    await this.stores.events.append({
      type: "human.answered",
      runId: request.runId,
      // The note is the person's reasoning, not part of the decision: the run branches on
      // `answer` alone, and the note is recorded beside it so the log says why (#238).
      payload: {
        stepRunId: request.stepRunId,
        requestId,
        answer,
        ...(note ? { note } : {}),
        ...(actor ? { actor } : {}),
        ...(guard?.commandId ? { commandId: guard.commandId } : {}),
      },
    });
    const accepted = { ...request, answer };
    // The exact gate is durably accepted under ownership before a standing rule can be
    // written. Failure of the additional write leaves this one-time answer parked and
    // propagates to the caller; no automatic resume follows it.
    await afterAnswer?.(accepted, state);
    // Callers receive the public answer shape, not the hydrated private gate context.
    return reduceRun(await this.stores.events.read(runId)).humanInputs[requestId]!;
  }

  /**
   * Continue a parked run together with the ancestors parked on it: parents
   * pause when a child pauses, so the topmost paused ancestor is re-driven and
   * re-attaches to its children on the way down.
   */
  async resume(runId: string): Promise<RunState> {
    await resumeBlocked(this.stores, runId);
    let id = runId;
    for (;;) {
      const { parentRunId } = (await this.executionState(id)).run;
      if (!parentRunId || (await this.executionState(parentRunId)).run.status !== "paused") break;
      id = parentRunId;
    }
    const state = await this.runAttachment(id, true);
    return isTerminal(state) ? this.resumeAbove(state) : state;
  }

  /**
   * Go on from a run that ended after it was driven on its own (#2599). Its parent was still working
   * when it was resumed, and may have parked on it since: whichever of the two wrote last sees the
   * other, here or where the parent parks. A parent on its way out still holds its attachment or
   * its lease for a moment, so this tries again until the parent has moved on.
   */
  private async resumeAbove(ended: RunState): Promise<RunState> {
    let child = ended;
    let result = ended;
    for (let tries = 0; tries < PARKING_PARENT_TRIES; tries++) {
      const { parentRunId } = child.run;
      if (!parentRunId || !(await this.waitsOnEndedChild(await this.executionState(parentRunId)))) break;
      if (tries > 0) await new Promise<void>((resolve) => setTimeout(resolve, PARKING_PARENT_DELAY_MS));
      try {
        result = await this.runAttachment(parentRunId, true);
      } catch (error) {
        if (!isOrreryError(error, "RUN_LEASED")) throw error;
        continue;
      }
      if (!isTerminal(result)) continue;
      child = result;
      tries = -1;
    }
    return result;
  }

  /** Whether a run is parked on child runs of which one has ended since (#2599). */
  private async waitsOnEndedChild(state: RunState): Promise<boolean> {
    if (state.run.status !== "paused") return false;
    const last = state.steps[state.stepOrder.at(-1) ?? ""];
    for (const child of last?.children ?? [])
      if (child.status === "paused" && isTerminalStatus((await this.getSummary(child.runId)).status)) return true;
    return false;
  }

  /**
   * Record an operator's review of a step attempt that may have acted and never reported an
   * outcome (#357). `run-again` lets resume attempt the step again; `abandon` ends the run
   * there, cancelled, and nothing runs the step again. The same review again is a no-op, so a
   * retried request is safe; a different decision, or a step that needs no review (it settled,
   * parked on purpose, or was never uncertain) is refused rather than recorded.
   */
  async reviewEffect(
    runId: string,
    stepRunId: string,
    decision: EffectReviewDecision,
    options: { actor?: MutationActor; note?: string } = {},
  ): Promise<RunState> {
    if (this.running.has(runId) || this.live.has(runId))
      throw new OrreryError("RUN_LEASED", `run ${runId} is being driven in this process; review it once it stops`, {
        runId,
      });
    const holder = newId("orc", this.clock.now());
    const lease = await this.stores.leases.acquire({
      resource: runLeaseResource(runId),
      holder,
      ttlMs: this.leaseTtlMs,
      note: "effect review",
    });
    if (!ownsLease(lease, holder))
      throw new OrreryError(
        "RUN_LEASED",
        `run ${runId} is being interpreted by pid ${lease.pid} on ${lease.host}: review it once that stops`,
        { runId, ...describeLease(lease) },
      );
    const reason = "abandoned after side-effect review";
    let children: string[] = [];
    try {
      await this.stores.leases.withOwnership(lease, async () => {
        const state = reduceRun(await this.stores.events.read(runId));
        const step = state.steps[stepRunId];
        if (!step)
          throw new OrreryError("RUN_STATE", `run ${runId} has no step run ${stepRunId}`, { runId, stepRunId });
        const recorded = step.effectReview?.decision;
        if (recorded !== undefined && recorded !== decision)
          throw new OrreryError("RUN_STATE", `step run ${stepRunId} was already reviewed: ${recorded}`, {
            runId,
            stepRunId,
            decision: recorded,
          });
        if (recorded === undefined) {
          if (!needsEffectReview(step))
            throw new OrreryError(
              "RUN_STATE",
              `step run ${stepRunId} needs no effect review: it ${step.parked ? "paused on purpose" : `is ${step.status}`}`,
              { runId, stepRunId, status: step.status },
            );
          if (decision === "abandon" && isTerminal(state))
            throw new OrreryError("RUN_STATE", `run ${runId} has already ended; there is nothing to abandon`, {
              runId,
            });
          // From this append on, the abandon decision alone refuses every execution entry
          // (assertLastStepReviewed), even if the cancellation below never lands.
          await this.stores.events.append({
            type: "step.effect.reviewed",
            runId,
            payload: {
              stepRunId,
              decision,
              ...(options.note ? { note: options.note } : {}),
              ...(options.actor ? { actor: options.actor } : {}),
            },
          });
        }
        // The same review again records nothing new; an abandon that did not finish ending the
        // run (a crash after the decision) finishes it here.
        if (decision !== "abandon" || isTerminal(state)) return;
        // End the run under the same ownership that recorded the decision, so no other
        // interpreter can attach in between.
        for (const open of openSteps(state))
          await this.stores.events.append({ type: "step.cancelled", runId, payload: { stepRunId: open.id } });
        await this.stores.events.append({
          type: "run.cancelled",
          runId,
          payload: { reason, ...(options.actor ? { actor: options.actor } : {}) },
        });
        children = Object.values(state.steps).flatMap((s) => s.childRunIds);
      });
    } finally {
      await this.stores.leases.release(lease);
    }
    // The children it was waiting on, each under its own lease, as cancel does. A crash here
    // leaves them for the same review again, or an ordinary cancel, to close.
    for (const child of children) await this.cancel(child, reason, options.actor);
    return this.getState(runId);
  }

  /**
   * Restore the files Claude's edit tools changed in an interrupted step to the step's file
   * checkpoint (#1139): an operator's explicit action, separate from the effect review, under
   * the run's lease. Refused (`RUN_STATE`) unless `fileRestoreRefusal` allows it; a restore that
   * finds a file changed since Claude's last edit of it restores nothing and records nothing.
   * See `file-restore.ts`.
   */
  async restoreFiles(
    runId: string,
    stepRunId: string,
    options: { actor?: MutationActor; exclusive?: boolean } = {},
  ): Promise<{ state: RunState; restore: FileRestore }> {
    if (this.running.has(runId) || this.live.has(runId))
      throw new OrreryError("RUN_LEASED", `run ${runId} is being driven in this process; restore files once it stops`, {
        runId,
      });
    const holder = newId("orc", this.clock.now());
    const lease = await this.stores.leases.acquire({
      resource: runLeaseResource(runId),
      holder,
      ttlMs: this.leaseTtlMs,
      note: "file restore",
    });
    if (!ownsLease(lease, holder))
      throw new OrreryError(
        "RUN_LEASED",
        `run ${runId} is being interpreted by pid ${lease.pid} on ${lease.host}: restore files once that stops`,
        { runId, ...describeLease(lease) },
      );
    let restore!: FileRestore;
    try {
      await this.stores.leases.withOwnership(lease, async () => {
        const events = await this.stores.events.read(runId);
        const state = reduceRun(events);
        const step = state.steps[stepRunId];
        if (!step)
          throw new OrreryError("RUN_STATE", `run ${runId} has no step run ${stepRunId}`, { runId, stepRunId });
        const refusal = fileRestoreRefusal(state, step);
        if (refusal)
          throw new OrreryError("RUN_STATE", `step run ${stepRunId}: ${refusal}`, {
            runId,
            stepRunId,
            ...(step.filesRestore ? { filesRestore: step.filesRestore.state } : {}),
          });
        restore = await restoreStepFiles({
          events,
          step,
          agents: this.agents,
          sessionFactory: this.sessionFactory,
          ...(this.secretUse ? { authorizeSecretUse: (uses) => this.secretUse!({ runId, uses }) } : {}),
          ...(options.actor ? { actor: options.actor } : {}),
          exclusive: options.exclusive === true,
          append: (event) => this.stores.events.append({ ...event, runId } as OrreryEventInput),
          logger: this.logger.child({ runId, stepRunId }),
          clock: this.clock,
        });
      });
    } finally {
      await this.stores.leases.release(lease);
    }
    return { state: await this.getState(runId), restore };
  }

  /** End every run of a tree this process drives, and the parked children below them (#2443). */
  private async stopTree(treeRunId: string, reason: string): Promise<void> {
    for (const rc of [...this.live.values()]) {
      if (rc.turnLimit?.treeRunId !== treeRunId) continue;
      // A child another process drives reads the recorded stop before its next step or turn.
      await this.cancel(rc.id, reason).catch((error: unknown) =>
        rc.logger.warn("could not end a run stopped at its turn limit", { error: describeError(error) }),
      );
    }
  }

  /** How much of its turn limit a run's tree has used (#2443); undefined for a run without one. */
  async turnLimitState(runId: string): Promise<TurnLimitState | undefined> {
    const limit = (await this.stores.execution.getInputs(runId))?.turnLimit;
    return limit ? turnLimitState(this.stores.execution, limit) : undefined;
  }

  /**
   * Every unfinished run from `rootId` down that nobody else is driving: none may hold an
   * interrupted step nobody reviewed. Read-only; the interpreter checks again under the lease.
   */
  private async assertEffectsReviewed(rootId: string): Promise<void> {
    const queue = [rootId];
    const seen = new Set<string>();
    while (queue.length) {
      const id = queue.shift()!;
      if (seen.has(id)) continue;
      seen.add(id);
      // A run another interpreter is driving right now is that interpreter's: its open step is
      // in flight, not interrupted, and taking the lease refuses this attach on its own.
      const lease = await this.stores.leases.get(runLeaseResource(id));
      if (lease && lease.holder !== this.leaseHolder && !lapsed(lease, this.clock.now())) continue;
      const state = await this.getState(id);
      if (isTerminal(state)) continue;
      assertLastStepReviewed(state);
      for (const step of Object.values(state.steps)) queue.push(...step.childRunIds);
    }
  }

  /**
   * Internal durable-continuation attachment. The acknowledgement waits only for the
   * fenced durable transition, never for execution. The callback already owns the
   * mutation fence: use rc.emitOwned, not rc.emit/withOwnership or public answer/resume.
   * It must revalidate the exact continuation boundary and persist its attached CAS.
   * Any caller using withResumeAuthority MUST enclose the completion lifetime, not
   * just this method's acknowledgement, so renewed authority survives execution.
   */
  async attachContinuation(
    runId: string,
    options: { beforeExecute: (rc: RunContext) => Promise<void> },
  ): Promise<{ runId: string; completion: Promise<RunState> }> {
    // Reserve synchronously, including against ordinary run() on this instance.
    if (this.running.has(runId)) throw new OrreryError("RUN_LEASED", "execution is already attached");
    if (this.halted) throw this.halted;
    const release = this.runtimeActivity?.enter("execution");
    let acknowledge!: () => void;
    let refuse!: (error: unknown) => void;
    const attached = new Promise<void>((resolve, reject) => {
      acknowledge = resolve;
      refuse = reject;
    });
    const completion = this.untilHalted(
      this.executeContinuationLeased(runId, options.beforeExecute, acknowledge)
        .then(() => this.retireStoppedContext(runId))
        .then((projected) => {
          if (isTerminal(projected)) this.cacheTerminalState(runId, projected);
          return projected;
        })
        .finally(() => {
          this.running.delete(runId);
          this.live.delete(runId);
          release?.();
        }),
    );
    this.running.set(runId, completion);
    // Before acknowledgement the caller has no completion handle. After it, a
    // detached caller still cannot generate an unhandled rejection in the daemon.
    void completion.catch(refuse);
    await attached;
    return { runId, completion };
  }

  private async executeContinuationLeased(
    runId: string,
    beforeExecute: (rc: RunContext) => Promise<void>,
    acknowledge: () => void,
  ): Promise<RunState> {
    const summary = await this.getSummary(runId);
    if (summary.status !== "paused") throw new OrreryError("RUN_STATE", "continuation requires a paused root");
    let rc: RunContext | undefined;
    const held = await this.takeRunLease(runId, summary.workflowId, () => rc);
    try {
      rc = await this.loadContext(runId);
      rc.lease = held.lease;
      if (held.lost || !held.held) {
        rc.leaseLost = true;
        throw new OrreryError("RUN_LEASED", "continuation execution lease was lost");
      }
      // Every execution entry enforces the review fence, this one included (#357).
      assertLastStepReviewed(rc.state);
      const context = rc;
      await context.withOwnership(async () => {
        const first = (await this.stores.events.readRange(runId, { limit: 1 }))[0];
        const state = context.state;
        const last = state.steps[state.stepOrder.at(-1) ?? ""];
        const node = last && context.definition.nodes[last.nodeId];
        const inputs = Object.values(state.humanInputs).filter((input) => input.stepRunId === last?.id);
        if (
          first?.type !== "run.created" ||
          !first.executionPayloadRef ||
          !first.payload.workflowStored ||
          !state.run.provenance ||
          !this.contextGenerations.has(context) ||
          state.run.parentRunId ||
          state.run.status !== "paused" ||
          !last ||
          (last.status !== "waiting" && last.status !== "running") ||
          !(node?.type === "gate" || (node?.type === "decision" && node.source.kind === "human")) ||
          inputs.length !== 1 ||
          inputs[0]!.kind !== "decision" ||
          inputs[0]!.liveDecision
        )
          throw new OrreryError("RUN_STATE", "continuation requires a sealed durable root decision boundary");
        // Execution authority is checked under the same fence as the attached marker.
        await this.liveInput?.prepareExecution?.(runId);
        await this.validateOwnedWorkspace(context);
        await prepareAdmissionExecution(this.stores, context, this.admissionExecution, true);
        await beforeExecute(context);
      });
      acknowledge();
      this.beginDriving(context);
      return await this.execute(context);
    } finally {
      try {
        this.liveInput?.releaseExecution?.(runId);
      } finally {
        await held.release();
      }
    }
  }

  // ------------------------------------------------------------------ claims

  /**
   * Who owns which work item (see store/claim-store.ts), each with the status of the run
   * holding it - `missing` when that run's log is gone, e.g. the store was rolled back under a
   * claim. Optionally only the claims one run holds.
   */
  async listClaims(runId?: string): Promise<HeldClaim[]> {
    const claims = (await this.stores.claims.list()).filter((c) => !runId || c.runId === runId);
    const out: HeldClaim[] = [];
    for (const claim of claims.sort((a, b) => a.at.localeCompare(b.at) || a.workItemId.localeCompare(b.workItemId)))
      out.push({ ...claim, owner: await this.ownerStatus(claim.runId) });
    return out;
  }

  /**
   * Take a work item away from the run that claimed it, so another dispatcher may launch it.
   * A claim is never released on its own - a finished run keeps its items so they are not
   * dispatched twice, and a claim outlives the process that took it - so this is the
   * operator's act, for a run that is dead: it is refused while the owner could still resume
   * (running, paused or waiting) unless `force`, which is what a paused-and-abandoned run needs.
   */
  async releaseClaim(workItemId: string, opts: { force?: boolean } = {}): Promise<HeldClaim> {
    const claim = await this.stores.claims.get(workItemId);
    if (!claim) throw new OrreryError("CLAIM_NOT_FOUND", `work item ${workItemId} is not claimed`, { workItemId });
    const owner = await this.ownerStatus(claim.runId);
    const dead = owner === "missing" || owner === "completed" || owner === "failed" || owner === "cancelled";
    if (!dead && !opts.force)
      throw new OrreryError(
        "RUN_STATE",
        `work item ${workItemId} is claimed by run ${claim.runId}, which is ${owner}, not finished: resume or cancel that run, or release with force`,
        { workItemId, runId: claim.runId, status: owner },
      );
    // Cancel stale child execution before taking the claim mutex: execution takes
    // lease -> claim, so the inverse order would deadlock a concurrent dispatcher.
    let retryCancelledRunId: string | undefined;
    if (dead) {
      const item = await this.stores.workItems.get(workItemId);
      if (item?.status === "in-progress" && item.runId && (await this.cancelAbandonedChild(item.runId, claim.runId)))
        retryCancelledRunId = item.runId;
    }
    // Compare-and-delete against the incumbent we inspected: a claim another run took in the meantime survives.
    await this.stores.claims.release(workItemId, claim.runId, async () => {
      const item = await this.stores.workItems.get(workItemId);
      let child;
      if (item?.runId) {
        try {
          const childEvents = await this.stores.events.read(item.runId);
          child = childEvents.length ? reduceRun(childEvents).run : undefined;
        } catch (error) {
          if (!(error instanceof OrreryError) || error.code !== "RUN_NOT_FOUND") throw error;
        }
      }
      const changes = await recoverReleasedWorkItem(
        this.stores,
        workItemId,
        child,
        this.clock.isoNow(),
        retryCancelledRunId,
      );
      await this.plan.onWorkItemsProjected(changes, claim.runId);
    });
    this.logger.info("work item claim released", {
      workItemId,
      runId: claim.runId,
      branch: claim.branch,
      owner,
      forced: !dead,
    });
    return { ...claim, owner };
  }

  /** Close only unowned, unparked abandoned execution, checking state under its lease. */
  private async cancelAbandonedChild(runId: string, parentRunId: string): Promise<boolean> {
    const events = await this.stores.events.read(runId);
    if (!events.length) return false;
    const snapshot = reduceRun(events);
    if (snapshot.run.parentRunId !== parentRunId) return false;
    if (snapshot.run.status !== "running" && snapshot.run.status !== "created") return false;
    const holder = newId("orc", this.clock.now());
    const lease = await this.stores.leases.acquire({
      resource: runLeaseResource(runId),
      holder,
      note: "recover abandoned claim",
    });
    if (!ownsLease(lease, holder)) return false;
    try {
      return await this.stores.leases.withOwnership(lease, async () => {
        const state = reduceRun(await this.stores.events.read(runId));
        if (state.run.parentRunId !== parentRunId) return false;
        if (state.run.status !== "running" && state.run.status !== "created") return false;
        const lastId = state.stepOrder.at(-1);
        const last = lastId ? state.steps[lastId] : undefined;
        if (last?.status === "completed" && last.result?.outcome) {
          await this.stores.events.append({
            type: "run.completed",
            runId,
            payload: {
              outcome: last.result.outcome,
              ...(last.result.message ? { message: last.result.message } : {}),
            },
          });
          return false; // Recover the terminal outcome; it is not work to redispatch.
        }
        // A live or parked descendant still owns work: do not redispatch its ancestor.
        for (const step of Object.values(state.steps))
          for (const childId of step.childRunIds) {
            const childEvents = await this.stores.events.read(childId);
            if (
              childEvents.length &&
              !isTerminal(reduceRun(childEvents)) &&
              !(await this.cancelAbandonedChild(childId, runId))
            )
              return false;
          }
        for (const step of openSteps(state))
          await this.stores.events.append({ type: "step.cancelled", runId, payload: { stepRunId: step.id } });
        await this.stores.events.append({
          type: "run.cancelled",
          runId,
          payload: { reason: "abandoned work-item claim released for redispatch" },
        });
        return true;
      });
    } finally {
      await this.stores.leases.release(lease);
    }
  }

  private async ownerStatus(runId: string): Promise<HeldClaim["owner"]> {
    try {
      return (await this.getSummary(runId)).status;
    } catch (e) {
      if (e instanceof OrreryError && e.code === "RUN_NOT_FOUND") return "missing";
      throw e;
    }
  }

  // ------------------------------------------------------------------ leases

  /**
   * The run leases on file - who is interpreting what right now - each marked with whether it
   * has lapsed (its holder stopped heartbeating, or its process is gone). A lapsed lease is
   * taken over by the next `run()` on its own; only a live one needs `breakLease`.
   */
  async listLeases(): Promise<HeldRunLease[]> {
    const now = this.clock.now();
    return (await this.stores.leases.list())
      .filter((l) => l.resource.startsWith(RUN_LEASE_PREFIX))
      .map((l) => ({ ...l, runId: l.resource.slice(RUN_LEASE_PREFIX.length), lapsed: lapsed(l, now) }))
      .sort((a, b) => a.acquiredAt.localeCompare(b.acquiredAt) || a.runId.localeCompare(b.runId));
  }

  /**
   * Take a run's leases away from their holder, so another interpreter may attach.
   *
   * The whole subtree by default, not just `runId`: resuming a parent re-attaches to the
   * children its interrupted attempt spawned and drives them too, so an operator who takes
   * over a parent and leaves a child leased has taken over nothing - the resume stops at the
   * first `runChild`. Pass `descendants: false` for exactly one run.
   *
   * Refused while any of them is live unless `force`. Breaking and every execution write
   * share the ownership mutex, so an obsolete holder's next append is refused immediately.
   * The heartbeat also stops local execution, including while no events are being emitted.
   * Legacy records require quiesced recovery; `force` cannot make old unfenced writers safe.
   *
   * Returns what was broken, the named run first.
   */
  async breakLease(runId: string, opts: { force?: boolean; descendants?: boolean } = {}): Promise<HeldRunLease[]> {
    const now = this.clock.now();
    const ids = opts.descendants === false ? [runId] : await this.runTree(runId);
    const found: HeldRunLease[] = [];
    for (const id of ids) {
      const lease = await this.stores.leases.get(runLeaseResource(id));
      if (lease) found.push({ ...lease, runId: id, lapsed: lapsed(lease, now) });
    }
    if (!found.length)
      throw new OrreryError("LEASE_NOT_FOUND", `no lease is held on run ${runId} or its descendants`, { runId });
    const live = found.filter((l) => !l.lapsed);
    if (live.length && !opts.force)
      throw new OrreryError(
        "RUN_STATE",
        `${live.map((l) => `run ${l.runId} (pid ${l.pid} on ${l.host}, last heartbeat ${l.renewedAt})`).join(", ")} still heartbeating: stop that process, or break with force`,
        { runId, live: live.map(describeLease) },
      );
    for (const l of found) {
      await this.stores.leases.forceRelease(runLeaseResource(l.runId));
      this.logger.warn("run lease broken", {
        runId: l.runId,
        holder: l.holder,
        pid: l.pid,
        host: l.host,
        forced: !l.lapsed,
      });
    }
    return found;
  }

  /** `runId` and every descendant its log knows about, parents before children. */
  private async runTree(runId: string): Promise<string[]> {
    const out: string[] = [];
    const seen = new Set<string>();
    const visit = async (id: string) => {
      if (seen.has(id)) return;
      seen.add(id);
      out.push(id);
      let state: RunState;
      try {
        state = await this.getState(id);
      } catch (e) {
        // A child whose log is gone cannot hold a lease worth breaking either.
        if (e instanceof OrreryError && e.code === "RUN_NOT_FOUND") return;
        throw e;
      }
      for (const s of Object.values(state.steps)) for (const c of s.childRunIds) await visit(c);
    };
    await visit(runId);
    return out;
  }

  // ------------------------------------------------------------- definitions

  /** Inline graphs get ids like `parent::loopNode` or `parent::parallelNode::branch`. */
  resolveDefinition(workflowId: string): WorkflowDefinition {
    const workflows = this.generations?.current.workflows ?? this.workflows;
    if (!workflowId.includes(INLINE_SEP)) return workflows.get(workflowId);
    return this.walkInline(workflows.get(workflowId.split(INLINE_SEP)[0]!), workflowId);
  }

  /**
   * The definition a run recorded as `(workflowId, version)` (#179). The file on disk when it is
   * still at that version; otherwise the copy `startRun` kept in the workflow-version store. A
   * run that predates versioning (`stored` false: its `run.created` carries no
   * `workflowStored`) and has no stored copy runs on whatever file is current, as it always
   * did. Anything else - a version neither stored nor on disk - is `WORKFLOW_VERSION_NOT_FOUND`,
   * naming the versions that do exist, rather than silently running the newest.
   */
  /**
   * Hooks (#1950): a run this process is driving now, or a launch whose `run.admit` gate is being
   * asked (nothing of it written yet), with the run's live redaction; `undefined` for any other run,
   * whose facts are read from its durable records instead.
   */
  hookRun(runId: string): HookAdmittingRun | undefined {
    const admitting = this.admitting.get(runId);
    if (admitting) return admitting;
    const rc = this.live.get(runId);
    if (!rc) return undefined;
    const generation = this.contextGenerations.get(rc);
    const parentRunId = rc.state.run.parentRunId;
    return {
      definition: rc.definition,
      ...(generation ? { generation } : {}),
      ...(parentRunId ? { parentRunId } : {}),
      redactSecrets: <T>(value: T): T => rc.redactSecrets(value),
    };
  }

  /**
   * Hooks (#1944): the generation of every run this process drives now and of every launch whose
   * `run.admit` gate is being asked, each once. A run with no recorded generation adds none. With the
   * active generation's, these are every generation whose configuration an agent of this process can
   * be working under now, so their writable roots cover every run's (`hooks.test` asks them).
   */
  hookGenerations(): GenerationMaterial[] {
    const out = new Set<GenerationMaterial>();
    for (const admitting of this.admitting.values()) if (admitting.generation) out.add(admitting.generation);
    for (const rc of this.live.values()) {
      const generation = this.contextGenerations.get(rc);
      if (generation) out.add(generation);
    }
    return [...out];
  }

  async definitionFor(workflowId: string, version: string, stored = true): Promise<WorkflowDefinition> {
    const rootId = workflowId.split(INLINE_SEP)[0]!;
    const live = this.workflows.has(rootId) ? this.workflows.get(rootId) : undefined;
    // A run that recorded its definition walks that snapshot, even when the file on disk has
    // since been edited without a version bump (#330); the file is the fallback for a store that
    // lost it. A run from before versioning keeps its old order: the file first.
    let root: WorkflowDefinition | undefined = stored
      ? ((await this.stores.workflows.get(rootId, version)) ?? (live?.version === version ? live : undefined))
      : live?.version === version
        ? live
        : await this.stores.workflows.get(rootId, version);
    // Predates versioning: whatever is current, and an unknown workflow is the registry's error.
    if (!root && !stored) root = live ?? this.workflows.get(rootId);
    if (!root) throw await this.versionNotFound(rootId, version, live);
    return workflowId.includes(INLINE_SEP) ? this.walkInline(root, workflowId) : root;
  }

  /**
   * The definition a new run of `workflowId` would be admitted on, and the one a preflight
   * validates against (#330), so the two cannot disagree.
   *
   * With a `version`: the copy the workflow-version store kept for it, else the loaded file
   * when it is at that version (a workflow that has never run). Anything else is
   * `WORKFLOW_VERSION_NOT_FOUND` - never the latest instead.
   *
   * Without one: the loaded file, provided that a stored definition of the same version, if
   * any, is the same content. A version is immutable once a run has recorded it, so an edit
   * that kept the version is `WORKFLOW_INVALID` here rather than a new run silently starting
   * on a definition its resume would not find.
   */
  async selectDefinition(
    workflowId: string,
    version?: string,
    workflows = this.generations?.current.workflows ?? this.workflows,
  ): Promise<WorkflowDefinition> {
    if (version !== undefined) {
      const live = workflows.has(workflowId) ? workflows.get(workflowId) : undefined;
      const def =
        (await this.stores.workflows.get(workflowId, version)) ?? (live?.version === version ? live : undefined);
      if (!def) throw await this.versionNotFound(workflowId, version, live);
      return def;
    }
    const live = workflows.get(workflowId);
    const kept = await this.stores.workflows.get(live.id, live.version);
    if (kept && workflowRevision(kept) !== workflowRevision(live)) throw versionCollision(live);
    return live;
  }

  private async versionNotFound(
    rootId: string,
    version: string,
    live: WorkflowDefinition | undefined,
  ): Promise<OrreryError> {
    const available = [
      ...new Set([...(await this.stores.workflows.versions(rootId)), ...(live ? [live.version] : [])]),
    ];
    return new OrreryError(
      "WORKFLOW_VERSION_NOT_FOUND",
      `workflow '${rootId}' version ${version} is neither stored nor on disk; ${
        available.length ? `available: ${available.join(", ")}` : "no version of it exists"
      }`,
      { id: rootId, version, available },
    );
  }

  /**
   * Keep the definition a run is starting on, so it can be resumed after the file changes.
   * True when the store holds the run's root definition at this version afterwards. The store
   * is write-once, so when this call did not write it - an earlier run did, or another process
   * won a race to the first write - what is there is read back and must be this same content.
   */
  private async recordDefinition(def: WorkflowDefinition): Promise<boolean> {
    if (def.id.includes(INLINE_SEP)) {
      // A nested graph is part of its root's file; the root was kept when the parent started.
      return (await this.stores.workflows.get(def.id.split(INLINE_SEP)[0]!, def.version)) !== undefined;
    }
    if (await this.stores.workflows.put(def)) return true;
    const kept = await this.stores.workflows.get(def.id, def.version);
    if (!kept || workflowRevision(kept) !== workflowRevision(def)) throw versionCollision(def);
    return true;
  }

  private walkInline(root: WorkflowDefinition, workflowId: string): WorkflowDefinition {
    return inlineWorkflowDefinition(root, workflowId);
  }

  /**
   * Refuse a selection record before the run exists (#186): every agent it names must be
   * configured, and every role the workflow's own nodes ask for must be filled under it -
   * rather than failing on the first step that needs the agent.
   */
  private validateOverrides(
    def: WorkflowDefinition,
    overrides: RunOverrides,
    agents = this.agents,
    workflows = this.workflows,
    templates = this.templates,
  ): void {
    agents.validateOverrides(overrides);
    if (overrides.itemWorkflow !== undefined && !workflows.has(overrides.itemWorkflow))
      throw new OrreryError("WORKFLOW_NOT_FOUND", "Selected item workflow is unavailable");
    if (overrides.templatePack !== undefined && !templates.packs().includes(overrides.templatePack))
      throw new OrreryError("TEMPLATE_NOT_FOUND", "Selected template pack is unavailable");
    const scoped = agents.withOverrides(overrides);
    for (const node of Object.values(def.nodes)) {
      const selector = (node as { agent?: unknown }).agent;
      if (selector && typeof selector === "object" && "role" in selector) scoped.resolve(selector as AgentSelector);
    }
  }

  private inlineDefinition(
    id: string,
    graph: WorkflowGraph,
    version: string,
    capabilities?: CapabilityScope,
  ): WorkflowDefinition {
    return inlineDefinition(id, graph, version, capabilities);
  }

  // -------------------------------------------------------------- interpreter

  private async loadContext(runId: string): Promise<RunContext> {
    const existing = this.live.get(runId);
    if (existing) return existing;
    const events = await this.stores.events.read(runId);
    const first = events[0];
    if (!first || first.type !== "run.created") throw new OrreryError("RUN_NOT_FOUND", `run ${runId} not found`);
    assertDryRunMatches(runId, first.payload.dryRun, this.dryRun);
    if (
      first.payload.workflowStored &&
      (first.payload.provenance || (await this.stores.execution.getInputs(runId))) &&
      !(await this.stores.workflows.get(first.payload.workflowId.split(INLINE_SEP)[0]!, first.payload.workflowVersion))
    )
      throw new OrreryError(
        "WORKFLOW_VERSION_NOT_FOUND",
        "protected execution requires its original stored workflow snapshot",
      );
    const def = await this.definitionFor(
      first.payload.workflowId,
      first.payload.workflowVersion,
      first.payload.workflowStored === true,
    );
    const rc = await RunContext.load(runId, def, {
      stores: this.stores,
      clock: this.clock,
      logger: this.logger.child({ runId }),
      loadState: (id) => this.executionState(id),
      plan: this.plan,
    });
    if (first.payload.provenance) {
      if (!this.generations) throw unavailable();
      const generation = await this.generations.restore(first.payload.provenance.configGeneration);
      if (workflowRevision(def) !== first.payload.provenance.workflow.revision) throw unavailable();
      this.contextGenerations.set(rc, generation);
    }
    if (this.halted) rc.halted = true;
    this.live.set(runId, rc);
    return rc;
  }

  /**
   * The run is driven from here on. Abort it for every cancel of it that stands (#2665), however short
   * the run is. Only here, with nothing awaited before the run goes on: an attachment that is refused
   * or has lost its lease before it gets this far writes no `run.cancelled`, so its cancel must go on.
   */
  private beginDriving(rc: RunContext): void {
    this.driven.add(rc);
    if (this.halted) return;
    for (const standing of this.standingCancels.get(rc.id) ?? []) {
      standing.told = rc;
      standing.begun = standing.now();
      // Whoever cancels awaits it; that may be later than it fails.
      standing.begun.catch(() => undefined);
    }
    for (const told of this.awaitingContext.get(rc.id) ?? []) told();
  }

  /**
   * Take the run's single-writer lease, drive it, give the lease back. Everything that
   * *writes* to a run's log happens inside here; reading and reducing it does not, because a
   * reader cannot corrupt anyone's story.
   */
  private async executeLeased(runId: string, recovery: boolean): Promise<RunState> {
    // The summary comes first because it is cheap - it never replays the step events - and it
    // answers both questions that have to be answered before the log is reduced: what to write
    // on the lease, and whether this run is finished. A finished run is not driven at all, so
    // it needs no lease and must never be left holding one.
    const summary = await this.getSummary(runId);
    if (isTerminalStatus(summary.status)) return this.getState(runId);
    // Then the lease, *before* `loadContext` (#267): loading caches a RunContext in `this.live`,
    // and an interpreter that is about to be refused must leave nothing behind there for the
    // next attach - or for a `getState` or `cancel` in this process - to reuse.
    let rc: RunContext | undefined;
    const held = await this.takeRunLease(runId, summary.workflowId, () => rc);
    try {
      rc = await this.loadContext(runId);
      rc.lease = held.lease;
      // The window between taking the lease and having a context to stop is the one place
      // `onLost` cannot act on (#267): it fires, finds no `rc`, and returns. Reading the flag
      // here closes it - an interpreter whose lease went away while the log was being reduced
      // must refuse, not execute, because `execute` writes. `held.held` is the same answer from
      // the keeper's side, and either being false is enough.
      if (held.lost || !held.held) {
        // Mark the cached context too: a `cancel` in this process must not write to a log we
        // no longer own either, and `this.live` now has this `rc` in it.
        rc.leaseLost = true;
        throw new OrreryError(
          "RUN_LEASED",
          `the lease on run ${runId} was taken away while its log was being loaded here; this interpreter stopped without writing. The run is now whoever holds the lease's to drive.`,
          { runId },
        );
      }
      // Terminal again only if it finished between the summary and here; releasing is enough.
      if (isTerminal(rc.state)) return rc.state;
      // An interrupted step that may have acted is never attempted again on its own (#357).
      // Refused before anything is written, so the run stays as it was for an operator.
      assertLastStepReviewed(rc.state);
      const refused = this.refuseRun?.(rc.definition, this.contextGenerations.get(rc));
      if (refused) throw refused;
      const context = rc;
      await context.withOwnership(async () => {
        await this.liveInput?.prepareExecution?.(runId);
        await this.validateOwnedWorkspace(context);
        await prepareAdmissionExecution(this.stores, context, this.admissionExecution, recovery);
      });
      this.beginDriving(rc);
      return await this.execute(rc);
    } finally {
      this.liveInput?.releaseExecution?.(runId);
      await held.release();
    }
  }

  /**
   * Claim the right to interpret `runId`, and keep claiming it: an attached interpreter
   * heartbeats for as long as it is attached, so a second one can tell "still working, mostly
   * waiting on an agent" from "died an hour ago" without a human deciding. Losing the lease
   * mid-run (only an operator can take a live one away) stops this interpreter where it
   * stands, without a further write, rather than letting two interpreters append to one log.
   *
   * `attached` is read at heartbeat time rather than taken as a value because the lease is
   * taken before the context exists; a lease lost in that window has nothing to stop yet, so
   * it is remembered in `lost` instead and `executeLeased` reads it once there is a context.
   */
  private async takeRunLease(
    runId: string,
    note: string,
    attached: () => RunContext | undefined,
  ): Promise<AttachedLease> {
    const lease = await this.stores.leases.acquire({
      resource: runLeaseResource(runId),
      holder: this.leaseHolder,
      ttlMs: this.leaseTtlMs,
      note,
    });
    if (!ownsLease(lease, this.leaseHolder))
      throw new OrreryError(
        "RUN_LEASED",
        `run ${runId} is already being interpreted by pid ${lease.pid} on ${lease.host} (last heartbeat ${lease.renewedAt}): wait for it, or take the lease with 'orrery leases break ${runId} --force'`,
        { runId, ...describeLease(lease) },
      );
    let lost = false;
    const keeper = keepLease(this.stores.leases, lease, {
      ...(this.leaseRenewMs !== undefined ? { renewMs: this.leaseRenewMs } : {}),
      onLost: () => {
        lost = true;
        const rc = attached();
        (rc?.logger ?? this.logger).error("run lease lost; stopping this interpreter", {
          resource: lease.resource,
          runId,
        });
        if (!rc) return;
        // The flag, not the abort reason, is what tells the interpreter apart from an operator's
        // cancel: a cancel we own still writes `run.cancelled`, a lost lease writes nothing.
        rc.leaseLost = true;
        rc.abort.abort(`lease on run ${runId} was taken away; another process may now be driving it`);
      },
    });
    this.leaseKeepers.add(keeper);
    return {
      ...keeper,
      get lease() {
        return keeper.lease;
      },
      get held() {
        return keeper.held;
      },
      get renewalSettled() {
        return keeper.renewalSettled;
      },
      get lost() {
        return lost;
      },
      release: async () => {
        try {
          await keeper.release();
        } finally {
          // Bounded release may leave a renewal holding the mutation mutex. Retain
          // its activity until actual settlement without extending shutdown waits.
          const settled = () => this.leaseKeepers.delete(keeper);
          void keeper.renewalSettled.then(settled, settled);
        }
      },
    };
  }

  /** Caller holds the execution lease's mutation fence, before consuming attachment evidence. */
  private async validateOwnedWorkspace(rc: RunContext): Promise<void> {
    if (rc.workspace.rootProvisioning) {
      const generation = this.contextGenerations.get(rc);
      const provider =
        generation && this.generationWorkspaceProvider
          ? this.generationWorkspaceProvider(generation)
          : this.workspaceProvider;
      if (!provider.validate) throw unavailable();
      await provider.validate(rc.workspace);
    }
  }

  private async execute(rc: RunContext): Promise<RunState> {
    const runId = rc.id;
    // A run resumed after a crash may have left stale WorkItem documents behind; the log is the
    // truth, so recompute them before doing anything else (no-op for runs without work items).
    await rc.syncWorkItems();
    const def = rc.definition;
    const log = rc.logger;

    try {
      if (rc.state.run.status === "created") await rc.emit({ type: "run.started", payload: {} });
      else if (rc.state.run.status === "paused") await rc.emit({ type: "run.resumed", payload: {} });

      // Figure out where to (re)start.
      let nodeId = def.start;
      let attempt = 1;
      const lastId = rc.state.stepOrder[rc.state.stepOrder.length - 1];
      const last = lastId ? rc.state.steps[lastId] : undefined;
      if (last) {
        if (last.status === "completed") {
          if (last.result?.outcome) {
            await rc.emit({
              type: "run.completed",
              payload: {
                outcome: last.result.outcome,
                ...(last.result.message ? { message: last.result.message } : {}),
              },
            });
            return rc.state;
          }
          const next = await this.route(rc, last.nodeId, last.result ?? { artifactIds: [], data: {} });
          if (!next) throw new OrreryError("RUN_STATE", `resume: no route from completed step ${last.nodeId}`);
          nodeId = next.to;
        } else {
          // Re-attempt the interrupted step. Container steps re-attach to the child runs this
          // attempt already spawned (see runChild) rather than spawning them again.
          if (last.status !== "failed") await rc.emit({ type: "step.cancelled", payload: { stepRunId: last.id } });
          nodeId = last.nodeId;
          attempt = last.attempt + 1;
        }
      }

      let viaEdge: Edge | undefined;
      for (;;) {
        // Yield to the macrotask queue once per step: purely in-memory workflows would otherwise
        // starve timers and I/O (including cancel() calls and event subscribers).
        await new Promise<void>((r) => setImmediate(r));
        if (rc.abort.signal.aborted) throw new OrreryError("CANCELLED", String(rc.abort.signal.reason ?? "cancelled"));
        // A tree stopped at its turn limit (#2443), perhaps by a child another process drives, goes no further.
        if (rc.turnLimit && (await turnLimitStopped(this.stores.execution, rc.turnLimit)))
          throw new OrreryError("CANCELLED", "stopped at its limit of agent turns");
        const node = def.nodes[nodeId];
        if (!node) throw new OrreryError("WORKFLOW_INVALID", `node '${nodeId}' not found in ${def.id}`);
        const stepRunId = (await this.revisionRuntime?.reserveStep(rc, nodeId)) ?? newId("step", this.clock.now());
        await rc.emit({
          type: "step.scheduled",
          payload: {
            stepRunId,
            nodeId,
            nodeType: node.type,
            attempt,
            ...(viaEdge ? { viaEdge: { from: viaEdge.from, ...(viaEdge.label ? { label: viaEdge.label } : {}) } } : {}),
          },
        });
        const step = rc.state.steps[stepRunId]!;
        log.info("step", { node: nodeId, type: node.type, attempt });
        const outcome = await this.executeStep(rc, step, node);
        if (rc.abort.signal.aborted) throw new OrreryError("CANCELLED", String(rc.abort.signal.reason ?? "cancelled"));

        if (outcome.kind === "paused") {
          log.info("run paused", { node: nodeId, reason: outcome.reason });
          await rc.emit({ type: "run.paused", payload: { reason: outcome.reason } });
          // A child answered while its siblings still worked was resumed on its own, because this
          // run was not parked yet, and may have ended before the line above (#2599). Nobody else
          // goes on from there, so this interpreter does. One that ends later finds this run
          // parked, and `resume` walks up to it.
          if (rc.abort.signal.aborted || !(await this.waitsOnEndedChild(rc.state))) return rc.state;
          await rc.emit({ type: "run.resumed", payload: {} });
          await rc.emit({ type: "step.cancelled", payload: { stepRunId } });
          attempt++;
          continue;
        }
        if (outcome.kind === "failed") {
          // A retry budget repeats an attempt only when the log durably shows it never acted
          // outside Orrery: no agent turn was sent, and a node that leaves no such evidence said so
          // itself. One that may have acted fails the run instead, for an operator's review (#357).
          const step = rc.state.steps[stepRunId]!;
          // `repeatable` permits a repeat without claiming anything about the effect: only `none`
          // is recorded, so an attempt left over when the budget is spent still needs review.
          const acted = mayHaveActed(outcome.effect === "none" ? { ...step, noEffect: true } : step);
          const repeatable = outcome.effect === "repeatable" && step.dispatched !== true;
          const willRetry = outcome.retryable !== false && attempt < retryBudget(node) && (!acted || repeatable);
          await rc.emit({
            type: "step.failed",
            payload: {
              stepRunId,
              error: outcome.error,
              willRetry,
              ...(outcome.effect === "none" ? { effect: "none" as const } : {}),
            },
          });
          if (willRetry) {
            // The next attempt is the same participant at its next generation (#373).
            this.peerSteps.get(stepRunId)?.participant.detach();
            this.peerSteps.delete(stepRunId);
            attempt++;
            continue;
          }
          await this.closePeerStep(stepRunId, "step-failed");
          await rc.emit({ type: "run.failed", payload: { error: outcome.error } });
          return rc.state;
        }

        await rc.emit({ type: "step.completed", payload: { stepRunId, result: outcome.result } });
        await this.closePeerStep(stepRunId, "step-completed");
        // Terminal by result, not by node type: any executor may end the run by returning an outcome.
        if (outcome.result.outcome) {
          await rc.emit({
            type: "run.completed",
            payload: {
              outcome: outcome.result.outcome,
              ...(outcome.result.message ? { message: outcome.result.message } : {}),
            },
          });
          return rc.state;
        }
        const edge = await this.route(rc, nodeId, outcome.result);
        if (!edge) {
          await rc.emit({
            type: "run.failed",
            payload: {
              error: {
                code: "WORKFLOW_INVALID",
                message: `no outgoing edge matched from '${nodeId}' (choice=${outcome.result.choice ?? "none"})`,
              },
            },
          });
          return rc.state;
        }
        viaEdge = edge;
        nodeId = edge.to;
        attempt = 1;
      }
    } catch (e) {
      const err = describeError(e);
      if (rc.interrupted) {
        log.warn("run stopped without writing to its log; it can be resumed", { reason: rc.interrupted.message });
        throw rc.interrupted;
      }
      if (rc.leaseLost) {
        // The lease was taken away mid-run (#267). Another interpreter may already be reducing
        // and extending this log, so there is nothing safe to say here: a `step.cancelled` or
        // `run.cancelled` from this process would cancel *their* run. Stop, say why in the log
        // of this process (not of the run), and let the caller know the run is not ours.
        log.error("run lease lost; stopping without writing to the run's log", { stoppedAt: err.code });
        throw new OrreryError(
          "RUN_LEASED",
          `the lease on run ${runId} was taken away while it was being interpreted here; this interpreter stopped without writing. The run is now whoever holds the lease's to drive.`,
          { runId },
        );
      }
      if (err.code === "CANCELLED" || rc.abort.signal.aborted) {
        // A step interrupted mid-flight (an agent turn, a parked human question) never reports back; close it here.
        for (const s of openSteps(rc.state)) await rc.emit({ type: "step.cancelled", payload: { stepRunId: s.id } });
        await rc.emit({
          type: "run.cancelled",
          payload: {
            reason: err.message,
            ...(rc.cancelActor ? { actor: rc.cancelActor } : {}),
            ...(rc.cancelCommandId ? { commandId: rc.cancelCommandId } : {}),
          },
        });
      } else {
        log.error("run failed", { error: err });
        await rc.emit({ type: "run.failed", payload: { error: err } });
      }
      return rc.state;
    } finally {
      await this.closePeerSteps(rc);
      await this.closeRunSessions(runId);
      if (rc.state.run.workItemId && isTerminal(rc.state))
        await rc.withOwnership(() => this.plan.onRunFinished(rc.state.run));
      // Under the run's lease, as the work item above: a process that lost the run leaves its
      // Request to the one that owns it now.
      const finished = this.requestRunFinished;
      if (rc.state.run.requestId && isTerminal(rc.state) && finished)
        await rc
          .ownedWrite(() => finished(rc.state))
          .catch((error: unknown) =>
            log.warn("the run's request could not be settled", {
              error: error instanceof Error ? error.message : String(error),
            }),
          );
    }
  }

  /** Pick the outgoing edge: first conditional edge whose `when` is truthy, else the unconditional one. */
  private async route(rc: RunContext, nodeId: string, result: StepResult): Promise<Edge | undefined> {
    const edges = outgoing(rc.definition, nodeId);
    if (edges.length === 0) return undefined;
    // Only build the eval context when something asks a question of it. Since #270 an
    // unreadable artifact body fails the context instead of reading as "", and a graph
    // whose edges are all unconditional has no reason to touch a blob to pick one.
    if (!edges.some((e) => e.when)) return edges.find((e) => !e.when);
    const ctx = await rc.evalContext({ choice: result.choice ?? rc.lastChoice(), result });
    for (const e of edges) if (e.when && evaluateCondition(e.when, ctx)) return e;
    return edges.find((e) => !e.when);
  }

  private async executeStep(rc: RunContext, step: StepRun, node: NodeDef): Promise<StepOutcome> {
    const executor = (this.contextGenerations.get(rc)?.executors ?? this.executors).get(node.type);
    if (!executor)
      return {
        kind: "failed",
        error: { code: "NOT_SUPPORTED", message: `no executor registered for node type '${node.type}'` },
        retryable: false,
      };
    const blocked = await this.stepPreGate(rc, step);
    if (blocked) return blocked;
    const peer = await this.peerStep(rc, step, node);
    const ctx = this.stepContext(
      rc,
      step,
      node,
      peer,
      this.peerSteps.get(step.id)?.live ?? this.operatorLive(step, node, peer),
      peer ? undefined : await this.peerBridge(rc, step, node),
    );
    await rc.emit({ type: "step.started", payload: { stepRunId: step.id, inputArtifactIds: [] } });
    try {
      return await executor.execute(ctx);
    } catch (e) {
      if (rc.abort.signal.aborted) throw e;
      if (isHumanInputPending(e)) return paused(e.message, e.details);
      const err = describeError(e);
      return {
        kind: "failed",
        error: err,
        retryable:
          err.code !== "WORKFLOW_INVALID" &&
          err.code !== "NOT_SUPPORTED" &&
          err.code !== "AGENT_MODEL_NOT_FOUND" &&
          // A cap (#1138) meets the same cap again, after spending again.
          err.code !== "AGENT_CAP_REACHED" &&
          // A delegated step the remote refuses for good (#883): a retry meets the same refusal.
          err.code !== "DELEGATION_REFUSED",
      };
    } finally {
      // The step's permission decisions are in the log before the step ends, however it ends.
      await rc.settleDetached();
    }
  }

  /**
   * The `run.admit` gate (#1940, docs/hooks.md): asked once a launch has passed every check and
   * before anything of the run is written, only when a gate is registered there. A `block`, or a
   * gate's failure that counts as one, refuses the launch `HOOK_REFUSED`: no `run.created`, no
   * inputs record, no workspace, no stored definition. The refusal names the gate and the failure's
   * fixed code, and keeps a reason only for a gate that opted in, redacted by the launch's own
   * protected values (the run's redaction, before the run exists) and bounded. The daemon log
   * records it with the gate's id; a durable admission records it as its final refusal.
   */
  private async runAdmitGate(
    opts: StartRunOptions,
    def: WorkflowDefinition,
    vars: Record<string, unknown>,
    runId: string,
    parentInputs: ExecutionInputs | undefined,
    generation: GenerationMaterial | undefined,
  ): Promise<void> {
    const gates = this.lifecycleGates;
    if (!gates?.has("run.admit")) return;
    const secrets =
      protectExecutionInputs(
        runId,
        def,
        vars,
        opts.checkpoint?.inputs ?? parentInputs,
        opts.sensitiveVars,
        opts.protectedValues,
      )?.secrets ?? [];
    const redact = <T>(value: T): T => (secrets.length ? redactExecutionValue(value, secrets, true) : value);
    const event = gateEvent(
      "run.admit",
      this.clock.isoNow(),
      { runId },
      {
        inputNames: Object.keys(vars).filter((name) => name.length > 0),
        origin: opts.origin ? "delegated" : "local",
        ...(opts.actor ? { actorPrincipalId: opts.actor.principalId } : {}),
        ...(opts.parentRunId ? { parentRunId: opts.parentRunId } : {}),
      },
    );
    // What a hook gate asks about the launch while it decides (`hookRun`): the run is not written yet.
    this.admitting.set(runId, {
      definition: def,
      ...(generation ? { generation } : {}),
      ...(opts.parentRunId ? { parentRunId: opts.parentRunId } : {}),
      redactSecrets: redact,
    });
    let verdict;
    try {
      verdict = await gates.decide(event, "continue");
    } finally {
      this.admitting.delete(runId);
    }
    if (verdict.decision !== "block") return;
    const refusal = gateRefusal("run.admit", verdict, redact, {
      decided: "refused the run",
      countsAs: "a refusal",
    });
    this.logger.warn("run refused at run.admit", {
      runId,
      workflowId: def.id,
      gate: refusal.details.gate,
      failed: refusal.details.failed,
      ...(refusal.details.failure === undefined ? {} : { failure: refusal.details.failure }),
    });
    throw new OrreryError("HOOK_REFUSED", refusal.message, { ...refusal.details, workflowId: def.id });
  }

  /**
   * The `prompt.pre` gate (#1940, docs/hooks.md), as a step's executor asks it before each prompt it
   * sends, first and follow-ups: `undefined` when no gate is registered there. A `block` (or a
   * failure that counts as one) answers `blocked` with the step's `HOOK_BLOCKED` error; otherwise
   * the prompt comes back with any context gates added appended in labelled blocks, redacted by the
   * run's redaction and bounded (`appendPromptHookContext`), never rewritten.
   */
  private promptGate(rc: RunContext, step: StepRun): StepContext["promptGate"] {
    const gates = this.lifecycleGates;
    if (!gates?.has("prompt.pre")) return undefined;
    return async ({ followUp, prompt }) => {
      const event = gateEvent(
        "prompt.pre",
        this.clock.isoNow(),
        { runId: rc.id, stepRunId: step.id },
        {
          followUp,
          // In process only: the envelope builder recomputes length and digest from the redacted text.
          prompt: {
            length: prompt.length,
            digest: `sha256:${createHash("sha256").update(prompt, "utf8").digest("hex")}`,
            text: prompt,
          },
        },
      );
      const verdict = await gates.decide(event, "continue", rc.abort.signal);
      const redact = (text: string) => rc.redactSecrets(text);
      if (verdict.decision === "block") {
        const refusal = gateRefusal("prompt.pre", verdict, redact, {
          decided: "blocked the prompt",
          countsAs: "a block",
        });
        return {
          blocked: {
            code: "HOOK_BLOCKED",
            message: refusal.message,
            details: { ...refusal.details, followUp },
          },
        };
      }
      return appendPromptHookContext(prompt, verdict.answers, redact);
    };
  }

  /**
   * The `step.pre` gate (#1932): asked before the step starts, only when a gate is registered
   * there. A `block` fails the step `HOOK_BLOCKED`, naming the gate, before it did anything, so it
   * is not retried and states no effect outside Orrery. The error's message is fixed text; its
   * details name the gate, the failure's code when the gate failed (never what it threw), and the
   * gate's reason only when the gate opted in to keep it, redacted by the run's redaction and
   * bounded (`retainedGateReason`).
   */
  private async stepPreGate(rc: RunContext, step: StepRun): Promise<StepOutcome | undefined> {
    const gates = this.lifecycleGates;
    if (!gates?.has("step.pre")) return undefined;
    const event = gateEvent(
      "step.pre",
      this.clock.isoNow(),
      { runId: rc.id, stepRunId: step.id },
      { inputArtifactIds: [] },
    );
    const verdict = await gates.decide(event, "continue", rc.abort.signal);
    if (verdict.decision !== "block") return undefined;
    const by = verdict.decidedBy;
    const gate = rc.redactSecrets(by?.gateId ?? "(unknown)");
    const reason =
      by?.reason === undefined ? undefined : retainedGateReason(by.reason, (text) => rc.redactSecrets(text));
    return {
      kind: "failed",
      error: {
        code: "HOOK_BLOCKED",
        message: by?.failure
          ? `step.pre gate ${gate} failed (${by.failure}), which counts as a block`
          : `step.pre gate ${gate} blocked the step`,
        details: {
          gate,
          failed: by?.failed ?? false,
          ...(by?.failure === undefined ? {} : { failure: by.failure }),
          ...(reason === undefined ? {} : { reason }),
        },
      },
      retryable: false,
      effect: "none",
    };
  }

  private stepContext(
    rc: RunContext,
    step: StepRun,
    node: NodeDef,
    peer?: PeerStepParticipant,
    live?: LiveDelivery,
    peerBridge?: TurnCollaboration,
  ): StepContext {
    const self = this;
    // Checkpoint delivery's view of the step's participant (#373, #376): `StepContext.peers`, and
    // live delivery into its running turns for a node that opted in to steering (#1854), or a
    // person's words for a step outside any collaboration group (#1888).
    const peerDelivery = {
      ...(peer ? { peers: peer.delivery() } : {}),
      ...(live ? { live } : {}),
      ...(peerBridge ? { peerBridge } : {}),
    };
    const humanInput = abortableHumanInput(
      this.ownHumanInput(rc) ??
        (this.contextGenerations.has(rc) && this.generationHumanInput
          ? this.generationHumanInput(this.contextGenerations.get(rc)!)
          : this.humanInput),
      rc.abort.signal,
    );
    const limit = rc.turnLimit;
    const turns = limit
      ? new StepTurns({
          store: this.stores.execution,
          limit,
          ctx: { run: rc, step, nodeId: step.nodeId, clock: this.clock, humanInput },
          stop: (reason) => this.stopTree(limit.treeRunId, reason),
        })
      : undefined;
    const ctx: StepContext = {
      ...this.revisionRuntime?.forStep(rc, step),
      ...(turns ? { turnLimit: turns } : {}),
      ...peerDelivery,
      run: rc,
      step,
      nodeId: step.nodeId,
      node,
      definition: rc.definition,
      workspace: rc.workspace,
      signal: rc.abort.signal,
      logger: rc.logger.child({ step: step.nodeId }),
      clock: this.clock,
      artifactWatchPollMs: this.artifactWatchPollMs,
      stores: this.stores,
      agents: (this.contextGenerations.get(rc)?.agents ?? this.agents).withOverrides(rc.state.run.overrides),
      templates: this.contextGenerations.get(rc)?.templates ?? this.templates,
      workflows: this.contextGenerations.get(rc)?.workflows ?? this.workflows,
      humanInput,
      plan: this.plan,
      ...(this.lifecycleGates?.has("prompt.pre") ? { promptGate: this.promptGate(rc, step) } : {}),
      admittedMemory: () =>
        this.contextGenerations.has(rc)
          ? { memory: this.contextGenerations.get(rc)!.snapshot.config.memory }
          : undefined,
      // Memory is advice: a brief that cannot be composed (a home that will not open, say) leaves
      // the step without one rather than failing it, and says so in the daemon log.
      // An eval trial (#2465) is given none, but a template that places `{{ memory }}` still renders.
      ...(this.memoryBrief && rc.state.run.evalTrial ? { memoryBrief: async () => undefined } : {}),
      ...(this.memoryBrief && !this.memoryWithheld(rc)
        ? {
            memoryBrief: () =>
              this.memoryBrief!({
                runId: rc.id,
                stepRunId: step.id,
                nodeId: step.nodeId,
                ...(this.contextGenerations.has(rc)
                  ? { run: { memory: this.contextGenerations.get(rc)!.snapshot.config.memory ?? {} } }
                  : {}),
              }).catch((error: unknown) => {
                this.logger.warn("memory brief not composed", {
                  runId: rc.id,
                  stepRunId: step.id,
                  error: error instanceof Error ? error.message : String(error),
                });
                return undefined;
              }),
          }
        : {}),
      ...(this.stores.media && featureEnabled("remote-files")
        ? { keepMedia: runMediaKeeper(rc, this.stores.media, this.clock) }
        : {}),
      // The `step.completing` gate (#1941), only when a gate is registered there.
      ...(this.lifecycleGates?.has("step.completing")
        ? {
            completionGate: stepCompletingGate(this.lifecycleGates, {
              runId: rc.id,
              stepRunId: step.id,
              now: () => this.clock.isoNow(),
              redact: (text) => rc.redactSecrets(text),
              signal: rc.abort.signal,
              retried: ({ gates, followUp }) =>
                rc.logger.info("step.completing asked for another try", {
                  runId: rc.id,
                  stepRunId: step.id,
                  gates: [...gates],
                  followUp,
                }),
            }),
          }
        : {}),

      async emit(event) {
        await rc.emit(event);
      },
      async evalContext(extra) {
        const vars = rc.state.run.vars;
        const selected =
          typeof vars.planId === "string"
            ? vars.planId
            : typeof vars.plan === "string"
              ? vars.plan
              : self.plan.defaults.planKey;
        const plan = (await self.plan.planForRun(rc.state.run)) ?? (await self.plan.getPlan(selected));
        const riskMatrix = plan?.riskMatrix ?? RiskMatrixConfigSchema.parse(self.plan.defaults.riskMatrix);
        return rc.evalContext({ step, riskMatrix, ...(extra ?? {}) });
      },
      async evaluate(expr, extra) {
        return evaluateExpression(expr, await ctx.evalContext(extra));
      },
      async render(body, extra) {
        return renderTemplate(body, await ctx.evalContext(extra), { partials: ctx.templates.partials });
      },
      async resolveInputs(refs) {
        const resolved = await self.resolveInputs(rc, refs);
        // Record what the step actually read: `step.started` was appended before the executor ran,
        // so the ids are only known here (see the `step.inputs` event).
        const ids = resolved.filter((a): a is ResolvedArtifact => a !== undefined).map((a) => a.id);
        const fresh = [...new Set(ids)].filter((id) => !step.inputArtifactIds.includes(id));
        if (fresh.length) await rc.emit({ type: "step.inputs", payload: { stepRunId: step.id, artifactIds: fresh } });
        return resolved;
      },
      recordArtifact: (spec, content, extra) => self.recordArtifact(rc, step, spec, content, extra ?? {}),
      recordBinaryArtifact: (spec, bytes, extra) => self.recordBinaryArtifact(rc, step, spec, bytes, extra ?? {}),
      async runChild(target, options) {
        // A re-attempted (resumed) container step re-attaches to the children its interrupted
        // attempt already spawned for this branch: finished ones are reused as-is, unfinished
        // ones are resumed from their own logs. Only branches never started get a new run.
        const resumedId = self.interruptedChild(rc, step, options.branch);
        const childId =
          resumedId ??
          (await rc.withOwnership(() =>
            self.startRun({
              ...("workflow" in target
                ? { workflowId: target.workflow }
                : {
                    inline: {
                      graph: target.graph,
                      id: target.inlineId,
                      version: rc.definition.version,
                      // The enclosing workflow's scope (#335). A registered child workflow
                      // (`workflowId` above) runs under its own definition's instead.
                      ...(rc.definition.capabilities ? { capabilities: rc.definition.capabilities } : {}),
                    },
                  }),
              parentRunId: rc.id,
              parentStepRunId: step.id,
              // An inline graph is part of this run's launch (#363): the secrets its steps hand
              // their agents are the ones this run's launch chose, sealed in its record, never
              // whatever the working vars or a loop or branch overlay say by now. A registered
              // child workflow is admitted on its own inputs instead.
              vars: {
                ...rc.state.run.vars,
                ...(options.vars ?? {}),
                ...("workflow" in target ? {} : self.launchSecretSelection(rc, target.graph)),
              },
              ...(options.workspace
                ? { workspace: options.workspace }
                : options.workItemId
                  ? {}
                  : { workspace: rc.workspace }),
              ...(options.workItemId ? { workItemId: options.workItemId } : {}),
              ...(rc.state.run.requestId ? { requestId: rc.state.run.requestId } : {}),
              ...(options.overrides
                ? { overrides: options.overrides }
                : rc.state.run.overrides
                  ? { overrides: rc.state.run.overrides }
                  : {}),
            }),
          ));
        if (resumedId)
          rc.logger.info("child re-attached", {
            step: step.nodeId,
            child: childId,
            ...(options.branch ? { branch: options.branch } : {}),
          });
        await rc.emit({
          type: "child.spawned",
          payload: {
            stepRunId: step.id,
            childRunId: childId,
            ...(options.branch ? { branch: options.branch } : {}),
            ...(options.workItemId ? { workItemId: options.workItemId } : {}),
            ...(resumedId ? { resumed: true } : {}),
          },
        });
        const closing: Promise<void>[] = [];
        const end = (reason: string, actor?: MutationActor) => {
          // An interrupted tree stops as a whole and writes nothing: a child is not cancelled with it.
          if (rc.interrupted) return;
          closing.push(self.cancelChild(rc, childId, reason, actor));
        };
        const onAbort = () => end("parent cancelled", rc.cancelActor);
        // The caller may also cancel this one child on its own (e.g. a fail-fast parallel
        // abandoning the siblings of a branch that already decided the join).
        const own = options.signal;
        const onOwnAbort = () => end(typeof own?.reason === "string" ? own.reason : "cancelled by parent step");
        // Either may have been aborted while the child was being created (#2665).
        if (rc.abort.signal.aborted) onAbort();
        else rc.abort.signal.addEventListener("abort", onAbort, { once: true });
        if (own?.aborted) onOwnAbort();
        else own?.addEventListener("abort", onOwnAbort, { once: true });
        try {
          await Promise.all(closing);
          await self.run(childId).catch(async (error: unknown) => {
            // A cancel from here may hold the lease of a child that had not attached yet, to close it.
            // That is this step's own doing, not another interpreter.
            if (!closing.length || !isOrreryError(error, "RUN_LEASED")) throw error;
            await Promise.all(closing);
            if (!isTerminal(await self.executionState(childId))) throw error;
          });
          const childInputs = await self.stores.execution.getInputs(childId);
          if (childInputs) await rc.inheritSensitivity(childInputs);
          const result = await self.executionState(childId);
          await rc.emit({
            type: "child.finished",
            payload: {
              stepRunId: step.id,
              childRunId: childId,
              status: result.run.status,
              ...(result.run.outcome ? { outcome: result.run.outcome } : {}),
            },
          });
          return result;
        } finally {
          rc.abort.signal.removeEventListener("abort", onAbort);
          own?.removeEventListener("abort", onOwnAbort);
        }
      },
      openSession: async (selector, options) => {
        const opened = await self.openSession(rc, step, selector, options);
        // The step's participant registers (or moves to the next generation) once its session
        // opened and the delivery mode can be read from what it serves (#373).
        if (peer)
          await peer.opened(opened.session, opened.session.agentId).catch(async (error: unknown) => {
            await opened.release();
            throw error;
          });
        // Steerable while this step holds it (#1144); a pooled session is held by one step at a time.
        const letGo = self.liveSessions.hold({
          runId: rc.id,
          stepRunId: step.id,
          session: opened.session,
          emit: (event) => rc.emit(event),
          // A person's words reach the step only through its live delivery (#1888), when it has
          // an operator one; a collaboration step's peer delivery stays the peers' (#1890).
          ...(live && !peer ? { live } : {}),
        });
        // The participant's presence counts this step's turns on it while they run (#2254).
        const session = peer ? peer.tracked(opened.session) : opened.session;
        return {
          ...opened,
          // A limited run's every prompt is counted (#2443), whichever executor sends it.
          session: turns ? countedSession(session, turns) : session,
          release: async () => {
            // A live control begun under this step, and the put-back of what it changed, finish before
            // the session can reach another step (Cal on PR 1639).
            await letGo();
            // Its turns are no longer this step's: a shim call now finds no live turn (#1855).
            peer?.sessionReleased(opened.session);
            await opened.release();
          },
        };
      },
      prepareFork: (fork) => self.prepareFork(rc, step, fork),
      resolveSubagents: (defs) => self.resolveSubagents(rc, step, defs),
    };
    return ctx;
  }

  /** Cancel a child run of `rc`, for as long as it is attaching here (#2665). Never rejects. */
  private async cancelChild(
    rc: RunContext,
    childId: string,
    reason: string,
    actor: MutationActor | undefined,
  ): Promise<void> {
    const again = async () => {
      for (;;) {
        try {
          return await this.cancel(childId, reason, actor);
        } catch (error) {
          // An attachment that hangs may still get on, and nobody would cancel the child then.
          if (!isOrreryError(error, "RUN_LEASED") || this.halted) throw error;
          if (!this.attachmentHolding(childId, error)) throw error;
        }
      }
    };
    try {
      await this.cancelStanding(childId, () => this.cancelNow(childId, reason, actor, undefined), again);
    } catch (error) {
      // Driven by another process, or this one is stopping: the child is not ours to close.
      rc.logger.warn("could not cancel a child run", { child: childId, error: describeError(error) });
    }
  }

  /**
   * Find the child run that an earlier, interrupted attempt of this step spawned for `branch`.
   * Prior attempts of a node are its contiguous predecessors in `stepOrder` with descending
   * attempt numbers; a later visit of the same node through a graph back-edge starts again at
   * attempt 1, so it never picks up children from an earlier visit. Children already attached
   * to the current attempt are skipped so one prior child is claimed at most once.
   */
  private sessionOrigin(rc: RunContext): SessionOrigin {
    const generation = this.contextGenerations.get(rc);
    const incoming = rc.state.run.origin ? { incoming: "delegation" as const } : {};
    return generation
      ? {
          runId: rc.id,
          generationId: generation.snapshot.id,
          remotes: generation.snapshot.config.remotes,
          review: generation.snapshot.config.review,
          ...incoming,
          signal: rc.abort.signal,
        }
      : { runId: rc.id, ...incoming, signal: rc.abort.signal };
  }

  private interruptedChild(rc: RunContext, step: StepRun, branch: string | undefined): string | undefined {
    if (step.attempt <= 1) return undefined;
    const claimed = new Set(step.childRunIds);
    const order = rc.state.stepOrder;
    let i = order.indexOf(step.id) - 1;
    for (let attempt = step.attempt - 1; i >= 0 && attempt >= 1; i--, attempt--) {
      const prev = rc.state.steps[order[i]!];
      if (!prev || prev.nodeId !== step.nodeId || prev.attempt !== attempt) break;
      for (let c = prev.children.length - 1; c >= 0; c--) {
        const link = prev.children[c]!;
        if (link.branch === branch && !claimed.has(link.runId)) return link.runId;
      }
    }
    return undefined;
  }

  // ---------------------------------------------------------------- artifacts

  /** Returns one entry per ref (undefined for unresolved optional refs) so callers can pair results with refs by position. */
  private async resolveInputs(rc: RunContext, refs: ArtifactRef[]): Promise<(ResolvedArtifact | undefined)[]> {
    const visible = await rc.visibleArtifacts();
    const out: (ResolvedArtifact | undefined)[] = [];
    for (const ref of refs) {
      let found: Artifact | undefined;
      if (ref.fromNode) {
        const step = Object.values(rc.state.steps)
          .filter((s) => s.nodeId === ref.fromNode && s.status === "completed")
          .sort((a, b) => (a.completedAt ?? "").localeCompare(b.completedAt ?? ""))
          .pop();
        const ids = step?.result?.artifactIds ?? [];
        found = ids
          .map((id) => rc.state.artifacts[id])
          .find((a) => a && (!ref.kind || a.kind === ref.kind) && (!ref.name || a.name === ref.name));
      } else if (ref.name) {
        found = visible.get(ref.name);
      } else if (ref.kind) {
        found = [...visible.values()]
          .filter((a) => a.kind === ref.kind)
          .sort((a, b) => a.createdAt.localeCompare(b.createdAt))
          .pop();
      }
      if (!found) {
        if (ref.required)
          throw new OrreryError("ARTIFACT_MISSING", `required input artifact not found: ${JSON.stringify(ref)}`);
        out.push(undefined);
        continue;
      }
      const content = isBinaryMediaType(found.mediaType)
        ? describeBinaryArtifact(found)
        : await this.stores.artifacts.content(found.id);
      out.push({ ...found, content });
    }
    return out;
  }

  private async recordArtifact(
    rc: RunContext,
    step: StepRun,
    spec: ArtifactSpec,
    content: string,
    extra: ArtifactProvenanceInput & {
      check?: (stored: string) => string | undefined;
      json?: unknown;
    },
  ): Promise<Artifact> {
    const { extractStructuredData } = await import("@orrery/core");
    // Structured data is redacted as data, keys included, before it becomes text (#1137): its
    // JSON form can spell a secret differently from the value the run knows.
    if (extra.json !== undefined) content = JSON.stringify(rc.redactRuntimeSecrets(extra.json, true), null, 2);
    // A secret value a session of this run read (#336) is replaced before anything is derived
    // or written: the stored body, its digest and byte count, its structured data, and what
    // planning takes from it all describe the redacted text. The agent's own file in the
    // workspace is the agent's, and is left as it wrote it.
    content = rc.redactRuntimeSecrets(content);
    // A caller's check sees exactly these bytes, which are what is stored and what data comes from.
    const refused = extra.check?.(content);
    if (refused !== undefined)
      throw new OrreryError("ARTIFACT_INVALID", refused, { stepRunId: step.id, kind: spec.kind });
    const mediaType = spec.mediaType ?? (extra.path?.endsWith(".json") ? "application/json" : "text/markdown");
    return this.storeArtifact(rc, step, spec, extra, {
      content,
      mediaType,
      // Bytes, not characters (#226): `size` is what `artifacts.get` quotes when it declines
      // a body, and what a store's blob actually occupies. The two differ on any artifact
      // that is not pure ASCII, which is most prose with a dash in it.
      size: Buffer.byteLength(content, "utf8"),
      data: extractStructuredData(content, mediaType),
    });
  }

  /**
   * Record a body that is not text (#2535), byte for byte. A secret value in it cannot be
   * replaced as in a text body, so it is refused before anything is derived or written.
   */
  private async recordBinaryArtifact(
    rc: RunContext,
    step: StepRun,
    spec: ArtifactSpec & { mediaType: string },
    bytes: Uint8Array,
    extra: ArtifactProvenanceInput,
  ): Promise<Artifact> {
    if (rc.holdsRuntimeSecret(bytes)) throw new BinaryHoldsSecret({ stepRunId: step.id, kind: spec.kind });
    return this.storeArtifact(rc, step, spec, extra, {
      content: bytes,
      mediaType: spec.mediaType,
      size: bytes.byteLength,
      data: {},
    });
  }

  /** Store a body as it is and record it as `step`'s artifact, then let planning read its data. */
  private async storeArtifact(
    rc: RunContext,
    step: StepRun,
    spec: ArtifactSpec,
    extra: ArtifactProvenanceInput,
    body: { content: string | Uint8Array } & Pick<Artifact, "mediaType" | "size" | "data">,
  ): Promise<Artifact> {
    const name = spec.name ?? spec.kind;
    const artifact: Artifact = {
      id: newId("art", this.clock.now()),
      kind: spec.kind,
      name,
      mediaType: body.mediaType,
      contentHash: sha256(body.content),
      size: body.size,
      version: await rc.nextArtifactVersion(name),
      producedBy: {
        runId: rc.id,
        stepRunId: step.id,
        nodeId: step.nodeId,
        hostId: rc.workspace.hostId,
        ...(extra.agentSessionId ? { agentSessionId: extra.agentSessionId } : {}),
        ...(extra.agentId ? { agentId: extra.agentId } : {}),
      },
      parents: extra.parents ?? [],
      data: body.data,
      createdAt: this.clock.isoNow(),
      ...(extra.path ? { path: extra.path } : {}),
    };
    await rc.emit({ type: "artifact.recorded", payload: { stepRunId: step.id, artifact } }, () =>
      this.stores.artifacts.put(artifact, body.content),
    );
    // Planning intake happens inline so the next node sees risks/decisions/dependencies this artifact carried.
    const rejected = await rc.withOwnership(() => this.plan.onArtifactRecorded(rc.state.run, artifact));
    if (rejected.length)
      await rc.emit({
        type: "plan.signals.rejected",
        payload: { stepRunId: step.id, artifactId: artifact.id, issues: rejected },
      });
    return artifact;
  }

  // ----------------------------------------------------------------- sessions

  /**
   * The step's MCP servers and skills (#335), resolved the way the launch preflight and the
   * launch record did. A step that no longer resolves, or whose skills no longer hash to what
   * the launch recorded, is refused before any process starts: a run is pinned to its config
   * generation, so only skill files on disk can change under it.
   */
  /** The output schema of a step that asks for a typed result (#1137), if it does. */
  private stepOutputSchema(rc: RunContext, step: StepRun): Record<string, unknown> | undefined {
    const node = rc.definition.nodes[step.nodeId];
    return node?.type === "agent" ? node.output?.schema : undefined;
  }

  /**
   * The environment a step's `secretEnv` adds (#363): each variable as a reference to the
   * secret its `secret` launch input names, sorted by variable. Never a value: the reference is
   * read on the agent's host at session open, under the run owner's grant. A step whose input
   * names no secret, or whose agent delegates to another daemon, is refused before anything starts.
   */
  /**
   * The agent's `claudeCode` with a step's `limits` (#1138) folded in, the lower cap winning,
   * or undefined for a step that sets none. Only Claude Code on the SDK route enforces caps,
   * so a capped step for any other agent is refused before anything starts, never run uncapped.
   */
  private stepCaps(
    step: StepRun,
    node: NodeDef | undefined,
    agent: AgentSpec,
    orrery?: StepLimits,
  ): AgentSpec["claudeCode"] | undefined {
    const own = node?.type === "agent" ? node.limits : undefined;
    const limits = orrery ? lowerLimits(own, orrery) : own;
    if (!limits) return undefined;
    if (agent.driver !== "claude-agent-sdk")
      throw new OrreryError(
        "CONFIG_INVALID",
        `step '${step.nodeId}' sets limits, which only an agent with driver: claude-agent-sdk enforces; agent ${agent.id} cannot`,
        { nodeId: step.nodeId, agentId: agent.id, reason: "unsupported" },
      );
    const lower = (a: number | undefined, b: number | undefined) =>
      a === undefined ? b : b === undefined ? a : Math.min(a, b);
    const maxTurns = lower(agent.claudeCode?.maxTurns, limits.maxTurns);
    const maxBudgetUsd = lower(agent.claudeCode?.maxBudgetUsd, limits.maxBudgetUsd);
    return {
      ...agent.claudeCode,
      ...(maxTurns !== undefined ? { maxTurns } : {}),
      ...(maxBudgetUsd !== undefined ? { maxBudgetUsd } : {}),
    };
  }

  private stepSecretEnv(rc: RunContext, step: StepRun, agent: AgentSpec): Record<string, SecretRef> | undefined {
    const node = rc.definition.nodes[step.nodeId];
    const mapping = node?.type === "agent" ? node.secretEnv : undefined;
    if (!mapping || Object.keys(mapping).length === 0) return undefined;
    if (agent.type === "orrery-daemon")
      throw new OrreryError(
        "CONFIG_INVALID",
        `step '${step.nodeId}' hands its agent secret environment variables, which a step delegated to another daemon cannot take`,
        { nodeId: step.nodeId, reason: "unsupported" },
      );
    const env: Record<string, SecretRef> = {};
    for (const name of Object.keys(mapping).sort()) {
      const input = mapping[name]!;
      // The selection recorded with the launch, in the private execution store: never the run's
      // working vars, which steps may change after the launch was checked.
      const id = rc.launchVar(input);
      if (typeof id !== "string" || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/.test(id))
        throw new OrreryError(
          "CONFIG_INVALID",
          `step '${step.nodeId}' maps ${name} to launch input '${input}', which names no secret`,
          { nodeId: step.nodeId, variable: name, input, reason: "missing" },
        );
      env[name] = { secret: id };
    }
    return env;
  }

  private stepCapabilities(
    rc: RunContext,
    step: StepRun,
    agent: AgentSpec,
  ): {
    mcpServers: AgentSpec["mcpServers"];
    catalog: ResolvedMcpServer[];
    skills: CapabilityManifest["skills"];
    key: string;
  } {
    const registry = this.contextGenerations.get(rc)?.agents ?? this.agents;
    const node = rc.definition.nodes[step.nodeId];
    const resolved = resolveNodeCapabilities({
      registry,
      agent,
      workflow: rc.definition.capabilities,
      nodeId: step.nodeId,
      node: nodeCapabilityScope(node).scope,
      digests: true,
    });
    const issues = [
      ...resolved.errors,
      ...deliveryIssues(resolved, `workflow.nodes.${step.nodeId}`, {
        catalog: this.capabilityUse !== undefined,
      }),
    ];
    if (issues.length) throw capabilityRefusal(step.nodeId, issues);
    const redacted = redactCapabilityManifest(resolved.manifest);
    const key = capabilityManifestKey(redacted);
    const recorded = rc.state.run.provenance?.selections.find((s) => s.nodeId === step.nodeId);
    // Records from before #335 carry no manifest, and nothing to compare.
    if (recorded?.capabilities && capabilityManifestKey(recorded.capabilities) !== key)
      throw new OrreryError(
        "CONFIG_INVALID",
        `capabilities for step '${step.nodeId}' changed since the run was launched; a skill's files were edited. Start a new run to use the edited skill`,
        { nodeId: step.nodeId, launched: recorded.capabilities, now: redacted },
      );
    return {
      mcpServers: resolved.manifest.mcpServers.map((m) => m.server),
      catalog: resolved.manifest.mcpServers.filter((m) => m.catalog),
      skills: resolved.manifest.skills,
      key,
    };
  }

  /**
   * Before a session is given catalog capabilities (#337): the run's owner must hold one
   * current credential granting the whole selected set (each server as defined now, on this
   * agent's host and endpoint; each skill with exactly its content). Then each server's
   * command is resolved on that host to the executable the agent is handed, so the agent
   * starts exactly what was checked and does not search again, and each skill is read once
   * from the daemon's disk for delivery, hashed over the bytes that will be sent. Any failure
   * refuses the step before anything is spawned, naming the step and the entry. Nothing is
   * installed, and no other host is tried.
   *
   * Only a server whose command is a trusted executable there (`TRUSTED_EXECUTABLE_POLICY`)
   * is covered by a grant naming it.
   *
   * The first decision, before the host is probed, takes an absolute command at its word, so
   * a run with no grant at all never probes anything. It is not the one that counts: the
   * returned `authorize` asks again with what the probe found, and is asked again at every
   * point where the capabilities are delivered or used (after the slot wait, immediately
   * before `session/new`, before each prompt), so authority revoked during any wait stops them.
   *
   * Returns the session's servers with each catalog server's command replaced by that path,
   * the skills' content to deliver, and `authorize`.
   */
  private async deliverCatalog(
    rc: RunContext,
    step: StepRun,
    agent: AgentSpec,
    host: AgentHost,
    capabilities: {
      mcpServers: AgentSpec["mcpServers"];
      catalog: ResolvedMcpServer[];
      skills: CapabilityManifest["skills"];
    },
  ): Promise<{ mcpServers: AgentSpec["mcpServers"]; skills: DeliveredSkill[]; authorize?: () => Promise<void> }> {
    const servers = capabilities.catalog;
    const selected = capabilities.skills;
    if (servers.length === 0 && selected.length === 0) return { mcpServers: capabilities.mcpServers, skills: [] };
    const nodePath = `workflow.nodes.${step.nodeId}`;
    const check = this.capabilityUse;
    if (!check)
      throw capabilityRefusal(
        step.nodeId,
        deliveryIssues({ manifest: { mcpServers: servers, skills: selected }, errors: [], warnings: [] }, nodePath, {
          catalog: false,
        }),
      );
    // Read each skill first, so the decision is about exactly the content that will be sent.
    const registry = this.contextGenerations.get(rc)?.agents ?? this.agents;
    const { catalog: definitions, baseDir } = registry.capabilities();
    const skills: DeliveredSkill[] = [];
    const unreadable: CapabilityIssue[] = [];
    // One budget for the whole step, bytes (names included) and files: each read is bounded
    // by what is left of it, not checked after.
    const budget = skillDeliveryBudget();
    for (const skill of selected) {
      const definition = definitions.skills[skill.id];
      const read = definition
        ? readSkillForDelivery(skill.id, definition, baseDir, skill.digest, budget)
        : { error: `skill '${skill.id}' is no longer in the catalog` };
      if ("tooLarge" in read) {
        unreadable.push({
          path: `${nodePath}.capabilities.skills`,
          message: `the selected skills are more than a step may carry in its prompts: ${SKILL_DELIVERY_MAX_BYTES} bytes, names included, and ${SKILL_DELIVERY_MAX_FILES} files and directories, together`,
        });
        break;
      }
      if ("error" in read) unreadable.push({ path: `${nodePath}.capabilities.skills`, message: read.error });
      else skills.push({ id: skill.id, digest: read.digest, files: read.files });
    }
    if (unreadable.length) throw capabilityRefusal(step.nodeId, unreadable);
    const hostBinding = secretHostBinding(host.spec);
    const uses = (trusted: (m: ResolvedMcpServer) => boolean): CapabilityUse[] => [
      ...servers.map((m) => ({
        kind: "mcpServer" as const,
        id: m.id,
        hostId: host.spec.id,
        hostBinding,
        definition: mcpServerDefinitionDigest(m.server),
        trustedExecutable: trusted(m),
      })),
      ...skills.map((skill) => ({ kind: "skill" as const, id: skill.id, digest: skill.digest })),
    ];
    await check({ runId: rc.id, uses: uses((m) => isAbsoluteCommand(m.server.command, host.spec.type)) });
    const unavailable: CapabilityIssue[] = [];
    const resolved = new Map<ResolvedMcpServer["server"], { path: string; trusted: boolean }>();
    for (const m of servers) {
      const found = await resolveMcpServerCommand(host, m.server, { cwd: rc.workspace.cwd, agentEnv: agent.env });
      if ("path" in found) resolved.set(m.server, found);
      else
        unavailable.push({
          path: `${nodePath}.capabilities.mcpServers`,
          message:
            found.reason === "missing"
              ? `MCP server '${m.id}' cannot start on host '${host.spec.id}': command '${m.server.command}' was not found there as an executable file. Install it on that host or remove the server from the selection`
              : `MCP server '${m.id}' could not be checked on host '${host.spec.id}': the host did not answer`,
        });
    }
    if (unavailable.length) throw capabilityRefusal(step.nodeId, unavailable);
    const verified = uses((m) => resolved.get(m.server)!.trusted);
    const authorize = () => check({ runId: rc.id, uses: verified });
    await authorize();
    return {
      mcpServers: capabilities.mcpServers.map((server) => {
        const found = resolved.get(server);
        return found === undefined ? server : { ...server, command: found.path };
      }),
      skills,
      authorize,
    };
  }

  /**
   * The step's view of a session holding catalog capabilities (#337): each prompt asks the
   * use decision again before it is sent, so a step that waited after its session was opened
   * or taken from the pool does not use servers or skills its owner no longer may. A denied
   * pooled session is retired, never handed to another step; the session itself is not
   * changed.
   */
  /**
   * The `secret` inputs an inline graph's steps map in `secretEnv` (#363), with the ids this
   * run's launch sealed for them. An input the launch recorded no value for is left absent, so
   * the child's own preflight refuses it rather than taking a working var's.
   */
  private launchSecretSelection(rc: RunContext, graph: WorkflowGraph): Record<string, unknown> {
    const selection: Record<string, unknown> = {};
    for (const step of agentInstructions(graph))
      for (const input of Object.values(step.secretEnv ?? {})) selection[input] = rc.launchVar(input);
    return selection;
  }

  /** Hand a pooled session to a step; it counts as held until the step lets go (#363). */
  private leasePooled(
    rc: RunContext,
    step: StepRun,
    key: string,
    pooled: NonNullable<ReturnType<Orchestrator["sessions"]["get"]>>,
  ): { session: AgentSession; release: () => Promise<void> } {
    pooled.active++;
    let released = false;
    return {
      session: pooled.session,
      release: async () => {
        if (released) return;
        released = true;
        pooled.active--;
        if (pooled.retiring && pooled.active === 0) await this.closeRetired(rc, pooled);
      },
    };
  }

  /**
   * Take a pooled session out of the pool (#335, #363). Its slot is marked as being given up
   * at once; the session itself closes now if no step holds it, or when the last one lets go.
   */
  private async retireFromPool(
    rc: RunContext,
    step: StepRun,
    key: string,
    pooled: NonNullable<ReturnType<Orchestrator["sessions"]["get"]>>,
  ): Promise<void> {
    if (this.sessions.get(key) === pooled) this.sessions.delete(key);
    pooled.retiring ??= { stepRunId: step.id };
    if (pooled.active === 0) await this.closeRetired(rc, pooled);
    else pooled.slotClosing();
  }

  private async closeRetired(
    rc: RunContext,
    pooled: NonNullable<ReturnType<Orchestrator["sessions"]["get"]>>,
  ): Promise<void> {
    await pooled.close().catch(() => undefined);
    void pooled.returnSlot();
    await rc
      .emit({
        type: "agent.session.closed",
        payload: { stepRunId: pooled.retiring?.stepRunId ?? pooled.current.step.id, sessionId: pooled.session.id },
      })
      .catch(() => undefined);
  }

  private guardCatalogUse(
    rc: RunContext,
    step: StepRun,
    key: string,
    opened: { session: AgentSession; release: () => Promise<void> },
    authorize: (() => Promise<void>) | undefined,
  ): { session: AgentSession; release: () => Promise<void> } {
    if (!authorize) return opened;
    const base = opened.session;
    const session: AgentSession = Object.create(base) as AgentSession;
    session.prompt = async (input, options) => {
      try {
        await authorize();
      } catch (error) {
        await this.retirePooled(rc, step, key, base, "catalog capabilities no longer granted");
        throw error;
      }
      // The check above can take a while, so a stop at the turn limit (#2443) is read again after it.
      if (rc.turnLimit && (await turnLimitStopped(this.stores.execution, rc.turnLimit))) {
        const reason = "stopped at its limit of agent turns";
        await this.stopTree(rc.turnLimit.treeRunId, reason);
        throw new OrreryError("CANCELLED", reason, { promptSent: false });
      }
      return base.prompt(input, options);
    };
    return { session, release: opened.release };
  }

  /**
   * Close a pooled session and take it out of the pool, so no later step is handed it. Does
   * nothing when `session` (or the session a step's view was made from) is not the pooled one.
   */
  private async retirePooled(
    rc: RunContext,
    step: StepRun,
    key: string,
    session: AgentSession,
    why: string,
  ): Promise<void> {
    const pooled = this.sessions.get(key);
    if (!pooled) return;
    let match = false;
    for (let at: object | null = session; at; at = Object.getPrototypeOf(at) as object | null)
      if (at === pooled.session) match = true;
    if (!match) return;
    rc.logger.info(`${why}; retiring the pooled session`, { key });
    this.sessions.delete(key);
    await pooled.close().catch(() => undefined);
    void pooled.returnSlot();
    await rc
      .emit({ type: "agent.session.closed", payload: { stepRunId: step.id, sessionId: pooled.session.id } })
      .catch(() => undefined);
  }

  /** The refusal for a step whose agent cannot be given its skills (#337). */
  private embeddedContextRefusal(step: StepRun, agent: AgentSpec, skills: DeliveredSkill[]): OrreryError {
    return capabilityRefusal(step.nodeId, [
      {
        path: `workflow.nodes.${step.nodeId}.capabilities.skills`,
        message: `agent '${agent.id}' does not accept embedded context in its prompts (ACP promptCapabilities.embeddedContext), so Orrery cannot give it skill${
          skills.length > 1 ? "s" : ""
        } ${skills.map((s) => `'${s.id}'`).join(", ")}. Remove them from the selection, or use an agent that accepts them`,
      },
    ]);
  }

  /**
   * The step's view of its session (#337): every prompt it sends carries its skills first, as
   * ACP `resource` blocks with their text inline. Only an agent that said at `initialize` it
   * accepts embedded context gets them; any other refuses the step, with no fallback to
   * leaving them out or pasting them in as plain text. A pooled session is never changed
   * itself, so a later step with other skills gets only its own.
   */
  private withSkills(
    rc: RunContext,
    step: StepRun,
    agent: AgentSpec,
    key: string,
    opened: { session: AgentSession; release: () => Promise<void> },
    skills: DeliveredSkill[],
  ): Promise<{ session: AgentSession; release: () => Promise<void> }> {
    if (skills.length === 0) return Promise.resolve(opened);
    return (async () => {
      // ACP startup refuses such an agent before `session/new`; a session factory that does
      // not is refused here, and a pooled session is retired rather than kept for later.
      if (opened.session.promptCapabilities?.embeddedContext !== true) {
        await opened.release().catch(() => undefined);
        await this.retirePooled(rc, step, key, opened.session, "agent does not accept embedded context");
        throw this.embeddedContextRefusal(step, agent, skills);
      }
      const blocks = skillBlocks(skills);
      const base = opened.session;
      const session: AgentSession = Object.create(base) as AgentSession;
      session.prompt = (input, options) =>
        base.prompt(
          [...blocks, ...(typeof input === "string" ? [{ type: "text" as const, text: input }] : input)],
          options,
        );
      return { session, release: opened.release };
    })();
  }

  /**
   * Store what the session's native pre-tool hook reports about each tool call (#1000), when
   * the agent keeps it. Off by default: with `diagnostics.toolCalls` unset or `off`, or a
   * session with no spool, or a store without telemetry, nothing is attached and nothing kept.
   */
  private keepHookTelemetry(
    rc: RunContext,
    agent: {
      id: string;
      diagnostics?:
        { toolCalls: "off" | "keep"; retainDays: number; toolOutputs?: "digest" | "keep" | undefined } | undefined;
    },
    session: AgentSession,
    current: { step: StepRun },
  ): void {
    const spool = session.hookTelemetry;
    const store = this.stores.toolTelemetry;
    if (!store || agent.diagnostics?.toolCalls !== "keep" || rc.state.run.dryRun) return;
    const scope = {
      runId: rc.id,
      sessionId: session.id,
      agentId: agent.id,
      stepRunId: () => current.step.id,
      retainDays: agent.diagnostics.retainDays,
    };
    const redact = <T>(value: T): T => rc.redactSecrets(value);
    if (spool) {
      const stop = attachHookTelemetry({ spool, store, scope, redact, clock: this.clock, logger: rc.logger });
      void session.closed.then(stop, stop);
    }
    // What the agent reports itself beside its tool calls (#1182): hook runs and file diffs, and
    // on the Claude Agent SDK route its audit trail (#1145).
    if (session.onReport) {
      const stop = attachAgentReports({
        session,
        store,
        scope,
        redact,
        clock: this.clock,
        logger: rc.logger,
        keepOutputs: agent.diagnostics.toolOutputs === "keep",
      });
      const end = () => void stop();
      void session.closed.then(end, end);
    }
  }

  /**
   * The project memory server for a session of run `rc` by agent `agentId` (#1398, #1401), with
   * the tools the source offers the run now, or nothing. Each call asks the source again.
   */
  private memoryToolServers(
    rc: RunContext,
    agentId: string,
    current: { step: StepRun },
    sessionId: () => string,
  ): LocalMcpServer[] | undefined {
    const source = this.memoryTools;
    if (!source || this.memoryWithheld(rc)) return undefined;
    const offered = source.offered(this.memorySearchRun(rc));
    if (!offered.search && !offered.marks) return undefined;
    const marksOn = () => source.offered(this.memorySearchRun(rc)).marks;
    const clip = (value: string, max: number) => (value.length > max ? value.slice(0, max) : value);
    return [
      memoryToolsServer({
        ...(offered.search
          ? {
              search: (query: string, limit: number | undefined, signal: AbortSignal) =>
                source.search({ runId: rc.id, run: this.memorySearchRun(rc), query, limit, signal }),
            }
          : {}),
        ...(offered.marks
          ? {
              // A mark is agent output: redacted as the run's log is, and kept on the step only.
              // Written under the run's write lock only while the call, its turn and the opt-in hold.
              mark: async (mark: { label: string; line?: string | undefined }, commit: () => void) => {
                if (!marksOn()) return "off" as const;
                const label = clip(rc.redactSecrets(mark.label), MEMORY_MARK_LABEL_CHARS);
                const line =
                  mark.line === undefined ? undefined : clip(rc.redactSecrets(mark.line), MEMORY_MARK_LINE_CHARS);
                try {
                  await rc.emit(
                    {
                      type: "agent.memory.marked",
                      payload: {
                        stepRunId: current.step.id,
                        sessionId: sessionId(),
                        label,
                        ...(line !== undefined && line !== "" ? { line } : {}),
                      },
                    },
                    async () => {
                      if (!marksOn()) throw new MemoryToolOff();
                      commit();
                    },
                  );
                } catch (error) {
                  if (error instanceof MemoryToolOff) return "off" as const;
                  throw error;
                }
                return "recorded" as const;
              },
              // A proposal is agent output too: its text redacted, a topic holding a secret dropped.
              propose: async (note: MemoryProposal, commit: () => void) => {
                if (!marksOn()) return "off" as const;
                const topic = note.topic !== undefined && !rc.holdsProtectedValue(note.topic) ? note.topic : undefined;
                try {
                  const proposed = await source.propose({
                    runId: rc.id,
                    run: this.memorySearchRun(rc),
                    agentId,
                    note: {
                      kind: note.kind,
                      text: rc.redactSecrets(note.text),
                      ...(note.why !== undefined ? { why: rc.redactSecrets(note.why) } : {}),
                      ...(topic !== undefined ? { topic } : {}),
                    },
                    guard: () => {
                      if (!marksOn()) throw new MemoryToolOff();
                      commit();
                    },
                  });
                  return proposed ?? ("off" as const);
                } catch (error) {
                  if (error instanceof MemoryToolOff) return "off" as const;
                  throw error;
                }
              },
            }
          : {}),
      }),
    ];
  }

  /** Whether Orrery's project memory tools would be offered to a session of `rc` now (#1398). */
  private memoryToolsOffered(rc: RunContext): boolean {
    const source = this.memoryTools;
    if (!source || this.memoryWithheld(rc)) return false;
    const offered = source.offered(this.memorySearchRun(rc));
    return offered.search || offered.marks;
  }

  /**
   * Whether run `rc` gets no ordinary brief and no memory tools. Two kinds do not:
   *
   * - A run of an eval trial (#2465): what was learned before must not change its result, and
   *   nothing is learned from it.
   * - A run that is, or runs under, a memory consolidation (#1402). What its agent is shown is kept
   *   in the run's record for the request's readers, who may hold no memory access, so it sees only
   *   the consolidation's own record and shareable notes (`shownNotes`), never what a brief or
   *   `memory_search` could add. Its launch vars or its working vars name the request; either
   *   withholds, and so does an ancestor's.
   */
  private memoryWithheld(rc: RunContext): boolean {
    if (rc.state.run.evalTrial) return true;
    const seen = new Set<string>();
    for (let at: RunContext | undefined = rc; at && !seen.has(at.id);) {
      seen.add(at.id);
      if (
        at.launchVar(MEMORY_CONSOLIDATION_VAR) !== undefined ||
        Object.hasOwn(at.state.run.vars, MEMORY_CONSOLIDATION_VAR)
      )
        return true;
      const parent: string | undefined = at.state.run.parentRunId;
      at = parent ? this.live.get(parent) : undefined;
    }
    return false;
  }

  /**
   * The cap a memory consolidation (#1402) puts on an agent step of run `rc`: what the
   * consolidation that `rc` is, or runs under, may still spend. Undefined outside one and with no
   * cap; refused when nothing is left, before anything starts.
   */
  private async consolidationLimits(
    rc: RunContext,
    step: StepRun,
  ): Promise<{ limits: StepLimits; release: () => void } | undefined> {
    // Cheap first: only a run that is, or runs under, a consolidation reads its record here.
    if (!this.consolidationBudget || !this.memoryWithheld(rc)) return undefined;
    // The root of `rc`'s tree, as recorded at creation: a consolidation is a root run Orrery
    // started itself (no actor, no origin) with the launch var naming its request.
    const seen = new Set<string>();
    let runId = rc.id;
    let created: OrreryEvent | undefined;
    for (;;) {
      if (seen.has(runId)) return undefined;
      seen.add(runId);
      [created] = await this.stores.events.readTypes(runId, ["run.created"]);
      if (created?.type !== "run.created") return undefined;
      if (created.payload.parentRunId === undefined) break;
      runId = created.payload.parentRunId;
    }
    if (created.payload.actor !== undefined || created.payload.origin !== undefined) return undefined;
    const root = runId === rc.id ? rc : this.live.get(runId);
    const launch = root?.launchVar(MEMORY_CONSOLIDATION_VAR) ?? created.payload.vars[MEMORY_CONSOLIDATION_VAR];
    if (launch === undefined) return undefined;
    const generation = (root && this.contextGenerations.get(root)) ?? this.contextGenerations.get(rc);
    const reservation = await this.consolidationBudget({
      runId,
      stepRunId: step.id,
      launch,
      admitted: generation ? { memory: generation.snapshot.config.memory } : undefined,
    });
    if (reservation === undefined) return undefined;
    if (!(reservation.maxBudgetUsd > 0)) {
      reservation.release();
      throw new OrreryError(
        "AGENT_CAP_REACHED",
        "this request's memory consolidation has spent or reserved all of its budget (memory.consolidate.maxBudgetUsd), so no agent starts",
        { reason: "budget-cap", scope: "memory-consolidation" },
      );
    }
    return { limits: { maxBudgetUsd: reservation.maxBudgetUsd }, release: reservation.release };
  }

  /** The `memory` settings run `rc` was admitted under, as the brief reads them. */
  private memorySearchRun(rc: RunContext): MemorySearchRun {
    const generation = this.contextGenerations.get(rc);
    return generation ? { memory: generation.snapshot.config.memory ?? {} } : undefined;
  }

  /** A child's values redact its ancestors too: a child's result is written to its parent's log. */
  private rememberSecrets(rc: RunContext, values: readonly string[]): void {
    const seen = new Set<string>();
    for (let at: RunContext | undefined = rc; at && !seen.has(at.id);) {
      seen.add(at.id);
      at.addRuntimeSecrets(values);
      const parent: string | undefined = at.state.run.parentRunId;
      at = parent ? this.live.get(parent) : undefined;
    }
  }

  /**
   * What a step that forks an earlier step's session (#1140) opens: the source step's session
   * (from the run's log), the point to branch at, and a checkout of its own from the run's
   * workspace provider. Refused before anything starts when the source step never completed, its
   * session cannot be forked, the history it would copy holds anything the fork step is not
   * entitled to, or the provider gives a fork no checkout of its own. Incubating (`session-fork`).
   */
  /**
   * A fork copies its source's transcript, so it may hold only what the fork step itself is
   * entitled to (#1140 review). Every step whose turns ran on the source session up to the fork
   * point is checked; the fork is refused when one had secret inputs of its own (`secretEnv`),
   * other MCP servers or skills than the fork step gets, or a protected (redacted) prompt.
   */
  private checkForkAuthority(
    rc: RunContext,
    step: StepRun,
    sessionId: string,
    agentId: string,
    events: readonly OrreryEvent[],
    sourceStepRunId: string,
    at: "start" | "end",
  ): void {
    const hold = (why: string, stepRunId: string) =>
      new OrreryError(
        "NOT_SUPPORTED",
        `step ${step.nodeId} cannot fork that session: its history ${why}, which this step is not given`,
        { stepRunId: step.id, sourceStepRunId: stepRunId },
      );
    const turns = events.filter(
      (e): e is Extract<OrreryEvent, { type: "agent.turn.started" }> =>
        e.type === "agent.turn.started" && e.payload.sessionId === sessionId,
    );
    const sourceTurns = turns.filter((e) => e.payload.stepRunId === sourceStepRunId);
    const end = at === "start" ? turns.indexOf(sourceTurns[0]!) : turns.indexOf(sourceTurns.at(-1)!) + 1;
    const copied = turns.slice(0, end);
    const registry = (this.contextGenerations.get(rc)?.agents ?? this.agents).withOverrides(rc.state.run.overrides);
    const agent = registry.resolve({ id: agentId }).agent;
    const own = this.stepCapabilities(rc, step, agent).key;
    for (const stepRunId of new Set(copied.map((e) => e.payload.stepRunId))) {
      const earlier = rc.state.steps[stepRunId];
      if (!earlier) throw hold("comes from a step this run does not hold", stepRunId);
      const node = rc.definition.nodes[earlier.nodeId];
      if (node?.type === "agent" && Object.keys(node.secretEnv ?? {}).length > 0)
        throw hold(`includes step '${earlier.nodeId}', which had secret inputs of its own`, stepRunId);
      if (this.stepCapabilities(rc, earlier, agent).key !== own)
        throw hold(`includes step '${earlier.nodeId}', which had other MCP servers or skills`, stepRunId);
    }
    if (copied.some((e) => e.payload.promptPreview === "[REDACTED]"))
      throw hold("includes a protected prompt", sourceStepRunId);
  }

  private async prepareFork(
    rc: RunContext,
    step: StepRun,
    fork: { from: string; at: "start" | "end" },
  ): Promise<StepFork> {
    const refuse = (code: "NOT_SUPPORTED" | "RUN_STATE", why: string) =>
      new OrreryError(code, `step ${step.nodeId} cannot fork the session of '${fork.from}': ${why}`, {
        stepRunId: step.id,
        from: fork.from,
      });
    // Dark until a fork is verified against the real Claude Code (#1140 review).
    if (!featureEnabled("session-fork"))
      throw refuse("NOT_SUPPORTED", "forking sessions is incubating (ORRERY_INCUBATING=session-fork)");
    const sourceStep = [...rc.state.stepOrder]
      .reverse()
      .map((id) => rc.state.steps[id])
      .find((s) => s?.nodeId === fork.from && s.status === "completed" && !s.reusedFrom);
    if (!sourceStep) throw refuse("RUN_STATE", "that step has not completed in this run");
    const events = await this.stores.events.read(rc.id);
    const started = events.filter(
      (e): e is Extract<OrreryEvent, { type: "agent.turn.started" }> =>
        e.type === "agent.turn.started" && e.payload.stepRunId === sourceStep.id,
    );
    const completed = events.filter(
      (e): e is Extract<OrreryEvent, { type: "agent.turn.completed" }> =>
        e.type === "agent.turn.completed" && e.payload.stepRunId === sourceStep.id,
    );
    const sessionId = started[0]?.payload.sessionId;
    // One session per step: a step whose turns ran on more than one cannot name one to fork.
    if (!sessionId || started.some((e) => e.payload.sessionId !== sessionId))
      throw refuse("RUN_STATE", "that step's turns did not run on one agent session");
    const opened = events.find(
      (e): e is Extract<OrreryEvent, { type: "agent.session.opened" }> =>
        e.type === "agent.session.opened" && e.payload.sessionId === sessionId,
    );
    if (!opened?.payload.acpSessionId) throw refuse("NOT_SUPPORTED", "its agent's sessions cannot be forked");
    let at: string | undefined;
    let empty = false;
    if (fork.at === "start") {
      const point = started[0]!.payload.forkPoint;
      if (point === undefined) throw refuse("NOT_SUPPORTED", "its session did not report where its first turn began");
      if (point === null) empty = true;
      else at = point;
    } else {
      at = completed.at(-1)?.payload.forkPoint;
      if (at === undefined) throw refuse("RUN_STATE", "its session did not report where its last turn ended");
    }
    if (!empty) {
      // A source that was itself forked or loaded an earlier conversation carries turns this run
      // log does not stamp with its id, so its whole history cannot be checked: held (#1140).
      const inherited =
        (opened.payload.fork && !opened.payload.fork.empty) ||
        (opened.payload.continuity !== undefined && opened.payload.continuity.mode !== "fresh");
      if (inherited)
        throw new OrreryError(
          "NOT_SUPPORTED",
          `step ${step.nodeId} cannot fork that session: it holds history inherited from another session, which cannot be checked for what this step may see`,
          { stepRunId: step.id, sourceStepRunId: sourceStep.id },
        );
      this.checkForkAuthority(rc, step, sessionId, opened.payload.agentId, events, sourceStep.id, fork.at);
    }
    const generation = this.contextGenerations.get(rc);
    const provider =
      generation && this.generationWorkspaceProvider
        ? this.generationWorkspaceProvider(generation)
        : this.workspaceProvider;
    if (!provider.forkWorkspace)
      throw refuse("NOT_SUPPORTED", `the '${provider.name}' workspace gives a fork no checkout of its own`);
    const workspace = await provider.forkWorkspace({ base: rc.workspace, runId: rc.id, stepRunId: step.id });
    if (workspace.cwd === opened.payload.cwd || workspace.cwd === rc.workspace.cwd)
      throw refuse("RUN_STATE", "the workspace provider gave the fork the source's own checkout");
    return {
      workspace,
      agentId: opened.payload.agentId,
      hostId: opened.payload.hostId,
      // A source step that began with no history: the fork starts fresh, in its own checkout.
      ...(empty
        ? {}
        : {
            open: {
              sessionId: opened.payload.acpSessionId,
              ...(at ? { at } : {}),
              sourceCwd: opened.payload.cwd,
              // The engine opens no session with directories beyond its workspace.
              sourceAdditionalDirectories: [],
            },
          }),
      record: {
        fromStepRunId: sourceStep.id,
        fromSessionId: sessionId,
        ...(at ? { at } : {}),
        point: fork.at,
        ...(empty ? { empty: true as const } : {}),
      },
    };
  }

  /**
   * The roles a step hands its agent as subagents (#1141), each with the rules of the agent that
   * fills it in this run (its overrides included). A role no agent fills refuses the step.
   */
  private resolveSubagents(
    rc: RunContext,
    step: StepRun,
    defs: NonNullable<AgentNode["subagents"]>,
  ): OpenSessionSubagent[] {
    // Dark until role subagents are verified against the real Claude Code (#1141).
    if (!featureEnabled("role-subagents"))
      throw new OrreryError(
        "NOT_SUPPORTED",
        `step ${step.nodeId} gives its agent roles as subagents, which is incubating (ORRERY_INCUBATING=role-subagents)`,
        { stepRunId: step.id },
      );
    const registry = (this.contextGenerations.get(rc)?.agents ?? this.agents).withOverrides(rc.state.run.overrides);
    return defs.map((d) => {
      let filled: AgentSpec;
      try {
        filled = registry.resolve({ role: d.role }).agent;
      } catch {
        throw new OrreryError(
          "CONFIG_INVALID",
          `step ${step.nodeId} gives role '${d.role}' as a subagent, but no agent fills that role`,
          {
            stepRunId: step.id,
            role: d.role,
          },
        );
      }
      return {
        role: d.role,
        agentId: filled.id,
        permissions: filled.permissions,
        description: d.description,
        prompt: d.prompt,
        ...(d.tools ? { tools: d.tools } : {}),
        ...(d.model ? { model: d.model } : {}),
        ...(d.background ? { background: true } : {}),
      };
    });
  }

  /**
   * Open the step's session. A pool agent's step (#1237) whose open fails on its member before
   * anything was sent there (the member cannot be reached, refuses the credential or protocol,
   * or does not have the workflow) tries the pool's next member with room instead; the error
   * names each member it tried once none is left. A retried step bound to the member it went
   * to never moves, and every other agent opens once, as before.
   */
  private async openSession(
    rc: RunContext,
    step: StepRun,
    selector: AgentSelector,
    options: {
      workspace?: Workspace;
      fork?: StepFork;
      subagents?: readonly OpenSessionSubagent[];
      readOnly?: boolean;
    } = {},
  ): Promise<{ session: AgentSession; release: () => Promise<void> }> {
    const tried = new Map<string, OrreryError>();
    for (;;) {
      try {
        return await this.openSessionOnce(rc, step, selector, tried, options);
      } catch (error) {
        const member = poolMemberFailure(error, tried);
        if (member === undefined) throw error;
        tried.set(member.id, member.error);
        rc.logger.warn("pool member could not take the step; trying another", {
          member: member.id,
          error: describeError(error),
        });
      }
    }
  }

  private async openSessionOnce(
    rc: RunContext,
    step: StepRun,
    selector: AgentSelector,
    tried: ReadonlyMap<string, OrreryError>,
    options: { workspace?: Workspace; fork?: StepFork; subagents?: readonly OpenSessionSubagent[]; readOnly?: boolean },
  ): Promise<{ session: AgentSession; release: () => Promise<void> }> {
    // A memory consolidation's spend cap (#1402) is reserved for this step before anything
    // opens, and held until the step lets its session go: a step that never opened one is
    // released at once, and what a released step spent is in the record from then on.
    const reserved = await this.consolidationLimits(rc, step);
    try {
      const opened = await this.openSessionLimited(rc, step, selector, tried, options, reserved?.limits);
      if (!reserved) return opened;
      return {
        session: opened.session,
        release: async () => {
          try {
            await opened.release();
          } finally {
            reserved.release();
          }
        },
      };
    } catch (error) {
      reserved?.release();
      throw error;
    }
  }

  private async openSessionLimited(
    rc: RunContext,
    step: StepRun,
    selector: AgentSelector,
    tried: ReadonlyMap<string, OrreryError>,
    options: { workspace?: Workspace; fork?: StepFork; subagents?: readonly OpenSessionSubagent[]; readOnly?: boolean },
    consolidationLimits: StepLimits | undefined,
  ): Promise<{ session: AgentSession; release: () => Promise<void> }> {
    const fork = options.fork;
    const subagents = options.subagents?.length ? options.subagents : undefined;
    const cwd = fork?.workspace.cwd ?? options.workspace?.cwd ?? rc.workspace.cwd;
    const registry = this.contextGenerations.get(rc)?.agents ?? this.agents;
    const { agent, host } = registry.withOverrides(rc.state.run.overrides).resolve(selector);
    // The other daemon would not know the run it starts is a trial (#2465): it would list it as
    // work, and give it that daemon's project memory.
    if (rc.state.run.evalTrial && agent.type === "orrery-daemon")
      throw new OrreryError(
        "NOT_SUPPORTED",
        `step '${step.nodeId}' delegates to another daemon, which an eval trial cannot do`,
        { nodeId: step.nodeId, agentId: agent.id },
      );
    if (
      rc.workspace.rootProvisioning &&
      (process.platform !== "linux" || !(host instanceof LocalHost) || host.id !== rc.workspace.hostId)
    )
      throw new OrreryError("RUN_STATE", "Owned root workspace requires its matching supported local execution host");
    const key = `${rc.id}:${agent.id}`;
    const model = selectedModel(rc.state.run.overrides, agent);
    const capabilities = this.stepCapabilities(rc, step, agent);
    // `secret` launch inputs the step hands its agent as environment variables (#363).
    const secretEnv = this.stepSecretEnv(rc, step, agent);
    // The step's own caps (#1138), folded into the agent's: refused before anything starts
    // for an agent that cannot enforce them.
    const cappedClaudeCode = this.stepCaps(step, rc.definition.nodes[step.nodeId], agent, consolidationLimits);
    // A typed result (#1137): a driver that takes the schema only when the agent starts (the
    // Claude Agent SDK route) is opened with it, so the step gets a session of its own.
    const outputSchema = this.stepOutputSchema(rc, step);
    // A pooled session carries the servers it was opened with, and the collaboration it was
    // opened under (#376: `peerSelectionKey`, "peers:none" for a step that selects none).
    const sessionShape = `${capabilities.key}|${peerSelectionKey(this.peerSteps.get(step.id)?.participant.input.collaboration)}`;
    // A step that hands its agent a secret gets a process of its own, opened for that step
    // under the grant and the value as they are now, and closed with it (#363): it neither
    // takes a pooled session nor leaves its own in the pool for the next step. A capped step
    // does too (#1138), so that its budget counts from its own start and ends with it.
    // A fork (#1140) is a session of its own too, in its own checkout, never left in the pool.
    // So is a step whose agent runs roles as subagents (#1141): the roles are the step's own.
    // A code review step's session cannot write (#1176): it is opened for the step alone, so
    // no pooled writable session runs the review, and the read-only one serves no later step.
    const readOnly = options.readOnly === true;
    // So is a step that runs in a checkout other than the run's (#1852): its own cwd and sandbox.
    // A peer participant's session (#373, #376) is the step's own too: its `orrery-peers` server
    // and any stdio shim token answer for that one participant, so it is never handed to another
    // step, and a pooled one never serves it. The selection is in the shape all the same, so a
    // session opened under one effective collaboration can never pass for another's.
    const peerSeat = this.peerSteps.get(step.id)?.participant;
    const pooling =
      agent.sessionMode === "per-run" &&
      !options.workspace &&
      !secretEnv &&
      !fork &&
      !outputSchema &&
      !cappedClaudeCode &&
      !subagents &&
      !readOnly &&
      !peerSeat;
    // The transcript a fork branches is kept by the agent that ran it, where it ran.
    if (fork && (fork.agentId !== agent.id || fork.hostId !== host.id))
      throw new OrreryError(
        "NOT_SUPPORTED",
        `step ${step.nodeId} forks a session of agent ${fork.agentId} on host ${fork.hostId}, but runs agent ${agent.id} on host ${host.id}`,
        { stepRunId: step.id },
      );
    // Asked at every open, pooled or not: a revoked grant stops the next step (#337).
    const delivered = await this.deliverCatalog(rc, step, agent, host, capabilities);
    const { mcpServers, authorize } = delivered;
    let pooled = pooling ? this.sessions.get(key) : undefined;
    if (pooled && pooled.capabilities !== sessionShape) {
      // A per-run session carries the MCP servers it was opened with. A step whose scope
      // differs gets its own session rather than a broader or narrower one (#335).
      rc.logger.info("pooled session has other capabilities; reopening it", { agent: agent.id });
      await this.retireFromPool(rc, step, key, pooled);
      pooled = undefined;
    }
    // A step that gets a process of its own retires an idle pooled one first, so the run's
    // ordinary pool never holds the slot that step needs; a pool still in a turn is retired
    // when that turn lets go, never closed under it (#363).
    if (!pooling && agent.sessionMode === "per-run") {
      const idle = this.sessions.get(key);
      if (idle) {
        rc.logger.info("this step gets a session of its own; retiring the pooled one", { agent: agent.id });
        await this.retireFromPool(rc, step, key, idle);
      }
    }
    if (pooled) {
      pooled.current.step = step;
      const now = currentModel(pooled.session);
      // The pooled session is already on the run's model, or has no option to drift in.
      if (model === undefined || now === undefined || now === model)
        return this.withSkills(
          rc,
          step,
          agent,
          key,
          this.guardCatalogUse(rc, step, key, this.leasePooled(rc, step, key, pooled), authorize),
          delivered.skills,
        );
      // It drifted (the agent switched model itself): re-apply rather than run a step on a
      // model the run did not select. An agent that refuses gets a fresh session instead.
      try {
        await applyModel(pooled.session, agent, model);
        await rc.emit({
          type: "agent.update",
          payload: {
            stepRunId: step.id,
            sessionId: pooled.session.id,
            update: { kind: "config_option_update", text: `model re-applied: ${model} (was ${now})` },
          },
        });
        return this.withSkills(
          rc,
          step,
          agent,
          key,
          this.guardCatalogUse(rc, step, key, this.leasePooled(rc, step, key, pooled), authorize),
          delivered.skills,
        );
      } catch (e) {
        if (e instanceof OrreryError && e.code === "AGENT_MODEL_NOT_FOUND") throw e;
        rc.logger.warn("pooled session refused the model; reopening it", { agent: agent.id, model });
        this.sessions.delete(key);
        await pooled.close().catch(() => undefined);
        void pooled.returnSlot();
        await rc
          .emit({ type: "agent.session.closed", payload: { stepRunId: step.id, sessionId: pooled.session.id } })
          .catch(() => undefined);
      }
    }
    const current = { step };
    // The owner's `tool.pre` and `permission.request` hooks (#1939), only when any is declared.
    const hookGate = this.toolHooks?.({
      rc,
      agent,
      hostId: host.spec.id,
      hostType: host.spec.type,
      cwd,
      step: () => current.step,
    });
    const toolHooks = hookGate?.active ? hookGate : undefined;
    // A hook with `coverage: required` is admitted only where every class of call is shown to it or
    // proven absent, as this session's configuration says, never by the route's name alone.
    if (toolHooks && toolHooks.requiredCoverage.length > 0) {
      const coverage = toolHookCoverage({
        driver: agent.driver,
        delegated: agent.type === "orrery-daemon",
        memoryTools: agent.type !== "orrery-daemon" && this.memoryToolsOffered(rc),
        readOnly,
      });
      const uncovered = uncoveredToolCallClasses(coverage);
      if (uncovered.length > 0) {
        const named = toolHooks.requiredCoverage.map((h) => h.hookRef);
        throw new OrreryError(
          "NOT_SUPPORTED",
          `hook ${named.join(", ")} has coverage: required (every class of tool call), but on agent ${agent.id}'s route ` +
            `(driver: ${agent.driver ?? "acp"}) these classes of call run without being shown to it: ${uncovered.join(", ")}; ` +
            `Orrery refuses the session rather than leave a gap (docs/agent-hook-coverage.md). Remove coverage: required to run with the gap.`,
          { agentId: agent.id, hooks: named, uncovered },
        );
      }
    }
    const slot = await this.takeSessionSlot(rc, step, agent, host, pooling, tried);
    // The slot wait can be long: ask again now that the session is about to open.
    if (authorize)
      try {
        await authorize();
      } catch (error) {
        slot.release();
        throw error;
      }
    // A denial at `session/new`, or a step the agent cannot take, is not the agent's health.
    let deniedAtDelivery = false;
    let pendingAsks = 0;
    const ownInput = this.ownHumanInput(rc);
    const humanInput = abortableHumanInput(ownInput ?? this.humanInput, rc.abort.signal);
    // Opening a session *is* the ACP handshake, so it is also where agent health comes from:
    // one that returns is a live agent, one that throws is a spawn or handshake that failed.
    // Nothing polls - health only ever reflects work a run asked for (#222).
    /** The live callback an agent-held ask (a permission or a question) is answered through. */
    const liveBindingFor = (
      invocation: Parameters<NonNullable<OpenSessionOptions["askPermission"]>>[1],
    ): LiveInputBinding | undefined =>
      this.liveInput && invocation && !ownInput
        ? {
            identity: {
              instanceId: this.liveInput.port.instanceId,
              sessionId: invocation.sessionId,
              turnId: invocation.turnId,
              invocationId: invocation.invocationId,
            },
            signal: AbortSignal.any([rc.abort.signal, invocation.signal, this.liveInput.executionSignal(rc.id)]),
            withOwnership: <T>(operation: () => Promise<T>) =>
              // The person answering waits for this, so a stop refuses it rather than holding it.
              rc.ownedWrite(async () => {
                // Polling expires idle asks; acceptance must also check the initiating
                // actor now, after acquiring the original interpreter's lease mutex.
                if (this.liveInput!.executionSignal(rc.id).aborted)
                  throw new OrreryError("RUN_STATE", "live execution authority expired", {
                    liveInputState: "expired",
                  });
                return operation();
              }),
            emitOwned: (event: Parameters<RunContext["emitOwned"]>[0]) => rc.emitOwned(event),
          }
        : undefined;
    const handshake = this.agents.health.begin(agent.id);
    let session: AgentSession;
    let continuity: Parameters<NonNullable<OpenSessionOptions["onSessionContinuity"]>>[0] | undefined;
    try {
      session = await this.sessionFactory({
        host,
        // Only the step's resolved MCP servers reach `session/new` (#335).
        // Secret launch inputs join the agent's env as references, read on its host like any
        // other (#336): the use decision, host binding, redaction and no fallback all apply.
        agent: {
          ...poolMemberAgent(agent, slot.remoteId),
          mcpServers,
          ...(secretEnv ? { env: { ...agent.env, ...secretEnv } } : {}),
          ...(cappedClaudeCode ? { claudeCode: cappedClaudeCode } : {}),
        },
        ...(outputSchema ? { outputSchema } : {}),
        // An agent that cannot take the step's skills is refused right after `initialize`,
        // before `session/new` configures its servers (#337).
        ...(delivered.skills.length
          ? {
              requireEmbeddedContext: () => {
                deniedAtDelivery = true;
                return this.embeddedContextRefusal(step, agent, delivered.skills);
              },
            }
          : {}),
        // And again immediately before ACP hands the agent its servers (#337).
        ...(authorize
          ? {
              authorizeCapabilityDelivery: () =>
                authorize().catch((error: unknown) => {
                  deniedAtDelivery = true;
                  throw error;
                }),
            }
          : {}),
        ...(readOnly ? { readOnly: true } : {}),
        // In-turn steering (#1854): only for a node that opted in, so only its session pays for it
        // (the Claude Agent SDK route then takes no prewarmed spare).
        ...(peerSeat?.input.collaboration.steer === true ? { liveSteer: true } : {}),
        origin: {
          ...this.sessionOrigin(rc),
          // Only a member picked from the pool for this open is asked for the workflow: a bound
          // retry goes back to the run it already admitted, whatever the catalog says now.
          ...(isPoolAgent(agent) && this.poolPicks.has(slot)
            ? { pool: (agent as { pool: string }).pool, checkPick: () => this.checkPick(rc, agent, slot) }
            : {}),
        },
        cwd,
        ...(fork?.open ? { fork: fork.open } : {}),
        ...(subagents ? { subagents } : {}),
        logger: rc.logger,
        clock: this.clock,
        // Orrery's own project memory tools (#1398, #1401), only those the source offers the run
        // (`orrery serve`: admitted with the opt-in on, and on now; each call checks again). Never
        // for a delegated worker; the session offers them only to an agent that takes relayed servers.
        ...(() => {
          if (agent.type === "orrery-daemon") return {};
          // And the step's peer tools (#373, #376): a seat that answers once the participant registered.
          const servers = [
            ...(this.memoryToolServers(rc, agent.id, current, () => session.id) ?? []),
            ...(this.peerSteps.get(step.id)?.participant.servers() ?? []),
          ];
          return servers.length > 0 ? { localMcpServers: servers } : {};
        })(),
        // Secret references are read on the session's own host, at this open, every time (#336).
        secrets: registry.secrets(),
        ...(this.secretUse
          ? { authorizeSecretUse: (uses: SecretUse[]) => this.secretUse!({ runId: rc.id, uses }) }
          : {}),
        onSecretValues: (values) => this.rememberSecrets(rc, values),
        // The login's usage limits are the agent's (#1179): its card shows them, and a
        // workflow's usage hold reads them before the agent's next step.
        onUsageLimits: (limits) => this.agents.health.recordUsageLimits(agent.id, limits),
        onSessionContinuity: (state) => {
          continuity = state;
        },
        ...(toolHooks ? { toolHooks } : {}),
        // Each `ask` permission is its own human-input request: an agent may block on
        // several tool calls at once, and every one must be listed, answerable and
        // logged independently (one id per session made concurrent asks collide).
        askPermission: async (req, invocation, judged) => {
          const stepRunId = current.step.id;
          const live = liveBindingFor(invocation);
          // One-time choices only, live or parked (#702). An agent's remembered option
          // ("Allow always") would have the agent stop asking for the rest of the session, so
          // a rule removed or expired later would never be consulted; Orrery's own standing
          // rules go through the separately authorized writer instead.
          const offered = req.options.filter((o) => o.kind === "allow_once" || o.kind === "reject_once");
          // A remembered-only ask has no supported one-time decision. Do not park an
          // impossible-to-answer card until its turn eventually times out.
          if (offered.length === 0) return undefined;
          return this.heldAsk(rc, live, () =>
            askHumanInput({
              port: live ? this.liveInput!.port : humanInput,
              ...(live ? { live } : {}),
              emit: (e) => rc.emit(e),
              clock: this.clock,
              runId: rc.id,
              stepRunId,
              kind: "permission",
              question: req.toolCall.title ?? "Allow tool call?",
              // ACP already separates the two: `optionId` is what the agent is answered
              // with, `name` is what the host shows. Keep them apart here too.
              // ACP remembered choices grant policy inside the agent. Live responses only
              // offer one-time choices; Orrery standing rules use the separately authorized writer.
              // ACP's `kind` declares which options reject: those are the destructive ones, which
              // a card never selects first and an "always deny" has to answer with.
              options: offered.map((o) => ({
                id: o.optionId,
                label: live ? o.name || o.optionId : o.name,
                ...(o.kind === "reject_once" || o.kind === "reject_always" ? { destructive: true } : {}),
              })),
              // Carry source semantics separately from the persisted gate presentation.
              permissionOptions: offered.map((o) => ({ optionId: o.optionId, kind: o.kind })),
              // Whose turn is being held open (#248). It is recorded here because here is
              // where it is known: an attention card has to name the agent, and the push that
              // opens the card is a pure function of the event it comes from.
              agent: { id: agent.id, hostId: host.spec.id },
              // What a plain-language rule's judge said before the person was asked (#701), so the
              // card can show it where they answer: `askJudgeNote` keeps only what still holds, and
              // never the rule's revision (a content digest) or which judge configuration decided.
              // The hooks that turned a call Orrery would have allowed into this ask (#1939): ids only.
              // The notes `permission.request` hooks answered with (#2251, 2.163): their own key, so
              // a client that does not know it ignores it and still reads `hook`.
              context: (() => {
                const kept = toolHooks?.askNote(req.toolCall.toolCallId);
                return {
                  toolCall: req.toolCall,
                  ...(judged ? { judge: askJudgeNote(judged) } : {}),
                  ...(kept?.hooks?.length ? { hook: { hooks: kept.hooks } } : {}),
                  ...(kept?.notes?.length ? { hookNotes: { notes: kept.notes } } : {}),
                };
              })(),
              // A session that carries a person's note to the agent (#1122) is told it with the answer.
              ...(invocation?.onAnswerNote ? { onAnswerNote: invocation.onAnswerNote } : {}),
              ...(invocation?.onNote ? { onNote: invocation.onNote } : {}),
              onRequested: () => {
                pendingAsks++;
              },
              onSettled: async () => {
                pendingAsks--;
                // The agent turn is still in flight; go back to waiting on it once no ask is pending.
                if (pendingAsks === 0)
                  await rc
                    .emit({ type: "step.waiting", payload: { stepRunId, on: "agent-turn" } })
                    .catch(() => undefined);
              },
            }),
          );
        },
        // An agent's question (#1133, #1169): its own human-input request, held open with the
        // agent's turn like a permission ask, and answered only by a person. With no live
        // callback (an unattended or parked run) nobody is asked and the agent hears `cancel`.
        askElicitation: async (form, invocation, about) => {
          const stepRunId = current.step.id;
          const live = liveBindingFor(invocation);
          const answer = await this.heldAsk(rc, live, () =>
            askHumanInput({
              port: live ? this.liveInput!.port : humanInput,
              ...(live ? { live } : {}),
              emit: (e) => rc.emit(e),
              clock: this.clock,
              runId: rc.id,
              stepRunId,
              kind: "question",
              question: form.message || `${agent.id} has a question`,
              // Free text: the answer is the form's content, checked against `elicitation`.
              options: [],
              elicitation: form,
              agent: { id: agent.id, hostId: host.spec.id },
              // The judge's advice on the form (#1152), where the person answers it: never an answer.
              context: {
                elicitation: form,
                ...(about.toolCallId ? { toolCallId: about.toolCallId } : {}),
                ...(about.judged ? { judge: askJudgeNote(about.judged) } : {}),
              },
              onRequested: () => {
                pendingAsks++;
              },
              onSettled: async () => {
                pendingAsks--;
                if (pendingAsks === 0)
                  await rc
                    .emit({ type: "step.waiting", payload: { stepRunId, on: "agent-turn" } })
                    .catch(() => undefined);
              },
            }),
          );
          // Checked again here: whatever port answered, the agent only ever gets its own form back.
          return answer === undefined ? undefined : parseElicitationAnswer(form, answer);
        },
        onPermission: (info) => {
          if (rc.abort.signal.aborted) return;
          // Nothing here can wait for the record; the step does, before it ends (`executeStep`).
          rc.emitDetached(
            {
              type: "agent.permission",
              payload: {
                stepRunId: current.step.id,
                sessionId: session.id,
                title: info.title,
                decision: info.decision,
                ...(info.toolCallId ? { toolCallId: info.toolCallId } : {}),
                ...(info.subagent ? { subagent: info.subagent } : {}),
                // Which rule decided it (#702), when the session knows: the basis and the rule's
                // place, field by field, so nothing else (a file digest) reaches the public log.
                ...(info.rule
                  ? {
                      rule: {
                        basis: info.rule.basis,
                        ...(info.rule.layer !== undefined ? { layer: info.rule.layer } : {}),
                        ...(info.rule.index !== undefined ? { index: info.rule.index } : {}),
                        ...(info.rule.file !== undefined ? { file: info.rule.file } : {}),
                        ...(info.rule.capped ? { capped: true } : {}),
                        // The hooks that made it stricter (#1939): reference, id and decision only.
                        ...(info.rule.hooks?.length
                          ? {
                              hooks: info.rule.hooks.map(({ hookRef, hookId, decision }) => ({
                                hookRef,
                                hookId,
                                decision,
                              })),
                            }
                          : {}),
                        ...(info.rule.judge
                          ? {
                              judge: {
                                verdict: info.rule.judge.verdict,
                                ...(info.rule.judge.ruleId ? { ruleId: info.rule.judge.ruleId } : {}),
                                ...(info.rule.judge.reasonCode ? { reasonCode: info.rule.judge.reasonCode } : {}),
                                ...(info.rule.judge.judgeConfigRef
                                  ? { judgeConfigRef: info.rule.judge.judgeConfigRef }
                                  : {}),
                              },
                            }
                          : {}),
                      },
                    }
                  : {}),
              },
            },
            (error) => rc.logger.warn("permission audit append failed", { error: describeError(error) }),
          );
        },
        // Orrery's own file executor records each operation it authorizes before the I/O, and
        // its outcome after (#703). The authorization must be durable before the I/O starts:
        // it is synced like a turn record (`RunContext.emitOwned`), and a store that cannot
        // sync an exact event refuses the operation before anything is appended. The step and
        // session are taken now and the outcome recorder is bound to them, so a pooled session
        // moving to another step cannot move an operation's outcome with it.
        recordFsOperation: async (record) => {
          if (rc.abort.signal.aborted) throw new Error("the run is ending");
          if (!this.stores.events.synchronizeEvent)
            throw new OrreryError("NOT_SUPPORTED", "this event store cannot make a file authorization durable");
          const bound = { stepRunId: current.step.id, sessionId: session.id, turnId: record.turnId };
          await rc.emit({
            type: "agent.fs.authorized",
            payload: {
              ...bound,
              operationId: record.operationId,
              access: record.access,
              display: record.display,
              ...(record.linked ? { linked: true as const } : {}),
              io: record.io,
              decision: record.decision,
              ...(record.rule
                ? {
                    rule: {
                      basis: record.rule.basis,
                      ...(record.rule.layer !== undefined ? { layer: record.rule.layer } : {}),
                      ...(record.rule.index !== undefined ? { index: record.rule.index } : {}),
                      ...(record.rule.file !== undefined ? { file: record.rule.file } : {}),
                      ...(record.rule.capped ? { capped: true } : {}),
                      // A judged read (#701): field by field, never the rule's revision.
                      ...(record.rule.judge
                        ? {
                            judge: {
                              verdict: record.rule.judge.verdict,
                              ...(record.rule.judge.ruleId ? { ruleId: record.rule.judge.ruleId } : {}),
                              ...(record.rule.judge.reasonCode ? { reasonCode: record.rule.judge.reasonCode } : {}),
                              ...(record.rule.judge.judgeConfigRef
                                ? { judgeConfigRef: record.rule.judge.judgeConfigRef }
                                : {}),
                            },
                          }
                        : {}),
                    },
                  }
                : {}),
            },
          });
          let recorded = false;
          return async (outcome) => {
            // One outcome per authorization.
            if (recorded) return;
            recorded = true;
            await rc.emit({
              type: "agent.fs.completed",
              payload: { ...bound, operationId: record.operationId, outcome },
            });
          };
        },
      });
    } catch (e) {
      // Neither a refusal at delivery nor a run cancelled before the agent was opened is a
      // failed handshake.
      if (!deniedAtDelivery && !(e instanceof Error && cancelledBeforeOpen.has(e))) handshake.failed(e);
      // A failed open whose process was spawned carries that process's exit; its bounded
      // cleanup may have given up before observing it, so the slot waits for the exit too.
      // An exit that cannot be observed at all (the handle's promise rejects) is not evidence
      // the process is gone: the slot stays held and is reported as unconfirmed.
      const exited = startupTermination(e);
      // Teardown has begun: a retry of this step in the same run must wait for this slot,
      // not count it as a per-run session the run holds for good.
      if (exited) slot.closing();
      if (exited)
        void exited.then(
          () => slot.release(),
          (error: unknown) => this.unconfirmedTeardown(rc, slot, agent.id, undefined, error),
        );
      else slot.release();
      throw isPoolAgent(agent) ? markPoolMember(e, slot.remoteId) : e;
    }
    // The cap bounds live agent processes, not connections. However the session ends -
    // closed by its step, by the run, or by the agent's connection dropping - it is closed
    // (once: the owned-process cleanup), and its slot goes back only once that process is
    // confirmed gone (`terminated`). A close whose cleanup could not observe the exit keeps the
    // slot until the process does exit, rather than letting a queued open start beside it.
    let closing: Promise<void> | undefined;
    const closeOnce = () => (closing ??= session.close());
    this.openAgents.add(closeOnce);
    const ended = () => void this.openAgents.delete(closeOnce);
    void (session.terminated ?? session.closed).then(ended, ended);
    // It was still opening when the process began to stop.
    if (this.halted) void closeOnce().catch(() => undefined);
    let returning: Promise<void> | undefined;
    const returnSlot = () =>
      (returning ??= (async () => {
        slot.closing();
        await closeOnce().catch(() => undefined);
        try {
          await session.terminated;
        } catch (error) {
          // No positive evidence the process is gone: keep the slot, and say so.
          this.unconfirmedTeardown(rc, slot, agent.id, session.id, error);
          return;
        }
        slot.release();
      })());
    void session.closed.then(returnSlot, returnSlot);
    // Until the release function or pool takes ownership, every startup failure
    // must close the newly created session, including a failed opened-event append.
    try {
      // A factory that does not take `fork` would have opened a session without the shared
      // history: that is not the fork this step asked for (#1140).
      if (fork?.open && session.forkedFrom?.sessionId !== fork.open.sessionId)
        throw new OrreryError(
          "AGENT_PROTOCOL",
          `agent ${agent.id} opened a session that is not the fork step ${step.nodeId} asked for`,
          {
            stepRunId: step.id,
          },
        );
      handshake.ok();
      // A member picked from its pool may have begun draining while the session opened
      // (#1237): close it and let `openSession` pick another, before anything is sent there.
      if (isPoolAgent(agent) && this.poolPicks.has(slot))
        try {
          this.checkPick(rc, agent, slot);
        } catch (error) {
          throw markPoolMember(error, slot.remoteId);
        }
      // The run's model goes on before any turn does; a model nobody offers fails the step here.
      if (model !== undefined) await applyModel(session, agent, model);
      const applied = model ?? currentModel(session);
      await rc.emit({
        type: "agent.session.opened",
        payload: {
          stepRunId: step.id,
          sessionId: session.id,
          agentId: agent.id,
          hostId: host.id,
          cwd,
          ...(applied !== undefined ? { model: applied } : {}),
          // A session that can be forked says its own id, which a later fork names (#1140).
          ...("forkPoint" in session ? { acpSessionId: session.acpSessionId } : {}),
          ...(fork ? { fork: fork.record } : {}),
          ...(continuity ? { continuity } : {}),
          ...(session.ownMemory ? { ownMemory: session.ownMemory } : {}),
        },
      });
      this.keepHookTelemetry(rc, agent, session, current);
      for (const listener of this.sessionOpenedListeners) {
        try {
          listener({ runId: rc.id, agentId: agent.id, session });
        } catch (e) {
          rc.logger.warn("agent session listener threw", { error: String(e) });
        }
      }
      const close = async () => {
        try {
          await closeOnce();
        } finally {
          void returnSlot();
        }
        await rc
          .emit({ type: "agent.session.closed", payload: { stepRunId: current.step.id, sessionId: session.id } })
          .catch(() => undefined);
      };
      if (pooling) {
        const pooled = {
          session,
          current,
          close: closeOnce,
          returnSlot,
          capabilities: sessionShape,
          active: 0,
          slotClosing: () => slot.closing(),
        };
        this.sessions.set(key, pooled);
        // A pooled session whose connection went away (wedged agent killed after a cancel, or a
        // crash) must not be handed to the next step; let that step open a fresh one instead.
        void session.closed.then(() => {
          if (this.sessions.get(key) === pooled) this.sessions.delete(key);
        });
        return this.withSkills(
          rc,
          step,
          agent,
          key,
          this.guardCatalogUse(rc, step, key, this.leasePooled(rc, step, key, pooled), authorize),
          delivered.skills,
        );
      }
      return this.withSkills(
        rc,
        step,
        agent,
        key,
        this.guardCatalogUse(rc, step, key, { session, release: close }, authorize),
        delivered.skills,
      );
    } catch (error) {
      await closeOnce().catch((cleanupError: unknown) =>
        rc.logger.warn("agent session startup cleanup failed", {
          sessionId: session.id,
          error: describeError(cleanupError),
        }),
      );
      void returnSlot();
      throw error;
    }
  }

  /**
   * Take a session slot for this step (#873), waiting when a configured cap is full. Waiting
   * is a `step.waiting` on `agent-slot` whose detail names the cap and its use; once the slot
   * is ours the step goes back to waiting on its agent turn. Cancelling the run while the
   * step waits leaves the queue without ever having held a slot.
   */
  private async takeSessionSlot(
    rc: RunContext,
    step: StepRun,
    agent: { id: string; maxSessions?: number | undefined; sessionMode: "per-step" | "per-run" },
    host: AgentHost,
    /** The session will be pooled for the run: its slot is held until the run ends. */
    pinned: boolean,
    /** Pool members this step already found unusable (#1237), and why. */
    tried: ReadonlyMap<string, OrreryError> = new Map(),
  ): Promise<SessionSlot> {
    const target = this.delegatedPool(rc, step, agent, tried);
    // A retried pool step bound to its member is an ordinary request for that one remote.
    const pool = target && "remotes" in target ? target : undefined;
    const remoteId = target && "member" in target ? target.member : this.delegatedRemote(agent);
    const request = {
      agentId: agent.id,
      hostId: host.id,
      ...(remoteId !== undefined ? { remoteId } : {}),
      ...(pool ? { pool } : {}),
      caps: () => this.sessionSlotCaps(agent, host, remoteId, pool !== undefined),
      signal: rc.abort.signal,
      runs: this.runAncestry(rc),
      deadlineMs: this.sessionSlotWaitMs(),
      // Pinned by the session's effective lifetime: a per-run agent's step that gets a process
      // of its own (#363) holds its slot only for that step.
      ...(pinned ? { pinnedTo: rc.id } : {}),
    };
    const picked = (slot: SessionSlot) => {
      if (pool) this.poolPicks.add(slot);
      return slot;
    };
    const immediate = this.sessionSlots.tryAcquire(request);
    if (immediate) {
      if (!rc.abort.signal.aborted) return picked(immediate);
      immediate.release();
      throw new OrreryError("CANCELLED", "cancelled");
    }
    let waited = false;
    const slot = await this.sessionSlots.acquire({
      ...request,
      priority: await this.planPriority(rc).catch(() => undefined),
      onWait: async (detail) => {
        waited = true;
        await rc
          .emit({ type: "step.waiting", payload: { stepRunId: step.id, on: "agent-slot", detail } })
          .catch(() => undefined);
      },
    });
    if (waited)
      await rc.emit({ type: "step.waiting", payload: { stepRunId: step.id, on: "agent-turn" } }).catch(() => undefined);
    // A cancel that lands after the queue granted the slot but before the open must not spawn:
    // this is the last await before `openSession` calls the factory.
    if (rc.abort.signal.aborted) {
      slot.release();
      throw new OrreryError("CANCELLED", "cancelled");
    }
    return picked(slot);
  }

  /**
   * The caps this open is subject to. They are read from the *current* configuration, so an
   * operator who raises or lowers a cap changes the next open in every run, including runs
   * pinned to an older generation; the run's own specs answer only for an agent or host the
   * current configuration no longer has.
   */
  private sessionSlotCaps(
    agent: { id: string; maxSessions?: number | undefined },
    host: AgentHost,
    remoteId: string | undefined,
    pool = false,
  ): SessionSlotCaps {
    const registry = this.generations?.current.agents ?? this.agents;
    const currentAgent = registry.listAgents().find((a) => a.id === agent.id);
    const currentHost = registry.hasHost(host.id) ? registry.host(host.id) : undefined;
    // The remote is the one this open will actually go to: the run's own agent spec names it,
    // and the slot is counted under it. Only its cap is re-read, never which remote it is.
    return {
      daemon: this.daemonSessionCap(),
      agent: (currentAgent ?? agent).maxSessions,
      host: hostCap(currentHost ?? host),
      ...(remoteId !== undefined ? { remote: this.remoteSessionCap?.(remoteId) } : {}),
      ...(pool ? { poolMember: (id: string) => this.remoteSessionCap?.(id) } : {}),
    };
  }

  /**
   * The pool a pool agent's session goes to (#1237, experimental flag `tailnet-hosts`), with the
   * members it may take, else undefined. The members are those of the configuration generation
   * the run is bound to. A delegation an earlier attempt already sent goes back to the member
   * it went to, and only there: that is `{ member }`, waited for like a `profile:` remote.
   *
   * A draining member (`pools[].draining`, see `poolDraining`) is offered no new step, but a
   * bound step still goes back to it. When every member left is draining, the step is refused
   * here, before any slot or session.
   */
  private delegatedPool(
    rc: RunContext,
    step: StepRun,
    agent: { id: string },
    tried: ReadonlyMap<string, OrreryError> = new Map(),
  ): { id: string; remotes: readonly string[]; draining: () => readonly string[] } | { member: string } | undefined {
    const spec = agent as { type?: string; pool?: string };
    if (spec.type !== "orrery-daemon" || spec.pool === undefined) return undefined;
    const id = spec.pool;
    if (!featureEnabled("tailnet-hosts"))
      throw new OrreryError(
        "DELEGATION_REFUSED",
        `Agent ${agent.id} delegates to pool ${id}, and pools are not turned on here (#1237). Nothing was sent. Turn on the experimental tailnet-hosts feature (experimental: { tailnet-hosts: true }, then restart the daemon), or point the agent at one remote with profile: instead.`,
        { reason: "pool-not-dispatched", profile: id },
      );
    const generation = this.contextGenerations.get(rc) ?? this.generations?.current;
    const pools = generation ? generation.snapshot.config.pools : (this.remotePools?.() ?? []);
    const pool = pools.find((p) => p.id === id);
    if (!pool)
      throw new OrreryError("DELEGATION_REFUSED", `no pools[] entry has id ${id}. Nothing was sent.`, {
        reason: "profile-invalid",
        profile: id,
      });
    const bound = this.delegatedMember?.(rc.id, firstAttemptOf(rc.state, step));
    if (bound !== undefined) {
      // A bound step never moves: its member's failure is the step's.
      const failed = tried.get(bound);
      if (failed) throw failed;
      return { member: bound };
    }
    const draining = () => this.poolDraining(rc, id);
    if (pool.remotes.every((member) => draining().includes(member)))
      throw new OrreryError(
        "DELEGATION_REFUSED",
        `every member of pool ${id} is draining (${pool.remotes.join(", ")}), so it takes no new steps. Nothing was sent. ` +
          `Add a member, or take one out of pools[].draining.`,
        { reason: "pool-draining", profile: id },
      );
    const left = pool.remotes.filter((member) => !tried.has(member));
    const open = left.filter((member) => !draining().includes(member));
    if (open.length === 0)
      throw new OrreryError(
        "DELEGATION_REFUSED",
        `No member of pool ${id} could take this step. Nothing was sent to run. ` +
          [...tried].map(([member, error]) => `${member}: ${error.message}`).join(" ") +
          (left.length > 0 ? ` Draining, so not tried: ${left.join(", ")}.` : ""),
        {
          reason: "pool-exhausted",
          profile: id,
          members: Object.fromEntries([...tried].map(([m, e]) => [m, e.details?.reason ?? e.code])),
        },
      );
    return { id, remotes: left, draining };
  }

  /**
   * Refuse new work on the member `slot` was picked from its pool on, once that member has
   * begun draining (#1237). Only for a fresh pick: a step bound to its member is never asked.
   */
  private checkPick(rc: RunContext, agent: { id: string }, slot: SessionSlot): void {
    const pool = (agent as { pool?: string }).pool;
    const member = slot.remoteId;
    if (pool === undefined || member === undefined) return;
    if (!this.poolDraining(rc, pool).includes(member)) return;
    throw new OrreryError(
      "DELEGATION_REFUSED",
      `Remote ${member} began draining from pool ${pool} after it was picked for this step, so it takes no new work. Nothing was sent to it.`,
      { reason: "member-draining", profile: member },
    );
  }

  /**
   * The members of pool `id` that are draining (#1237): those its entry lists under `draining`
   * in the run's configuration generation or in the current one (or `remotePools` with no
   * generations). The current configuration counts so an operator draining a host reaches
   * runs bound to an older generation too; either one saying so is enough. Read again on
   * every pass of the slot queue, so a step already waiting does not go to a member that
   * started draining meanwhile. A member the run's generation has but the current one no longer
   * lists in that pool has left it, and counts as draining too (`poolDrainingMembers`).
   */
  private poolDraining(rc: RunContext, id: string): readonly string[] {
    const own = this.contextGenerations.get(rc)?.snapshot.config.pools;
    const current = this.generations?.current.snapshot.config.pools;
    if (own === undefined && current === undefined)
      return poolDrainingMembers(id, this.remotePools?.() ?? [], undefined);
    return poolDrainingMembers(id, own, current);
  }

  /** The remote daemon a delegating agent's sessions go to (#884), else undefined. */
  private delegatedRemote(agent: { id: string }): string | undefined {
    const spec = agent as { type?: string; profile?: string };
    return spec.type === "orrery-daemon" && spec.profile ? spec.profile : undefined;
  }

  private sessionSlotWaitMs(): number | undefined {
    const generation = this.generations?.current;
    return generation ? generation.snapshot.config.limits?.agentSlotWaitMs : this.agentSlotWaitMs;
  }

  private daemonSessionCap(): number | undefined {
    const generation = this.generations?.current;
    return generation ? generation.snapshot.config.limits?.maxAgentSessions : this.maxAgentSessions;
  }

  private configuredSessionLimits(): ConfiguredSessionLimits {
    const registry = this.generations?.current.agents ?? this.agents;
    const agents: Record<string, number> = {};
    for (const a of registry.listAgents()) if (a.maxSessions !== undefined) agents[a.id] = a.maxSessions;
    const hosts: Record<string, number> = {};
    for (const h of registry.listHosts()) {
      const cap = hostCap(h);
      if (cap !== undefined) hosts[h.id] = cap;
    }
    const daemon = this.daemonSessionCap();
    const wait = this.sessionSlotWaitMs();
    return {
      ...(daemon === undefined ? {} : { maxAgentSessions: daemon }),
      ...(wait === undefined ? {} : { agentSlotWaitMs: wait }),
      agents,
      hosts,
    };
  }

  /**
   * A session whose process exit could not be confirmed keeps its slot - the cap bounds live
   * processes, and this one may still be running - and the operator hears about it: a warning
   * here and `teardownUnconfirmed` in `agents.list`.
   */
  private unconfirmedTeardown(
    rc: RunContext,
    slot: SessionSlot,
    agentId: string,
    sessionId: string | undefined,
    error: unknown,
  ): void {
    slot.unconfirmed();
    rc.logger.warn("agent process exit not confirmed; its session slot stays held", {
      agent: agentId,
      ...(sessionId ? { sessionId } : {}),
      error: describeError(error),
    });
  }

  private ownHumanInput(rc: RunContext): HumanInputPort | undefined {
    const own = this.runAncestry(rc).find((runId) => this.treeHumanInput.has(runId));
    if (own !== undefined) return this.treeHumanInput.get(own);
    // A trial no experiment is running here, resumed by hand say, still asks nobody: it parks.
    return rc.state.run.evalTrial ? new PausingHumanInput() : undefined;
  }

  /** This run and every run above it that this process is driving, nearest first. */
  private runAncestry(rc: RunContext): string[] {
    const runs = [rc.id];
    let run = rc.state.run;
    for (let depth = 0; run.parentRunId && depth < 32; depth++) {
      runs.push(run.parentRunId);
      const parent = this.live.get(run.parentRunId)?.state.run;
      if (!parent) break;
      run = parent;
    }
    return runs;
  }

  /**
   * The plan priority of the work item this run (or the nearest ancestor run with one)
   * belongs to: its `computeSchedule()` score. Undefined outside a plan. Asked only when a
   * step has to wait, so an uncapped daemon never computes a schedule here.
   */
  private async planPriority(rc: RunContext): Promise<number | undefined> {
    let run = rc.state.run;
    for (let depth = 0; !run.workItemId && run.parentRunId && depth < 16; depth++) {
      const parent = this.live.get(run.parentRunId)?.state.run;
      if (!parent) break;
      run = parent;
    }
    if (!run.workItemId) return undefined;
    const plan = await this.plan.planForRun(run);
    if (!plan) return undefined;
    return (await this.plan.schedule(plan.id)).priorities[run.workItemId]?.score;
  }

  /**
   * The node's collaboration as the run's configuration settles it, when peer collaboration is on
   * and the node is an agent step that selects it (#373), with the scope's root and its owner.
   */
  private async peerSelection(
    rc: RunContext,
    step: StepRun,
    node: NodeDef,
  ): Promise<{ resolved: ResolvedNodeCollaboration; rootRunId: string; ownerPrincipalId: string } | undefined> {
    if (!this.peers || !featureEnabled(PEER_COLLABORATION_FLAG)) return undefined;
    if (node.type !== "agent" || !node.collaboration) return undefined;
    const generation = this.contextGenerations.get(rc);
    const resolved = resolveNodeCollaboration(
      generation ? generation.snapshot.config.collaboration : this.peers.options.collaboration?.(),
      node.collaboration,
    );
    if (!resolved.ok)
      throw new OrreryError(
        "CONFIG_INVALID",
        `step ${step.nodeId}'s collaboration does not hold under the run's configuration: ` +
          resolved.errors.map((issue) => `collaboration${issue.path}: ${issue.message}`).join("; "),
        { nodeId: step.nodeId, errors: resolved.errors },
      );
    // The scope is the root run's; the participant runs under its starter's `peers.use`.
    const root = rc.state.run;
    let rootSummary: { parentRunId?: string | undefined; startedBy?: { principalId: string } | undefined } = root;
    let rootRunId = root.id;
    for (let depth = 0; rootSummary.parentRunId && depth < 64; depth++) {
      rootRunId = rootSummary.parentRunId;
      rootSummary = await this.getSummary(rootRunId);
    }
    return {
      resolved: resolved.value,
      rootRunId,
      ownerPrincipalId: rootSummary.startedBy?.principalId ?? root.startedBy?.principalId ?? "unattributed",
    };
  }

  /** Whether `node`'s agent hands its step to another daemon (`type: orrery-daemon`, #883). */
  private delegatesStep(rc: RunContext, node: NodeDef): boolean {
    if (node.type !== "agent") return false;
    try {
      const agents = (this.contextGenerations.get(rc)?.agents ?? this.agents).withOverrides(rc.state.run.overrides);
      return agents.resolve(node.agent).agent.type === "orrery-daemon";
    } catch {
      // An agent that does not resolve fails the step at its open, as ever.
      return false;
    }
  }

  /**
   * The delegation bridge of a delegated step in a collaboration group (#376): its agent runs on
   * another daemon, so the step registers no participant here. The delegated run's own agents join
   * the group there and are mirrored into this scope by the session's bridge, under the step's
   * binding. One group per delegated step: the remote's admission names one.
   */
  private async peerBridge(rc: RunContext, step: StepRun, node: NodeDef): Promise<TurnCollaboration | undefined> {
    if (!this.delegatesStep(rc, node)) return undefined;
    const selection = await this.peerSelection(rc, step, node);
    if (!selection) return undefined;
    const [group, ...more] = selection.resolved.groups;
    if (!group || more.length > 0)
      throw new OrreryError(
        "PEER_UNSUPPORTED",
        `step ${step.nodeId} delegates its agent to another daemon, which bridges one collaboration group; it names ${selection.resolved.groups.length}`,
        { nodeId: step.nodeId },
      );
    return {
      scope: { scopeId: peerRunScopeId(selection.rootRunId), rootRunId: selection.rootRunId },
      group,
      ownerPrincipalId: selection.ownerPrincipalId,
      limits: {
        maxBatchMessages: selection.resolved.limits.maxBatchMessages,
        maxBatchBytes: selection.resolved.limits.maxBatchBytes,
      },
    };
  }

  /**
   * The peer participant of `step`, when its node is an agent step that selects `collaboration`
   * and peer collaboration is on (#373), or undefined. The configuration is the run's pinned one.
   * A delegated step has none (`peerBridge`).
   */
  private async peerStep(rc: RunContext, step: StepRun, node: NodeDef): Promise<PeerStepParticipant | undefined> {
    if (this.delegatesStep(rc, node)) return undefined;
    const selection = await this.peerSelection(rc, step, node);
    if (!selection || !this.peers) return undefined;
    const { rootRunId, ownerPrincipalId } = selection;
    const resolved = { value: selection.resolved };
    const participant = this.peers.forStep({
      rootRunId,
      ownerPrincipalId,
      runId: rc.id,
      stepRunId: step.id,
      delegationId: firstAttemptOf(rc.state, step),
      nodeId: step.nodeId,
      label: node.name ?? step.nodeId,
      collaboration: resolved.value,
    });
    // One live delivery per step visit for a node that opted in to steering (#1854): peer steer
    // requests and an operator's guidance reach its running turns through it, bounded and audited.
    const live = resolved.value.steer
      ? createLiveDelivery(
          { stepRunId: step.id, nodeId: step.nodeId, steer: true, peers: participant.delivery() },
          {
            limits: resolved.value.limits,
            now: () => this.clock.now(),
            audit: (entry) => this.peerLiveAudit?.(entry),
          },
        )
      : undefined;
    this.peerSteps.set(step.id, { runId: rc.id, participant, ...(live ? { live } : {}) });
    return participant;
  }

  /**
   * The shared live delivery (#1854) for a person's words into an agent step outside any
   * collaboration group (#1888; incubating `coordinator`): one per step visit, so `message_agent`
   * and the app's steer reach a running turn the one way peers do, steer or checkpoint, bounded and
   * audited, never as a second prompt. The person's approval of each message is the step's opt-in;
   * the bounds are the steering ceilings. A collaboration step keeps its peers' delivery (#1890).
   */
  private operatorLive(step: StepRun, node: NodeDef, peer: PeerStepParticipant | undefined): LiveDelivery | undefined {
    if (peer || node.type !== "agent" || !featureEnabled("coordinator")) return undefined;
    return createLiveDelivery(
      { stepRunId: step.id, nodeId: step.nodeId, steer: true },
      {
        limits: OPERATOR_STEER_LIMITS,
        now: () => this.clock.now(),
        audit: (entry) => this.peerLiveAudit?.(entry),
      },
    );
  }

  /**
   * An operator's guidance into a step's running turn (#1854, protocol 2.103): through the step's
   * live delivery, the same one its peers' steer requests take, so the bounds and the audit are
   * shared. Only a step this process drives now whose node opted in to steering has one; any other
   * is `RUN_STATE`, so the caller never mistakes a step elsewhere for one that refused.
   */
  async peerOperatorSteer(input: {
    runId: string;
    stepRunId: string;
    principalId: string;
    text: string;
    signal?: AbortSignal;
  }): Promise<LiveOutcome> {
    const held = this.peerSteps.get(input.stepRunId);
    if (!held || held.runId !== input.runId)
      throw new OrreryError("RUN_STATE", `step ${input.stepRunId} is not running in this daemon`, {
        runId: input.runId,
        stepRunId: input.stepRunId,
      });
    if (!held.live)
      return {
        outcome: "refused",
        code: "NOT_SUPPORTED",
        reason: "the step's node did not opt in to steering (collaboration.steer)",
      };
    return held.live.deliver({ kind: "operator", principalId: input.principalId, text: input.text }, input.signal);
  }

  /**
   * Whether a peer participant's run may read an artifact a message names (#375, plan §2.4): the
   * run's own visibility rule (`RunContext.visibleArtifacts`: own, ancestors and their earlier
   * siblings). Fails closed for a run this process does not drive now and for an artifact the
   * run does not see; a `runId` the sender claimed must be the artifact's own run.
   */
  async peerArtifactVisible(
    ref: { artifactId: string; runId?: string | undefined },
    viewer: { binding: { kind: string; runId?: string } },
  ): Promise<boolean> {
    const runId = viewer.binding.kind === "step" ? viewer.binding.runId : undefined;
    const rc = runId ? this.live.get(runId) : undefined;
    if (!rc) return false;
    try {
      for (const artifact of (await rc.visibleArtifacts()).values())
        if (artifact.id === ref.artifactId) return ref.runId === undefined || ref.runId === artifact.producedBy.runId;
    } catch {
      return false;
    }
    return false;
  }

  /**
   * The peer service's write fence for `runId` (#373): called under the mailbox journal's lock
   * before a participant's event is written. A run this process drives and whose lease it lost
   * may not write for its participants. A run this process does not drive is not refused here
   * (recovery closes the participants of finished runs); its live sessions are elsewhere.
   */
  peerWriteFence(runId: string): void {
    const rc = this.live.get(runId);
    if (rc?.leaseLost) throw new OrreryError("RUN_LEASED", `ownership of run ${runId} was lost`, { runId });
  }

  /**
   * Who holds run `runId`'s lease now, for a participant's presence (#2254), read from the lease
   * store: `here` (this orchestrator), `elsewhere` (another process whose lease has not lapsed),
   * or `none` (no lease, or a lapsed one: no live process drives the run).
   */
  async peerRunHolder(runId: string): Promise<"here" | "elsewhere" | "none"> {
    const lease = await this.stores.leases.get(runLeaseResource(runId));
    if (!lease || lapsed(lease, this.clock.now())) return "none";
    return lease.holder === this.leaseHolder ? "here" : "elsewhere";
  }

  /** A run's status for peer recovery (#375): finished, cancelled, missing, or to be driven again. */
  async peerRunStatus(runId: string): Promise<"live" | "ended" | "cancelled" | "missing"> {
    try {
      const summary = await this.getSummary(runId);
      if (summary.status === "cancelled") return "cancelled";
      return isTerminalStatus(summary.status) ? "ended" : "live";
    } catch (error) {
      if (error instanceof OrreryError && error.code === "RUN_NOT_FOUND") return "missing";
      throw error;
    }
  }

  /** Let a step's participant go (#373): the step completed or failed for good. */
  private async closePeerStep(stepRunId: string, reason: PeerCloseReason): Promise<void> {
    const held = this.peerSteps.get(stepRunId);
    if (!held) return;
    this.peerSteps.delete(stepRunId);
    await held.participant.close(reason).catch((error: unknown) => {
      // The journal keeps it open; the run's end or a later sweep closes it.
      this.logger.warn("peer participant not closed", { stepRunId, reason, error: describeError(error) });
    });
  }

  /**
   * At the end of a drive of `rc`: a finished run lets every participant of its steps go; a run
   * that paused or stopped here keeps them registered for whoever drives it next (#373).
   */
  private async closePeerSteps(rc: RunContext): Promise<void> {
    for (const [stepRunId, held] of [...this.peerSteps]) {
      if (held.runId !== rc.id) continue;
      if (isTerminal(rc.state) && !rc.leaseLost)
        await this.closePeerStep(stepRunId, rc.state.run.status === "cancelled" ? "cancelled" : "run-ended");
      else {
        held.participant.detach();
        this.peerSteps.delete(stepRunId);
      }
    }
  }

  private async closeRunSessions(runId: string): Promise<void> {
    for (const [key, s] of this.sessions) {
      if (key.startsWith(`${runId}:`)) {
        this.sessions.delete(key);
        await s.close().catch(() => undefined);
        void s.returnSlot();
      }
    }
  }
}

/** A host's configured cap; a plugin host whose spec has no such field is unlimited. */
function hostCap(host: AgentHost): number | undefined {
  const cap = (host.spec as { maxSessions?: unknown }).maxSessions;
  return typeof cap === "number" ? cap : undefined;
}

/** How long `resume` waits for a parent that is just parking to let go of its run: 5 s in all (#2599). */
const PARKING_PARENT_TRIES = 50;
const PARKING_PARENT_DELAY_MS = 100;
/** How long a cancel waits for a run that this process holds only for now (#2665). */
const HELD_FOR_NOW_MS = 10_000;

/** A cancel that has not ended. `begun` once the run that it is for, `told`, was about to be driven. */
interface StandingCancel {
  now: () => Promise<void>;
  begun?: Promise<void>;
  told?: RunContext;
}

/** Whether `work` settled, either way, before a cancel has waited for too long. */
async function settledInTime(work: Promise<unknown>): Promise<boolean> {
  let timer: NodeJS.Timeout | undefined;
  const late = new Promise<false>((resolve) => (timer = setTimeout(resolve, HELD_FOR_NOW_MS, false)));
  const settled = work.then(
    () => true,
    () => true,
  );
  try {
    return await Promise.race([settled, late]);
  } finally {
    clearTimeout(timer);
  }
}

const TERMINAL_STATE_CACHE_SIZE = 256;

/**
 * The steering bounds of a person's words into a step outside any collaboration group (#1888):
 * the ceilings peers may be given, since each message is one a person approved.
 */
const OPERATOR_STEER_LIMITS = {
  steersPerStep: PEER_LIMIT_CEILINGS.steersPerStep,
  steersPerMinute: PEER_LIMIT_CEILINGS.steersPerMinute,
} as const;

/** Lease resources are namespaced, because a store will hold leases on more than runs. */
const RUN_LEASE_PREFIX = "run:";
export function runLeaseResource(runId: string): string {
  return `${RUN_LEASE_PREFIX}${runId}`;
}

export function isTerminal(state: RunState): boolean {
  return isTerminalStatus(state.run.status);
}

/** The same question of a status alone, for the summary a run is leased against. */
function isTerminalStatus(status: RunSummary["status"]): boolean {
  return status === "completed" || status === "failed" || status === "cancelled";
}

/** Steps that have been scheduled but not yet settled (scheduled, running or waiting). */
function openSteps(state: RunState): StepRun[] {
  return state.stepOrder
    .map((id) => state.steps[id]!)
    .filter((s) => s.status === "scheduled" || s.status === "running" || s.status === "waiting");
}

/** A skill as delivered to a step (#337): its content, read once, and its digest. */
interface DeliveredSkill {
  id: string;
  digest: string;
  files: { rel: string; text: string }[];
}

/** Each skill file as an ACP `resource` block, named by the skill, the file and the digest. */
function skillBlocks(skills: DeliveredSkill[]): acp.ContentBlock[] {
  return skills.flatMap((skill) =>
    skill.files.map((file) => ({
      type: "resource" as const,
      resource: {
        uri: skillResourceUri(skill.id, file.rel, skill.digest),
        mimeType: file.rel.endsWith(".md") ? "text/markdown" : "text/plain",
        text: file.text,
      },
    })),
  );
}

/**
 * The spec a pool agent's session opens with (#1237): the member its slot was granted on as
 * `profile`, and no `pool`, so the delegating session goes to that one remote and records it.
 * Every other agent is returned as it is.
 */
function poolMemberAgent<T extends { type?: string; pool?: string | undefined }>(
  agent: T,
  member: string | undefined,
): T {
  if (agent.type !== "orrery-daemon" || agent.pool === undefined) return agent;
  if (member === undefined)
    throw new OrreryError("DELEGATION_REFUSED", `no member of pool ${agent.pool} was chosen. Nothing was sent.`, {
      reason: "profile-invalid",
      profile: agent.pool,
    });
  const chosen: T = { ...agent, profile: member };
  delete chosen.pool;
  return chosen;
}

function isPoolAgent(agent: { type?: string; pool?: string | undefined }): boolean {
  return agent.type === "orrery-daemon" && agent.pool !== undefined;
}

/**
 * The pool member whose session open failed before anything was sent there, so the step may
 * try another one (#1237): a delegation refusal or transport failure that names a member
 * not tried yet. A refusal of the pool itself, a cancel or anything else ends the step.
 */
function poolMemberFailure(
  error: unknown,
  tried: ReadonlyMap<string, OrreryError>,
): { id: string; error: OrreryError } | undefined {
  if (!(error instanceof OrreryError)) return undefined;
  if (error.code !== "DELEGATION_REFUSED" && error.code !== "AGENT_TRANSPORT") return undefined;
  const details = error.details as { profile?: unknown; reason?: unknown; poolMember?: unknown } | undefined;
  if (details?.poolMember !== true || typeof details.profile !== "string") return undefined;
  if (tried.has(details.profile)) return undefined;
  return { id: details.profile, error };
}

/**
 * A pool agent's open that failed on the member its slot was granted on, with nothing sent:
 * marked so `openSession` may try another member. Only a refusal or transport failure that
 * names that member is marked; anything else is returned as it is.
 */
function markPoolMember(error: unknown, member: string | undefined): unknown {
  if (!(error instanceof OrreryError) || member === undefined) return error;
  if (error.code !== "DELEGATION_REFUSED" && error.code !== "AGENT_TRANSPORT") return error;
  const details = error.details ?? {};
  if (details.profile !== member) return error;
  return new OrreryError(error.code, error.message, { ...details, poolMember: true });
}

/** Two sets of step caps (#1138) as one, the lower of each holding. */
function lowerLimits(a: StepLimits | undefined, b: StepLimits): StepLimits {
  const lower = (x: number | undefined, y: number | undefined) =>
    x === undefined ? y : y === undefined ? x : Math.min(x, y);
  const maxTurns = lower(a?.maxTurns, b.maxTurns);
  const maxBudgetUsd = lower(a?.maxBudgetUsd, b.maxBudgetUsd);
  return { ...(maxTurns !== undefined ? { maxTurns } : {}), ...(maxBudgetUsd !== undefined ? { maxBudgetUsd } : {}) };
}
