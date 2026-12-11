/**
 * The daemon dashboard's read contract, v1 (#2004 and #2005, tracking #2002; incubating flag
 * `daemon-dashboard`; protocol 2.150 and 2.151).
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
 * | `dashboard.runs { status?, cursor?, limit?, since? }` | `runs` | 2.151 |
 * | `dashboard.run { runId, since? }` | `run` | 2.151 |
 * | `dashboard.attention { cursor?, limit?, since? }` | `attention` | 2.151 |
 * | `dashboard.agents { since? }` | `agents` | 2.151 |
 *
 * The run and attention rows are the shapes in read-projections.ts, which this contract shares
 * with the mobile one: the dashboard adds fields beside them and redefines none.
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
 * - **Rows are status and structure.** A run row says which workflow, which status, when, on
 *   which agent and host, under which parent or for which delegating daemon; a step row says
 *   which node, which attempt and when. A row never holds a gate's question or options, a tool
 *   call, a path or an error's message: a failure is a code ({@link ProjectionFailureSchema}).
 * - **A page is not one snapshot either.** A page of rows, the `waiting` count beside it and the
 *   parts of one packet are separate reads. A run that changes while a page is read is listed as
 *   one of the reads saw it; a run that left the page's status filter in that time is left out.
 *   `waiting` is the daemon's count and is never the length of `items`.
 * - **A row packet's revision holds no clock either.** It covers the rows and each part's state.
 *   A status that changes because time passed (a run whose lease lapsed turns `stale`, a live
 *   ask whose turn is gone turns `expired`) is a row field, so it moves the revision with no new
 *   event; nothing else about the clock is in it.
 * - **Reads are limited per caller.** {@link DASHBOARD_READS_PER_MINUTE} reads a minute for each
 *   credential or browser session, over every `dashboard.*` method together. Past it the answer
 *   is the `RATE_LIMITED` refusal ({@link DashboardRateLimitDetailsSchema}); other callers are
 *   not affected.
 *
 * It imports nothing from Node, so the dashboard's web bundle includes it as it is. The canonical
 * fixtures are in `packages/protocol/fixtures/dashboard-v1/`.
 */
import { z } from "zod";
import { AGENT_HEALTH_STATES, AgentHealthStateSchema } from "./agents.js";
import { HostResourceSnapshotSchema } from "./host-resources.js";
import {
  decodeProjectionJson,
  PROJECTION_ATTENTION_SOURCES,
  PROJECTION_MAX_PAGE_SIZE,
  PROJECTION_NAME_LENGTH,
  ProjectionCompletenessSchema,
  PROJECTION_PAGE_SIZE,
  ProjectionAttentionItemSchema,
  ProjectionAttentionPageSchema,
  ProjectionCountSchema,
  ProjectionCursorSchema,
  ProjectionFailureSchema,
  ProjectionGenericAttentionItemSchema,
  ProjectionIdSchema,
  ProjectionInstantSchema,
  ProjectionLimitsSchema,
  ProjectionNameSchema,
  ProjectionRunSchema,
  ProjectionRunsPageSchema,
  ProjectionRunStepSchema,
  projectionInvalid,
  projectionMember,
  projectionOtherMajor,
  projectionOutOfBounds,
  projectionPacket,
  projectionRefusal,
  type ProjectionDecodeResult,
  type ProjectionRejectReason,
} from "./read-projections.js";
import { DISPLAY_STATUSES, DisplayStatusSchema, type DisplayStatus } from "./status.js";

/** The packet schema major this build reads and writes. A change of mandatory meaning bumps it. */
export const DASHBOARD_SCHEMA_MAJOR = 1;
/**
 * The packet schema minor this build writes. Additions raise it: 1 added the `runs`, `run`,
 * `attention` and `agents` packets (#2005).
 */
export const DASHBOARD_SCHEMA_MINOR = 1;
/** The daemon protocol major a packet must report. */
export const DASHBOARD_PROTOCOL_MAJOR = 2;

