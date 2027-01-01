/**
 * Node executors - one per node type. The orchestrator schedules a step,
 * builds a StepContext and calls the executor; the executor does the work and
 * returns an outcome. Custom node types (`custom:<name>`) plug in here.
 */
import type { AgentRegistry, AgentSession } from "@orrery/agents";
import type {
  Artifact,
  ArtifactRef,
  ArtifactSpec,
  Clock,
  Logger,
  NodeDef,
  NodeValidation,
  OrreryEventInput,
  StepResult,
  StepRun,
  TemplateRegistry,
  WorkflowDefinition,
  WorkflowGraph,
  WorkflowRegistry,
  Workspace,
} from "@orrery/core";
import type { Stores } from "@orrery/store";
import type { HumanInputPort } from "../human-input.js";
import type { PlanService } from "../plan/service.js";
import type { RunContext } from "../run-context.js";

export interface ResolvedArtifact extends Artifact {
  /** The body as text; for a binary artifact, what it is and where instead (`binary-artifact.ts`). */
  content: string;
}

/** Where a produced artifact came from, for its record. */
export interface ArtifactProvenanceInput {
  path?: string;
  parents?: string[];
  agentSessionId?: string;
  agentId?: string;
}

export type StepOutcome =
  | { kind: "completed"; result: StepResult }
  | {
      kind: "failed";
      error: { code: string; message: string; details?: Record<string, unknown> };
      retryable?: boolean;
      /**
       * What this attempt may have done outside Orrery (#357). `none`: the executor states it did
       * nothing outside, recorded on `step.failed`, so its retry budget may repeat it and no
       * review is needed. `repeatable`: it may have acted, but repeating it is safe, so the retry
       * budget may repeat it; nothing is claimed about its effect, and once the budget is spent
       * it waits for review like any other. Omitted: a node that leaves no other evidence is
       * assumed to have acted and is not repeated. Both are ignored once an agent turn was sent.
       */
      effect?: "none" | "repeatable";
    }
  /** The step cannot finish in this process (a human must answer, or a child run parked); the run is paused and re-attempts the node on resume. */
  | { kind: "paused"; reason: string; details?: Record<string, unknown> };

/** Everything an executor may need. Kept as an interface so tests can stub it. */
export interface StepContext {
  /** Runtime binds these to the exact durable gate and reserved destination step under its lease. */
  declareRevision?: (query: import("../human-input.js").HumanInputQuery) => Promise<void>;
  revisionInput?: {
    claim(
      render: (slot: import("../revision-delivery.js").RevisionSlot) => Promise<string>,
    ): Promise<import("../revision-delivery.js").RevisionHandoff>;
    beforeSend(handoff: import("../revision-delivery.js").RevisionHandoff): Promise<void>;
    confirm(handoff: import("../revision-delivery.js").RevisionHandoff): Promise<void>;
    uncertain(handoff: import("../revision-delivery.js").RevisionHandoff): Promise<void>;
  };
  readonly run: RunContext;
  readonly step: StepRun;
  readonly nodeId: string;
  readonly node: NodeDef;
  readonly definition: WorkflowDefinition;
  readonly workspace: Workspace;
  readonly signal: AbortSignal;
  readonly logger: Logger;
  readonly clock: Clock;
  /** How often an `artifact-present` step checks its deliverables, in ms; unset means 1.5 s. */
  readonly artifactWatchPollMs?: number | undefined;
  readonly stores: Stores;
  readonly agents: AgentRegistry;
  readonly templates: TemplateRegistry;
  readonly workflows: WorkflowRegistry;
  readonly humanInput: HumanInputPort;
  /** The run's turn limit (#2443, incubating `one-off-workflows`); absent on a run without one. */
  readonly turnLimit?: import("../turn-limit.js").StepTurnLimit | undefined;
  /** Long-term plan: dependencies, risks, decisions, schedule. */
  readonly plan: PlanService;
  /**
   * This step's project memory brief (#1396), composed when called; absent with project memory
   * off. Only `runAgentTurn` asks for it: memory never reaches conditions, routing or inputs.
   */
  readonly memoryBrief?: (() => Promise<import("@orrery/core").MemoryBrief | undefined>) | undefined;
  /**
   * The `prompt.pre` gate (#1940, experimental flag `hooks`; docs/hooks.md): asked before each prompt
   * an agent turn sends, first (`followUp` 0), follow-ups and peer inbox turns, on the prompt as
   * composed, with a count in place of any peer messages (`gateTurnPrompt` in agent-step.ts). Set only when a gate is registered
   * there; unset, prompts are sent as before. `blocked` fails the step with its error, not retried;
   * otherwise `prompt` is what to send (the original, with any context gates added appended in
   * labelled blocks) and `blocks` names each block for the turn's record.
   */
  readonly promptGate?:
    | ((input: {
        followUp: number;
        prompt: string;
      }) => Promise<
        | { blocked: { code: string; message: string; details: Record<string, unknown> } }
        | import("../lifecycle/gate-outcomes.js").PromptHookContext
      >)
    | undefined;
  /**
   * This step's peer participant for checkpoint delivery (#376; experimental `peer-collaboration`):
   * absent unless the step joined a collaboration group. Set by the orchestrator's `peers` seam
   * once the participant is registered; only `runAgentTurn` reads it.
   */
  readonly peers?: import("../peers/checkpoint.js").StepPeerDelivery | undefined;
  /**
   * The collaboration group a delegated step's session bridges (#376; experimental
   * `peer-collaboration`): set by the orchestrator only for an agent step whose agent runs on
   * another daemon (`type: orrery-daemon`) and selects `collaboration`; it then has no `peers`.
   * `runAgentTurn` hands it to the session on each turn (`TurnContext.collaboration`).
   */
  readonly peerBridge?: import("@orrery/agents").TurnCollaboration | undefined;
  /**
   * Live delivery into this step's running turns (#1854; experimental `peer-collaboration`): peer
   * steer requests and an operator's guidance. Absent unless the node opted in to steering. Set
   * by the orchestrator, which also hands it to the daemon's operator method; only `runAgentTurn`
   * opens turns on it.
   */
  readonly live?: import("../peers/live-delivery.js").LiveDelivery | undefined;
  /**
   * The `memory` configuration this run was admitted under (the generation it was pinned to), or
   * `undefined` for a run outside any generation. For a node that must not act wider than its
   * admission, alongside the live configuration (consolidation, #1402).
   */
  readonly admittedMemory?:
    (() => { readonly memory?: import("@orrery/core").OrreryConfig["memory"] } | undefined) | undefined;

