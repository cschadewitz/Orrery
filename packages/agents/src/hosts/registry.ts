/** Host construction from config (`local` / `ssh`) and the registry the engine looks agents up in. */
import {
  describeError,
  EMPTY_CAPABILITIES,
  OrreryError,
  systemClock,
  type AgentSelector,
  type AgentSpec,
  type CapabilitiesConfig,
  type Clock,
  type HostSpec,
  type RunOverrides,
  type SecretsConfig,
} from "@orrery/core";
import type { AgentHost } from "../host.js";
import { LocalHost } from "./local-host.js";
import { SshHost } from "./ssh-host.js";

export function createHost(spec: HostSpec): AgentHost {
  switch (spec.type) {
    case "local":
      return new LocalHost(spec);
    case "ssh":
      return new SshHost(spec);
  }
}

// ------------------------------------------------------------ handshake health

/**
 * How an agent answered the last time Orrery tried to talk to it.
 *
 * - `unknown` - never contacted in this process. It is a real state, not a missing
 *   one: health is held in memory only (see `AgentHealthTracker`), so a freshly
 *   started daemon says `unknown` for every agent rather than claiming `ok`.
 * - `ok` - the handshake succeeded first time.
 * - `degraded` - the handshake succeeded, but only after a failed one. There is
 *   deliberately **no latency rule**: Orrery has no data yet for a defensible
 *   round-trip bound over ssh, and a wrong bound paints healthy agents amber. The
 *   round trip is recorded regardless, so a bound can be added once real numbers
 *   exist.
 * - `down` - the last handshake failed (a spawn that never came up, a timeout, a
 *   protocol error).
 */
export type AgentHealthState = "unknown" | "ok" | "degraded" | "down";

/** Handshake health for one agent: the state, when it was last established and what it cost. */
export interface AgentHealth {
  agentId: string;
  state: AgentHealthState;
  /**
   * ISO time of the last handshake attempt, successful or not. Absent while `unknown`. This
   * is what `state`, `roundTripMs` and `consecutiveFailures` are all about, and it is
   * `lastHandshakeAt` on the wire (#227).
   */
  lastContact?: string;
  /**
   * ISO time of the last sign of life of any kind - a handshake, or a line of output from a
   * session opened long before (`touch`). Never older than `lastContact`, and usually newer:
   * a per-run pooled session handshakes once and then talks for an hour, so a card that read
   * `lastContact` alone would say an agent mid-sentence was last heard from at 09:04 (#227).
   */
  lastSeenAt?: string;
  /**
   * Round trip of the last *successful* handshake, in ms - spawn through `initialize`
   * and `session/new`. It survives a later failure, so a `down` agent still reports what
   * it cost when it last worked; absent until one succeeds.
   */
  roundTripMs?: number;
  /** Failed handshakes since the last successful one. Non-zero exactly while `down`. */
  consecutiveFailures: number;
  /** Why the last handshake failed. Kept only while `down`. */
  lastError?: { code: string; message: string };
  /**
   * The usage limits of the login the agent runs on, as its last session reported them (#1179).
   * Absent until a session reports some, and once one says what it reported no longer holds.
   * A handshake leaves them as they are: they describe the login, not the connection.
   */
  usageLimits?: AgentUsageLimits;
}

/** One usage window of an agent's login (#1179): how much of it is used, and when it starts over. */
export interface AgentUsageWindow {
  /** What a person calls it: "5-hour window", "weekly window", with the limit's name when it has one. */
  name: string;
  usedPercent: number;
  windowDurationMins: number | null;
  /** ISO time the window resets; null when the agent did not say. */
  resetsAt: string | null;
}

/** An agent login's usage limits as last reported (#1179). */
export interface AgentUsageLimits {
  /** When the agent reported them. */
  observedAt: string;
  /** The login's plan, when the agent names one (`pro`, `plus`, ...). */
  plan?: string;
  windows: AgentUsageWindow[];
}

/**
 * The windows of `limits` that have less than `percentLeft` percent left and have not reset by
 * `now` (ms), lowest first: what a usage hold is about (#1179). A window whose reset time has
 * passed is known to have started over, so it holds nothing.
 */
export function usageWindowsBelow(
  limits: AgentUsageLimits | undefined,
  percentLeft: number,
  now: number,
): AgentUsageWindow[] {
  if (!limits) return [];
  return limits.windows
    .filter((w) => !(w.resetsAt !== null && Date.parse(w.resetsAt) <= now))
    .filter((w) => 100 - w.usedPercent < percentLeft)
    .sort((a, b) => b.usedPercent - a.usedPercent);
}