export const DASHBOARD_SESSION_METHOD = "dashboard.session";
export const DASHBOARD_OVERVIEW_METHOD = "dashboard.overview";
export const DASHBOARD_RUNS_METHOD = "dashboard.runs";
export const DASHBOARD_RUN_METHOD = "dashboard.run";
export const DASHBOARD_ATTENTION_METHOD = "dashboard.attention";
export const DASHBOARD_AGENTS_METHOD = "dashboard.agents";
/** Every `dashboard.*` method, all of them reads. A daemon answers them only with the flag on. */
export const DASHBOARD_METHODS = [
  DASHBOARD_SESSION_METHOD,
  DASHBOARD_OVERVIEW_METHOD,
  DASHBOARD_RUNS_METHOD,
  DASHBOARD_RUN_METHOD,
  DASHBOARD_ATTENTION_METHOD,
  DASHBOARD_AGENTS_METHOD,
] as const;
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

// ----------------------------------------------------------------------------------------------
// Rows (#2005, protocol 2.151): runs, one run, what waits on a person, agents.

/**
 * The parts of each row packet, and the grant each needs, by the daemon's permission names.
 * `null` is any signed-in principal. A part the caller lacks answers `forbidden` and the read
 * behind it is not made; the other parts of the packet answer as they stand.
 */
export const DASHBOARD_PART_GRANTS = {
  runs: { runs: "runs.read" },
  run: { run: "runs.read", attention: "runs.read" },
  attention: { attention: "runs.read" },
  agents: { agents: "agents.read", sessions: null, liveSessions: "runs.read" },
} as const;

/**
 * An agent, and the host it is spawned on. `hostId` is present only when one of the caller's own
 * reads names it: `agents.list` for a run or a step (so it needs `agents.read`), the ask itself
 * for an attention item. Absent says the caller was not told, not that there is no host.
 */
export const DashboardAgentRefSchema = z.object({
  agentId: ProjectionIdSchema,
  hostId: ProjectionIdSchema.optional(),
});
export type DashboardAgentRef = z.infer<typeof DashboardAgentRefSchema>;

/** How much of a bounded list a part holds: all of it, or what fitted the row and byte limits. */
const listCompleteness = ProjectionCompletenessSchema.exclude(["omitted"]);

/** One step attempt: the shared step row, and beside it which attempt, on which agent, and when. */
export const DashboardRunStepSchema = ProjectionRunStepSchema.extend({
  /** The node's type in the workflow (`agent`, `gate`, `loop`, ...). `other` for a word this daemon cannot send. */
  nodeType: ProjectionNameSchema,
  /** 1 for the first attempt at the node. A retry is a row of its own with the same `nodeId`. */
  attempt: ProjectionCountSchema.min(1),
  /** The loop iteration the attempt belongs to, inside a loop. */
  iteration: ProjectionCountSchema.optional(),
  /** The agent whose session the step opened. Absent for a step no agent works. */
  agent: DashboardAgentRefSchema.optional(),
  scheduledAt: ProjectionInstantSchema,
  startedAt: ProjectionInstantSchema.optional(),
  finishedAt: ProjectionInstantSchema.optional(),
  /** What a parked step waits on, as the engine names it (`human-input`, `dependencies`, `agent-slot`, ...). */
  waitingOn: ProjectionNameSchema.optional(),
  failure: ProjectionFailureSchema.optional(),
});
export type DashboardRunStep = z.infer<typeof DashboardRunStepSchema>;

/**
 * One run: the shared run row, and beside it when it began, where it is now, and where it came
 * from.
 *
 * In a list (`dashboard.runs`) a row's `steps` are `omitted` and `currentStep` names the agent of
 * the run's latest session and what the run waits on, without the step: the list read does not
 * carry which step that is. `dashboard.run` lists the steps and names the step in `currentStep`.
 * `artifacts` are `omitted` in both: this contract reads no artifact.
 */
