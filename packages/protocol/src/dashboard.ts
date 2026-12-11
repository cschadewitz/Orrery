/**
 * The daemon dashboard's read contract, v1 (#2004, tracking #2002; incubating flag
 * `daemon-dashboard`; protocol 2.150).
 *
 * A daemon says what it is doing through `dashboard.*` methods that answer one packet each. The
 * page, a hub reading a member, and the tests all hold a reply to this one module: the packet
 * schemas, the section states, and the strict decoder a consumer puts in front of them. It is
 * bounded and allowlisted from the first field, because a reply is read on another device.
 *
 * | Method | Answers | Since |
 * | --- | --- | --- |
 * | `dashboard.session {}` | `session` | 2.150 |
 * | `dashboard.overview { since? }` | `overview` | 2.150 |
 *
 * Run, attention and agent rows are #2005's (2.151); they build on the row shapes in
 * read-projections.ts, which this contract shares with the mobile one.
 *
 * The rules, beside the shared ones in read-projections.ts:
 *
 * - **Every part of a packet says how it stands** ({@link DASHBOARD_SECTION_STATES}): `ok` with
 *   its value, `forbidden` (the caller lacks the grant), `unavailable` (the daemon cannot supply
 *   it) or `not-measured` (nothing on this daemon measures it). An absent value is never zero: a
 *   consumer that cannot show a count shows the state.
 * - **A section is the caller's own read.** A count here is what that caller's own direct read of
 *   the daemon returns, filtered to its scope by the same guard; never a larger number.
 * - **Nothing a run carries is here**: no launch variable, prompt, agent output, artifact body,
 *   configuration, path or error text. A failure is a fixed word.
 * - **`mode` is `read-only`.** A build that reads this contract acts on nothing.
 * - **`unchanged` means every discrete state still holds.** An overview's `revision` covers each
 *   count, each part's state and, in the host part, which sample it is, each metric's `status`
 *   and `reason`, whether the snapshot's own `ageMs` has reached `expiresAfterMs`, its
 *   capabilities and its warnings. A metric that turns `stale` moves the revision though the
 *   sample is the same one, so a consumer holding the packet `since` names never has to work out
 *   a status for itself. Ages and clocks (`ageMs`, `observedAt`, `collectedAt`, `asOf`) are not
 *   in it: a consumer that shows an age adds the time between the held packet's `asOf` and the
 *   new one, and never derives a status from the result.
 * - **Run counts are not one snapshot.** The count for each status is a separate read. A run that
 *   changes status between two of them is counted under both or under neither until the next
 *   packet, and `total` is the sum of the eight as read, not a count taken on its own.
 *
 * It imports nothing from Node, so the dashboard's web bundle includes it as it is. The canonical
 * fixtures are in `packages/protocol/fixtures/dashboard-v1/`.
 */
import { z } from "zod";
import { AGENT_HEALTH_STATES } from "./agents.js";
import { HostResourceSnapshotSchema } from "./host-resources.js";
import {
  decodeProjectionJson,
  PROJECTION_MAX_PAGE_SIZE,
  PROJECTION_NAME_LENGTH,
  ProjectionCompletenessSchema,
  ProjectionCountSchema,
  ProjectionIdSchema,
  ProjectionInstantSchema,
  ProjectionLimitsSchema,
  projectionInvalid,
  projectionMember,
  projectionOtherMajor,
  projectionOutOfBounds,
  projectionPacket,
  projectionRefusal,
  type ProjectionDecodeResult,
  type ProjectionRejectReason,
} from "./read-projections.js";
import { DISPLAY_STATUSES, type DisplayStatus } from "./status.js";

/** The packet schema major this build reads and writes. A change of mandatory meaning bumps it. */
export const DASHBOARD_SCHEMA_MAJOR = 1;
/** The packet schema minor this build writes. Additive fields raise it. */
export const DASHBOARD_SCHEMA_MINOR = 0;
/** The daemon protocol major a packet must report. */
export const DASHBOARD_PROTOCOL_MAJOR = 2;