/** Recording the two ends of one handshake, with the round trip measured by the tracker. */
export interface HandshakeRecorder {
  ok(): AgentHealth;
  failed(error: unknown): AgentHealth;
}

/** Told the new health whenever a handshake succeeds or fails. See `AgentHealthTracker.onChange`. */
export type AgentHealthListener = (health: AgentHealth) => void;

function unknownHealth(agentId: string): AgentHealth {
  return { agentId, state: "unknown", consecutiveFailures: 0 };
}

/**
 * Handshake health per agent, derived from work that already happens rather than polled:
 * every session the engine opens is a successful handshake and every spawn that fails is
 * evidence of the opposite. Nothing here spawns an agent nobody asked for.
 *
 * In-process only, and deliberately so: persisting it would put state in the store that the
 * event log does not own. The accepted cost is that a restart forgets everything and every
 * agent reads `unknown` again until first contact.
 */
export class AgentHealthTracker {
  private readonly byAgent = new Map<string, AgentHealth>();
  private readonly listeners = new Set<AgentHealthListener>();

  constructor(private readonly clock: Clock = systemClock) {}

  /**
   * Be told when an agent's handshake health changes. A listener, not a poll: the daemon's
   * `agent.changed` notification hangs off this, and a poller would have to run whether or
   * not anything was watching and would still be a tick behind the thing it watched.
   *
   * It fires on `recordHandshake` and `recordFailure` and deliberately **not** on `touch`.
   * `touch` runs once per coalesced batch of agent output; a notification each would be the
   * firehose the daemon's 100 ms `agent.update` window exists to avoid, and what it moves -
   * `lastSeenAt` - is a number a surface can read on its next `agents.list` without anyone
   * having been told.
   */
  onChange(listener: AgentHealthListener): () => void {
    this.listeners.add(listener);
    return () => void this.listeners.delete(listener);
  }

  /** A listener that throws must not take down the handshake that told it. */
  private changed(health: AgentHealth): AgentHealth {
    for (const listener of [...this.listeners]) {
      try {
        listener({ ...health });
      } catch {
        // Health is a side-effect of a session opening; a bad listener is not that session's problem.
      }
    }
    return { ...health };
  }

  /** Health for one agent; `unknown` for one never contacted in this process. */
  get(agentId: string): AgentHealth {
    return { ...(this.byAgent.get(agentId) ?? unknownHealth(agentId)) };
  }

  /** Every agent contacted in this process, in first-contact order. */
  list(): AgentHealth[] {
    return [...this.byAgent.values()].map((h) => ({ ...h }));
  }

  /**
   * Start timing a handshake. Call `ok()` when the session is open or `failed(e)` when the
   * spawn or the ACP handshake threw; the round trip is the span between.
   */
  begin(agentId: string): HandshakeRecorder {
    const started = this.clock.now();
    return {
      ok: () => this.recordHandshake(agentId, this.clock.now() - started),
      failed: (error: unknown) => this.recordFailure(agentId, error),
    };
  }

  /**
   * A handshake completed. It is `degraded` rather than `ok` when a handshake with this
   * agent failed since the last successful one - that is what "only after a retry" means,
   * and the engine's step retry budget is what produces the retry.
   */
  recordHandshake(agentId: string, roundTripMs: number): AgentHealth {
    const prior = this.byAgent.get(agentId);
    const at = this.clock.isoNow();
    const health: AgentHealth = {
      agentId,
      state: prior && prior.consecutiveFailures > 0 ? "degraded" : "ok",
      lastContact: at,
      lastSeenAt: at,
      roundTripMs,
      consecutiveFailures: 0,
      ...(prior?.usageLimits ? { usageLimits: prior.usageLimits } : {}),
    };
    this.byAgent.set(agentId, health);
    return this.changed(health);
  }

