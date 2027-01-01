/**
 * The dashboard's read facade (#2004, #2005, docs/adr/0015-daemon-dashboard.md): the handlers
 * behind `dashboard.session`, `dashboard.overview`, `dashboard.runs`, `dashboard.run`,
 * `dashboard.attention` and `dashboard.agents`, which answer one packet of `@orrery/protocol`'s
 * dashboard contract each. `dashboard.files` (#2547) is a seventh, with `remote-files` on too; what
 * its rows are made of is in `files.ts`.
 *
 * The facade owns no data and makes no authorization decision about a run. Every part of a packet
 * comes from one of the caller's own guarded reads ({@link DASHBOARD_FACADE_READS}), called again
 * through the guarded method table as that caller: the operation grant, the scope filter and the
 * recount of a filtered list are the guard's, exactly as they are when the caller makes the read
 * directly. So a number here is never larger than the one the caller could already read.
 *
 * What the facade adds:
 *
 * - **Per-part grants.** Every method is `permission: null` in the operation inventory, like
 *   `operator.page`. Each part checks its own grant here, before its read is attempted: a caller
 *   without it gets `forbidden` for that part and the other parts as they are, and no denial is
 *   written to the audit log for a read that was never made.
 * - **An allowlist.** From each read it keeps only the fields named here (a total, a count, a
 *   health state), and the packet is validated with the contract's own schema before it leaves.
 *   Nothing a run carries (a variable, a prompt, output, an artifact, an error's text) is read
 *   into a packet, and a failed read becomes a fixed word. `dashboard.files` names a run's files,
 *   for a caller with `artifacts.read`, and holds nothing of what is in them. Rows are not built here: the facade
 *   makes the reads and `read-projections.ts` turns what they returned into rows, with its own
 *   allowlist of what it reads of each.
 * - **Pages.** A page is the caller's own `runs.list` page, in that read's order and under its
 *   cursor. The cursor a caller holds is that one sealed with a key made at boot and bound to
 *   the caller's authority and the page's filter, so a cursor from before a restart, from
 *   another caller or for another filter answers `restartRequired` and no row. A page stops at
 *   `limit` rows or at the packet's byte limit, whichever comes first, and says `truncated`.
 * - **One not-found.** `dashboard.run` (and `dashboard.files`) reads the run through the caller's own `runs.get`. A run
 *   the guard hides, a run that does not exist and a dry run answer the same `RUN_NOT_FOUND`.
 * - **A read limit.** Each credential (or browser session, once one is bound) may make 120
 *   reads a minute across these methods; past it the call is the typed, retryable
 *   `RATE_LIMITED` refusal, decided before any read is made (rate-limit.ts).
 * - **A revision.** Opaque, keyed per boot, over the values a packet counts and every discrete
 *   state it carries: each part's state, and for the host part each metric's status and reason
 *   ({@link hostStanding}). `since` equal to it answers `{ unchanged: true }`, so a held host
 *   sample that ages across a freshness boundary moves it with no new sample. Ages and clocks
 *   are left out: they move on every read. A row packet's revision is over its rows and part
 *   states and nothing else: a row holds statuses and instants, never an age, so a status the
 *   clock alone changes (`stale`, `expired`) moves it and the clock otherwise does not.
 *
 * The methods are mounted only while the experimental `daemon-dashboard` flag is on (`server.ts`
 * installs {@link DashboardFacadeSource} then, and `methodsFor` mounts what it finds), and only
 * on a daemon that authenticates callers by credential and knows its own identity.
 */
import { createHmac, randomBytes, timingSafeEqual } from "node:crypto";
import { performance } from "node:perf_hooks";
import { z } from "zod";
import { OrreryError, isOrreryError } from "@orrery/core";
import {
  AGENT_HEALTH_STATES,
  AGENTS_LIST_METHOD,
  AgentHealthStateSchema,
  ARTIFACTS_LIST_METHOD,
  composeResourceSnapshot,
  hostResourcesForReader,
  DASHBOARD_AGENTS_METHOD,
  DASHBOARD_ATTENTION_METHOD,
  DASHBOARD_FILES_METHOD,
  DASHBOARD_FLEET_METHOD,
  DASHBOARD_SECTIONS,
  DashboardFilesFullPacketSchema,
  DashboardFilesParamsSchema,
  DashboardFilesUnchangedPacketSchema,
  DashboardFleetPacketSchema,
  DashboardFleetParamsSchema,
  DASHBOARD_OVERVIEW_METHOD,
  DASHBOARD_PART_GRANTS,
  DASHBOARD_RATE_LIMITED,
  DASHBOARD_RATE_WINDOW_MS,
  DASHBOARD_READS_PER_MINUTE,
  DASHBOARD_RUN_METHOD,
  DASHBOARD_RUNS_METHOD,
  DASHBOARD_SCHEMA_MAJOR,
  DASHBOARD_SCHEMA_MINOR,
  DASHBOARD_SECTION_GRANTS,
  DASHBOARD_SESSION_METHOD,
  DashboardAgentsFullPacketSchema,
  DashboardAgentsParamsSchema,
  DashboardAgentsUnchangedPacketSchema,
  DashboardAttentionFullPacketSchema,
  DashboardAttentionParamsSchema,
  DashboardAttentionUnchangedPacketSchema,
  DashboardHostSchema,
  DashboardOverviewFullPacketSchema,
  DashboardOverviewParamsSchema,
  DashboardOverviewUnchangedPacketSchema,
  DashboardRunFullPacketSchema,
  DashboardRunParamsSchema,
  DashboardRunsFullPacketSchema,
  DashboardRunsParamsSchema,
  DashboardRunsUnchangedPacketSchema,
  DashboardRunUnchangedPacketSchema,
  DashboardSessionPacketSchema,
  DashboardSessionParamsSchema,
  DISPLAY_STATUSES,
  FILES_STAT_METHOD,
  HELLO_METHOD,
  HOST_RESOURCE_LIMITS,
  INPUTS_LIST_METHOD,
  OPERATOR_HOST_RESOURCES_METHOD,
  PROJECTION_CURSOR_LENGTH,
  PROJECTION_LIMITS,
  PROJECTION_MAX_PAGE_SIZE,
  PROJECTION_PACKET_BYTES,
  ProjectionCountSchema,
  PROTOCOL_VERSION,
  ProtocolFault,
  ProtocolVersionSchema,
  RUNS_GET_METHOD,
  RUNS_LIST_METHOD,
  runsListCursor,
  SessionSlotsSummarySchema,
  type AgentHealthState,
  type DashboardAgent,
  type DashboardAgentsData,
  type DashboardAgentsPacket,
  type DashboardAgentsParams,
  type DashboardAttentionList,
  type DashboardAttentionPacket,
  type DashboardAttentionPage,
  type DashboardAttentionParams,
  type DashboardAttentionRow,
  type DashboardContext,
  type DashboardFileList,
  type DashboardFilesPacket,
  type DashboardFilesParams,
  type DashboardFleetMember,
  type DashboardFleetPacket,
  type DashboardHost,
  type DashboardLiveSession,
  type DashboardOverviewData,
  type DashboardOverviewPacket,
  type DashboardOverviewParams,
  type DashboardMemberReason,
  type DashboardPacketKind,
  type DashboardRateLimitDetails,
  type DashboardRelayedMember,
  type DashboardRun,
  type DashboardRunPacket,
  type DashboardRunParams,
  type DashboardRunsPacket,
  type DashboardRunsPage,
  type DashboardRunsParams,
  type DashboardSection,
  type DashboardSectionName,
  type DashboardSectionState,
  type DashboardSessionData,
  type DashboardSessionPacket,
  type DashboardSessionSlots,
  type DashboardUnavailableReason,
  type DisplayStatus,
  type ResourceMetric,
} from "@orrery/protocol";
import { authForbidden, authRequired, runNotFound } from "../auth/errors.js";
import { holds, isUnrestricted, type Permission, type Principal } from "../auth/principal.js";
import type { MethodContext, MethodTable } from "../methods.js";
import {
  AgentFacts,
  AgentSlotFacts,
  agentRow,
  attentionFailure,
  attentionInput,
  compareInputs,
  InputFacts,
  liveSessions,
  RowBudget,
  RunDetailFacts,
  RunFacts,
  runDetail,
  runRow,
  type AgentHosts,
} from "../read-projections.js";
import type { ListedRunMedia } from "../run-media.js";
import { runFiles } from "./files.js";
import type { HubRelayedKind, HubRelayOutcome } from "./hub.js";
import type { WatchFleetSource } from "./invalidations.js";
import { ReadLimiter } from "./rate-limit.js";