export const DASHBOARD_SESSION_METHOD = "dashboard.session";
export const DASHBOARD_OVERVIEW_METHOD = "dashboard.overview";
/** Every `dashboard.*` method, all of them reads. A daemon answers them only with the flag on. */
export const DASHBOARD_METHODS = [DASHBOARD_SESSION_METHOD, DASHBOARD_OVERVIEW_METHOD] as const;
export type DashboardMethod = (typeof DASHBOARD_METHODS)[number];

/**
 * Who a packet was produced for: the workspace, the daemon boot and the principal. A consumer
 * compares it with what it signed in to before it renders anything.
 */
export const DashboardContextSchema = z.object({
  workspaceId: z.uuid(),
  /** The daemon boot. A change ends every revision and cursor handed out before it. */
  instanceId: z.uuid(),
  principalId: ProjectionIdSchema,
});
export type DashboardContext = z.infer<typeof DashboardContextSchema>;

/** How one part of a packet stands. */
export const DASHBOARD_SECTION_STATES = ["ok", "forbidden", "unavailable", "not-measured"] as const;
export const DashboardSectionStateSchema = z.enum(DASHBOARD_SECTION_STATES);
export type DashboardSectionState = z.infer<typeof DashboardSectionStateSchema>;

/**
 * Why a part is `unavailable`, as a fixed word and never the error behind it:
 * - `no-source`: this daemon has nothing that supplies the part (it serves no store, has no agent
 *   registry, or was started without a host collector).
 * - `busy`: the read behind it is rate limited, timed out or changed while it was taken. Asking
 *   again later can answer.
 * - `failed`: the read behind it failed.
 */
export const DASHBOARD_UNAVAILABLE_REASONS = ["no-source", "busy", "failed"] as const;
export const DashboardUnavailableReasonSchema = z.enum(DASHBOARD_UNAVAILABLE_REASONS);
export type DashboardUnavailableReason = z.infer<typeof DashboardUnavailableReasonSchema>;

/** One part of a packet: its value when `ok`, otherwise why there is none. Never a zero in its place. */
export type DashboardSection<T> =
  | { state: "ok"; value: T }
  | { state: "forbidden" }
  | { state: "unavailable"; reason: DashboardUnavailableReason }
  | { state: "not-measured" };

/** The schema of one part holding `value`. */
export const dashboardSection = <T extends z.ZodType>(value: T) =>
  z.discriminatedUnion("state", [
    z.object({ state: z.literal("ok"), value }),
    /** The caller lacks the part's grant. */
    z.object({ state: z.literal("forbidden") }),
    /** The daemon cannot supply the part. */
    z.object({ state: z.literal("unavailable"), reason: DashboardUnavailableReasonSchema }),
    /** Nothing on this daemon measures the part. */
    z.object({ state: z.literal("not-measured") }),
  ]);

/** The parts of the overview. Each is read under its own grant. */
export const DASHBOARD_SECTIONS = ["runs", "attention", "sessions", "agents", "host"] as const;
export type DashboardSectionName = (typeof DASHBOARD_SECTIONS)[number];

/**
 * The grant each part needs, by the daemon's permission names. `null` is any signed-in principal:
 * session slots are what `hello` already tells every caller.
 */
export const DASHBOARD_SECTION_GRANTS: Readonly<Record<DashboardSectionName, string | null>> = {
  runs: "runs.read",
  attention: "runs.read",
  sessions: null,
  agents: "agents.read",
  host: "host.telemetry.read",
};

const protocol = z.object({ major: z.literal(DASHBOARD_PROTOCOL_MAJOR), minor: ProjectionCountSchema });

