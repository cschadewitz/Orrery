/**
 * Hooks (#1950, experimental flag `hooks`; docs/hooks.md "What `orrery serve` wires"): live hook
 * dispatch and the hook gates in `orrery serve`, only while the flag is on. With it off nothing here
 * is constructed, nothing is opened and no file is made.
 *
 * What it wires, over the same trust store and hook journal the hook reads use:
 *
 * - **The observe dispatcher** (`HookDispatcher`) on the lifecycle bus, recovered from the journal
 *   before it takes a live event, with the `http` effect outbox under the store
 *   (`<store>/hook-effects/`).
 * - **The gates**: `run.admit`, `step.pre` and `prompt.pre` (`HookGates`), `step.completing` and
 *   `memory.admitting` (`HookCompletionGates`), chained after plugins' gates so neither can loosen
 *   the other; `tool.pre` and `permission.request` (`HookToolGate`) per agent session.
 * - **Which hooks**: a run's are those of the generation it was admitted under and its pinned
 *   workflow (`HookRunScopes`); an event outside a run reaches the daemon's hooks of the active
 *   generation. A run whose scope cannot be read fails closed at every gate.
 * - **Writable roots, now**: the configuration roots of the active generation and of the run's
 *   admitted one, and the directories of every agent session this process has open (its working
 *   directory, its additional directories and the roots it reported), registered before the
 *   session is opened and kept until its process is gone (`SessionRoots`).
 * - **Containment**: this host's route, probed once (`hookContainment`). The runner decides: a
 *   command hook starts only inside a route, and its answer is read only from an end that counts: a
 *   pid namespace's, or a Windows Job Object's. Elsewhere command deliveries end `refused` (no route) or
 *   `completion-unverified` (a cgroup leaf), and their gates take their failure decision.
 * - **Secrets**: the daemon owner's `secret.use`, audited (`hookSecretUseAuthority`).
 *
 * - **`mcp` and `orrery` hooks** (#1943), each call made with one current credential of the
 *   principal that trusted the hook: `mcp` through `serveHookMcp`, its observe deliveries through
 *   their own outbox (`<store>/hook-mcp-effects/`); `orrery` through the executor the daemon hands
 *   back over its guarded method table (`operator`). Until it does, and without token
 *   authentication, an `orrery` hook calls nothing and fails (`forbidden`).
 *
 * Not wired, and why:
 *
 * - `hook.ran` for observe deliveries is not appended to the run's log (the run is usually over by
 *   then, and its log has one writer): the journal holds every delivery and `hooks.deliveries.list`
 *   reads it. The tool gates do append `hook.ran`, durably, before their answer is applied.
 *
 * **`hooks.test`** (#1944, protocol 2.133) is offered from here (`test`), over the same runner,
 * containment, process slots, secrets and trust store as a delivery. Its writable roots are a
 * snapshot of the roots this daemon tracks: the active generation's configuration roots, those of
 * every generation a run this process drives (or is admitting) was admitted under, and every open
 * session's directories. A recorded event (`--from-run`) is read back from the run's own log by the
 * same replay the dispatcher recovers with, with the run's context and redaction as a delivery
 * gets them, and its check adds the roots of the generation that run was admitted under, finished
 * or not, as the run's delivery would (`hookTestSource`).
 */
