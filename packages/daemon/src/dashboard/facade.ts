/**
 * The dashboard's read facade (#2004, docs/adr/0015-daemon-dashboard.md): the handlers behind
 * `dashboard.session` and `dashboard.overview`, which answer one packet of
 * `@orrery/protocol`'s dashboard contract each.
 *
 * The facade owns no data and makes no authorization decision about a run. Every part of a packet
 * comes from one of the caller's own guarded reads ({@link DASHBOARD_FACADE_READS}), called again
 * through the guarded method table as that caller: the operation grant, the scope filter and the
 * recount of a filtered list are the guard's, exactly as they are when the caller makes the read
 * directly. So a number here is never larger than the one the caller could already read.
 *
 * What the facade adds:
 *
 * - **Per-part grants.** Both methods are `permission: null` in the operation inventory, like
 *   `operator.page`. Each part checks its own grant here, before its read is attempted: a caller
 *   without it gets `forbidden` for that part and the other parts as they are, and no denial is
 *   written to the audit log for a read that was never made.
 * - **An allowlist.** From each read it keeps only the fields named here (a total, a count, a
 *   health state), and the packet is validated with the contract's own schema before it leaves.
 *   Nothing a run carries (a variable, a prompt, output, an artifact, an error's text) is read
 *   into a packet, and a failed read becomes a fixed word.
 * - **A revision.** Opaque, keyed per boot, over the values a packet counts and every discrete
 *   state it carries: each part's state, and for the host part each metric's status and reason
 *   ({@link hostStanding}). `since` equal to it answers `{ unchanged: true }`, so a held host
 *   sample that ages across a freshness boundary moves it with no new sample. Ages and clocks
 *   are left out: they move on every read.
 *
 * The methods are mounted only while the incubating `daemon-dashboard` flag is on (`server.ts`
 * installs {@link DashboardFacadeSource} then, and `methodsFor` mounts what it finds), and only
 * on a daemon that authenticates callers by credential and knows its own identity.
 */
import { createHmac, randomBytes } from "node:crypto";
import { performance } from "node:perf_hooks";
import { z } from "zod";
import { OrreryError, isOrreryError } from "@orrery/core";
import {
  AGENT_HEALTH_STATES,
  AGENTS_LIST_METHOD,
  AgentHealthStateSchema,
  composeResourceSnapshot,
  DASHBOARD_OVERVIEW_METHOD,
  DASHBOARD_SCHEMA_MAJOR,
  DASHBOARD_SCHEMA_MINOR,
  DASHBOARD_SECTION_GRANTS,
  DASHBOARD_SESSION_METHOD,
  DashboardHostSchema,
  DashboardOverviewFullPacketSchema,
  DashboardOverviewParamsSchema,
  DashboardOverviewUnchangedPacketSchema,
  DashboardSessionPacketSchema,
  DashboardSessionParamsSchema,
  DISPLAY_STATUSES,
  HELLO_METHOD,
  HOST_RESOURCE_LIMITS,
  INPUTS_LIST_METHOD,
  OPERATOR_HOST_RESOURCES_METHOD,
  PROJECTION_LIMITS,
  PROJECTION_MAX_PAGE_SIZE,
  PROJECTION_PACKET_BYTES,
  ProjectionCountSchema,
  PROTOCOL_VERSION,
  ProtocolVersionSchema,
  RUNS_LIST_METHOD,
  SessionSlotsSummarySchema,
  type AgentHealthState,
  type DashboardContext,
  type DashboardHost,
  type DashboardOverviewData,
  type DashboardOverviewPacket,
  type DashboardOverviewParams,
  type DashboardSection,
  type DashboardSectionName,
  type DashboardSectionState,
  type DashboardSessionData,
  type DashboardSessionPacket,
  type DashboardUnavailableReason,
  type DisplayStatus,
  type ResourceMetric,
} from "@orrery/protocol";
import { authForbidden, authRequired } from "../auth/errors.js";
import { holds, type Permission, type Principal } from "../auth/principal.js";
import type { MethodContext, MethodTable } from "../methods.js";

/**
 * The reads the facade makes as the caller, and the only ones: the seam refuses any other name,
 * so a later handler cannot reach a method this list does not carry.
 */
export const DASHBOARD_FACADE_READS = [
  HELLO_METHOD,
  RUNS_LIST_METHOD,
  INPUTS_LIST_METHOD,
  AGENTS_LIST_METHOD,
  OPERATOR_HOST_RESOURCES_METHOD,
] as const;
export type DashboardFacadeRead = (typeof DASHBOARD_FACADE_READS)[number];

/** What `startDaemon` gives the facade. Present only with the `daemon-dashboard` flag on. */
export interface DashboardFacadeSource {
  /** The workspace and this daemon boot, as `hello` reports them. */
  readonly identity: { readonly workspaceId: string; readonly instanceId: string };
  /** `standalone` until this daemon reads enrolled members (#2012). */
  readonly role: "standalone" | "hub";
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
  /** A monotonic clock in milliseconds, for how old a held host snapshot is. */
  monotonicMs?: (() => number) | undefined;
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
        await this.source.read(OPERATOR_HOST_RESOURCES_METHOD, { target: this.source.identity }, invocation),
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

/** `dashboard.session` and `dashboard.overview`, over `source`. */
export function dashboardMethods(source: DashboardFacadeSource): MethodTable {
  const key = randomBytes(32);
  const now = source.now ?? (() => new Date());
  const host = new HostPart(source, source.monotonicMs ?? (() => performance.now()));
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
  /** One part: its grant first, then whether anything answers its read, then the read. */
  const part = async <T>(
    principal: Principal,
    name: DashboardSectionName,
    method: DashboardFacadeRead,
    read: () => Promise<T>,
  ): Promise<DashboardSection<T>> => {
    if (!granted(principal, name)) return section("forbidden");
    if (!source.answers(method)) return unavailable("no-source");
    try {
      return { state: "ok", value: await read() };
    } catch (error) {
      return failed(error);
    }
  };
  const sealed = <T>(packet: T, schema: z.ZodType<T>): T => {
    const parsed = schema.safeParse(packet);
    if (!parsed.success || Buffer.byteLength(JSON.stringify(parsed.data)) > PROJECTION_PACKET_BYTES) throw broken();
    return parsed.data;
  };

  const session = async (invocation: MethodContext): Promise<DashboardSessionPacket> => {
    const principal = caller(invocation);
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
    const principal = caller(invocation);
    const facts = await hello(invocation);
    const [runs, attention, agents, machine] = await Promise.all([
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
      sessions:
        slots === undefined
          ? unavailable("no-source")
          : {
              state: "ok",
              value: {
                inUse: slots.inUse,
                ...(slots.maxAgentSessions === undefined ? {} : { cap: slots.maxAgentSessions }),
                queued: slots.queued,
              },
            },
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

  return {
    [DASHBOARD_SESSION_METHOD]: { params: DashboardSessionParamsSchema, handle: (_params, call) => session(call) },
    [DASHBOARD_OVERVIEW_METHOD]: {
      params: DashboardOverviewParamsSchema,
      handle: (params: DashboardOverviewParams, call) => overview(params, call),
    },
  };
}