  /**
   * Keeps the pictures and audio an agent returned (#2536) and answers what the update that held
   * them says of them; it never rejects. Set only while the incubating flag `remote-files` is on;
   * unset, the log has a note where each was.
   */
  readonly keepMedia?:
    | ((
        items: NonNullable<import("@orrery/agents").SessionUpdateEvent["media"]>,
      ) => Promise<import("../run-media.js").KeptMedia>)
    | undefined;

  /** Append an event for this run (id/seq/at assigned by the store). */
  emit<E extends OrreryEventInput>(event: Omit<E, "runId">): Promise<void>;
  /** Expression/template context for this step. */
  evalContext(extra?: Record<string, unknown>): Promise<Record<string, unknown>>;
  /** Evaluate an expression against the step context. */
  evaluate(expr: string, extra?: Record<string, unknown>): Promise<unknown>;
  /** Render a template body against the step context. */
  render(body: string, extra?: Record<string, unknown>): Promise<string>;
  /**
   * Resolve input artifact refs (own run + ancestors + descendants). The result
   * is aligned with `refs`: entry `i` is the artifact for `refs[i]`, or
   * `undefined` when an optional ref did not resolve. Required refs that are
   * missing throw ARTIFACT_MISSING.
   */
  resolveInputs(refs: ArtifactRef[]): Promise<(ResolvedArtifact | undefined)[]>;
  /** Record a produced artifact (stores content, emits artifact.recorded). */
  recordArtifact(
    spec: ArtifactSpec,
    content: string,
    extra?: ArtifactProvenanceInput & {
      /**
       * Checks the exact content that will be stored, after the run's redaction and before
       * anything is published or planned from it: a reason refuses the artifact, and the call
       * throws `ARTIFACT_INVALID` with it (#1172).
       */
      check?: (stored: string) => string | undefined;
      /**
       * Structured data the artifact is (#1137): when set, what is stored is this value with the
       * run's secret values redacted in it, keys included, then serialized as JSON, never
       * `content`. Redacting the value rather than its JSON text catches a secret whose JSON
       * form differs from the value (an escaped quote or backslash).
       */
      json?: unknown;
    },
  ): Promise<Artifact>;
  /**
   * Record a produced artifact whose body is not text (#2535): stored byte for byte, with no
   * structured data. Throws `BinaryHoldsSecret`, with nothing stored, when the bytes hold a
   * secret value of this run. `spec.mediaType` is a binary one.
   */
  recordBinaryArtifact(
    spec: ArtifactSpec & { mediaType: string },
    bytes: Uint8Array,
    extra?: ArtifactProvenanceInput,
  ): Promise<Artifact>;
  /**
   * Spawn a child run for a nested graph or registered workflow and wait for it. `branch` is
   * the child's stable key within the step (iteration index, branch name, work-item slug):
   * when this step is a re-attempt after an interruption, a child the previous attempt
   * spawned under the same key is resumed/reused instead of being spawned again.
   *
   * `signal` cancels just this child (the returned state is then `cancelled`), which is how
   * a container abandons siblings whose result can no longer change its own outcome; the
   * parent run's own signal always cancels every child it spawned.
   */
  runChild(
    target: { workflow: string } | { graph: WorkflowGraph; inlineId: string },
    options: {
      vars?: Record<string, unknown>;
      branch?: string;
      workspace?: Workspace;
      workItemId?: string;
      signal?: AbortSignal;
      /** Selection for the child; it inherits the parent run's overrides when absent. */
      overrides?: import("@orrery/core").RunOverrides;
    },
  ): Promise<import("@orrery/core").RunState>;
  /**
   * Obtain an ACP session for an agent (honours sessionMode). With `fork` (#1140), a session of
   * the step's own that branches the earlier step's session, in the fork's own checkout.
   * `readOnly` (#1176): a session of the step's own that cannot write, for a code review step;
   * refused by a factory that has none. `workspace` (#1852, trusted engine code only): a session of
   * the step's own in that checkout instead of the run's.
   */
  openSession(
    selector: import("@orrery/core").AgentSelector,
    options?: {
      workspace?: import("@orrery/core").Workspace;
      fork?: import("../orchestrator.js").StepFork;
      subagents?: readonly import("@orrery/agents").OpenSessionSubagent[];
      readOnly?: boolean;
    },
  ): Promise<{ session: AgentSession; release: () => Promise<void> }>;
  /**
   * Resolve an agent node's `fork` (#1140): the earlier step's session and the point to branch
   * at, and the fork's own checkout. Absent in a context that cannot fork (refused there).
   */
  prepareFork?(fork: { from: string; at: "start" | "end" }): Promise<import("../orchestrator.js").StepFork>;
  /** An agent node's `subagents` (#1141), each with the rules of the agent filling its role. */
  resolveSubagents?(
    defs: NonNullable<import("@orrery/core").AgentNode["subagents"]>,
  ): import("@orrery/agents").OpenSessionSubagent[];
  /**
   * The `step.completing` gate (#1941, experimental flag `hooks`; docs/hooks.md): asked by an agent
   * turn's completion loop once the deliverables are collected and pass Orrery's own checks, before
   * the step completes. Set only when a gate is registered there; unset, steps complete as before.
   * `retry` sends `prompt` as the next follow-up (one of `completion.maxFollowUps`, never more);
   * `failed` fails the step with its error, not retried.
   */
  readonly completionGate?:
    | ((
        input: import("../lifecycle/completion-gates.js").StepCompletingInput,
      ) => Promise<import("../lifecycle/completion-gates.js").StepCompletingOutcome>)
    | undefined;
}