import { randomUUID } from "node:crypto";
import { resolve as resolvePath } from "node:path";
import {
  daemonHooks,
  featureEnabled,
  HOOK_CONFIG_DEFAULTS,
  hookCommandVariables,
  hookRefusedRoots,
  hookSources,
  runHooks,
  type DeclaredHook,
  type HookEventName,
  type HookRefusedRoot,
  type LifecycleEvent,
  type Logger,
  type OrreryConfig,
} from "@orrery/core";
import {
  hookContainment,
  hookProcessSlots,
  runHookCommand,
  secretHostBinding,
  type AgentSession,
  type HookContainmentChoice,
  type HookSecrets,
} from "@orrery/agents";
import {
  chainGateRunners,
  HookCompletionGates,
  HookDispatcher,
  HookGates,
  HookHttpEffects,
  HookMcpEffects,
  HookRunScopes,
  HookToolGate,
  type GenerationMaterial,
  type HookCommandRunner,
  type HookEnvelopeDaemon,
  type HookEnvelopeStep,
  type HookEventScope,
  type HookOrrerySettings,
  type HookRunScope,
  type LifecycleBus,
  type LifecycleGateRunner,
  type Orchestrator,
  type RawLifecycleEvent,
  type SessionFactory,
} from "@orrery/engine";
import {
  EffectOutbox,
  HOOK_EFFECT_OUTBOX_DIR,
  HOOK_MCP_EFFECT_OUTBOX_DIR,
  HookHttpEffectRecordSchema,
  HookMcpEffectRecordSchema,
  JsonlDurableInbox,
  type HookJournal,
  type HookTrustStore,
} from "@orrery/store";
import { hookSecretUseAuthority, type AuditSink, type HooksTestSource, type Principal } from "@orrery/daemon";
import { serveHookMcp } from "./hook-mcp-serve.js";

interface ServedApp {
  readonly configDir: string;
  readonly logger: Logger;
  readonly orchestrator: Orchestrator;
  readonly lifecycle?: LifecycleBus | undefined;
  readonly generations: {
    readonly current: GenerationMaterial;
    restore(id: string): Promise<GenerationMaterial>;
  };
}

export interface ServeHookDispatchOptions {
  readonly app: ServedApp;
  readonly storeDir: string;
  readonly trust: HookTrustStore;
  readonly journal: HookJournal;
  readonly daemon: HookEnvelopeDaemon;
  /** The daemon owner whose secret grants a hook's secrets are decided on, and the audit trail. */
  readonly owner: {
    readonly id: string;
    readonly principals: (principalId: string) => readonly Principal[];
    readonly audit?: AuditSink | undefined;
  };
  /** This host's containment route; probed once by default. */
  readonly containment?: HookContainmentChoice | undefined;
}

export interface ServeHookDispatch {
  /** The gates `memory.admitting` asks, for the consolidation source: plugins' first, then the hooks'. */
  readonly admissionGates: LifecycleGateRunner;
  /** The route command hooks run in here, or why they are refused. */
  readonly containment: HookContainmentChoice;
  /** What `hooks.test` runs with here (#1944): the daemon offers the method with it. */
  readonly test: HooksTestSource;
  /** Take the daemon's executor for `orrery` hooks, once the daemon has built its guarded table. */
  readonly operator: (execute: HookOrrerySettings["execute"]) => void;
  /** Recover the journal, then take live events. Resolves once recovery is done. */
  start(): Promise<void>;
  /** Let what runs finish (bounded), then stop: nothing more starts, pending deliveries stay journaled. */
  close(options?: { drainMs?: number }): Promise<void>;
}

/** The directories of every agent session this process has open, by the factory that opens them. */
/**
 * The generation each run event was admitted under, carried with that event object itself: the
 * dispatcher hands the same `entry.event` to `scope` and then to `writableRoots` within an attempt,
 * so no other dispatch work can evict it between scope resolution and root validation (a run-ID
 * cache could). A miss re-resolves; if the run's generation is unavailable it throws, so the launch
 * check fails closed instead of validating against current roots only.
 */
export class AdmittedGenerations<G> {
  private readonly byEvent = new WeakMap<object, G>();

  remember(event: unknown, generation: G): void {
    this.byEvent.set(event as object, generation);
  }

  async admitted(event: unknown, resolve: () => Promise<G | undefined>): Promise<G> {
    const remembered = this.byEvent.get(event as object);
    if (remembered !== undefined) return remembered;
    const resolved = await resolve();
    if (resolved === undefined) throw new Error("hook dispatch: the run's admitted generation is unavailable");
    return resolved;
  }
}

export class SessionRoots {
  private readonly open = new Map<number, readonly string[]>();
  private next = 0;

  /** Every directory a session open now can write as its workspace. */
  directories(): string[] {
    return [...new Set([...this.open.values()].flat())];
  }

