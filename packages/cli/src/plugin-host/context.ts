/** `ctx` for a plugin's executor: a step that runs in the Rust daemon, seen through calls to it. */
import type { AgentRegistry } from "@orrery/agents";
import {
  systemClock,
  type NodeDef,
  type RunState,
  type StepRun,
  type TemplateRegistry,
  type WorkflowDefinition,
  type WorkflowRegistry,
  type Workspace,
} from "@orrery/core";
import { RunContext, type HumanInputPort, type NodeExecutor, type PlanService, type StepContext } from "@orrery/engine";
import type { ArtifactStore, EventStore, Stores } from "@orrery/store";
import { base64, daemonLogger, notSupported, type DaemonLink } from "./rpc.js";

/** The plain parts of a `StepContext`, as the daemon sends them with `executor.execute`. */
export interface StepView {
  /** Names this step in calls to the daemon. */
  ctx: number;
  nodeId: string;
  node: NodeDef;
  definition: WorkflowDefinition;
  workspace: Workspace;
  step: StepRun;
  state: RunState;
  /** The state without what public readers must not see. Left out when it is the same. */
  publicState?: RunState;
  artifactWatchPollMs?: number;
}

/** What a step uses besides its own run. */
export interface StepSurroundings {
  agents: AgentRegistry;
  templates: TemplateRegistry;
  workflows: WorkflowRegistry;
  plan: PlanService;
  /** The port that a plugin supplied, if one did. */
  humanInput: HumanInputPort | undefined;
}

/** The answer to a `ctx.*` call: its value, and what it may have changed. */
interface StepAnswer {
  value?: unknown;
  step: StepRun;
  state?: RunState;
  /** Beside `state`, when it is not the same. */
  publicState?: RunState;
}

interface RunningStep {
  context: StepContext;
  ask: Ask;
}
type Ask = (
  method: string,
  params?: object,
  signal?: AbortSignal,
  cancelReason?: (reason: unknown) => string,
) => Promise<unknown>;

type RunProvided =
  | "id"
  | "definition"
  | "state"
  | "publicState"
  | "workspace"
  | "logger"
  | "emit"
  | "request"
  | "workItem"
  | "visibleArtifacts"
  | "evalContext";
/** These work on the provided ones alone, so they are the class's own. */
type RunInherited = "lastChoice" | "nextArtifactVersion";

/** The rest of `RunContext`: a plugin that uses one is told so. */
const RUN_REFUSED: Record<Exclude<keyof RunContext, RunProvided | RunInherited>, "value" | "function" | "async"> = {
  abort: "value",
  leaseLost: "value",
  cancelActor: "value",
  cancelCommandId: "value",
  lease: "value",
  turnLimit: "value",
  addRuntimeSecrets: "function",
  redactRuntimeSecrets: "function",
  holdsRuntimeSecret: "function",
  redactSecrets: "function",
  emitDetached: "function",
  holdsProtectedValue: "function",
  launchVar: "function",
  protectedValuesIn: "function",
  inheritSensitivity: "async",
  inheritSensitivityOwned: "async",
  withOwnership: "async",
  emitOwned: "async",
  settleDetached: "async",
  syncWorkItems: "async",
};

const EVENT_READS = ["read", "readTypes", "readRange", "lastSeq", "listRuns"] as const satisfies (keyof EventStore)[];
const ARTIFACT_READS = ["get", "content", "list"] as const satisfies (keyof ArtifactStore)[];

/** The steps that plugins' executors are running. */
export class Steps {
  /** By `ctx.run`, which a context that a plugin makes from its own (`{ ...ctx, node }`) still has. */
  private readonly running = new WeakMap<object, RunningStep>();
  /** The checks of `ctx.recordArtifact`, by the number of the call they belong to. */
  private readonly checks = new Map<number, (stored: string) => string | undefined>();

  constructor(private readonly link: DaemonLink) {
    link.answerNow("artifact.check", ({ call, stored }: { call: number; stored: string }) =>
      this.checks.get(call)?.(stored),
    );
  }

