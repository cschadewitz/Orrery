/**
 * The agent surface's model: `agents.list` and `agents.ping`, plus the change hook the
 * `agent.changed` notification hangs off.
 *
 * It sits beside `ReadModel` rather than inside it because health is not a projection of the
 * store. It lives in this process's memory (`AgentHealthTracker`), it is the same object the
 * engine writes to as it opens sessions, and `agents.ping` *creates* some of it by spawning
 * an agent. None of that is a read of a log, and a class called a read model should not be
 * the place a subprocess gets started.
 *
 * It is available to a read-only daemon all the same. `agents.ping` opens a session, shakes
 * hands and closes: no run, no lease, no event appended. What it changes is health, which
 * nobody else owns and which no `--read-only` promise is about.
 *
 * Claims come back with the list because the surface's second question, after "is it up", is
 * "and what is it working on", and a claim is the only record of that which outlives a step.
 * They are projected by `ReadModel` so there is one `ClaimView` in the daemon and not two.
 *
 * With the experimental flag `tailnet-hosts` on, and for a caller that also holds `config.read`,
 * the list also carries the active configuration's remote pools (#1237): each member, whether it is draining and the cap this daemon has learned
 * for it, beside `sessionSlots.inUse.remotes`, the slots held on each remote. Otherwise neither
 * is sent and the result is what it was before 2.19.
 */
import { statSync } from "node:fs";
import { delimiter, isAbsolute, join } from "node:path";
import type { AgentRegistry, AgentHealth } from "@orrery/agents";
import {
  configOptionValues,
  describeError,
  featureEnabled,
  resolveCapabilities,
  secretRefs,
  type Clock,
  type OrreryConfig,
  type SessionConfigOption,
} from "@orrery/core";
import type { Orchestrator } from "@orrery/engine";
import { agentKindOf } from "@orrery/protocol";
import type {
  AgentModelView,
  AgentsListResult,
  AgentsPingParams,
  AgentsPingResult,
  AgentView,
  RemotePoolView,
  SessionSlotsSummary,
} from "@orrery/protocol";
import type { DetectableAgent } from "./agent-detect.js";
import type { ReadModel } from "./read-model.js";

export interface AgentModelOptions {
  orchestrator: Orchestrator;
  /** Supplies the `claims` half of `agents.list`; without it the list carries none. */
  reads?: ReadModel | undefined;
  /** Defaults to the orchestrator's own clock, so a test can pin every `asOf`. */
  clock?: Clock | undefined;
  /**
   * The active configuration's pools and remotes (#1237), read at each `agents.list`. Without
   * it the list carries no pools even with `tailnet-hosts` on.
   */
  pools?: (() => Pick<OrreryConfig, "pools" | "remotes">) | undefined;
  /** What this daemon has learned of a remote's session cap (`RemoteCapacity.learned`). */
  remoteCap?: ((remoteId: string) => { cap?: number } | undefined) | undefined;
}

/** What a run-driven change carries with it, so `agent.changed` can name the run. */
export interface AgentChange {
  agent: AgentView;
  at: string;
}

export class AgentModel {
  private readonly orc: Orchestrator;
  private readonly reads: ReadModel | undefined;
  private readonly clock: Clock;
  private readonly pools: AgentModelOptions["pools"];
  private readonly remoteCap: AgentModelOptions["remoteCap"];

  constructor(opts: AgentModelOptions) {
    this.orc = opts.orchestrator;
    this.reads = opts.reads;
    this.clock = opts.clock ?? opts.orchestrator.clock;
    this.pools = opts.pools;
    this.remoteCap = opts.remoteCap;
  }

  private get registry(): AgentRegistry {
    return this.orc.agents;
  }

  /**
   * Be told when an agent's health changes. One listener on the tracker, however many
   * subscriptions are open - see `AgentHealthTracker.onChange` for why this is a listener
   * and why `lastSeenAt` moving is not a change.
   */
  onChange(listener: (change: AgentChange) => void): () => void {
    return this.registry.health.onChange((health) =>
      listener({ agent: agentView(health, this.registry), at: health.lastContact ?? this.clock.isoNow() }),
    );
  }