  /** `factory`, registering each session's directories before it opens and until its process is gone. */
  wrap(factory: SessionFactory): SessionFactory {
    return async (options) => {
      const id = this.next++;
      const declared = [options.cwd, ...(options.additionalDirectories ?? [])];
      this.open.set(id, declared);
      let session: AgentSession;
      try {
        session = await factory(options);
      } catch (error) {
        this.open.delete(id);
        throw error;
      }
      this.open.set(id, [...declared, ...(session.workspaceRoots ?? [])]);
      const gone = session.terminated ?? session.closed;
      void gone.then(
        () => this.open.delete(id),
        // An exit that cannot be observed is not evidence it is gone: keep its roots.
        () => undefined,
      );
      return session;
    };
  }
}

/**
 * The writable roots of `generations` (each generation once, however often it is named) and of the
 * open sessions' `directories`: what a launch check refuses a hook's program inside.
 */
export function unionWritableRoots<G>(
  generations: Iterable<G>,
  rootsOf: (generation: G) => HookRefusedRoot[],
  directories: readonly string[],
): HookRefusedRoot[] {
  return [
    ...[...new Set(generations)].flatMap(rootsOf),
    ...directories.map((path, i) => ({ source: `sessions[${i}]`, path })),
  ];
}

/** What `hookTestSource` builds a test source from: the dispatcher's own parts. */
export interface HookTestSourceParts extends Omit<HooksTestSource, "roots" | "recorded"> {
  /**
   * The refusal roots this daemon tracks now (the active generation's, every live or admitting
   * run's admitted generation's, every open session's), with `admitted`'s when given.
   */
  readonly roots: (admitted?: GenerationMaterial) => Promise<HookRefusedRoot[]>;
  /** Every lifecycle delivery of a run's log, as recovery replays it. */
  readonly replay: (runId: string) => Promise<readonly { cursor: { seq: number; index: number }; event: unknown }[]>;
  readonly scope: (runId: string) => Promise<HookRunScope | undefined>;
  readonly step: (runId: string, stepRunId: string) => Promise<HookEnvelopeStep | undefined>;
}

/**
 * `hooks.test`'s source in `orrery serve` (#1944). A fixture is checked against a snapshot of the
 * refusal roots this daemon tracks (no run's generation of its own). A recorded event is checked
 * against those and the roots of the generation its run was admitted under, as that run's delivery
 * would be, finished run or not: a run whose admitted generation (its scope) cannot be resolved is
 * no event (`event-unavailable`), never the daemon's roots alone.
 */
export function hookTestSource(parts: HookTestSourceParts): HooksTestSource {
  const { roots, replay, scope: scopeOf, step: stepOf, ...rest } = parts;
  return {
    ...rest,
    roots: () => roots(undefined),
    recorded: async (runId, seq, index) => {
      const found = (await replay(runId)).find(
        (delivery) => delivery.cursor.seq === seq && delivery.cursor.index === index,
      );
      if (!found) return undefined;
      const event = found.event as LifecycleEvent & { stepRunId?: string };
      const scope = await scopeOf(runId);
      if (!scope) return undefined;
      // The step the event names, whichever hook is tested: a context that cannot be read is no event.
      const step = event.stepRunId === undefined ? undefined : await stepOf(runId, event.stepRunId);
      if (event.stepRunId !== undefined && !step) return undefined;
      const admitted = scope.generation;
      return {
        event,
        run: { run: scope.run, ...(step ? { step } : {}), secrets: scope.redaction },
        roots: () => roots(admitted),
      };
    },
  };
}

const platform = process.platform === "win32" ? "win32" : "posix";

/** The daemon's workspace root on this host, for an envelope's relative paths. */
function workspaceRootOf(config: OrreryConfig, configDir: string): string {
  const ws = config.workspace;
  if (ws.provider === "local") return resolvePath(configDir, ws.root ?? ".");
  if (ws.provider === "git-worktree") return resolvePath(configDir, ws.repo);
  return configDir;
}