  /** A spawn or handshake failed. The agent is `down` until one succeeds. */
  recordFailure(agentId: string, error: unknown): AgentHealth {
    const prior = this.byAgent.get(agentId) ?? unknownHealth(agentId);
    const { code, message } = describeError(error);
    const at = this.clock.isoNow();
    const health: AgentHealth = {
      agentId,
      state: "down",
      lastContact: at,
      lastSeenAt: at,
      ...(prior.roundTripMs !== undefined ? { roundTripMs: prior.roundTripMs } : {}),
      consecutiveFailures: prior.consecutiveFailures + 1,
      lastError: { code, message },
      ...(prior.usageLimits ? { usageLimits: prior.usageLimits } : {}),
    };
    this.byAgent.set(agentId, health);
    return this.changed(health);
  }

  /**
   * A session reported the usage limits of the agent's login (#1179), or (`null`) that what it
   * reported no longer holds. Listeners hear it, so a card shows the limits as they move; an agent
   * never contacted in this process gets health of its own, still `unknown`.
   */
  recordUsageLimits(agentId: string, limits: AgentUsageLimits | null): AgentHealth {
    const prior = this.byAgent.get(agentId) ?? unknownHealth(agentId);
    const { usageLimits: _dropped, ...rest } = prior;
    const health: AgentHealth = limits ? { ...rest, usageLimits: limits } : rest;
    this.byAgent.set(agentId, health);
    return this.changed(health);
  }

  /**
   * An agent said something. Moves `lastSeenAt` and nothing else - not `state`, not
   * `consecutiveFailures`, not `lastContact` - because output over an existing session is
   * evidence the session is alive, not evidence of a new handshake.
   *
   * It has to be cheap: it is called once per coalesced batch of agent output, which is
   * often. A map lookup and one field, no listeners, no allocation for an agent that has
   * never been contacted (there is no session to be speaking over, so there is nothing to
   * record).
   */
  touch(agentId: string): void {
    const health = this.byAgent.get(agentId);
    if (health) health.lastSeenAt = this.clock.isoNow();
  }

  /** Forget everything, as a restart would. Listeners survive: they belong to the watcher. */
  reset(): void {
    this.byAgent.clear();
  }
}

/** Resolves hosts and agents from config; the engine's single lookup point. */
export class AgentRegistry {
  private readonly hosts = new Map<string, AgentHost>();
  private readonly agents = new Map<string, AgentSpec>();
  private readonly roles = new Map<string, string>();
  /** Handshake health for the agents in this registry; fed by whoever opens a session. */
  readonly health: AgentHealthTracker;
  /** A run's `overrides.roles`, consulted before `roles`. Only set on a `withOverrides` view. */
  private readonly roleOverrides = new Map<string, string>();
  /** True on a `withOverrides` view: it shares the parent's maps, so it must not write to them. */
  private readonly readOnly: boolean = false;
  /** The `capabilities` catalog and workspace scope (#335) agents select from. */
  private catalog: CapabilitiesConfig = EMPTY_CAPABILITIES;
  /** Where relative skill paths resolve: the config file's directory. */
  private catalogBaseDir: string | undefined;
  /** Where each secret reference is read, and on which host (#336). */
  private secretsCatalog: SecretsConfig = {};

  constructor(clock: Clock = systemClock) {
    this.health = new AgentHealthTracker(clock);
  }

  private writable(what: string): void {
    if (this.readOnly) throw new OrreryError("NOT_SUPPORTED", `cannot ${what} on a run-scoped agent registry view`, {});
  }

  addHost(host: AgentHost): this {
    this.writable("add a host");
    this.hosts.set(host.id, host);
    return this;
  }
  addAgent(spec: AgentSpec): this {
    this.writable("add an agent");
    this.agents.set(spec.id, spec);
    return this;
  }
  /** Install the capability catalog (#335). `baseDir` anchors relative skill paths. */
  setCapabilities(catalog: CapabilitiesConfig | undefined, baseDir?: string): this {
    this.writable("set capabilities");
    this.catalog = catalog ?? EMPTY_CAPABILITIES;
    this.catalogBaseDir = baseDir;
    return this;
  }
  /** Install the secret reference catalog (#336). Metadata only: never a value. */
  setSecrets(secrets: SecretsConfig | undefined): this {
    this.writable("set secrets");
    this.secretsCatalog = secrets ?? {};
    return this;
  }
  secrets(): SecretsConfig {
    return this.secretsCatalog;
  }
  capabilities(): { catalog: CapabilitiesConfig; baseDir: string | undefined } {
    return { catalog: this.catalog, baseDir: this.catalogBaseDir };
  }
  mapRole(role: string, agentId: string): this {
    this.writable("map a role");
    this.roles.set(role, agentId);
    return this;
  }