export const DashboardRunSchema = ProjectionRunSchema.safeExtend({
  steps: z.array(DashboardRunStepSchema).max(PROJECTION_MAX_PAGE_SIZE),
  createdAt: ProjectionInstantSchema,
  startedAt: ProjectionInstantSchema.optional(),
  finishedAt: ProjectionInstantSchema.optional(),
  /** Where the run is now. Absent for a finished run, and when nothing about it is known. */
  currentStep: z
    .object({
      stepRunId: ProjectionIdSchema.optional(),
      nodeId: ProjectionIdSchema.optional(),
      agent: DashboardAgentRefSchema.optional(),
      /** What the run is parked on, as the engine names it. Absent while it is not parked. */
      waitingOn: ProjectionNameSchema.optional(),
      waitingSince: ProjectionInstantSchema.optional(),
    })
    .optional(),
  /** The run that spawned this one, on this daemon. */
  parentRunId: ProjectionIdSchema.optional(),
  /**
   * A delegated run: the daemon that started it here, by its workspace, and the run and step it
   * was started for over there. Those ids are another daemon's; none of them is a row here.
   */
  delegatedBy: z
    .object({
      workspaceId: ProjectionIdSchema,
      runId: ProjectionIdSchema,
      stepRunId: ProjectionIdSchema.optional(),
    })
    .optional(),
  failure: ProjectionFailureSchema.optional(),
});
export type DashboardRun = z.infer<typeof DashboardRunSchema>;

/**
 * One page of runs, in the order of the caller's own `runs.list`: newest created first, child
 * runs included, dry runs left out. Each row's `updatedAt` is its last activity. `truncated`
 * says more rows follow, whether the page stopped at `limit` or at the byte limit; `nextCursor`
 * continues it. A cursor belongs to one daemon boot, one caller and one `status` filter: any
 * other answers `restartRequired` with no row.
 */
export const DashboardRunsPageSchema = ProjectionRunsPageSchema.extend({
  items: z.array(DashboardRunSchema).max(PROJECTION_MAX_PAGE_SIZE),
});
export type DashboardRunsPage = z.infer<typeof DashboardRunsPageSchema>;

export const DashboardRunsDataSchema = z.object({ runs: dashboardSection(DashboardRunsPageSchema) });
export type DashboardRunsData = z.infer<typeof DashboardRunsDataSchema>;

/**
 * One thing that waits on a person: the shared item, and beside it the node and the agent it
 * blocks. `source` is `gate` for a workflow gate or an agent's question, `permission` for a tool
 * call held for approval, `failure` for a failed run. `summary` is the public title of the run it
 * is in; `evidence` is always `omitted`. The dashboard answers nothing: the item says what waits
 * and where, and a person answers it in the Orrery app.
 */
export const DashboardAttentionItemSchema = ProjectionAttentionItemSchema.safeExtend({
  nodeId: ProjectionIdSchema.optional(),
  /** The agent whose turn the ask holds open. Absent for a workflow gate and for a failure. */
  agent: DashboardAgentRefSchema.optional(),
  /** A `failure` item's code, when the run's log records an error. */
  failure: ProjectionFailureSchema.optional(),
});
export type DashboardAttentionItem = z.infer<typeof DashboardAttentionItemSchema>;

/** A row of the attention list: an item of a source this build knows, or the generic row. */
export const DashboardAttentionRowSchema = z.union([
  DashboardAttentionItemSchema,
  ProjectionGenericAttentionItemSchema,
]);
export type DashboardAttentionRow = z.infer<typeof DashboardAttentionRowSchema>;

/** Whether a decoded row came from a source this build knows, so it holds the full item. */
export function isDashboardAttentionItem(row: DashboardAttentionRow): row is DashboardAttentionItem {
  return (PROJECTION_ATTENTION_SOURCES as readonly string[]).includes(row.source);
}

/**
 * One page of what waits on a person: open gates and permission asks, longest waiting first,
 * then failed runs, newest first. `waiting` is the daemon's one count of the open asks, the
 * number `dashboard.overview` carries; failures are not in it. Cursors are as for runs.
 */
export const DashboardAttentionPageSchema = ProjectionAttentionPageSchema.extend({
  items: z.array(DashboardAttentionRowSchema).max(PROJECTION_MAX_PAGE_SIZE),
  /** The page no longer continues the one before it: drop the cursors and read page one. */
  restartRequired: z.boolean(),
});
export type DashboardAttentionPage = z.infer<typeof DashboardAttentionPageSchema>;