export interface NodeExecutor<N extends NodeDef = NodeDef> {
  readonly type: N["type"];
  execute(ctx: StepContext & { node: N }): Promise<StepOutcome>;
  /**
   * Check a node of this type at load time (#308). `validateWorkflow` calls it for every
   * `custom:*` node whose executor is registered, so `orrery validate` and bootstrap reject a
   * malformed node before any agent has spent a turn. The core schema keeps custom nodes
   * loose, so `node` is the raw definition: parse it here the way `execute` does. Errors
   * block; warnings inform. Issue paths are relative to the node (`.rubric`).
   */
  validate?(node: N): NodeValidation;
}

export class NodeExecutorRegistry {
  private readonly executors = new Map<string, NodeExecutor>();
  register<N extends NodeDef>(executor: NodeExecutor<N>): this {
    this.executors.set(executor.type, executor);
    return this;
  }
  get(type: string): NodeExecutor | undefined {
    return this.executors.get(type);
  }
  types(): string[] {
    return [...this.executors.keys()];
  }
  /**
   * The `validateCustomNode` hook for a `ValidationContext`: the node's executor checks its
   * fields. A type nobody registered is a warning, not an error - the run would fail at that
   * node with NOT_SUPPORTED, but a validation pass without the plugin loaded (`orrery validate
   * <file>` against another config) should say what it could not check rather than refuse.
   */
  validateNode(node: NodeDef): NodeValidation | undefined {
    const executor = this.executors.get(node.type);
    if (!executor)
      return { warnings: [{ message: `no executor is registered for '${node.type}'; its fields were not checked` }] };
    return executor.validate?.(node);
  }
}

export const completed = (result: Partial<StepResult> = {}): StepOutcome => ({
  kind: "completed",
  result: { artifactIds: [], data: {}, ...result },
});
export const failed = (
  code: string,
  message: string,
  details?: Record<string, unknown>,
  retryable = false,
  /** See the failed outcome's `effect` (#357). */
  effect?: "none" | "repeatable",
): StepOutcome => ({
  kind: "failed",
  error: details ? { code, message, details } : { code, message },
  retryable,
  ...(effect ? { effect } : {}),
});
export const paused = (reason: string, details?: Record<string, unknown>): StepOutcome => ({
  kind: "paused",
  reason,
  ...(details ? { details } : {}),
});