export const DashboardSessionDataSchema = z
  .object({
    protocol,
    /** A session reads. Nothing in this contract acts. */
    mode: z.literal("read-only"),
    /** `standalone`: this daemon answers for itself. `hub`: it also reads enrolled members. */
    role: z.enum(["standalone", "hub"]),
    /** What the caller's grants reach: every run or the ones it started, of which workflows. */
    scope: z.object({
      runs: z.enum(["owned", "all"]),
      /** `*`, or the workflow ids the scope names, at most {@link PROJECTION_MAX_PAGE_SIZE} of them. */
      workflows: z.union([z.literal("*"), z.array(ProjectionIdSchema).max(PROJECTION_MAX_PAGE_SIZE)]),
      /** Whether `workflows` is the whole list. `*` is always complete. */
      workflowsCompleteness: ProjectionCompletenessSchema.exclude(["omitted"]),
    }),
    /** How each part of the overview stands for this caller, before it reads one. */
    sections: z.object(
      Object.fromEntries(DASHBOARD_SECTIONS.map((name) => [name, DashboardSectionStateSchema])) as Record<
        DashboardSectionName,
        typeof DashboardSectionStateSchema
      >,
    ),
    limits: ProjectionLimitsSchema,
    /** When the credential behind this caller expires. Absent when it does not. */
    credentialExpiresAt: ProjectionInstantSchema.optional(),
    /** When the browser session ends. Absent for a caller that holds no session, such as a bearer credential. */
    sessionExpiresAt: ProjectionInstantSchema.optional(),
  })
  .refine((session) => session.scope.workflows !== "*" || session.scope.workflowsCompleteness === "complete", {
    path: ["scope", "workflowsCompleteness"],
    message: "every workflow is a complete scope",
  });
export type DashboardSessionData = z.infer<typeof DashboardSessionDataSchema>;

/**
 * Run counts, one per display status: the eight in `status.ts`, never a ninth.
 *
 * The eight are assembled from separate reads, one per status, and are not an atomic snapshot: a
 * run that moves from one status to another while they are taken is counted under both or under
 * neither. A consumer treats them as counts that settle on the next packet, not as a ledger.
 */
export const DashboardRunCountsSchema = z
  .object({
    counts: z.object(
      Object.fromEntries(DISPLAY_STATUSES.map((status) => [status, ProjectionCountSchema])) as Record<
        DisplayStatus,
        typeof ProjectionCountSchema
      >,
    ),
    /**
     * The eight added up, so the numbers on one packet always agree with each other. It is their
     * sum as read, so it carries the same run twice or not at all when a count does.
     */
    total: ProjectionCountSchema,
  })
  .refine((runs) => runs.total === DISPLAY_STATUSES.reduce((sum, status) => sum + runs.counts[status], 0), {
    path: ["total"],
    message: "total is the sum of the eight counts",
  });
export type DashboardRunCounts = z.infer<typeof DashboardRunCountsSchema>;

/** The daemon's one count of what waits on a person. */
export const DashboardAttentionSummarySchema = z.object({ waiting: ProjectionCountSchema });
export type DashboardAttentionSummary = z.infer<typeof DashboardAttentionSummarySchema>;

/** Agent session slots: open, queued, and the daemon-wide cap when one is configured. */
export const DashboardSessionSlotsSchema = z.object({
  inUse: ProjectionCountSchema,
  /** Absent when no cap is configured: sessions are then unlimited, which is not a cap of zero. */
  cap: ProjectionCountSchema.min(1).optional(),
  queued: ProjectionCountSchema,
});
export type DashboardSessionSlots = z.infer<typeof DashboardSessionSlotsSchema>;

/** Configured agents by handshake health. */
export const DashboardAgentHealthSchema = z
  .object({
    health: z.object(
      Object.fromEntries(AGENT_HEALTH_STATES.map((state) => [state, ProjectionCountSchema])) as Record<
        (typeof AGENT_HEALTH_STATES)[number],
        typeof ProjectionCountSchema
      >,
    ),
    total: ProjectionCountSchema,
  })
  .refine((agents) => agents.total === AGENT_HEALTH_STATES.reduce((sum, state) => sum + agents.health[state], 0), {
    path: ["total"],
    message: "total is the sum of the health counts",
  });
