/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md "What `orrery serve` wires"): what a daemon
 * knows about the run a hook is asked about, by run id, for the dispatcher's and the gates' scopes.
 *
 * - **Which hooks.** A run's are those of the generation it was admitted under and of the workflow
 *   definition it is pinned to (`runHooks`), never the configuration as it reads now: an applied
 *   edit reaches only later runs. A run with no recorded generation, or one whose generation or
 *   definition cannot be read back, has no scope (`undefined`), and every caller fails closed on
 *   that: a gate counts it as its strongest decision, the dispatcher reports `scope-unavailable`.
 * - **The run's redaction.** While this process drives the run (or asks its `run.admit` gate), the
 *   run's own (`Orchestrator.hookRun`): its protected inputs and the secret values its sessions
 *   read. Otherwise the protected values its private execution record keeps; the public log the bus
 *   reads was already redacted of its sessions' secret values when it was written.
 * - **Context.** The run's root (by its parent chain), workflow and version; a step's node, type and
 *   attempt as the log scheduled it, and its agent and host as the session that opened for it says.
 *
 * Reads only. Nothing here decides whether a hook runs: that is trust, the writable roots and the
 * runner, asked by the dispatcher and the gates at every launch.
 */
import {
  runHooks,
  type DeclaredHook,
  type OrreryConfig,
  type OrreryEvent,
  type WorkflowDefinition,
} from "@orrery/core";
import { redactExecutionValue, type EventStore, type ExecutionStore } from "@orrery/store";
import type { GenerationMaterial } from "../configuration-generation.js";
import type { HookAdmittingRun } from "../orchestrator.js";
import type { HookEnvelopeRedaction, HookEnvelopeRun, HookEnvelopeStep } from "./envelope.js";

/** A run's hooks and what an envelope about it needs. */
export interface HookRunScope {
  /** `runHooks` of the run's admitted generation and pinned workflow. */
  readonly hooks: readonly DeclaredHook[];
  /** The configuration the run was admitted under: its `hooks.http.allowedUrls`, limits and roots. */
  readonly config: OrreryConfig;
  /** The generation the run was admitted under. */
  readonly generation: GenerationMaterial;
  readonly run: HookEnvelopeRun;
  readonly redaction: HookEnvelopeRedaction;
}

export interface HookRunScopesOptions {
  readonly orchestrator: {
    readonly stores: { readonly events: EventStore; readonly execution: ExecutionStore };
    hookRun(runId: string): HookAdmittingRun | undefined;
    definitionFor(workflowId: string, version: string, stored?: boolean): Promise<WorkflowDefinition>;
  };
  /** A recorded generation, as recovery restores it (`ConfigurationGenerations.restore`). */
  readonly restore: (generationId: string) => Promise<GenerationMaterial>;
}

/** How far a parent chain is followed to its root; deeper is refused (no scope). */
const MAX_DEPTH = 64;

export class HookRunScopes {
  constructor(private readonly options: HookRunScopesOptions) {}

  /** The run's scope, or `undefined` when it cannot be found (every caller fails closed). */
  async run(runId: string): Promise<HookRunScope | undefined> {
    try {
      const live = this.options.orchestrator.hookRun(runId);
      if (live) return await this.fromLive(runId, live);
      return await this.fromRecords(runId);
    } catch {
      return undefined;
    }
  }

  /** The step's context in `runId`, or `undefined` when the log does not name it. */
  async step(runId: string, stepRunId: string): Promise<HookEnvelopeStep | undefined> {
    try {
      const log = await this.options.orchestrator.stores.events.read(runId);
      return stepOf(log, stepRunId);
    } catch {
      return undefined;
    }
  }

  private async fromLive(runId: string, live: HookAdmittingRun): Promise<HookRunScope | undefined> {
    const generation = live.generation;
    if (!generation) return undefined;
    const rootRunId = live.parentRunId === undefined ? runId : await this.root(live.parentRunId);
    if (rootRunId === undefined) return undefined;
    return scope(runId, rootRunId, live.definition, generation, {
      redactSecrets: <T>(value: T): T => live.redactSecrets(value),
    });
  }

  private async fromRecords(runId: string): Promise<HookRunScope | undefined> {
    const first = await this.created(runId);
    const generationId = first?.payload.provenance?.configGeneration;
    if (!first || generationId === undefined) return undefined;
    const { workflowId, workflowVersion, workflowStored, parentRunId } = first.payload;
    const [definition, generation, inputs] = await Promise.all([
      this.options.orchestrator.definitionFor(workflowId, workflowVersion, workflowStored === true),
      this.options.restore(generationId),
      this.options.orchestrator.stores.execution.getInputs(runId),
    ]);
    // A run that stored protected inputs must have them back, or nothing could be redacted.
    if (first.payload.executionInputsStored && !inputs) return undefined;
    const rootRunId = parentRunId === undefined ? runId : await this.root(parentRunId);
    if (rootRunId === undefined) return undefined;
    const secrets = inputs?.secrets ?? [];
    return scope(runId, rootRunId, definition, generation, {
      redactSecrets: <T>(value: T): T => (secrets.length ? redactExecutionValue(value, secrets, true) : value),
    });
  }

  private async created(runId: string): Promise<Extract<OrreryEvent, { type: "run.created" }> | undefined> {
    const first = (await this.options.orchestrator.stores.events.readRange(runId, { limit: 1 }))[0];
    return first?.type === "run.created" ? first : undefined;
  }

  /** The root of the chain `runId` is in, or `undefined` when a link cannot be read. */
  private async root(runId: string): Promise<string | undefined> {
    let at = runId;
    for (let depth = 0; depth < MAX_DEPTH; depth++) {
      const live = this.options.orchestrator.hookRun(at);
      let parent: string | undefined;
      if (live) parent = live.parentRunId;
      else {
        const first = await this.created(at);
        if (!first) return undefined;
        parent = first.payload.parentRunId;
      }
      if (parent === undefined) return at;
      at = parent;
    }
    return undefined;
  }
}

function scope(
  runId: string,
  rootRunId: string,
  definition: WorkflowDefinition,
  generation: GenerationMaterial,
  redaction: HookEnvelopeRedaction,
): HookRunScope {
  const config = generation.snapshot.config;
  return {
    hooks: runHooks(config, definition),
    config,
    generation,
    run: { id: runId, rootRunId, workflowId: definition.id, workflowVersion: definition.version },
    redaction,
  };
}

/** A step's context from its run's log: as it was scheduled, and the session that opened for it. */
export function stepOf(log: readonly OrreryEvent[], stepRunId: string): HookEnvelopeStep | undefined {
  let step: HookEnvelopeStep | undefined;
  let session: { agentId: string; hostId: string } | undefined;
  for (const event of log) {
    if (event.type === "step.scheduled" && event.payload.stepRunId === stepRunId)
      step = {
        id: stepRunId,
        nodeId: event.payload.nodeId,
        nodeType: event.payload.nodeType,
        attempt: event.payload.attempt,
      };
    else if (event.type === "agent.session.opened" && event.payload.stepRunId === stepRunId)
      session = { agentId: event.payload.agentId, hostId: event.payload.hostId };
  }
  return step && session ? { ...step, ...session } : step;
}