export const DashboardAttentionDataSchema = z.object({
  attention: dashboardSection(DashboardAttentionPageSchema),
});
export type DashboardAttentionData = z.infer<typeof DashboardAttentionDataSchema>;

/** A bounded list of attention rows that is not paged: what one run waits on. */
export const DashboardAttentionListSchema = z.object({
  items: z.array(DashboardAttentionRowSchema).max(PROJECTION_MAX_PAGE_SIZE),
  completeness: listCompleteness,
});
export type DashboardAttentionList = z.infer<typeof DashboardAttentionListSchema>;

/**
 * One run with its steps, and what it waits on. A run with more step attempts than fit holds the
 * latest ones and says `truncated` in `detailCompleteness.steps`. `attention` lists the open asks
 * of this run and of the runs under it, each naming its own `runId`.
 *
 * A run the caller may not see, a run that does not exist and a dry run all answer the same
 * `RUN_NOT_FOUND`, never a packet.
 */
export const DashboardRunDataSchema = z.object({
  run: dashboardSection(DashboardRunSchema),
  attention: dashboardSection(DashboardAttentionListSchema),
});
export type DashboardRunData = z.infer<typeof DashboardRunDataSchema>;

/** One configured agent: what it is, where it runs, how its last handshake went. */
export const DashboardAgentSchema = z.object({
  agentId: ProjectionIdSchema,
  /** The display name its configuration gives it, when it gives one. */
  name: z.string().min(1).max(PROJECTION_NAME_LENGTH).optional(),
  /** What kind of agent it is (`claude`, `codex`, `orrery-daemon`, `custom`, ...). An unknown word reads as `custom`. */
  kind: ProjectionNameSchema,
  hostId: ProjectionIdSchema,
  /** The roles it fills, in configuration order. */
  roles: z.array(ProjectionIdSchema).max(PROJECTION_MAX_PAGE_SIZE),
  rolesCompleteness: listCompleteness,
  health: AgentHealthStateSchema,
  /** The last handshake attempt, successful or not. Absent while `unknown`. */
  lastHandshakeAt: ProjectionInstantSchema.optional(),
  /** Why the last handshake failed, while the agent is `down`. */
  failure: ProjectionFailureSchema.optional(),
  /** Sessions open on this agent, and its own cap when one is configured. */
  sessions: z.object({ inUse: ProjectionCountSchema, cap: ProjectionCountSchema.min(1).optional() }).optional(),
});
export type DashboardAgent = z.infer<typeof DashboardAgentSchema>;

/**
 * A step in progress that opened an agent session: which agent serves which run and step. Read
 * from the logs of the caller's own running and waiting runs, so it lists what those logs say is
 * in progress, for the runs the caller can see, and is not a census of agent processes.
 */
export const DashboardLiveSessionSchema = z.object({
  agent: DashboardAgentRefSchema,
  runId: ProjectionIdSchema,
  stepRunId: ProjectionIdSchema,
  nodeId: ProjectionIdSchema,
  /** The step's status: `running`, or `waiting` while its turn is held for a person. */
  status: DisplayStatusSchema,
  /** When the step began. */
  since: ProjectionInstantSchema,
});
export type DashboardLiveSession = z.infer<typeof DashboardLiveSessionSchema>;

/**
 * The agents surface. `agents` is the caller's own `agents.list`: the same health and, per agent,
 * the same session use. `sessions` is the daemon-wide slot summary `hello` tells every caller,
 * the part `dashboard.overview` carries under the same name. The three parts are separate reads.
 */
export const DashboardAgentsDataSchema = z.object({
  agents: dashboardSection(
    z.object({
      items: z.array(DashboardAgentSchema).max(PROJECTION_MAX_PAGE_SIZE),
      completeness: listCompleteness,
    }),
  ),
  sessions: dashboardSection(DashboardSessionSlotsSchema),
  liveSessions: dashboardSection(
    z.object({
      items: z.array(DashboardLiveSessionSchema).max(PROJECTION_MAX_PAGE_SIZE),
      completeness: listCompleteness,
    }),
  ),
});
export type DashboardAgentsData = z.infer<typeof DashboardAgentsDataSchema>;