export type DashboardAgentHealth = z.infer<typeof DashboardAgentHealthSchema>;

/**
 * The daemon machine's resource snapshot, as `operator.hostResources` projects it, with one
 * difference: it never carries workstream counts. Run counts are the `runs` part's, and a
 * snapshot's caller-scoped summary is published under a fence that belongs to that method's own
 * reply. Each metric keeps the snapshot's own status, so an unsupported one is never a zero.
 */
export const DashboardHostSchema = HostResourceSnapshotSchema.refine((host) => !("value" in host.workstreams), {
  path: ["workstreams"],
  message: "the dashboard carries no workstream counts",
});
export type DashboardHost = z.infer<typeof DashboardHostSchema>;

export const DashboardDaemonSchema = z.object({
  /**
   * The name its operator gave this daemon. Absent when it was given none; the daemon never
   * sends its machine's host name in its place.
   */
  name: z.string().min(1).max(PROJECTION_NAME_LENGTH).optional(),
  /** The release it runs. */
  release: z.string().min(1).max(100),
  protocol,
  /** When this boot began serving. With `asOf`, how long it has been up. */
  startedAt: ProjectionInstantSchema,
  /** It drives no run and writes nothing (`orrery serve --read-only`). */
  readOnly: z.boolean(),
  /** It admits no new work while what it has finishes, as before an update. */
  draining: z.boolean(),
});
export type DashboardDaemon = z.infer<typeof DashboardDaemonSchema>;

export const DashboardOverviewDataSchema = z.object({
  daemon: DashboardDaemonSchema,
  /**
   * Every run the caller can see, by display status: child runs included, dry runs left out, as
   * `runs.list` counts them.
   */
  runs: dashboardSection(DashboardRunCountsSchema),
  attention: dashboardSection(DashboardAttentionSummarySchema),
  sessions: dashboardSection(DashboardSessionSlotsSchema),
  agents: dashboardSection(DashboardAgentHealthSchema),
  host: dashboardSection(DashboardHostSchema),
});
export type DashboardOverviewData = z.infer<typeof DashboardOverviewDataSchema>;

/**
 * The answer to `since` naming the current revision: nothing to reread. The held packet's counts,
 * part states and host metric statuses are all current; its ages are older by the time since its
 * `asOf`.
 */
export const DashboardUnchangedDataSchema = z.object({ unchanged: z.literal(true) });
export type DashboardUnchangedData = z.infer<typeof DashboardUnchangedDataSchema>;

const packet = <K extends string, D extends z.ZodType>(kind: K, data: D) =>
  projectionPacket(DASHBOARD_SCHEMA_MAJOR, kind, DashboardContextSchema, data);

export const DashboardSessionPacketSchema = packet("session", DashboardSessionDataSchema);
/** An overview that carries its data. */
export const DashboardOverviewFullPacketSchema = packet("overview", DashboardOverviewDataSchema);
/** An overview that says only that `since` is still current. */
export const DashboardOverviewUnchangedPacketSchema = packet("overview", DashboardUnchangedDataSchema);
export type DashboardSessionPacket = z.infer<typeof DashboardSessionPacketSchema>;
export type DashboardOverviewFullPacket = z.infer<typeof DashboardOverviewFullPacketSchema>;
export type DashboardOverviewUnchangedPacket = z.infer<typeof DashboardOverviewUnchangedPacketSchema>;
export type DashboardOverviewPacket = DashboardOverviewFullPacket | DashboardOverviewUnchangedPacket;