  /**
   * Every *configured* agent with its health, and what is claimed right now. An agent this
   * process has never contacted is `unknown` rather than absent: the card has a state to
   * render instead of a fabricated default, and a freshly restarted daemon says `unknown`
   * for all of them because health does not survive a restart and must not pretend to.
   */
  async agentsList(options: { pools?: boolean } = {}): Promise<AgentsListResult> {
    const registry = this.registry;
    const agents = registry.listHealth().map((h) => agentView(h, registry));
    const claims = this.reads ? (await this.reads.claimsList({})).claims : [];
    const { inUse, ...slots } = this.orc.sessionSlots.view();
    // Pools and per-remote use (#1237) only with the flag on and for a caller entitled to them
    // (`options.pools`: `config.read` as well, decided by the method). Otherwise, the 2.18 result.
    const pools = options.pools === true && featureEnabled("tailnet-hosts") ? this.poolViews() : undefined;
    const { remotes: perRemote, ...wireInUse } = inUse;
    return {
      agents,
      claims,
      sessionSlots: { ...slots, inUse: pools ? { ...wireInUse, remotes: perRemote } : wireInUse },
      ...(pools ? { pools } : {}),
      asOf: this.clock.isoNow(),
    };
  }

  /**
   * Each configured pool with its members, as the active configuration has them now, or
   * undefined when this model was given no configuration to read them from. A member the
   * config does not list under `remotes[]` cannot pass validation, so its name is simply
   * absent rather than guessed.
   */
  private poolViews(): RemotePoolView[] | undefined {
    if (!this.pools) return undefined;
    const { pools, remotes } = this.pools();
    return pools.map((pool) => {
      const draining = new Set(pool.draining ?? []);
      return {
        id: pool.id,
        ...(pool.name === undefined ? {} : { name: pool.name }),
        members: pool.remotes.map((id) => {
          const name = remotes.find((r) => r.id === id)?.name;
          const learned = this.remoteCap?.(id);
          return {
            id,
            ...(name === undefined ? {} : { name }),
            draining: draining.has(id),
            ...(learned?.cap === undefined ? {} : { cap: learned.cap }),
            capKnown: learned !== undefined,
          };
        }),
      };
    });
  }

  /**
   * A configured agent as `agents.detect` may look for it (#1370): the command `agents.list`
   * already shows, whether its host is this machine, and its literal `env.PATH` when it sets one.
   * Undefined for an id that is not configured, which refuses the detection.
   */
  detectable(id: string): DetectableAgent | undefined {
    const registry = this.registry;
    const spec = registry.listAgents().find((a) => a.id === id);
    if (!spec) return undefined;
    const local = registry.hasHost(spec.hostId) && registry.host(spec.hostId).spec.type === "local";
    return {
      command: spec.type === "orrery-daemon" ? "" : spec.command,
      local,
      ...(typeof spec.env.PATH === "string" ? { path: spec.env.PATH } : {}),
    };
  }

  /** The daemon-wide part of the session slots, for `hello` (#873). */
  sessionSlotsSummary(): SessionSlotsSummary {
    const view = this.orc.sessionSlots.view();
    return {
      ...(view.limits.maxAgentSessions === undefined ? {} : { maxAgentSessions: view.limits.maxAgentSessions }),
      inUse: view.inUse.total,
      queued: view.queued,
    };
  }