  /**
   * A read-only view of this registry for one run (#186): `resolve({ role })` consults
   * `overrides.roles` first, then the config's role mapping. Hosts, agents and health are
   * shared with this registry, which is never mutated. Resolving by id is unchanged. With no
   * role overrides the view would behave exactly like this registry, so this registry is it.
   */
  withOverrides(overrides?: RunOverrides): AgentRegistry {
    const roles = overrides?.roles;
    if (!roles || Object.keys(roles).length === 0) return this;
    const view = Object.create(AgentRegistry.prototype) as AgentRegistry;
    Object.assign(view, {
      hosts: this.hosts,
      agents: this.agents,
      roles: this.roles,
      health: this.health,
      catalog: this.catalog,
      catalogBaseDir: this.catalogBaseDir,
      secretsCatalog: this.secretsCatalog,
      roleOverrides: new Map([...this.roleOverrides, ...Object.entries(roles)]),
      readOnly: true,
    });
    return view;
  }

  /**
   * Every agent a selection record names must be configured. Throws `AGENT_NOT_FOUND` with
   * the known set, in the same words `resolve` uses.
   */
  validateOverrides(overrides: RunOverrides): void {
    const named = [
      ...Object.values(overrides.roles ?? {}),
      ...(overrides.model && typeof overrides.model === "object" ? Object.keys(overrides.model) : []),
    ];
    for (const id of named)
      if (!this.agents.has(id))
        throw new OrreryError("AGENT_NOT_FOUND", `agent '${id}' not configured`, { known: [...this.agents.keys()] });
  }
  static fromConfig(
    cfg: {
      hosts: HostSpec[];
      agents: AgentSpec[];
      roles: Record<string, string>;
      capabilities?: CapabilitiesConfig | undefined;
      secrets?: SecretsConfig | undefined;
    },
    opts: { clock?: Clock; configDir?: string | undefined } = {},
  ): AgentRegistry {
    const r = new AgentRegistry(opts.clock);
    r.setCapabilities(cfg.capabilities, opts.configDir);
    r.setSecrets(cfg.secrets);
    for (const h of cfg.hosts) r.addHost(createHost(h));
    for (const a of cfg.agents) r.addAgent(a);
    for (const [role, id] of Object.entries(cfg.roles)) r.mapRole(role, id);
    return r;
  }

  host(id: string): AgentHost {
    const h = this.hosts.get(id);
    if (!h)
      throw new OrreryError("AGENT_HOST_NOT_FOUND", `host '${id}' not configured`, { known: [...this.hosts.keys()] });
    return h;
  }
  hasHost(id: string): boolean {
    return this.hosts.has(id);
  }
  listHosts(): AgentHost[] {
    return [...this.hosts.values()];
  }
  /** Explicit mappings; implicit AgentSpec.roles still resolve in registration order. */
  listRoles(): Record<string, string> {
    return Object.fromEntries([...this.roles, ...this.roleOverrides]);
  }
  listAgents(): AgentSpec[] {
    return [...this.agents.values()];
  }

  /**
   * Handshake health for every *configured* agent, in `listAgents()` order - what the
   * Agents surface reads. An agent this process has never contacted is `unknown` rather
   * than absent, so the card has a state to render instead of a fabricated default.
   */
  listHealth(): AgentHealth[] {
    return [...this.agents.keys()].map((id) => this.health.get(id));
  }

  canResolve(selector: AgentSelector): boolean {
    try {
      this.resolve(selector);
      return true;
    } catch {
      return false;
    }
  }

  resolve(selector: AgentSelector): { agent: AgentSpec; host: AgentHost } {
    let id: string | undefined;
    if (typeof selector === "string") id = selector;
    else if ("id" in selector) id = selector.id;
    else {
      id =
        this.roleOverrides.get(selector.role) ??
        this.roles.get(selector.role) ??
        [...this.agents.values()].find((a) => a.roles.includes(selector.role))?.id;
      if (!id)
        throw new OrreryError("AGENT_NOT_FOUND", `no agent fills role '${selector.role}'`, {
          role: selector.role,
          known: [...this.agents.keys()],
        });
    }
    const agent = this.agents.get(id);
    if (!agent)
      throw new OrreryError("AGENT_NOT_FOUND", `agent '${id}' not configured`, { known: [...this.agents.keys()] });
    return { agent, host: this.host(agent.hostId) };
  }
}