/**
 * The reads the facade makes as the caller, and the only ones: the seam refuses any other name,
 * so a later handler cannot reach a method this list does not carry.
 */
export const DASHBOARD_FACADE_READS = [
  HELLO_METHOD,
  RUNS_LIST_METHOD,
  RUNS_GET_METHOD,
  INPUTS_LIST_METHOD,
  AGENTS_LIST_METHOD,
  OPERATOR_HOST_RESOURCES_METHOD,
  ARTIFACTS_LIST_METHOD,
  FILES_STAT_METHOD,
] as const;
export type DashboardFacadeRead = (typeof DASHBOARD_FACADE_READS)[number];

/** What `startDaemon` gives the facade. Present only with the `daemon-dashboard` flag on. */
export interface DashboardFacadeSource {
  /** The workspace and this daemon boot, as `hello` reports them. */
  readonly identity: { readonly workspaceId: string; readonly instanceId: string };
  /** `hub` when this daemon reads enrolled members (#2012), else `standalone`. */
  readonly role: "standalone" | "hub";
  /**
   * The members this daemon reads, for `dashboard.fleet` (#2012). Present only on a hub: a
   * standalone daemon has no such method.
   */
  readonly fleet?: DashboardFleetSource | undefined;
  /**
   * The newest pictures and recordings a run's log names, for `dashboard.files` (#2547). Present
   * only with the `remote-files` flag on: without it the daemon has no such method. It asks no one's
   * leave, so it is called only for a run the caller's own `runs.get` answered.
   */
  readonly runMedia?:
    ((runId: string, limit: number) => Promise<{ media: ListedRunMedia[]; more: boolean }>) | undefined;
  /** When this boot began serving. */
  readonly startedAt: Date;
  /** The daemon drives no run (`--read-only`). */
  readonly readOnly: boolean;
  /** Whether new work is refused while what is running finishes. */
  draining(): boolean;
  /**
   * The caller as its credential stands now. Throws the transport's own refusal for a caller that
   * is not a current credential of the principal that was bound to the call.
   */
  current(invocation: MethodContext): Principal;
  /** Whether this daemon answers `method` at all. */
  answers(method: DashboardFacadeRead): boolean;
  /**
   * One of the caller's own reads, through the guarded method table, as the caller: the same
   * operation check, scope filter and recount a direct call gets.
   */
  read(method: DashboardFacadeRead, params: unknown, invocation: MethodContext): Promise<unknown>;
  /** The wall clock, for `asOf`. */
  now?: (() => Date) | undefined;
  /** A monotonic clock in milliseconds, for how old a held host snapshot is and for the read limit. */
  monotonicMs?: (() => number) | undefined;
  /**
   * Whose read limit a call counts against, when that is not the credential itself: a browser
   * session names itself here, so two sessions made from one credential each have their own.
   * Absent or `undefined`: the credential's.
   */
  limitKey?: ((invocation: MethodContext) => string | undefined) | undefined;
  /**
   * Whether the caller is the dashboard's own page. It reads a host source or a missing figure it
   * does not know, so it is sent the host part as it is; any other caller is sent the one its
   * `protocol` reads (#1819).
   */
  isPage?: ((invocation: MethodContext) => boolean) | undefined;
}

/** What a hub gives the facade (`hub.ts`): every member as it stands, for no caller in particular. */
export interface DashboardFleetSource {
  fleet(): DashboardFleetMember[];
  /** The saved configuration's member ids, only while they are not the ones read (#2331). */
  configured?(): Promise<readonly string[] | undefined>;
  /** Whether `id` is a member this hub reads. */
  has(id: string): boolean;
  /** One read of member `id` now, by the fixed method `kind` names (`DashboardHub.relay`). */
  relay<K extends HubRelayedKind>(id: string, kind: K, params: Record<string, unknown>): Promise<HubRelayOutcome<K>>;
  /**
   * Whether this call may name a member at all: a caller on a known transport, a browser
   * session's rpc route included (#2013). Each is then held to the same clamps in `relayed`.
   */
  relays(invocation: MethodContext): boolean;
}

/** Whether `principal` holds the grant the contract names for overview part `name`. */
const grantedSection = (principal: Principal, name: DashboardSectionName): boolean => {
  const grant = DASHBOARD_SECTION_GRANTS[name] as Permission | null;
  return grant === null || holds(principal, grant);
};

/**
 * One member as `principal` may see it, still carrying the hub's copy of the member's revision,
 * which no caller is shown (`dashboardMethods` replaces it). Members are read with the hub's own
 * credential on each, which sees everything there, so only a caller whose scope here is
 * unrestricted sees any of it, and then each part of a member's overview only under the grant
 * that part needs here.
 */
export function memberAsSeen(principal: Principal, member: DashboardFleetMember): DashboardFleetMember {
  if (!isUnrestricted(principal.scope))
    return { id: member.id, link: member.link, state: "forbidden", reason: "scope-restricted" };
  if (!member.overview) return member;
  const data = { ...member.overview.data };
  for (const name of DASHBOARD_SECTIONS) if (!grantedSection(principal, name)) data[name] = section("forbidden");
  return { ...member, overview: { ...member.overview, data } };
}

/**
 * What a caller would see change of a member it sees as `seen` ({@link memberAsSeen}): its state,
 * why, its release, and each part of its overview and that part's state, counted as
 * `dashboard.overview` counts its own (a host snapshot by its standing). No times and no revision
 * of the member's own. The fleet revision and the fleet invalidations both count this, so neither
 * moves for a part the caller may not read.
 */
export function memberStanding(seen: DashboardFleetMember): unknown {
  const data = seen.overview?.data;
  return [
    seen.id,
    seen.state,
    seen.reason ?? null,
    seen.release ?? null,
    data ? { ...data, host: data.host.state === "ok" ? hostStanding(data.host.value) : data.host } : null,
  ];
}

/**
 * A hub as the invalidations read it (`invalidations.ts`): what a watcher sees of a member is
 * {@link memberStanding} of {@link memberAsSeen}, the same value the fleet revision counts.
 */
export function fleetWatchSource(hub: {
  readonly ids: readonly string[];
  fleet(): DashboardFleetMember[];
  onChange(listener: (id: string) => void): () => void;
  watch(): () => void;
}): WatchFleetSource {
  return {
    ids: () => hub.ids,
    onChange: (listener) => hub.onChange(listener),
    watch: () => hub.watch(),
    seen: (principal, id) => {
      const member = hub.fleet().find((candidate) => candidate.id === id);
      return member === undefined ? "" : JSON.stringify(memberStanding(memberAsSeen(principal, member)));
    },
  };
}

/** `daemon` on a daemon that relays no such read: one refusal, whatever the reason. */
const notRelayed = () =>
  new OrreryError("NOT_SUPPORTED", "This daemon does not read that member for this caller", {
    reason: "not-relayed",
  });

/** Every `hostId` beside an `agentId` in `value`, left out: a host is told only with `agents.read`. */
function withoutHosts<T>(value: T): T {
  if (Array.isArray(value)) return value.map((item: unknown) => withoutHosts(item)) as T;
  if (value === null || typeof value !== "object") return value;
  const out: Record<string, unknown> = {};
  const isAgent = "agentId" in value;
  for (const [key, inner] of Object.entries(value)) {
    if (isAgent && key === "hostId") continue;
    out[key] = withoutHosts(inner);
  }
  return out as T;
}