/** Live dispatch and the hook gates, or `undefined` with the flag off or without a bus. */
export function serveHookDispatch(options: ServeHookDispatchOptions): ServeHookDispatch | undefined {
  const { app, trust, journal, daemon, storeDir } = options;
  const bus = app.lifecycle;
  if (!featureEnabled("hooks") || !bus) return undefined;
  const logger = app.logger;
  const orchestrator = app.orchestrator;
  const current = () => app.generations.current;
  const variables = hookCommandVariables(app.configDir, platform);
  const containment = options.containment ?? hookContainment();
  const slots = hookProcessSlots(
    current().snapshot.config.hooks?.limits?.maxConcurrent ?? HOOK_CONFIG_DEFAULTS.limits.maxConcurrent,
  );
  const runner: HookCommandRunner = (request, opts) => runHookCommand(request, { ...opts, containment });

  // Every session the orchestrator opens (each step's, the coordinator's host) is registered.
  const sessions = new SessionRoots();
  orchestrator.sessionFactory = sessions.wrap(orchestrator.sessionFactory);

  const scopes = new HookRunScopes({ orchestrator, restore: (id) => app.generations.restore(id) });
  const rootsOf = (generation: GenerationMaterial): HookRefusedRoot[] =>
    hookRefusedRoots(generation.snapshot.config, {
      configDir: generation.snapshot.workspaceInputs?.configDir ?? app.configDir,
      ...(generation.snapshot.workspaceInputs?.keplerTaskDir !== undefined
        ? { keplerTaskDir: generation.snapshot.workspaceInputs.keplerTaskDir }
        : {}),
    });
  /**
   * Every directory agents can write now: both generations' roots and every open session's. With
   * `everyRun`, the roots of every generation a live or admitting run was admitted under as well,
   * for a test, which is outside any run (#1944).
   */
  const writableRoots = async (
    admitted?: GenerationMaterial,
    everyRun = false,
    active = current(),
  ): Promise<HookRefusedRoot[]> => {
    const generations = [active, ...(admitted ? [admitted] : []), ...(everyRun ? orchestrator.hookGenerations() : [])];
    return unionWritableRoots(generations, rootsOf, sessions.directories());
  };

  // The owner's secrets only, decided and audited at each use; read on the daemon's own host.
  const localHostId = () => current().snapshot.config.hosts.find((host) => host.type === "local")?.id ?? "local";
  const authorize = hookSecretUseAuthority({
    owner: options.owner.id,
    principals: options.owner.principals,
    hostBinding: (hostId) => {
      const spec = current().snapshot.config.hosts.find((host) => host.id === hostId);
      return spec ? secretHostBinding(spec) : undefined;
    },
    audit: options.owner.audit,
  });
  const secrets: HookSecrets = {
    get catalog() {
      return current().snapshot.config.secrets ?? {};
    },
    get hostId() {
      return localHostId();
    },
    authorize,
  };
  // ---- the tool handlers (#1943) ----
  const mcp = serveHookMcp({
    generation: current,
    sessionDirectories: () => sessions.directories(),
    writableRoots: async (active, runId) => {
      if (runId === undefined) return writableRoots(undefined, false, active);
      const generation = (await scopes.run(runId))?.generation;
      if (!generation) throw new Error("hook dispatch: the run's admitted generation is unavailable");
      return writableRoots(generation, false, active);
    },
    principals: options.owner.principals,
    audit: options.owner.audit,
    slots,
    logger,
    clientInfo: { name: "orrery", version: daemon.orreryVersion },
  });
  let execute: HookOrrerySettings["execute"] | undefined;
  const orrery: HookOrrerySettings = {
    execute: async (call) => (execute ? execute(call) : { ok: false, code: "forbidden", sent: "no" }),
  };

  // The workspace (`workspace:`) is restart-required: the active generation's at start holds.
  const workspaceRoot = workspaceRootOf(current().snapshot.config, app.configDir);

  /** The run's hooks and context, with the step's when the event names one and a hook could take it. */
  const runContext = async (
    runId: string,
    stepRunId: string | undefined,
    name: HookEventName,
  ): Promise<{ scope: HookRunScope; step?: HookEnvelopeStep | undefined } | undefined> => {
    const scope = await scopes.run(runId);
    if (!scope) return undefined;
    const named = scope.hooks.some((hook) => hookNames(hook, name));
    if (stepRunId === undefined || !named) return { scope };
    const step = await scopes.step(runId, stepRunId);
    if (!step) return undefined;
    return { scope, step };
  };
  const envelopeRun = (found: { scope: HookRunScope; step?: HookEnvelopeStep | undefined }) => ({
    run: found.scope.run,
    ...(found.step ? { step: found.step } : {}),
    secrets: found.scope.redaction,
  });
  const ids = (event: unknown) => event as { name: HookEventName; runId?: string; stepRunId?: string };

  // ---- the observe dispatcher ----
  const effects = new HookHttpEffects(
    new EffectOutbox(new JsonlDurableInbox(resolvePath(storeDir, HOOK_EFFECT_OUTBOX_DIR), HookHttpEffectRecordSchema)),
    () => new Date().toISOString(),
  );
  const mcpEffects = new HookMcpEffects(
    new EffectOutbox(
      new JsonlDurableInbox(resolvePath(storeDir, HOOK_MCP_EFFECT_OUTBOX_DIR), HookMcpEffectRecordSchema),
    ),
    () => new Date().toISOString(),
  );
  const daemonScope = (): HookEventScope => {
    const config = current().snapshot.config;
    return {
      hooks: hookSources(config.hooks).includes("daemon") ? daemonHooks(config) : [],
      variables,
      queuePerHook: config.hooks?.limits?.queuePerHook,
      allowedUrls: config.hooks?.http?.allowedUrls,
    };
  };
  const generationOf = new AdmittedGenerations<GenerationMaterial>();
  const dispatcher = new HookDispatcher({
    journal,
    trust,
    scope: async (event: RawLifecycleEvent) => {
      const { name, runId, stepRunId } = ids(event);
      if (runId === undefined) return daemonScope();
      const found = await runContext(runId, stepRunId, name);
      if (!found) return undefined;
      generationOf.remember(event, found.scope.generation);
      return {
        hooks: found.scope.hooks,
        variables,
        run: envelopeRun(found),
        queuePerHook: found.scope.config.hooks?.limits?.queuePerHook,
        allowedUrls: found.scope.config.hooks?.http?.allowedUrls,
      };
    },
    writableRoots: async (event) => {
      const { runId } = ids(event);
      if (runId === undefined) return writableRoots(undefined);
      return writableRoots(await generationOf.admitted(event, async () => (await scopes.run(runId))?.generation));
    },
    replay: (log) => bus.replay(log),
    daemon,
    workspaceRoot,
    bootId: randomUUID(),
    slots,
    secrets,
    runner,
    http: { effects },
    mcp: { grant: mcp.grant, call: mcp.call, effects: mcpEffects },
    orrery,
    attention: (item) => logger.warn("hook deliveries are backlogged", { hookRef: item.hookRef }),
    problem: (problem) =>
      logger.warn("hook dispatch problem", {
        code: problem.code,
        ...(problem.journalId ? { journalId: problem.journalId } : {}),
        ...(problem.deliveryId ? { deliveryId: problem.deliveryId } : {}),
        ...(problem.hookRef ? { hookRef: problem.hookRef } : {}),
      }),
  });

  // ---- the gates ----
  const gateScope = async (event: unknown) => {
    const { name, runId, stepRunId } = ids(event);
    if (runId === undefined) return undefined;
    const found = await runContext(runId, stepRunId, name);
    if (!found) return undefined;
    return {
      hooks: found.scope.hooks,
      variables,
      run: envelopeRun(found),
      allowedUrls: found.scope.config.hooks?.http?.allowedUrls,
      generation: found.scope.generation,
    };
  };
  const gateRoots = async (event: unknown) => {
    const { runId } = ids(event);
    const scope = runId === undefined ? undefined : await scopes.run(runId);
    return writableRoots(scope?.generation);
  };
  const gateFailed = (failure: { hookRef: string; event: string; reason: string; counted: string }) =>
    logger.warn("hook gate: a hook failed", {
      hookRef: failure.hookRef,
      event: failure.event,
      reason: failure.reason,
      counted: failure.counted,
    });
  const shared = {
    trust,
    writableRoots: gateRoots,
    daemon,
    workspaceRoot,
    slots,
    secrets,
    runner,
    http: {},
    mcp,
    orrery,
    failed: gateFailed,
  };
  const admission = new HookGates({ ...shared, scope: gateScope });
  const completion = new HookCompletionGates({ ...shared, scope: gateScope });
  const hookGates = chainGateRunners(admission, completion)!;
  const admissionGates = chainGateRunners(orchestrator.lifecycleGates, hookGates)!;
  orchestrator.lifecycleGates = admissionGates;
  // The gates are asked from here on, so a run with gate hooks may be driven (#2600).
  orchestrator.refuseRun = undefined;

  // ---- tool.pre and permission.request, per agent session ----
  /** The root of a run this process drives, by its live parent chain; `undefined` past one it does not. */
  const liveRoot = (runId: string): string | undefined => {
    let at = runId;
    for (let depth = 0; depth < 64; depth++) {
      const live = orchestrator.hookRun(at);
      if (!live) return undefined;
      if (live.parentRunId === undefined) return at;
      at = live.parentRunId;
    }
    return undefined;
  };
  orchestrator.toolHooks = ({ rc, agent, hostId, hostType, cwd, step }) => {
    const admitted = orchestrator.hookRun(rc.id)?.generation;
    // Without the run's generation its hooks are those of the active one, and every one fails closed.
    const config = (admitted ?? current()).snapshot.config;
    const hooks: DeclaredHook[] = runHooks(config, rc.definition);
    return new HookToolGate({
      hooks,
      variables,
      context: () => {
        const rootRunId = admitted ? liveRoot(rc.id) : undefined;
        if (rootRunId === undefined) return undefined;
        const s = step();
        return {
          run: { id: rc.id, rootRunId, workflowId: rc.definition.id, workflowVersion: rc.definition.version },
          step: { id: s.id, nodeId: s.nodeId, nodeType: s.nodeType, attempt: s.attempt, agentId: agent.id, hostId },
          secrets: rc,
        };
      },
      trust,
      writableRoots: () => writableRoots(admitted),
      daemon,
      workspaceRoot: hostType === "local" ? cwd : workspaceRoot,
      ...(hostType === "local" ? {} : { agentHost: { kind: "remote" as const, workspaceRoot: cwd } }),
      slots,
      secrets,
      runner,
      allowedUrls: config.hooks?.http?.allowedUrls,
      http: {},
      mcp,
      orrery,
      ran: async (_runId, payload) => {
        await rc.emit({ type: "hook.ran", payload });
      },
    });
  };

  // ---- hooks.test (#1944) ----
  const stopping = new AbortController();
  const test = hookTestSource({
    slots,
    daemon,
    secrets,
    runner,
    containment: () => containment,
    workspaceRoot,
    roots: (admitted) => writableRoots(admitted, true),
    replay: (runId) => bus.replay({ source: "run", key: runId }),
    scope: (runId) => scopes.run(runId),
    step: (runId, stepRunId) => scopes.step(runId, stepRunId),
    signal: stopping.signal,
  });

  let subscription: { close(): void } | undefined;
  let started: Promise<void> | undefined;
  logger.info("hooks: live dispatch and gates are on (experimental)", {
    containment: containment.containment?.kind ?? containment.refusal?.code,
  });
  return {
    admissionGates,
    containment,
    test,
    operator: (given) => {
      execute = given;
    },
    start() {
      // Recovery first: live deliveries wait on it inside the dispatcher, so lanes keep log order.
      started ??= (() => {
        const recovered = dispatcher.recover();
        subscription = bus.subscribe(dispatcher.consumer());
        return recovered;
      })();
      return started;
    },
    async close({ drainMs = 5_000 } = {}) {
      let timer: ReturnType<typeof setTimeout> | undefined;
      await Promise.race([
        (async () => {
          await bus.settled();
          await dispatcher.settled();
        })(),
        new Promise<void>((resolve) => {
          timer = setTimeout(resolve, drainMs);
          timer.unref?.();
        }),
      ]);
      if (timer) clearTimeout(timer);
      stopping.abort();
      subscription?.close();
      await dispatcher.close();
      await mcp.settled();
    },
  };
}

/** Whether `hook` names `event` (its events, not its matcher). */
function hookNames(hook: DeclaredHook, event: HookEventName): boolean {
  const named = hook.definition.event;
  return Array.isArray(named) ? named.includes(event) : named === event;
}