export const DASHBOARD_PACKET_KINDS = ["session", "overview"] as const;
export type DashboardPacketKind = (typeof DASHBOARD_PACKET_KINDS)[number];
export interface DashboardPacketByKind {
  session: DashboardSessionPacket;
  overview: DashboardOverviewPacket;
}
export type DashboardPacketOf<K extends DashboardPacketKind> = DashboardPacketByKind[K];
export type DashboardPacket = DashboardPacketOf<DashboardPacketKind>;

/** Whether an overview says only that nothing changed since the revision the caller named. */
export function isDashboardUnchanged(packet: DashboardOverviewPacket): packet is DashboardOverviewUnchangedPacket {
  return "unchanged" in packet.data;
}

export const DashboardSessionParamsSchema = z.strictObject({});
export type DashboardSessionParams = z.infer<typeof DashboardSessionParamsSchema>;
export const DashboardOverviewParamsSchema = z.strictObject({
  /**
   * The `revision` of the overview the caller holds. Equal to the current one: `{ unchanged: true }`,
   * which says every count and every discrete state in that packet still holds, a host metric's
   * `status` included. Only ages have moved, by the time between the two packets' `asOf`.
   */
  since: ProjectionIdSchema.optional(),
});
export type DashboardOverviewParams = z.infer<typeof DashboardOverviewParamsSchema>;

/** Why a body or a packet was refused: the shared reasons (read-projections.ts). */
export type DashboardRejectReason = ProjectionRejectReason;
export type DashboardDecodeResult<T> = ProjectionDecodeResult<T>;

/**
 * Validate one decoded packet. With `expected`, a well-formed packet of another kind is refused as
 * `unexpected-kind`: the answer to `dashboard.overview` is `overview` and nothing else. The value
 * returned holds only the fields this contract names.
 *
 * Passing says the packet is well formed. It does not say it may be shown: the caller still
 * compares `context` with the daemon and principal it signed in to.
 */
export function parseDashboardPacket<K extends DashboardPacketKind = DashboardPacketKind>(
  value: unknown,
  expected?: K,
): DashboardDecodeResult<DashboardPacketOf<K>> {
  const bounds = projectionOutOfBounds(value);
  if (bounds) return projectionRefusal(bounds);
  if (projectionOtherMajor(projectionMember(projectionMember(value, "schema"), "major"), DASHBOARD_SCHEMA_MAJOR))
    return projectionRefusal("schema-major");
  const kind = projectionMember(value, "kind");
  if (typeof kind !== "string") return projectionRefusal("invalid", "kind");
  if (!(DASHBOARD_PACKET_KINDS as readonly string[]).includes(kind)) return projectionRefusal("unknown-kind");
  if (expected !== undefined && kind !== expected) return projectionRefusal("unexpected-kind");
  const data = projectionMember(value, "data");
  const reported = projectionMember(kind === "session" ? data : projectionMember(data, "daemon"), "protocol");
  if (projectionOtherMajor(projectionMember(reported, "major"), DASHBOARD_PROTOCOL_MAJOR))
    return projectionRefusal("protocol-major");
  const schema =
    kind === "session"
      ? DashboardSessionPacketSchema
      : projectionMember(data, "unchanged") !== undefined
        ? DashboardOverviewUnchangedPacketSchema
        : DashboardOverviewFullPacketSchema;
  const parsed = schema.safeParse(value);
  return parsed.success ? { ok: true, value: parsed.data as DashboardPacketOf<K> } : projectionInvalid(parsed.error);
}

/** {@link decodeProjectionJson}, then {@link parseDashboardPacket}: one reply body to one packet. */
export function decodeDashboardPacket<K extends DashboardPacketKind = DashboardPacketKind>(
  bytes: Uint8Array,
  expected?: K,
): DashboardDecodeResult<DashboardPacketOf<K>> {
  const decoded = decodeProjectionJson(bytes);
  return decoded.ok ? parseDashboardPacket(decoded.value, expected) : decoded;
}