/**
 * The answer to `since` naming the current revision: nothing to reread. Every count, row and
 * discrete state in the held packet is current, a host metric's status included; its ages are
 * older by the time since its `asOf`.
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
export const DashboardRunsFullPacketSchema = packet("runs", DashboardRunsDataSchema);
export const DashboardRunsUnchangedPacketSchema = packet("runs", DashboardUnchangedDataSchema);
export const DashboardRunFullPacketSchema = packet("run", DashboardRunDataSchema);
export const DashboardRunUnchangedPacketSchema = packet("run", DashboardUnchangedDataSchema);
export const DashboardAttentionFullPacketSchema = packet("attention", DashboardAttentionDataSchema);
export const DashboardAttentionUnchangedPacketSchema = packet("attention", DashboardUnchangedDataSchema);
export const DashboardAgentsFullPacketSchema = packet("agents", DashboardAgentsDataSchema);
export const DashboardAgentsUnchangedPacketSchema = packet("agents", DashboardUnchangedDataSchema);
export type DashboardSessionPacket = z.infer<typeof DashboardSessionPacketSchema>;
export type DashboardOverviewFullPacket = z.infer<typeof DashboardOverviewFullPacketSchema>;
export type DashboardOverviewUnchangedPacket = z.infer<typeof DashboardOverviewUnchangedPacketSchema>;
export type DashboardOverviewPacket = DashboardOverviewFullPacket | DashboardOverviewUnchangedPacket;
export type DashboardRunsFullPacket = z.infer<typeof DashboardRunsFullPacketSchema>;
export type DashboardRunsPacket = DashboardRunsFullPacket | z.infer<typeof DashboardRunsUnchangedPacketSchema>;
export type DashboardRunFullPacket = z.infer<typeof DashboardRunFullPacketSchema>;
export type DashboardRunPacket = DashboardRunFullPacket | z.infer<typeof DashboardRunUnchangedPacketSchema>;
export type DashboardAttentionFullPacket = z.infer<typeof DashboardAttentionFullPacketSchema>;
export type DashboardAttentionPacket =
  DashboardAttentionFullPacket | z.infer<typeof DashboardAttentionUnchangedPacketSchema>;
export type DashboardAgentsFullPacket = z.infer<typeof DashboardAgentsFullPacketSchema>;
export type DashboardAgentsPacket = DashboardAgentsFullPacket | z.infer<typeof DashboardAgentsUnchangedPacketSchema>;

export const DASHBOARD_PACKET_KINDS = ["session", "overview", "runs", "run", "attention", "agents"] as const;
export type DashboardPacketKind = (typeof DASHBOARD_PACKET_KINDS)[number];
export interface DashboardPacketByKind {
  session: DashboardSessionPacket;
  overview: DashboardOverviewPacket;
  runs: DashboardRunsPacket;
  run: DashboardRunPacket;
  attention: DashboardAttentionPacket;
  agents: DashboardAgentsPacket;
}
export type DashboardPacketOf<K extends DashboardPacketKind> = DashboardPacketByKind[K];
export type DashboardPacket = DashboardPacketOf<DashboardPacketKind>;

/** Whether a packet says only that nothing changed since the revision the caller named. */
export function isDashboardUnchanged<P extends { data: object }>(
  packet: P,
): packet is Extract<P, { data: DashboardUnchangedData }> {
  return "unchanged" in packet.data;
}

/**
 * The `revision` of the packet the caller holds for the same method and the same other
 * parameters. Equal to the current one: `{ unchanged: true }`, which says every count, every row
 * and every discrete state in that packet still holds, a host metric's `status` included. Only
 * ages have moved, by the time between the two packets' `asOf`.
 */
const since = ProjectionIdSchema.optional();
const limit = z.number().int().min(1).max(PROJECTION_MAX_PAGE_SIZE).default(PROJECTION_PAGE_SIZE);