/**
 * A member's files as its hub lists them: without what goes into an address, which is the member's
 * own and names nothing here. A relay carries packets, so the hub has no bytes to answer it with.
 */
function withoutAddresses(part: DashboardSection<unknown>): DashboardSection<unknown> {
  if (part.state !== "ok") return part;
  const { items, ...list } = part.value as DashboardFileList;
  return {
    state: "ok",
    value: { ...list, items: items.map(({ file: _, preview: __, revision: ___, ...row }) => row) },
  };
}

/** What is kept of `hello`: which daemon this is, and the session slots it tells every caller. */
const HelloFacts = z.object({
  protocol: ProtocolVersionSchema,
  orreryVersion: z.string().min(1).max(100),
  sessionSlots: SessionSlotsSummarySchema.optional(),
});
/** What is kept of `runs.list`: the filter's total, and no row. */
const RunsTotal = z.object({ total: ProjectionCountSchema });
/** What is kept of `inputs.list`: the one waiting count, and no gate. */
const InputsWaiting = z.object({ waiting: ProjectionCountSchema });
/** What is kept of `agents.list`: each agent's health state, and nothing that names it. */
const AgentStates = z.object({ agents: z.array(z.object({ state: AgentHealthStateSchema })) });
/** What is kept of `runs.list` for rows: each row's facts, and where the read's next page starts. */
const RunsListed = z.object({ runs: z.array(RunFacts), nextCursor: z.string().optional() });
/** What is kept of `inputs.list` for rows: where each open ask is, and the one waiting count. */
const InputsListed = z.object({ inputs: z.array(InputFacts), waiting: ProjectionCountSchema });
/** What is kept of `agents.list` for rows: each agent's facts, and session use by agent. */
const AgentsListed = z.object({ agents: z.array(AgentFacts), sessionSlots: AgentSlotFacts.optional() });

/** Running and waiting runs `dashboard.agents` lists to look for steps in progress on an agent. */
const LIVE_RUNS_LISTED = PROJECTION_MAX_PAGE_SIZE;
/**
 * Of those, how many it reads whole. Each is one `runs.get`, a replay of that run's log, so the
 * part is bounded by this and says `truncated` past it rather than replaying a busy store.
 */
const LIVE_RUNS_READ = 25;

/** Where an attention page continues: after an open ask, or in the failed runs after a `runs.list` cursor. */
type AttentionPlace = { w: [requestedAt: string, id: string] } | { f: string | null };
function attentionPlace(value: unknown): AttentionPlace | undefined {
  if (value === null || typeof value !== "object") return undefined;
  const { w, f } = value as { w?: unknown; f?: unknown };
  if (Array.isArray(w) && w.length === 2 && typeof w[0] === "string" && typeof w[1] === "string")
    return { w: [w[0], w[1]] };
  return typeof f === "string" || f === null ? { f } : undefined;
}

const section = (state: Exclude<DashboardSectionState, "ok" | "unavailable">): DashboardSection<never> => ({ state });
const unavailable = (reason: DashboardUnavailableReason): DashboardSection<never> => ({ state: "unavailable", reason });

function codeOf(error: unknown): string {
  if (isOrreryError(error)) return error.code;
  const code = (error as { code?: unknown } | null)?.code;
  return typeof code === "string" ? code : "INTERNAL";
}

/** Retryable by its code: the store, a lease or a list's visibility moved while it was read. */
const BUSY = new Set(["RUN_STATE", "RUN_LEASED"]);

/**
 * A failed read as a part's state. A credential that stopped being one fails the whole call, as
 * it fails any other; a grant that went away is `forbidden`; everything else is a fixed word,
 * never the error's text.
 */
function failed(error: unknown, busy: ReadonlySet<string> = BUSY): DashboardSection<never> {
  const code = codeOf(error);
  if (code === "AUTH_REQUIRED" || code === "AUTH_INVALID") throw error;
  if (code === "AUTH_FORBIDDEN") return section("forbidden");
  return unavailable(busy.has(code) ? "busy" : "failed");
}

/** Everything about a principal that decides what a packet may hold. */
const authority = (principal: Principal): string =>
  JSON.stringify([principal.id, principal.credentialId, principal.scope, [...principal.permissions].sort()]);

const broken = () => new OrreryError("INTERNAL", "The dashboard packet did not fit its contract");

/**
 * The host part. `operator.hostResources` takes one collection per refresh interval for the whole
 * daemon and keeps no result, so a dashboard that reads the overview more often than that (or
 * beside another client) would see the part flap between a snapshot and `busy`. The facade
 * therefore holds the last snapshot each credential read here, serves it within the refresh
 * interval without asking again, and falls back to it when the read is busy, until the snapshot's
 * own expiry. A held snapshot is only ever returned to the credential that read it, with the
 * authority it had then, and is aged honestly: every metric's age grows and an expired one turns
 * stale, so it never looks fresher than it is.
 */
class HostPart {
  private readonly held = new Map<string, { authority: string; snapshot: DashboardHost; at: number }>();
  /** Credentials whose last snapshot is held. Bounded, oldest out first. */
  private static readonly HELD = 64;

  constructor(
    private readonly source: DashboardFacadeSource,
    private readonly monotonicMs: () => number,
  ) {}

  async read(principal: Principal, invocation: MethodContext): Promise<DashboardSection<DashboardHost>> {
    const key = principal.credentialId!;
    const signature = authority(principal);
    let held = this.held.get(key);
    if (held && held.authority !== signature) {
      this.held.delete(key);
      held = undefined;
    }
    const elapsed = () => Math.max(0, this.monotonicMs() - held!.at);
    if (held && elapsed() < HOST_RESOURCE_LIMITS.refreshMs) return this.aged(held.snapshot, elapsed());
    try {
      const snapshot = withoutWorkstreamCounts(
        await this.source.read(
          OPERATOR_HOST_RESOURCES_METHOD,
          { target: this.source.identity, protocol: PROTOCOL_VERSION },
          invocation,
        ),
      );
      this.held.delete(key);
      this.held.set(key, { authority: signature, snapshot, at: this.monotonicMs() });
      for (const oldest of this.held.keys()) {
        if (this.held.size <= HostPart.HELD) break;
        this.held.delete(oldest);
      }
      return { state: "ok", value: snapshot };
    } catch (error) {
      // "Retry later" from the read model is NOT_SUPPORTED: rate limited, busy or timed out.
      const state = failed(error, new Set([...BUSY, "NOT_SUPPORTED"]));
      if (state.state === "forbidden") this.held.delete(key);
      if (state.state !== "unavailable" || state.reason !== "busy" || !held) return state;
      return elapsed() < HOST_RESOURCE_LIMITS.expiresAfterMs ? this.aged(held.snapshot, elapsed()) : state;
    }
  }

  private aged(snapshot: DashboardHost, elapsedMs: number): DashboardSection<DashboardHost> {
    try {
      const value = composeResourceSnapshot(snapshot, snapshot.workstreams, {
        collectedAt: new Date(Date.parse(snapshot.collectedAt) + Math.floor(elapsedMs)).toISOString(),
        hostElapsedMs: elapsedMs,
        summaryElapsedMs: elapsedMs,
      });
      return { state: "ok", value: DashboardHostSchema.parse(value) };
    } catch {
      return unavailable("failed");
    }
  }
}

/**
 * The caller's snapshot as the dashboard carries it: the closed shape `operator.hostResources`
 * answers in, without workstream counts. A snapshot's caller-scoped summary is published under a
 * fence that belongs to that method's own reply, which a packet built here does not pass through;
 * run counts are the `runs` part's. The warnings do not depend on the summary.
 */
function withoutWorkstreamCounts(raw: unknown): DashboardHost {
  const snapshot = DashboardHostSchema.safeParse(
    raw !== null && typeof raw === "object" && "workstreams" in raw && isValued(raw.workstreams)
      ? { ...raw, workstreams: { status: "unavailable", source: "runtime-ownership", reason: "scope-unverified" } }
      : raw,
  );
  if (!snapshot.success) throw broken();
  return snapshot.data;
}
const isValued = (metric: unknown): boolean => metric !== null && typeof metric === "object" && "value" in metric;