  /**
   * Spawn the agent, complete the ACP handshake, close, and record what happened - the same
   * thing a step does when it opens a session, done deliberately rather than as a side
   * effect. The handshake runs in *this* process, so what it proves is that the daemon can
   * reach the agent, which is the question the button is asking.
   *
   * A failed handshake is a result and not an error: "this agent is down, and here is why"
   * is exactly what the caller wanted to know, and an error envelope would lose the health
   * that was recorded alongside it. `openAcpSession` goes through `Orchestrator.sessionFactory`
   * so a test can hand it one that does not spawn anything.
   */
  async ping(params: AgentsPingParams): Promise<AgentsPingResult> {
    const registry = this.registry;
    // A selector that resolves to nothing *is* an error: there is no agent to report on.
    const { agent, host } = registry.resolve(params.agentId);
    const cwd = params.cwd ?? host.spec.workspaceRoot ?? (host.spec.type === "local" ? process.cwd() : "/tmp");
    // A diagnostic ping has no server-verified use check for secret references (#336), so it
    // never delivers one: an agent that uses one is not started, and its health is not
    // touched, since nothing about the agent was learned.
    const refs = [agent.env, ...agent.mcpServers.map((m) => m.env)].flatMap((env) => secretRefs(env));
    if (refs.length)
      return {
        agent: agentView(registry.health.get(agent.id), registry),
        ok: false,
        error: {
          code: "CONFIG_INVALID",
          message: `agent '${agent.id}' uses secret references (${[
            ...new Set(refs.map((r) => `'${r.ref.secret}'`)),
          ].join(", ")}), which a ping does not deliver; it is not started`,
        },
        asOf: this.clock.isoNow(),
      };
    const handshake = registry.health.begin(agent.id);
    try {
      // The agent's own scope (#335): what a step with no workflow or node selection would get.
      const scoped = resolveCapabilities({ catalog: registry.capabilities().catalog, agent });
      const session = await this.orc.sessionFactory({
        host,
        // A ping has no run, so no owner whose grant could give it a catalog server (#337): it
        // starts only the agent's own inline servers.
        agent: { ...agent, mcpServers: scoped.manifest.mcpServers.filter((m) => !m.catalog).map((m) => m.server) },
        cwd,
        secrets: registry.secrets(),
        logger: this.orc.logger,
        clock: this.clock,
      });
      const health = handshake.ok();
      // Read before the close, and only when asked (#2260): the options are the session's.
      const models = params.includeModels === true ? offeredModels(session.configOptions) : undefined;
      await session.close().catch(() => undefined);
      return {
        agent: agentView(health, registry),
        ok: true,
        ...(health.roundTripMs === undefined ? {} : { roundTripMs: health.roundTripMs }),
        ...(models === undefined ? {} : { models }),
        asOf: this.clock.isoNow(),
      };
    } catch (e) {
      const health = handshake.failed(e);
      const { code, message } = describeError(e);
      return { agent: agentView(health, registry), ok: false, error: { code, message }, asOf: this.clock.isoNow() };
    }
  }
}

/**
 * The models a session offers (#2260): its `category: "model"` select, groups flattened, as new
 * `{ id, name }` objects in the agent's order. Nothing else an option carries (its current value,
 * descriptions, any other option) leaves the daemon. Empty when there is no such select. It
 * never throws: what an agent advertised must not turn a completed handshake into a failed one,
 * so an entry without a usable id is left out and a repeated id is sent once.
 */
function offeredModels(options: readonly SessionConfigOption[] | undefined): AgentModelView[] {
  const option = (options ?? []).find((o) => o?.type === "select" && o.category === "model");
  if (!option) return [];
  const seen = new Set<string>();
  const models: AgentModelView[] = [];
  for (const choice of configOptionValues(option)) {
    const id = choice?.value;
    if (typeof id !== "string" || id === "" || seen.has(id)) continue;
    seen.add(id);
    models.push({ id, name: typeof choice.name === "string" && choice.name !== "" ? choice.name : id });
  }
  return models;
}