export const DashboardSessionParamsSchema = z.strictObject({});
export type DashboardSessionParams = z.infer<typeof DashboardSessionParamsSchema>;
export const DashboardOverviewParamsSchema = z.strictObject({ since });
export type DashboardOverviewParams = z.infer<typeof DashboardOverviewParamsSchema>;
export const DashboardRunsParamsSchema = z.strictObject({
  /** Keep only these display statuses, applied by the daemon to the whole store. Absent: all of them. */
  status: z.array(DisplayStatusSchema).min(1).max(DISPLAY_STATUSES.length).optional(),
  /** The `nextCursor` of the page before, handed back as received. */
  cursor: ProjectionCursorSchema.optional(),
  limit,
  since,
});
export type DashboardRunsParams = z.infer<typeof DashboardRunsParamsSchema>;
export const DashboardRunParamsSchema = z.strictObject({ runId: ProjectionIdSchema, since });
export type DashboardRunParams = z.infer<typeof DashboardRunParamsSchema>;
export const DashboardAttentionParamsSchema = z.strictObject({
  cursor: ProjectionCursorSchema.optional(),
  limit,
  since,
});
export type DashboardAttentionParams = z.infer<typeof DashboardAttentionParamsSchema>;
export const DashboardAgentsParamsSchema = z.strictObject({ since });
export type DashboardAgentsParams = z.infer<typeof DashboardAgentsParamsSchema>;

/** Reads of `dashboard.*` one credential or browser session may make in {@link DASHBOARD_RATE_WINDOW_MS}. */
export const DASHBOARD_READS_PER_MINUTE = 120;
export const DASHBOARD_RATE_WINDOW_MS = 60_000;
/** The code of the refusal past that limit (`DASHBOARD_ERROR_CODES` in errors.ts). */
export const DASHBOARD_RATE_LIMITED = "RATE_LIMITED";
/**
 * The `details` of a `RATE_LIMITED` refusal. It is retryable: the same call succeeds once
 * `retryAfterMs` has passed, and nothing was read or changed by the refused one.
 */
export const DashboardRateLimitDetailsSchema = z.object({
  retryable: z.literal(true),
  retryAfterMs: ProjectionCountSchema,
  limit: z.literal(DASHBOARD_READS_PER_MINUTE),
  windowMs: z.literal(DASHBOARD_RATE_WINDOW_MS),
});
export type DashboardRateLimitDetails = z.infer<typeof DashboardRateLimitDetailsSchema>;

/** Why a body or a packet was refused: the shared reasons (read-projections.ts). */
export type DashboardRejectReason = ProjectionRejectReason;
export type DashboardDecodeResult<T> = ProjectionDecodeResult<T>;

/** Each kind's packet that carries its data, and the one that says only `unchanged`. */
const PACKET_SCHEMAS: Readonly<Record<DashboardPacketKind, { full: z.ZodType; unchanged?: z.ZodType }>> = {
  session: { full: DashboardSessionPacketSchema },
  overview: { full: DashboardOverviewFullPacketSchema, unchanged: DashboardOverviewUnchangedPacketSchema },
  runs: { full: DashboardRunsFullPacketSchema, unchanged: DashboardRunsUnchangedPacketSchema },
  run: { full: DashboardRunFullPacketSchema, unchanged: DashboardRunUnchangedPacketSchema },
  attention: { full: DashboardAttentionFullPacketSchema, unchanged: DashboardAttentionUnchangedPacketSchema },
  agents: { full: DashboardAgentsFullPacketSchema, unchanged: DashboardAgentsUnchangedPacketSchema },
};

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
  // The session and the overview say which protocol the daemon speaks; a row packet does not.
  const reported =
    kind === "session"
      ? projectionMember(data, "protocol")
      : kind === "overview"
        ? projectionMember(projectionMember(data, "daemon"), "protocol")
        : undefined;
  if (projectionOtherMajor(projectionMember(reported, "major"), DASHBOARD_PROTOCOL_MAJOR))
    return projectionRefusal("protocol-major");
  const schemas = PACKET_SCHEMAS[kind as DashboardPacketKind];
  const schema =
    schemas.unchanged !== undefined && projectionMember(data, "unchanged") !== undefined
      ? schemas.unchanged
      : schemas.full;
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