/** The daemon-wide session slots as a part: open, queued, and the cap when one is configured. */
const slotsOf = (slots: z.infer<typeof SessionSlotsSummarySchema>): DashboardSection<DashboardSessionSlots> => ({
  state: "ok",
  value: {
    inUse: slots.inUse,
    ...(slots.maxAgentSessions === undefined ? {} : { cap: slots.maxAgentSessions }),
    queued: slots.queued,
  },
});

/**
 * What the revision holds of a host snapshot: which sample it is, and every discrete state a
 * reader renders from it. That is each metric's status and reason (`available` turning `stale` is
 * a change though the sample is the same one), whether the snapshot as a whole is past its own
 * expiry, what it could measure and what it warns about. No `ageMs`, `observedAt` or
 * `collectedAt`: those move on every read of a held sample, and a reader that shows an age
 * advances it by the time between two packets' `asOf`.
 */
function hostStanding(host: DashboardHost): unknown {
  const stands = (metric: ResourceMetric<unknown>) => [metric.status, "reason" in metric ? metric.reason : null];
  return [
    host.hostId,
    host.sequence,
    host.capabilities,
    host.ageMs >= host.expiresAfterMs,
    [
      host.bootId,
      host.cpu,
      host.cpuLimit,
      host.memory,
      host.memoryLimit,
      host.swap,
      host.swapActivity,
      host.workstreams,
    ].map(stands),
    host.storage.map((disk) => [disk.role, ...stands(disk.measurement)]),
    host.warnings.map((warning) => [warning.code, warning.metric]),
  ];
}