/**
 * Health plus the configuration it is health *of*. `hostId` and `roles` come from the spec
 * rather than the tracker, because the tracker is keyed by id and knows nothing else; an
 * agent whose spec has gone (a config edit between the handshake and the read) keeps its
 * health and loses its host, which is truer than dropping the row.
 *
 * `hostType` comes from the host that spec names, and is omitted when there is no such host
 * to ask - which is the same edit, one step further on. A card that cannot say `local` or
 * `ssh` says neither rather than the commoner of the two (RULES.md rule 12).
 */
function agentView(health: AgentHealth, registry: AgentRegistry): AgentView {
  const spec = registry.listAgents().find((a) => a.id === health.agentId);
  const hostType = spec && registry.hasHost(spec.hostId) ? registry.host(spec.hostId).spec.type : undefined;
  return {
    id: health.agentId,
    // What the agent is (#1369): its display name, its kind, the executable and its default
    // model. Never its arguments or environment, which may carry values a card has no use for.
    ...(spec?.name ? { name: spec.name } : {}),
    ...(spec ? { kind: agentKindOf(spec.type, spec.command, spec.args) } : {}),
    ...(spec && spec.type !== "orrery-daemon" && spec.command !== "" ? { command: spec.command } : {}),
    ...(spec?.defaultModel ? { defaultModel: spec.defaultModel } : {}),
    hostId: spec?.hostId ?? "",
    ...(hostType === undefined ? {} : { hostType }),
    roles: [...(spec?.roles ?? [])],
    state: health.state,
    consecutiveFailures: health.consecutiveFailures,
    // `lastHandshakeAt` on the wire, `lastContact` in the tracker: the wire name says which
    // of the two timestamps it is, and the tracker's predates the second one (#227).
    ...(health.lastContact === undefined ? {} : { lastHandshakeAt: health.lastContact }),
    ...(health.lastSeenAt === undefined ? {} : { lastSeenAt: health.lastSeenAt }),
    ...(health.roundTripMs === undefined ? {} : { roundTripMs: health.roundTripMs }),
    ...(health.lastError ? { lastError: health.lastError } : {}),
    ...(spec && hostType === "local" && commandMissing(spec.command, spec.env)
      ? { commandMissing: true as const }
      : {}),
    ...(health.usageLimits ? { usageLimits: health.usageLimits } : {}),
  };
}

/**
 * What is at `path`: a regular file, certainly nothing usable (no entry, a non-directory in
 * the way, or an entry that is not a file), or `unknown` when the path could not be looked
 * at (permissions, a symlink loop, anything else). Only `absent` lets an agent be called
 * missing.
 */
function probe(path: string): "file" | "absent" | "unknown" {
  try {
    return statSync(path).isFile() ? "file" : "absent";
  } catch (error) {
    const code = (error as NodeJS.ErrnoException).code;
    return code === "ENOENT" || code === "ENOTDIR" ? "absent" : "unknown";
  }
}

/**
 * Whether a local agent's command names nothing on this host (#1200): an absolute path with no
 * file there, or a bare name found on no directory of the agent's `PATH` (its own `env.PATH`
 * when the config sets one as a literal, else this daemon's). A relative path resolves against
 * a run's workspace, which an agent read does not have, so it is never reported, and neither
 * is an empty command: both are left to the handshake. Only "certainly missing" is said: a
 * candidate that could not be looked at keeps the agent `unknown`, and a command that is there
 * may still fail to start, which the handshake reports as `down`.
 */
function commandMissing(command: string, env: Record<string, unknown>): boolean {
  if (command === "") return false;
  if (isAbsolute(command)) return probe(command) === "absent";
  if (/[\\/]/.test(command)) return false;
  const path = typeof env.PATH === "string" ? env.PATH : (process.env.PATH ?? "");
  const extensions =
    process.platform === "win32" ? ["", ...(process.env.PATHEXT ?? ".COM;.EXE;.BAT;.CMD").split(";")] : [""];
  for (const dir of path.split(delimiter)) {
    if (dir === "") continue;
    for (const extension of extensions) if (probe(join(dir, command + extension)) !== "absent") return false;
  }
  return true;
}