  /** The context for `view`'s step. */
  context(view: StepView, around: StepSurroundings, signal: AbortSignal): StepContext {
    const { link } = this;
    const { step, state } = view;
    // One object, as in the TypeScript daemon, so that `ctx.step` and the run's state agree.
    if (state.steps[step.id]) state.steps[step.id] = step;
    let publicState = view.publicState ?? state;
    const accept = (answer: unknown): unknown => {
      const now = answer as StepAnswer;
      refresh(step, now.step);
      if (now.state) {
        refresh(state, now.state);
        publicState = now.publicState ?? state;
      }
      return now.value;
    };
    const ask: Ask = async (method, params, signal, cancelReason) =>
      accept(await link.call(`ctx.${method}`, { ctx: view.ctx, ...params }, signal, cancelReason));
    const evalContext = (): Promise<Record<string, unknown>> => ask("evalContext") as Promise<Record<string, unknown>>;
    const logger = daemonLogger(link, view.ctx);

    const provided: Pick<RunContext, RunProvided> = {
      id: state.run.id,
      definition: view.definition,
      state,
      publicState: () => publicState,
      get workspace() {
        return state.run.workspace;
      },
      logger,
      emit: async (event, prepare) => {
        if (prepare) throw notSupported("ctx.run.emit with a function to run first");
        return ask("emit", { event }) as ReturnType<RunContext["emit"]>;
      },
      request: () => ask("request") as ReturnType<RunContext["request"]>,
      workItem: () => ask("workItem") as ReturnType<RunContext["workItem"]>,
      visibleArtifacts: async () => new Map((await ask("visibleArtifacts")) as VisibleArtifacts),
      evalContext: async (extra) => {
        // The step's context is the run's with these two added.
        const { step: _step, riskMatrix: _riskMatrix, ...context } = await evalContext();
        return { ...context, ...extra };
      },
    };
    const run = Object.create(RunContext.prototype, {
      ...Object.getOwnPropertyDescriptors(provided),
      ...refused("ctx.run", RUN_REFUSED),
    }) as RunContext;

    const context: StepContext = {
      run,
      step,
      nodeId: view.nodeId,
      node: view.node,
      definition: view.definition,
      workspace: view.workspace,
      signal,
      logger,
      clock: systemClock,
      artifactWatchPollMs: view.artifactWatchPollMs,
      stores: readOnlyStores(ask),
      agents: around.agents,
      templates: around.templates,
      workflows: around.workflows,
      humanInput: {
        ask: async ({ signal, live, ...query }) => {
          if (live) throw notSupported("asking for a live agent turn (query.live)");
          return ask("ask", { query }, signal) as Promise<string | undefined>;
        },
        // The daemon's own ports record an answer only for a live agent turn.
        recordsAnswer: (query) => around.humanInput?.recordsAnswer?.(query) ?? false,
      },
      plan: around.plan,
      emit: async (event) => void (await ask("emit", { event })),
      evalContext: async (extra) => ({ ...(await evalContext()), ...extra }),
      evaluate: (expr, extra) => ask("evaluate", { expr, extra }),
      render: (body, extra) => ask("render", { body, extra }) as Promise<string>,
      resolveInputs: async (refs) =>
        ((await ask("resolveInputs", { refs })) as unknown[]).map((found) => found ?? undefined) as Awaited<
          ReturnType<StepContext["resolveInputs"]>
        >,
      recordArtifact: async (spec, content, { check, ...extra } = {}) => {
        const params = { ctx: view.ctx, spec, content, extra, check: check !== undefined };
        const { id, answer } = link.start("ctx.recordArtifact", params);
        let thrown: { value: unknown } | undefined;
        if (check)
          this.checks.set(id, (stored) => {
            try {
              return check(stored);
            } catch (value) {
              thrown = { value };
              throw value;
            }
          });
        try {
          return accept(await answer) as Awaited<ReturnType<StepContext["recordArtifact"]>>;
        } catch (error) {
          // What the plugin's own check threw comes back to it as it was, not as what crossed over.
          throw thrown ? thrown.value : error;
        } finally {
          this.checks.delete(id);
        }
      },
      recordBinaryArtifact: (spec, bytes, extra = {}) =>
        ask("recordBinaryArtifact", { spec, bytes: base64(bytes), extra }) as ReturnType<
          StepContext["recordBinaryArtifact"]
        >,
      runChild: (target, { signal, ...options }) => {
        // The words the TypeScript daemon cancels a child with.
        const why = (reason: unknown) => (typeof reason === "string" ? reason : "cancelled by parent step");
        return ask("runChild", { target, options }, signal, why) as Promise<RunState>;
      },
      ...refusedFunctions("ctx", ["admittedMemory", "resolveSubagents"]),
      openSession: () => Promise.reject(notSupported("ctx.openSession")),
      prepareFork: () => Promise.reject(notSupported("ctx.prepareFork")),
    };
    this.running.set(run, { context, ask });
    return context;
  }