/** Every `dashboard.*` method, over `source`. */
export function dashboardMethods(source: DashboardFacadeSource): MethodTable {
  const key = randomBytes(32);
  const now = source.now ?? (() => new Date());
  const monotonicMs = source.monotonicMs ?? (() => performance.now());
  const host = new HostPart(source, monotonicMs);
  const limiter = new ReadLimiter(monotonicMs);
  /** Opaque and per boot: equal revisions mean equal counted values, and nothing else can be read from one. */
  const revisionOf = (kind: string, context: DashboardContext, counted: unknown): string =>
    createHmac("sha256", key)
      .update(JSON.stringify([kind, context, counted]))
      .digest("base64url");

  /** The caller, who must be a credential: the packet names it and the reads are made as it. */
  const caller = (invocation: MethodContext): Principal => {
    const principal = source.current(invocation);
    if (principal.kind !== "credential" || !principal.credentialId) throw authRequired();
    return principal;
  };
  /** The caller, with one read spent from its limit; past the limit, the typed refusal and no read. */
  const admitted = (invocation: MethodContext): Principal => {
    const principal = caller(invocation);
    const retryAfterMs = limiter.take(source.limitKey?.(invocation) ?? `credential:${principal.credentialId}`);
    if (retryAfterMs === undefined) return principal;
    const details: DashboardRateLimitDetails = {
      retryable: true,
      retryAfterMs,
      limit: DASHBOARD_READS_PER_MINUTE,
      windowMs: DASHBOARD_RATE_WINDOW_MS,
    };
    throw new ProtocolFault(DASHBOARD_RATE_LIMITED, "too many dashboard reads; try again shortly", details);
  };
  const contextOf = (principal: Principal): DashboardContext => ({
    workspaceId: source.identity.workspaceId,
    instanceId: source.identity.instanceId,
    principalId: principal.id,
  });
  /** The same credential with the same authority as when the packet was begun, or the call fails. */
  const unchanged = (invocation: MethodContext, principal: Principal): void => {
    if (authority(caller(invocation)) !== authority(principal)) throw authForbidden();
  };
  const granted = (principal: Principal, name: DashboardSectionName): boolean => {
    const grant = DASHBOARD_SECTION_GRANTS[name] as Permission | null;
    return grant === null || holds(principal, grant);
  };
  const hello = async (invocation: MethodContext) =>
    HelloFacts.parse(
      await source.read(HELLO_METHOD, { client: "orrery-dashboard", protocol: PROTOCOL_VERSION }, invocation),
    );
  /** One part: its grant first, then whether anything answers its reads, then the reads. */
  const guarded = async <T>(
    principal: Principal,
    grant: Permission | null,
    methods: readonly DashboardFacadeRead[],
    read: () => Promise<T>,
  ): Promise<DashboardSection<T>> => {
    if (grant !== null && !holds(principal, grant)) return section("forbidden");
    if (!methods.every((method) => source.answers(method))) return unavailable("no-source");
    try {
      return { state: "ok", value: await read() };
    } catch (error) {
      return failed(error);
    }
  };
  /** One part of the overview, under the grant the contract names for it. */
  const part = <T>(
    principal: Principal,
    name: DashboardSectionName,
    method: DashboardFacadeRead,
    read: () => Promise<T>,
  ): Promise<DashboardSection<T>> =>
    guarded(principal, DASHBOARD_SECTION_GRANTS[name] as Permission | null, [method], read);
  const sealed = <T>(packet: T, schema: z.ZodType<T>): T => {
    const parsed = schema.safeParse(packet);
    if (!parsed.success || Buffer.byteLength(JSON.stringify(parsed.data)) > PROJECTION_PACKET_BYTES) throw broken();
    return parsed.data;
  };

  const session = async (invocation: MethodContext): Promise<DashboardSessionPacket> => {
    const principal = admitted(invocation);
    const facts = await hello(invocation);
    const stands = (name: DashboardSectionName, supplied: boolean): DashboardSectionState =>
      !granted(principal, name) ? "forbidden" : supplied ? "ok" : "unavailable";
    const workflows = principal.scope.workflows;
    const data: DashboardSessionData = {
      protocol: facts.protocol as DashboardSessionData["protocol"],
      mode: "read-only",
      role: source.role,
      scope: {
        runs: principal.scope.runs,
        workflows: workflows === "*" ? "*" : workflows.slice(0, PROJECTION_MAX_PAGE_SIZE),
        workflowsCompleteness:
          workflows !== "*" && workflows.length > PROJECTION_MAX_PAGE_SIZE ? "truncated" : "complete",
      },
      sections: {
        runs: stands("runs", source.answers(RUNS_LIST_METHOD)),
        attention: stands("attention", source.answers(INPUTS_LIST_METHOD)),
        sessions: stands("sessions", facts.sessionSlots !== undefined),
        agents: stands("agents", source.answers(AGENTS_LIST_METHOD)),
        host: stands("host", source.answers(OPERATOR_HOST_RESOURCES_METHOD)),
      },
      limits: PROJECTION_LIMITS,
      ...(source.runMedia ? { files: true as const } : {}),
      ...(principal.expiresAt === undefined
        ? {}
        : { credentialExpiresAt: new Date(principal.expiresAt).toISOString() }),
    };
    const context = contextOf(principal);
    unchanged(invocation, principal);
    return sealed(
      {
        schema: { major: DASHBOARD_SCHEMA_MAJOR, minor: DASHBOARD_SCHEMA_MINOR },
        kind: "session",
        context,
        asOf: now().toISOString(),
        revision: revisionOf("session", context, data),
        data,
      },
      DashboardSessionPacketSchema,
    );
  };

  const overview = async (
    params: DashboardOverviewParams,
    invocation: MethodContext,
  ): Promise<DashboardOverviewPacket> => {
    const principal = admitted(invocation);
    const facts = await hello(invocation);
    const [runs, attention, agents, measured] = await Promise.all([
      part(principal, "runs", RUNS_LIST_METHOD, async () => {
        // One guarded `runs.list` per status, for its total alone: the same filter, scope and
        // recount as the caller's own list, and the counts a list filtered by status will show.
        // Eight separate reads, not one snapshot: a run that changes status between two of them
        // is counted under both or neither, and the next packet corrects it. `total` is the sum
        // of the eight as read, so it agrees with them and may be off by the same run.
        const totals = await Promise.all(
          DISPLAY_STATUSES.map(
            async (status) =>
              RunsTotal.parse(await source.read(RUNS_LIST_METHOD, { status: [status], limit: 1 }, invocation)).total,
          ),
        );
        const counts = Object.fromEntries(DISPLAY_STATUSES.map((status, i) => [status, totals[i]!])) as Record<
          DisplayStatus,
          number
        >;
        return { counts, total: totals.reduce((sum, count) => sum + count, 0) };
      }),
      part(principal, "attention", INPUTS_LIST_METHOD, async () => ({
        waiting: InputsWaiting.parse(await source.read(INPUTS_LIST_METHOD, {}, invocation)).waiting,
      })),
      part(principal, "agents", AGENTS_LIST_METHOD, async () => {
        const listed = AgentStates.parse(await source.read(AGENTS_LIST_METHOD, {}, invocation)).agents;
        const health = Object.fromEntries(AGENT_HEALTH_STATES.map((state) => [state, 0])) as Record<
          AgentHealthState,
          number
        >;
        for (const agent of listed) health[agent.state] += 1;
        return { health, total: listed.length };
      }),
      !granted(principal, "host")
        ? section("forbidden")
        : !source.answers(OPERATOR_HOST_RESOURCES_METHOD)
          ? unavailable("no-source")
          : host.read(principal, invocation),
    ]);
    const machine: DashboardSection<DashboardHost> =
      measured.state === "ok" && source.isPage?.(invocation) !== true
        ? { state: "ok", value: hostResourcesForReader(measured.value, params.protocol) }
        : measured;
    const slots = facts.sessionSlots;
    const data: DashboardOverviewData = {
      daemon: {
        release: facts.orreryVersion,
        protocol: facts.protocol as DashboardOverviewData["daemon"]["protocol"],
        startedAt: source.startedAt.toISOString(),
        readOnly: source.readOnly,
        draining: source.draining(),
      },
      runs,
      attention,
      sessions: slots === undefined ? unavailable("no-source") : slotsOf(slots),
      agents,
      host: machine,
    };
    const context = contextOf(principal);
    // A snapshot's ages and clock move on every read. Its collection, each metric's freshness
    // state, what it could measure and what it warns about are what a reader would see change.
    const counted = { ...data, host: machine.state === "ok" ? hostStanding(machine.value) : machine };
    const revision = revisionOf("overview", context, counted);
    unchanged(invocation, principal);
    const envelope = {
      schema: { major: DASHBOARD_SCHEMA_MAJOR, minor: DASHBOARD_SCHEMA_MINOR },
      kind: "overview" as const,
      context,
      asOf: now().toISOString(),
      revision,
    };
    return params.since === revision
      ? sealed({ ...envelope, data: { unchanged: true as const } }, DashboardOverviewUnchangedPacketSchema)
      : sealed({ ...envelope, data }, DashboardOverviewFullPacketSchema);
  };

  // ------------------------------------------------------------------------------------------
  // Rows (#2005): runs, one run, what waits on a person, agents.

  const sign = (text: string): string => createHmac("sha256", key).update(text).digest("base64url");
  /**
   * What a cursor is good for: one kind of page, one caller with the authority it has now, one
   * filter. Keyed per boot, so no cursor outlives the daemon that handed it out.
   */
  const bindingOf = (kind: DashboardPacketKind, principal: Principal, filter: unknown): string =>
    sign(JSON.stringify(["cursor", kind, authority(principal), filter]));
  /** The read's own place in its order, sealed: opaque to the caller and of no use to another. */
  const seal = (binding: string, place: unknown): string => {
    const body = Buffer.from(JSON.stringify([binding, place])).toString("base64url");
    return `${body}.${sign(`cursor.${body}`)}`;
  };
  /** The place a cursor names, or `undefined` for one this boot did not seal for this binding. */
  const open = (binding: string, cursor: string): { place: unknown } | undefined => {
    const [body, signature, ...rest] = cursor.split(".");
    if (body === undefined || signature === undefined || rest.length > 0) return undefined;
    const expected = Buffer.from(sign(`cursor.${body}`));
    const given = Buffer.from(signature);
    if (expected.length !== given.length || !timingSafeEqual(expected, given)) return undefined;
    try {
      const [bound, place] = JSON.parse(Buffer.from(body, "base64url").toString("utf8")) as [unknown, unknown];
      return bound === binding ? { place } : undefined;
    } catch {
      return undefined;
    }
  };

  /**
   * Which host each agent runs on, from the caller's own `agents.list`, for a caller who may
   * read it. Any other caller's rows name the agent and no host.
   */
  const hostsOf = async (principal: Principal, invocation: MethodContext): Promise<AgentHosts> => {
    if (!holds(principal, "agents.read") || !source.answers(AGENTS_LIST_METHOD)) return new Map();
    try {
      const listed = AgentsListed.parse(await source.read(AGENTS_LIST_METHOD, {}, invocation));
      return new Map(listed.agents.map((agent) => [agent.id, agent.hostId]));
    } catch (error) {
      // A credential that stopped being one fails the call; anything else costs only the hosts.
      failed(error);
      return new Map();
    }
  };

  /** One packet of `kind`: the revision over `data` and what it was asked for, then the last check of the caller. */
  const answer = <F, U>(
    kind: DashboardPacketKind,
    principal: Principal,
    invocation: MethodContext,
    asked: unknown,
    data: unknown,
    since: string | undefined,
    full: z.ZodType<F>,
    same: z.ZodType<U>,
  ): F | U => {
    const context = contextOf(principal);
    const revision = revisionOf(kind, context, [asked, data]);
    unchanged(invocation, principal);
    const envelope = {
      schema: { major: DASHBOARD_SCHEMA_MAJOR, minor: DASHBOARD_SCHEMA_MINOR },
      kind,
      context,
      asOf: now().toISOString(),
      revision,
    };
    return since === revision
      ? sealed({ ...envelope, data: { unchanged: true as const } } as U, same)
      : sealed({ ...envelope, data } as F, full);
  };

  // ------------------------------------------------------------------------------------------
  // Relayed rows (#2012, protocol 2.97): one row read of one member, made by the hub now.

  /** A member's part as `principal` may see it: its grant here, then what of it this caller is told. */
  type Parts = Record<string, DashboardSection<unknown>>;
  /** The member's reason as the state of a part it could not supply. */
  const partUnavailable = (reason: DashboardMemberReason): DashboardSection<never> =>
    unavailable(reason === "busy" ? "busy" : "failed");

  /**
   * One relayed read. The hub asks member `id` for the read `kind` names, by its fixed name, with
   * `sent` and nothing else; `view` makes the member's parts this caller's (its grants here, the
   * hosts it may be told, the hub's own cursors). The packet is the hub's: its context, its
   * revision over what this caller sees, and `member` beside it.
   */
  const relayed = async <F, U>(
    kind: HubRelayedKind,
    principal: Principal,
    invocation: MethodContext,
    request: {
      id: string;
      asked: unknown;
      since: string | undefined;
      sent: Record<string, unknown>;
      runId?: string | undefined;
      parts: readonly string[];
      /** What a caller must hold here for the member to be asked at all. */
      needs?: readonly Permission[];
      view: (data: Parts) => Parts;
    },
    full: z.ZodType<F>,
    same: z.ZodType<U>,
  ): Promise<F | U> => {
    const reader = source.fleet;
    // A call on no known transport, or a daemon that reads no members, names none: one refusal.
    if (!reader || !reader.relays(invocation)) throw notRelayed();
    let member: DashboardRelayedMember;
    let data: Parts;
    const every = (state: DashboardSection<never>): Parts =>
      Object.fromEntries(request.parts.map((part) => [part, state]));
    if (!isUnrestricted(principal.scope) || request.needs?.some((grant) => !holds(principal, grant))) {
      // Whatever the id: such a caller learns nothing of members, not even which exist, and nothing
      // of whether the member has what was asked for.
      member = { id: request.id, state: "forbidden", reason: "scope-restricted" };
      data = every(section("forbidden"));
    } else {
      if (!reader.has(request.id)) throw notRelayed();
      const outcome = await reader.relay(request.id, kind, request.sent);
      if (outcome.kind === "not-found") throw runNotFound(request.runId ?? "");
      if (outcome.kind === "failed") {
        member = { id: request.id, state: "unavailable", reason: outcome.reason };
        // A member without `dashboard.files` (an older one, or its `remote-files` is off) supplies none.
        const none = kind === "files" && outcome.reason === "no-dashboard";
        data = every(none ? unavailable("no-source") : partUnavailable(outcome.reason));
      } else {
        member = { id: request.id, state: "current", asOf: outcome.packet.asOf };
        // Each part under its grant here, whatever the member answered for it.
        const grants = DASHBOARD_PART_GRANTS[kind] as Record<string, Permission | null>;
        const answered = outcome.packet.data as Parts;
        data = Object.fromEntries(
          request.parts.map((part) => {
            const grant = grants[part] ?? null;
            const value = answered[part];
            if (grant !== null && !holds(principal, grant)) return [part, section("forbidden")];
            return [part, value ?? unavailable("failed")];
          }),
        );
        data = request.view(data);
      }
    }
    const context = contextOf(principal);
    // Over what this caller sees: the member, its state and why, and its parts. Not the member's
    // own revision, and no time.
    const revision = revisionOf(`${kind}@member`, context, [
      request.id,
      request.asked,
      member.state,
      member.reason ?? null,
      data,
    ]);
    unchanged(invocation, principal);
    const envelope = {
      schema: { major: DASHBOARD_SCHEMA_MAJOR, minor: DASHBOARD_SCHEMA_MINOR },
      kind,
      context,
      asOf: now().toISOString(),
      revision,
      member,
    };
    return request.since === revision && member.state === "current"
      ? sealed({ ...envelope, data: { unchanged: true as const } } as U, same)
      : sealed({ ...envelope, data } as F, full);
  };

  /** A member's page, with its cursor sealed again as the hub's, for this caller, member and filter. */
  const pageOf = <P extends { nextCursor: string | null }>(
    part: DashboardSection<unknown> | undefined,
    binding: string,
    restart: P | undefined,
  ): DashboardSection<unknown> => {
    if (!part || part.state !== "ok") return part ?? unavailable("failed");
    if (restart) return { state: "ok", value: restart };
    const page = part.value as P;
    if (page.nextCursor === null) return part;
    const cursor = seal(binding, page.nextCursor);
    // A member's cursor too long to carry sealed again: the page cannot say where it goes on.
    if (cursor.length > PROJECTION_CURSOR_LENGTH) return unavailable("failed");
    return { state: "ok", value: { ...page, nextCursor: cursor } };
  };
  /** The hosts this caller may be told: with `agents.read` here, what the member said; otherwise none. */
  const hostsFor = (principal: Principal, part: DashboardSection<unknown> | undefined) =>
    part && part.state === "ok" && !holds(principal, "agents.read")
      ? { state: "ok" as const, value: withoutHosts(part.value) }
      : part;
  /** Where a relayed page goes on: the member's cursor, if `cursor` is one this hub sealed for it. */
  const memberCursor = (binding: string, cursor: string | undefined): { cursor?: string; restart: boolean } => {
    if (cursor === undefined) return { restart: false };
    const opened = open(binding, cursor);
    return opened && typeof opened.place === "string" ? { cursor: opened.place, restart: false } : { restart: true };
  };

  const runs = async (params: DashboardRunsParams, invocation: MethodContext): Promise<DashboardRunsPacket> => {
    const principal = admitted(invocation);
    if (params.daemon !== undefined) {
      const filter = params.status === undefined ? null : [...new Set(params.status)].sort();
      const binding = bindingOf("runs", principal, ["member", params.daemon, filter]);
      const place = memberCursor(binding, params.cursor);
      return relayed(
        "runs",
        principal,
        invocation,
        {
          id: params.daemon,
          asked: [filter, params.cursor ?? null, params.limit],
          since: params.since,
          sent: {
            ...(filter === null ? {} : { status: filter }),
            ...(place.cursor === undefined ? {} : { cursor: place.cursor }),
            limit: params.limit,
          },
          parts: ["runs"],
          view: (data) => ({
            runs: pageOf(
              hostsFor(principal, data.runs),
              binding,
              place.restart ? { items: [], nextCursor: null, truncated: false, restartRequired: true } : undefined,
            ),
          }),
        },
        DashboardRunsFullPacketSchema,
        DashboardRunsUnchangedPacketSchema,
      );
    }
    const filter = params.status === undefined ? null : [...new Set(params.status)].sort();
    const binding = bindingOf("runs", principal, filter);
    const page = await guarded(
      principal,
      DASHBOARD_PART_GRANTS.runs.runs,
      [RUNS_LIST_METHOD],
      async (): Promise<DashboardRunsPage> => {
        let after: string | undefined;
        if (params.cursor !== undefined) {
          const opened = open(binding, params.cursor);
          if (opened === undefined || typeof opened.place !== "string")
            return { items: [], nextCursor: null, truncated: false, restartRequired: true };
          after = opened.place;
        }
        const hosts = await hostsOf(principal, invocation);
        // The caller's own list: the guard's scope filter, this read's order, and this read's
        // cursor. `operations` adds each row's last event, which is its last activity.
        const listed = RunsListed.parse(
          await source.read(
            RUNS_LIST_METHOD,
            {
              ...(filter === null ? {} : { status: filter }),
              ...(after === undefined ? {} : { cursor: after }),
              limit: params.limit,
              operations: true,
            },
            invocation,
          ),
        );
        const budget = new RowBudget();
        const items: DashboardRun[] = [];
        let next = listed.nextCursor;
        for (const [index, run] of listed.runs.entries()) {
          // A row without its last event left the filter while the page was read: left out.
          const row = runRow(run, hosts);
          if (row === undefined) continue;
          if (!budget.take(row)) {
            // The byte limit came first: the next page starts after the last row this one passed.
            const last = listed.runs[index - 1];
            if (last === undefined) throw broken();
            next = runsListCursor(last);
            break;
          }
          items.push(row);
        }
        return {
          items,
          nextCursor: next === undefined ? null : seal(binding, next),
          truncated: next !== undefined,
          restartRequired: false,
        };
      },
    );
    return answer(
      "runs",
      principal,
      invocation,
      [filter, params.cursor ?? null, params.limit],
      { runs: page },
      params.since,
      DashboardRunsFullPacketSchema,
      DashboardRunsUnchangedPacketSchema,
    );
  };

  const run = async (params: DashboardRunParams, invocation: MethodContext): Promise<DashboardRunPacket> => {
    const principal = admitted(invocation);
    if (params.daemon !== undefined)
      return relayed(
        "run",
        principal,
        invocation,
        {
          id: params.daemon,
          asked: params.runId,
          since: params.since,
          sent: { runId: params.runId },
          runId: params.runId,
          parts: ["run", "attention"],
          // An attention row's host is the ask's own, which a caller with the grant is told.
          view: (data) => ({ run: hostsFor(principal, data.run)!, attention: data.attention! }),
        },
        DashboardRunFullPacketSchema,
        DashboardRunUnchangedPacketSchema,
      );
    const budget = new RowBudget();
    const hosts = holds(principal, DASHBOARD_PART_GRANTS.run.run) ? await hostsOf(principal, invocation) : new Map();
    const detail = async (): Promise<DashboardSection<DashboardRun>> => {
      // Its grant first: without it the answer is the same for every id, and no read is made.
      if (!holds(principal, DASHBOARD_PART_GRANTS.run.run)) return section("forbidden");
      if (!source.answers(RUNS_GET_METHOD)) return unavailable("no-source");
      try {
        const read = RunDetailFacts.parse(
          await source.read(RUNS_GET_METHOD, { runId: params.runId, operations: true }, invocation),
        );
        // A simulation is never work, and no list here shows one.
        if (read.run.dryRun !== undefined) throw runNotFound(params.runId);
        const row = runDetail(read, hosts, budget);
        // An event landed while the run was read: its position is not known. Asking again answers.
        if (row === undefined) return unavailable("busy");
        return { state: "ok", value: row };
      } catch (error) {
        // One not-found, built here: the guard's for a hidden run and the store's for a missing
        // one differ in their details, and the caller must not be able to tell which it was.
        if (codeOf(error) === "RUN_NOT_FOUND") throw runNotFound(params.runId);
        return failed(error);
      }
    };
    const value = await detail();
    const waits = await guarded(
      principal,
      DASHBOARD_PART_GRANTS.run.attention,
      [INPUTS_LIST_METHOD],
      async (): Promise<DashboardAttentionList> => {
        const listed = InputsListed.parse(await source.read(INPUTS_LIST_METHOD, { runId: params.runId }, invocation));
        const items: DashboardAttentionRow[] = [];
        for (const input of listed.inputs.toSorted(compareInputs)) {
          const row = attentionInput(input);
          if (items.length === PROJECTION_MAX_PAGE_SIZE || !budget.take(row))
            return { items, completeness: "truncated" };
          items.push(row);
        }
        return { items, completeness: "complete" };
      },
    );
    return answer(
      "run",
      principal,
      invocation,
      params.runId,
      { run: value, attention: waits },
      params.since,
      DashboardRunFullPacketSchema,
      DashboardRunUnchangedPacketSchema,
    );
  };

  const attention = async (
    params: DashboardAttentionParams,
    invocation: MethodContext,
  ): Promise<DashboardAttentionPacket> => {
    const principal = admitted(invocation);
    if (params.daemon !== undefined) {
      const binding = bindingOf("attention", principal, ["member", params.daemon]);
      const place = memberCursor(binding, params.cursor);
      return relayed(
        "attention",
        principal,
        invocation,
        {
          id: params.daemon,
          asked: [params.cursor ?? null, params.limit],
          since: params.since,
          sent: { ...(place.cursor === undefined ? {} : { cursor: place.cursor }), limit: params.limit },
          parts: ["attention"],
          view: (data) => {
            const part = data.attention;
            const waiting = part?.state === "ok" ? (part.value as { waiting: number }).waiting : 0;
            return {
              attention: pageOf(
                part,
                binding,
                place.restart
                  ? { items: [], waiting, nextCursor: null, truncated: false, restartRequired: true }
                  : undefined,
              ),
            };
          },
        },
        DashboardAttentionFullPacketSchema,
        DashboardAttentionUnchangedPacketSchema,
      );
    }
    const binding = bindingOf("attention", principal, null);
    const page = await guarded(
      principal,
      DASHBOARD_PART_GRANTS.attention.attention,
      [INPUTS_LIST_METHOD, RUNS_LIST_METHOD],
      async (): Promise<DashboardAttentionPage> => {
        // Every page reads the open asks: `waiting` is the daemon's count, on each of them.
        const listed = InputsListed.parse(await source.read(INPUTS_LIST_METHOD, {}, invocation));
        let place: AttentionPlace | undefined;
        if (params.cursor !== undefined) {
          const opened = open(binding, params.cursor);
          place = opened && attentionPlace(opened.place);
          if (place === undefined)
            return { items: [], waiting: listed.waiting, nextCursor: null, truncated: false, restartRequired: true };
        }
        const budget = new RowBudget();
        const items: DashboardAttentionRow[] = [];
        let next: AttentionPlace | undefined;
        if (place === undefined || "w" in place) {
          // Open asks, longest waiting first. A place in that order survives an ask being
          // answered or opened between two pages, which an offset would not.
          const from = place === undefined ? undefined : { requestedAt: place.w[0], id: place.w[1] };
          const waits = listed.inputs
            .toSorted(compareInputs)
            .filter((input) => from === undefined || compareInputs(from, input) < 0);
          for (const [index, input] of waits.entries()) {
            const row = attentionInput(input);
            if (items.length === params.limit || !budget.take(row)) {
              const last = waits[index - 1];
              if (last === undefined) throw broken();
              next = { w: [last.requestedAt, last.id] };
              break;
            }
            items.push(row);
          }
        }
        if (next === undefined) {
          // Then failed runs, in the caller's own `runs.list` order and under its cursor.
          const after = place !== undefined && "f" in place ? place.f : null;
          const room = params.limit - items.length;
          const failures = RunsListed.parse(
            await source.read(
              RUNS_LIST_METHOD,
              { status: ["failed"], limit: Math.max(room, 1), ...(after === null ? {} : { cursor: after }) },
              invocation,
            ),
          );
          if (room === 0) {
            // The asks filled the page. Whether a failure follows is all this read was for.
            if (failures.runs.length > 0) next = { f: after };
          } else {
            if (failures.nextCursor !== undefined) next = { f: failures.nextCursor };
            for (const [index, failure] of failures.runs.entries()) {
              const row = attentionFailure(failure);
              if (!budget.take(row)) {
                const last = failures.runs[index - 1];
                if (last === undefined && items.length === 0) throw broken();
                next = { f: last === undefined ? after : runsListCursor(last) };
                break;
              }
              items.push(row);
            }
          }
        }
        return {
          items,
          waiting: listed.waiting,
          nextCursor: next === undefined ? null : seal(binding, next),
          truncated: next !== undefined,
          restartRequired: false,
        };
      },
    );
    return answer(
      "attention",
      principal,
      invocation,
      [params.cursor ?? null, params.limit],
      { attention: page },
      params.since,
      DashboardAttentionFullPacketSchema,
      DashboardAttentionUnchangedPacketSchema,
    );
  };

  const agents = async (params: DashboardAgentsParams, invocation: MethodContext): Promise<DashboardAgentsPacket> => {
    const principal = admitted(invocation);
    if (params.daemon !== undefined)
      return relayed(
        "agents",
        principal,
        invocation,
        {
          id: params.daemon,
          asked: null,
          since: params.since,
          sent: {},
          parts: ["agents", "sessions", "liveSessions"],
          view: (data) => ({
            agents: data.agents!,
            sessions: data.sessions!,
            liveSessions: hostsFor(principal, data.liveSessions)!,
          }),
        },
        DashboardAgentsFullPacketSchema,
        DashboardAgentsUnchangedPacketSchema,
      );
    const budget = new RowBudget();
    // One `agents.list` serves the agents part and the hosts the live sessions name.
    let hosts: AgentHosts = new Map();
    const configured = await guarded(principal, DASHBOARD_PART_GRANTS.agents.agents, [AGENTS_LIST_METHOD], async () => {
      const listed = AgentsListed.parse(await source.read(AGENTS_LIST_METHOD, {}, invocation));
      hosts = new Map(listed.agents.map((agent) => [agent.id, agent.hostId]));
      const items: DashboardAgent[] = [];
      for (const agent of listed.agents) {
        const row = agentRow(agent, listed.sessionSlots);
        if (items.length === PROJECTION_MAX_PAGE_SIZE || !budget.take(row))
          return { items, completeness: "truncated" as const };
        items.push(row);
      }
      return { items, completeness: "complete" as const };
    });
    // The daemon-wide slots `hello` tells every caller: the overview's `sessions`, read again.
    const slots: DashboardSection<DashboardSessionSlots> = !source.answers(HELLO_METHOD)
      ? unavailable("no-source")
      : await hello(invocation).then(
          (facts) => (facts.sessionSlots === undefined ? unavailable("no-source") : slotsOf(facts.sessionSlots)),
          (error: unknown) => failed(error),
        );
    const live = await guarded(
      principal,
      DASHBOARD_PART_GRANTS.agents.liveSessions,
      [RUNS_LIST_METHOD, RUNS_GET_METHOD],
      async () => {
        // The caller's own running and waiting runs. Only a run that opened an agent session can
        // have a step in progress on one, so only those are read whole, and at most
        // LIVE_RUNS_READ of them.
        const active = RunsListed.parse(
          await source.read(RUNS_LIST_METHOD, { status: ["running", "waiting"], limit: LIVE_RUNS_LISTED }, invocation),
        );
        const candidates = active.runs.filter((candidate) => candidate.agentId !== undefined);
        const items: DashboardLiveSession[] = [];
        let truncated = active.nextCursor !== undefined || candidates.length > LIVE_RUNS_READ;
        reading: for (const candidate of candidates.slice(0, LIVE_RUNS_READ)) {
          let detail: RunDetailFacts;
          try {
            detail = RunDetailFacts.parse(await source.read(RUNS_GET_METHOD, { runId: candidate.id }, invocation));
          } catch (error) {
            // Gone, or no longer the caller's, since it was listed: it serves nothing now.
            if (codeOf(error) === "RUN_NOT_FOUND") continue;
            throw error;
          }
          for (const row of liveSessions(detail, hosts)) {
            if (items.length === PROJECTION_MAX_PAGE_SIZE || !budget.take(row)) {
              truncated = true;
              break reading;
            }
            items.push(row);
          }
        }
        return { items, completeness: truncated ? ("truncated" as const) : ("complete" as const) };
      },
    );
    const data: DashboardAgentsData = { agents: configured, sessions: slots, liveSessions: live };
    return answer(
      "agents",
      principal,
      invocation,
      null,
      data,
      params.since,
      DashboardAgentsFullPacketSchema,
      DashboardAgentsUnchangedPacketSchema,
    );
  };

  /** The files of one run (#2547), found as `run` finds it: its grant, then one not-found. */
  const files = async (params: DashboardFilesParams, invocation: MethodContext): Promise<DashboardFilesPacket> => {
    const principal = admitted(invocation);
    if (params.daemon !== undefined)
      return relayed(
        "files",
        principal,
        invocation,
        {
          id: params.daemon,
          asked: params.runId,
          since: params.since,
          sent: { runId: params.runId },
          runId: params.runId,
          parts: ["files"],
          // Both, as for this daemon's own runs: the run is found before its files are.
          needs: ["runs.read", DASHBOARD_PART_GRANTS.files.files],
          view: (data) => ({ files: withoutAddresses(data.files!) }),
        },
        DashboardFilesFullPacketSchema,
        DashboardFilesUnchangedPacketSchema,
      );
    let missing = false;
    const listed = await guarded(
      principal,
      DASHBOARD_PART_GRANTS.files.files,
      [RUNS_GET_METHOD, ARTIFACTS_LIST_METHOD, FILES_STAT_METHOD],
      async (): Promise<DashboardFileList> => {
        const { run, steps } = RunDetailFacts.parse(
          await source.read(RUNS_GET_METHOD, { runId: params.runId }, invocation).catch((error: unknown) => {
            missing = codeOf(error) === "RUN_NOT_FOUND";
            throw error;
          }),
        );
        missing = run.dryRun !== undefined;
        if (missing) return { items: [], completeness: "complete" };
        return runFiles({
          runId: run.id,
          nodes: new Map(steps.map((step) => [step.id, step.nodeId])),
          read: (method, asked) => source.read(method, asked, invocation),
          media: source.runMedia!,
          budget: new RowBudget(),
        });
      },
    );
    if (missing) throw runNotFound(params.runId);
    return answer(
      "files",
      principal,
      invocation,
      params.runId,
      { files: listed },
      params.since,
      DashboardFilesFullPacketSchema,
      DashboardFilesUnchangedPacketSchema,
    );
  };

  // ------------------------------------------------------------------------------------------
  // The fleet (#2012): what this hub last read of each member, as this caller may see it.

  /** One member as `principal` may see it ({@link memberAsSeen}), with a revision of its own. */
  const memberFor = (
    principal: Principal,
    context: DashboardContext,
    member: DashboardFleetMember,
  ): DashboardFleetMember => {
    const seen = memberAsSeen(principal, member);
    if (!seen.overview) return seen;
    // The member's own revision covers parts this caller may not read, so it is not passed on:
    // this one is over what the caller sees, counted as `dashboard.overview` counts its own (each
    // part and its state, a host snapshot by its standing, no ages or clocks).
    const data = seen.overview.data;
    const counted = { ...data, host: data.host.state === "ok" ? hostStanding(data.host.value) : data.host };
    const revision = revisionOf("fleet-member", context, [member.id, counted]);
    return { ...seen, overview: { ...seen.overview, revision } };
  };

  /** `member` with its host part in the shape a caller that names no protocol reads. */
  const memberForEarlierReader = (member: DashboardFleetMember): DashboardFleetMember => {
    const host = member.overview?.data.host;
    if (!member.overview || host?.state !== "ok") return member;
    const data = { ...member.overview.data, host: { ...host, value: hostResourcesForReader(host.value, undefined) } };
    return { ...member, overview: { ...member.overview, data } };
  };

  const fleet = async (invocation: MethodContext): Promise<DashboardFleetPacket> => {
    const principal = admitted(invocation);
    const reader = source.fleet!;
    // Before the members are taken, so nothing is awaited between them and the reply. A caller that
    // may see no member is not told which ones a restart would add.
    const configured = isUnrestricted(principal.scope) ? await reader.configured?.() : undefined;
    const context = contextOf(principal);
    // A member's host part is held as this build reads it. The dashboard's own page is sent that; any
    // other caller has no way to say it reads the later sources, so it is sent the earlier shape (#1819).
    const page = source.isPage?.(invocation) === true;
    const data = {
      members: reader
        .fleet()
        .map((member) => memberFor(principal, context, page ? member : memberForEarlierReader(member))),
      ...(configured ? { configuredMembers: [...configured] } : {}),
    };
    // Each member's state, why, its release, its overview's revision as this caller sees it (never
    // the member's own) and the state of each part: the discrete things this reader would see
    // change. Times are not in it.
    const counted = data.members.map((member) => [
      member.id,
      member.state,
      member.reason,
      member.release,
      member.overview?.revision,
      member.overview && DASHBOARD_SECTIONS.map((name) => member.overview!.data[name].state),
    ]);
    unchanged(invocation, principal);
    return sealed(
      {
        schema: { major: DASHBOARD_SCHEMA_MAJOR, minor: DASHBOARD_SCHEMA_MINOR },
        kind: "fleet",
        context,
        asOf: now().toISOString(),
        revision: revisionOf("fleet", context, configured ? [counted, configured] : counted),
        data,
      },
      DashboardFleetPacketSchema,
    );
  };

  return {
    ...(source.fleet
      ? { [DASHBOARD_FLEET_METHOD]: { params: DashboardFleetParamsSchema, handle: (_params, call) => fleet(call) } }
      : {}),
    ...(source.runMedia
      ? {
          [DASHBOARD_FILES_METHOD]: {
            params: DashboardFilesParamsSchema,
            handle: (params: DashboardFilesParams, call: MethodContext) => files(params, call),
          },
        }
      : {}),
    [DASHBOARD_SESSION_METHOD]: { params: DashboardSessionParamsSchema, handle: (_params, call) => session(call) },
    [DASHBOARD_OVERVIEW_METHOD]: {
      params: DashboardOverviewParamsSchema,
      handle: (params: DashboardOverviewParams, call) => overview(params, call),
    },
    [DASHBOARD_RUNS_METHOD]: {
      params: DashboardRunsParamsSchema,
      handle: (params: DashboardRunsParams, call) => runs(params, call),
    },
    [DASHBOARD_RUN_METHOD]: {
      params: DashboardRunParamsSchema,
      handle: (params: DashboardRunParams, call) => run(params, call),
    },
    [DASHBOARD_ATTENTION_METHOD]: {
      params: DashboardAttentionParamsSchema,
      handle: (params: DashboardAttentionParams, call) => attention(params, call),
    },
    [DASHBOARD_AGENTS_METHOD]: {
      params: DashboardAgentsParamsSchema,
      handle: (params: DashboardAgentsParams, call) => agents(params, call),
    },
  };
}