  /**
   * `execute` of the daemon's own executor of `type`: it runs there, for the step whose context it is
   * given. A plugin may give it another `node` and `signal`; anything else it changed would not
   * reach the daemon, so that is refused.
   */
  builtin(type: string): NodeExecutor["execute"] {
    return async (given) => {
      const step = this.running.get(given.run);
      if (!step) throw notSupported(`running the built-in executor of '${type}' outside of a step`);
      const own = step.context as unknown as Record<string, unknown>;
      // Inherited ones too: `Object.create(ctx)`.
      for (const name in given)
        if (name !== "node" && name !== "signal" && Reflect.get(given, name) !== own[name])
          throw notSupported(`another ctx.${name} for the built-in executor of '${type}'`);
      return step.ask("builtin", { type, node: given.node }, given.signal) as ReturnType<NodeExecutor["execute"]>;
    };
  }
}

type VisibleArtifacts = [
  string,
  Awaited<ReturnType<RunContext["visibleArtifacts"]>> extends Map<string, infer A> ? A : never,
][];

/** `ctx.stores`, of which a plugin may read the events and the artifacts. */
function readOnlyStores(ask: Ask): Stores {
  const read =
    (store: string, method: string) =>
    (...args: unknown[]) =>
      ask("store", { store, method, args });
  const reads = (store: string, methods: readonly string[]) =>
    Object.fromEntries(methods.map((method) => [method, read(store, method)]));
  const bytes = read("artifacts", "bytes");
  return refusingOthers("ctx.stores", {
    events: refusingOthers("ctx.stores.events", reads("events", EVENT_READS)),
    artifacts: refusingOthers("ctx.stores.artifacts", {
      ...reads("artifacts", ARTIFACT_READS),
      bytes: async (id: string) => Buffer.from((await bytes(id)) as string, "base64"),
    }),
  }) as unknown as Stores;
}

/** `known`, where every other name is refused when it is read. */
function refusingOthers<T extends object>(owner: string, known: T): T {
  return new Proxy(known, {
    get(target, name) {
      // What JavaScript itself looks for on any object is not the plugin's question.
      if (typeof name === "symbol" || name in target || name === "then" || name === "toJSON")
        return Reflect.get(target, name) as unknown;
      throw notSupported(`${owner}.${name}`);
    },
  });
}

function refusedFunctions<Name extends string>(owner: string, names: readonly Name[]): Record<Name, () => never> {
  const refusal = (name: Name) => () => {
    throw notSupported(`${owner}.${name}`);
  };
  return Object.fromEntries(names.map((name) => [name, refusal(name)])) as Record<Name, () => never>;
}

function refused(owner: string, members: Record<string, "value" | "function" | "async">): PropertyDescriptorMap {
  const descriptor = (name: string, kind: "value" | "function" | "async"): PropertyDescriptor => {
    const refuse = () => {
      throw notSupported(`${owner}.${name}`);
    };
    if (kind === "value") return { get: refuse, enumerable: true };
    return { value: kind === "async" ? () => Promise.reject(notSupported(`${owner}.${name}`)) : refuse };
  };
  return Object.fromEntries(Object.entries(members).map(([name, kind]) => [name, descriptor(name, kind)]));
}

/**
 * Make `target` what `source` is, in place: as in the TypeScript daemon, whoever holds the step, the
 * run's state or a part of it sees it as it is now.
 */
function refresh(target: object, source: object): void {
  const held = target as Record<string, unknown>;
  for (const name of Object.keys(held)) if (!Object.hasOwn(source, name)) delete held[name];
  if (Array.isArray(target) && Array.isArray(source)) target.length = source.length;
  for (const [name, value] of Object.entries(source)) {
    const before = held[name];
    if (isObject(before) && isObject(value) && Array.isArray(before) === Array.isArray(value)) refresh(before, value);
    else held[name] = value;
  }
}

function isObject(value: unknown): value is object {
  return typeof value === "object" && value !== null;
}
