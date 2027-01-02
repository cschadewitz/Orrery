/**
 * The daemon dashboard's read contract, v1 (#2004 and #2005, tracking #2002; experimental flag
 * `daemon-dashboard`; protocol 2.92 and 2.93).
 *
 * A daemon says what it is doing through `dashboard.*` methods that answer one packet each. The
 * page, a hub reading a member, and the tests all hold a reply to this one module: the packet
 * schemas, the section states, and the strict decoder a consumer puts in front of them. It is
 * bounded and allowlisted from the first field, because a reply is read on another device.
 *
 * | Method | Answers | Since |
 * | --- | --- | --- |
 * | `dashboard.session {}` | `session` | 2.92 |
 * | `dashboard.overview { since? }` | `overview` | 2.92 |
 * | `dashboard.runs { status?, cursor?, limit?, since?, daemon? }` | `runs` | 2.93; `daemon` 2.97 |
 * | `dashboard.run { runId, since?, daemon? }` | `run` | 2.93; `daemon` 2.97 |
 * | `dashboard.attention { cursor?, limit?, since?, daemon? }` | `attention` | 2.93; `daemon` 2.97 |
 * | `dashboard.agents { since?, daemon? }` | `agents` | 2.93; `daemon` 2.97 |
 * | `dashboard.watch {}` | no packet: `{ collections, intervalMs }`, then `dashboard.invalidated` notifications | 2.94 |
 * | `dashboard.fleet {}` | `fleet`: a hub's members, each with its freshness and last overview | 2.96 |
 * | `dashboard.files { runId, since?, daemon? }` | `files`: a run's files, never their bytes (dashboard-files.ts) | 2.197, only with `remote-files` on too |
 *
 * `daemon` names one of a hub's members (#2012): the hub makes that one read of that member, by
 * its fixed name, and answers it as its own packet with the member's freshness beside it
 * ({@link DashboardRelayedMemberSchema}). Nothing else is relayed.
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
 *   configuration, path or error text. A failure is a fixed word. The one packet that names what a
 *   run made is `files` (#2547), under `artifacts.read`: names, types and sizes, and no content.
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
 * - **A change is announced, never sent.** A caller that watches (`dashboard.watch`, #2007) is
 *   told which collection to reread ({@link DashboardInvalidatedParamsSchema}) and nothing of
 *   what it holds: no title, status, text or count. The rows still come only from the reads above.
 *
 * It imports nothing from Node, so the dashboard's web bundle includes it as it is. The canonical
 * fixtures are in `packages/protocol/fixtures/dashboard-v1/`.
 */
import { z } from "zod";
import { AGENT_HEALTH_STATES, AgentHealthStateSchema } from "./agents.js";
import { DASHBOARD_FILES_METHOD, DashboardFileListSchema } from "./dashboard-files.js";
import { HostResourceSnapshotSchema } from "./host-resources.js";
import {
  decodeProjectionJson,
  PROJECTION_ATTENTION_SOURCES,
  PROJECTION_INVALIDATION_INTERVAL_MS,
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
  projectionInvalidation,
  projectionMember,
  projectionOtherMajor,
  projectionOutOfBounds,
  projectionPacket,
  projectionRefusal,
  type ProjectionDecodeResult,
  type ProjectionRejectReason,
} from "./read-projections.js";
import { DISPLAY_STATUSES, DisplayStatusSchema, type DisplayStatus } from "./status.js";
import { ProtocolVersionSchema } from "./version.js";

/** The packet schema major this build reads and writes. A change of mandatory meaning bumps it. */
export const DASHBOARD_SCHEMA_MAJOR = 1;
/**
 * The packet schema minor this build writes. Additions raise it: 1 added the `runs`, `run`,
 * `attention` and `agents` packets (#2005); 2 added the `fleet` packet (#2012); 3 added `member`
 * to the four row packets, on a read a hub relays to a member (#2012, protocol 2.97); 4 added
 * `configuredMembers` to the `fleet` packet (#2331, protocol 2.187); 5 added the `files` packet, and
 * `files` to the session (#2547, protocol 2.197).
 */
export const DASHBOARD_SCHEMA_MINOR = 5;
/** The daemon protocol major a packet must report. */
export const DASHBOARD_PROTOCOL_MAJOR = 2;

export const DASHBOARD_SESSION_METHOD = "dashboard.session";
export const DASHBOARD_OVERVIEW_METHOD = "dashboard.overview";
export const DASHBOARD_RUNS_METHOD = "dashboard.runs";
export const DASHBOARD_RUN_METHOD = "dashboard.run";
export const DASHBOARD_ATTENTION_METHOD = "dashboard.attention";
export const DASHBOARD_AGENTS_METHOD = "dashboard.agents";
/** A hub's members (#2012, protocol 2.96). Answered only by a daemon that reads members. */
export const DASHBOARD_FLEET_METHOD = "dashboard.fleet";
/**
 * Every `dashboard.*` method that answers a packet, all of them reads. A daemon answers them only
 * with the flag on. {@link DASHBOARD_WATCH_METHOD} is not among them: it answers no packet and
 * exists only where the daemon can push.
 */
export const DASHBOARD_METHODS = [
  DASHBOARD_SESSION_METHOD,
  DASHBOARD_OVERVIEW_METHOD,
  DASHBOARD_RUNS_METHOD,
  DASHBOARD_RUN_METHOD,
  DASHBOARD_ATTENTION_METHOD,
  DASHBOARD_AGENTS_METHOD,
  DASHBOARD_FLEET_METHOD,
  DASHBOARD_FILES_METHOD,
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
    /** This daemon answers `dashboard.files` (2.197). Absent: it does not, so it is not asked. */
    files: z.literal(true).optional(),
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
// Rows (#2005, protocol 2.93): runs, one run, what waits on a person, agents.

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
  files: { files: "artifacts.read" },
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

/** The files of one run (#2547). A run that `dashboard.run` does not find is not found here either. */
export const DashboardFilesDataSchema = z.object({ files: dashboardSection(DashboardFileListSchema) });
export type DashboardFilesData = z.infer<typeof DashboardFilesDataSchema>;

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

// ----------------------------------------------------------------------------------------------
// The fleet (#2012, protocol 2.96): what a hub last read of each daemon it reads.

/** The most members one hub reads (`dashboard.members` in the configuration). */
export const DASHBOARD_FLEET_MAX_MEMBERS = 16;

/**
 * How a member stands, as the hub sees it now:
 *
 * | State | Means | `overview` | `lastHeardAt` |
 * | --- | --- | --- | --- |
 * | `current` | The hub's last read of it succeeded, recently. | its last overview | when |
 * | `stale` | It answered once, and has not since: unreachable, timed out, busy, or late. | the last overview it gave, kept | when it last answered |
 * | `never` | The hub has not read it since the hub started. "Not read yet", never zero work. | none | none |
 * | `refused` | Its credential was refused, has expired, is not enrolled, or now holds more than reads. The held overview is dropped at once. | none | none |
 * | `identity-changed` | The daemon behind the link is not the one enrolled (another workspace or principal). Nothing was sent to it and the held overview is dropped. | none | none |
 * | `unsupported` | It serves no dashboard: an earlier release, or the flag is off there. | none | none |
 * | `forbidden` | The caller may not see members through this hub: its credential's scope is restricted. | none | none |
 *
 * Only a `current` member's numbers count toward a total, and the daemon adds up no totals: a
 * consumer that shows one says how many members it covers.
 */
export const DASHBOARD_MEMBER_STATES = [
  "current",
  "stale",
  "never",
  "refused",
  "identity-changed",
  "unsupported",
  "forbidden",
] as const;
export const DashboardMemberStateSchema = z.enum(DASHBOARD_MEMBER_STATES);
export type DashboardMemberState = z.infer<typeof DashboardMemberStateSchema>;

/**
 * Why a member is not `current`, as a fixed word for a screen to translate, never the error
 * behind it, a host name, an address or a credential id:
 *
 * - `not-read-yet`: no read has finished since the hub started.
 * - `unreachable`: the link gave no connection, or the connection broke.
 * - `tunnel-refused`: ssh refused the pinned link (a changed host key, a failed sign-in).
 * - `timed-out`: the member did not answer within the hub's deadline.
 * - `busy`: the member asked the hub to read less often, or is answering no proofs for now.
 * - `late`: no read has finished for longer than the hub polls at its slowest.
 * - `invalid-answer`: the member answered something this contract does not read.
 * - `failed`: the read failed for another reason.
 * - `enrolling`: an enrollment of the member is under way on the hub.
 * - `not-enrolled`: the member is not enrolled for the dashboard, its route changed since, or the
 *   credential on file is not the enrolled one.
 * - `expired`: the enrolled credential has expired.
 * - `credential-refused`: the member refused the credential (revoked there, or expired there).
 * - `scope-changed`: the member now grants the credential more than reads.
 * - `workspace-changed`: the daemon behind the link serves another workspace.
 * - `principal-changed`: it answers for another principal than the enrolled one.
 * - `no-dashboard`: it does not serve the dashboard's reads.
 * - `protocol`: it speaks a protocol major this hub cannot read.
 * - `scope-restricted`: the caller's own scope is restricted, or for a member's files (#2547) it lacks
 *   `runs.read` or `artifacts.read` here (`forbidden`).
 */
export const DASHBOARD_MEMBER_REASONS = [
  "not-read-yet",
  "unreachable",
  "tunnel-refused",
  "timed-out",
  "busy",
  "late",
  "invalid-answer",
  "failed",
  "enrolling",
  "not-enrolled",
  "expired",
  "credential-refused",
  "scope-changed",
  "workspace-changed",
  "principal-changed",
  "no-dashboard",
  "protocol",
  "scope-restricted",
] as const;
export const DashboardMemberReasonSchema = z.enum(DASHBOARD_MEMBER_REASONS);
export type DashboardMemberReason = z.infer<typeof DashboardMemberReasonSchema>;

/** How the hub reaches a member: a pinned ssh tunnel, or the member's tailnet binding over ssh. */
export const DASHBOARD_MEMBER_LINKS = ["ssh", "tailnet"] as const;
export const DashboardMemberLinkSchema = z.enum(DASHBOARD_MEMBER_LINKS);
export type DashboardMemberLink = z.infer<typeof DashboardMemberLinkSchema>;

/**
 * A member's last overview, as the hub holds it and as the caller may see it: the member's own
 * `asOf`, and its data. The member's `context` is left out, since it names the member's workspace
 * and the hub's principal there, which are the link's business and not the caller's. A part the
 * caller lacks the grant for on the hub is `forbidden` here, whatever the member answered for it.
 * `revision` is the hub's, per caller, over exactly what this caller sees of the member (each
 * part and its state, as an overview's revision counts them): never the member's own, which
 * covers parts the caller may not read, so a change confined to such a part does not move it.
 */
export const DashboardMemberOverviewSchema = z.object({
  asOf: ProjectionInstantSchema,
  revision: ProjectionIdSchema,
  data: DashboardOverviewDataSchema,
});
export type DashboardMemberOverview = z.infer<typeof DashboardMemberOverviewSchema>;

/** Characters in a member's display name. */
const memberName = z.string().min(1).max(PROJECTION_NAME_LENGTH);

/** One member of a hub. Which fields it carries follows from `state` ({@link DASHBOARD_MEMBER_STATES}). */
export const DashboardFleetMemberSchema = z
  .object({
    /** The member's id in the hub's `remotes:`. */
    id: ProjectionIdSchema,
    /** The name the hub's operator gave the remote, when one was given. */
    name: memberName.optional(),
    link: DashboardMemberLinkSchema,
    state: DashboardMemberStateSchema,
    /** Why it is not `current`. Absent exactly when it is. */
    reason: DashboardMemberReasonSchema.optional(),
    /** When the member last answered this hub. Only on `current` and `stale`. */
    lastHeardAt: ProjectionInstantSchema.optional(),
    /** The release the member said it runs, when the hub learned it: on `unsupported` too. */
    release: z.string().min(1).max(100).optional(),
    /** Its last overview. Only on `current` and `stale`. */
    overview: DashboardMemberOverviewSchema.optional(),
  })
  .superRefine((member, ctx) => {
    const heard = member.state === "current" || member.state === "stale";
    if ((member.state === "current") !== (member.reason === undefined))
      ctx.addIssue({ code: "custom", path: ["reason"], message: "a member says why exactly when it is not current" });
    if (heard !== (member.overview !== undefined))
      ctx.addIssue({ code: "custom", path: ["overview"], message: "only a member that answered carries its overview" });
    if (heard !== (member.lastHeardAt !== undefined))
      ctx.addIssue({ code: "custom", path: ["lastHeardAt"], message: "only a member that answered says when" });
    if (member.state === "forbidden" && member.reason !== "scope-restricted")
      ctx.addIssue({
        code: "custom",
        path: ["reason"],
        message: "a forbidden member is forbidden by the caller's scope",
      });
  });
export type DashboardFleetMember = z.infer<typeof DashboardFleetMemberSchema>;

export const DashboardFleetDataSchema = z
  .object({
    /** One group per configured member, in the configuration's order. */
    members: z.array(DashboardFleetMemberSchema).max(DASHBOARD_FLEET_MAX_MEMBERS),
    /**
     * The ids the hub's saved configuration lists now, in its order, only while they are not the
     * ones in `members` (#2331, protocol 2.187): the hub reads the list when it starts, so a
     * restart is pending. Absent when they match, when the saved configuration cannot be read, and
     * for a caller whose scope is restricted.
     */
    configuredMembers: z.array(ProjectionIdSchema).max(DASHBOARD_FLEET_MAX_MEMBERS).optional(),
  })
  .refine((data) => new Set(data.members.map((member) => member.id)).size === data.members.length, {
    path: ["members"],
    message: "each member is listed once",
  })
  .refine(
    (data) =>
      data.configuredMembers === undefined ||
      data.configuredMembers.length !== data.members.length ||
      data.configuredMembers.some((id, i) => id !== data.members[i]!.id),
    { path: ["configuredMembers"], message: "the configured members are named only when they differ" },
  );
export type DashboardFleetData = z.infer<typeof DashboardFleetDataSchema>;

/**
 * The answer to `since` naming the current revision: nothing to reread. Every count, row and
 * discrete state in the held packet is current, a host metric's status included; its ages are
 * older by the time since its `asOf`.
 */
export const DashboardUnchangedDataSchema = z.object({ unchanged: z.literal(true) });
export type DashboardUnchangedData = z.infer<typeof DashboardUnchangedDataSchema>;

const packet = <K extends string, D extends z.ZodType>(kind: K, data: D) =>
  projectionPacket(DASHBOARD_SCHEMA_MAJOR, kind, DashboardContextSchema, data);

/**
 * How the member a relayed read named answered it (protocol 2.97, #2012). A row read that names
 * `daemon` on a hub is made of that member at once, never from a held copy, so there are three
 * states, not the fleet's seven:
 *
 * | State | Means | The packet's parts |
 * | --- | --- | --- |
 * | `current` | The member answered this read; `asOf` is its own. | as the member answered, each under its grant on the hub |
 * | `unavailable` | It did not: `reason` is the fleet's fixed word for why (`unreachable`, `credential-refused`, `no-dashboard`, ...). | every part `unavailable` |
 * | `forbidden` | The caller's scope on the hub is restricted, so it sees no member, or it asked for files without the grants for them (both `scope-restricted`). Nothing was asked of the member. | every part `forbidden` |
 */
export const DASHBOARD_RELAY_STATES = ["current", "unavailable", "forbidden"] as const;
export const DashboardRelayStateSchema = z.enum(DASHBOARD_RELAY_STATES);
export type DashboardRelayState = z.infer<typeof DashboardRelayStateSchema>;

/** The member beside a relayed packet. Absent on a packet about the daemon that answered it. */
export const DashboardRelayedMemberSchema = z
  .object({
    /** The member's id in the hub's `remotes:`, as the read named it. */
    id: ProjectionIdSchema,
    state: DashboardRelayStateSchema,
    /** Why it is not `current`. Absent exactly when it is. */
    reason: DashboardMemberReasonSchema.optional(),
    /** The member's own `asOf` for this read. Only on `current`. */
    asOf: ProjectionInstantSchema.optional(),
  })
  .superRefine((member, ctx) => {
    if ((member.state === "current") !== (member.reason === undefined))
      ctx.addIssue({ code: "custom", path: ["reason"], message: "a member says why exactly when it is not current" });
    if ((member.state === "current") !== (member.asOf !== undefined))
      ctx.addIssue({ code: "custom", path: ["asOf"], message: "only a member that answered says when" });
    if ((member.state === "forbidden") !== (member.reason === "scope-restricted"))
      ctx.addIssue({
        code: "custom",
        path: ["reason"],
        message: "a forbidden member is forbidden by the caller's scope, and only it",
      });
  });
export type DashboardRelayedMember = z.infer<typeof DashboardRelayedMemberSchema>;

/** A row packet, which a hub may answer for a member with `member` beside it. */
const rowPacket = <K extends string, D extends z.ZodType>(kind: K, data: D) =>
  packet(kind, data)
    .safeExtend({ member: DashboardRelayedMemberSchema.optional() })
    .superRefine((value, ctx) => {
      const member = value.member;
      if (!member || member.state === "current") return;
      const parts = (value as { data: unknown }).data as Record<string, { state?: unknown }>;
      if ("unchanged" in parts)
        return void ctx.addIssue({
          code: "custom",
          path: ["data"],
          message: "only a member that answered is unchanged",
        });
      const want = member.state === "forbidden" ? "forbidden" : "unavailable";
      for (const [name, part] of Object.entries(parts))
        if (part.state !== want)
          ctx.addIssue({
            code: "custom",
            path: ["data", name],
            message: `a member that is ${member.state} is ${want} throughout`,
          });
    });

export const DashboardSessionPacketSchema = packet("session", DashboardSessionDataSchema);
/** An overview that carries its data. */
export const DashboardOverviewFullPacketSchema = packet("overview", DashboardOverviewDataSchema);
/** An overview that says only that `since` is still current. */
export const DashboardOverviewUnchangedPacketSchema = packet("overview", DashboardUnchangedDataSchema);
export const DashboardRunsFullPacketSchema = rowPacket("runs", DashboardRunsDataSchema);
export const DashboardRunsUnchangedPacketSchema = rowPacket("runs", DashboardUnchangedDataSchema);
export const DashboardRunFullPacketSchema = rowPacket("run", DashboardRunDataSchema);
export const DashboardRunUnchangedPacketSchema = rowPacket("run", DashboardUnchangedDataSchema);
export const DashboardAttentionFullPacketSchema = rowPacket("attention", DashboardAttentionDataSchema);
export const DashboardAttentionUnchangedPacketSchema = rowPacket("attention", DashboardUnchangedDataSchema);
export const DashboardAgentsFullPacketSchema = rowPacket("agents", DashboardAgentsDataSchema);
export const DashboardAgentsUnchangedPacketSchema = rowPacket("agents", DashboardUnchangedDataSchema);
export const DashboardFilesFullPacketSchema = rowPacket("files", DashboardFilesDataSchema);
export const DashboardFilesUnchangedPacketSchema = rowPacket("files", DashboardUnchangedDataSchema);
/** A hub's members. It takes no `since`: every read carries the whole fleet, which is small. */
export const DashboardFleetPacketSchema = packet("fleet", DashboardFleetDataSchema);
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
export type DashboardFleetPacket = z.infer<typeof DashboardFleetPacketSchema>;
export type DashboardFilesFullPacket = z.infer<typeof DashboardFilesFullPacketSchema>;
export type DashboardFilesPacket = DashboardFilesFullPacket | z.infer<typeof DashboardFilesUnchangedPacketSchema>;

export const DASHBOARD_PACKET_KINDS = [
  "session",
  "overview",
  "runs",
  "run",
  "attention",
  "agents",
  "fleet",
  "files",
] as const;
export type DashboardPacketKind = (typeof DASHBOARD_PACKET_KINDS)[number];
export interface DashboardPacketByKind {
  session: DashboardSessionPacket;
  overview: DashboardOverviewPacket;
  runs: DashboardRunsPacket;
  run: DashboardRunPacket;
  attention: DashboardAttentionPacket;
  agents: DashboardAgentsPacket;
  fleet: DashboardFleetPacket;
  files: DashboardFilesPacket;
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
/**
 * On a hub, the member to make this read of (#2012, protocol 2.97): an id from the hub's
 * `dashboard.members`. The hub asks that member for this one method, by its fixed name, with
 * these params and nothing else, and answers with `member` beside the packet. A daemon that reads
 * no members, or a member it does not read, refuses it with `NOT_SUPPORTED`; so does a browser
 * session, which reaches no member. Absent: the read is about the daemon that answers it.
 */
const daemon = ProjectionIdSchema.optional();
const limit = z.number().int().min(1).max(PROJECTION_MAX_PAGE_SIZE).default(PROJECTION_PAGE_SIZE);

export const DashboardSessionParamsSchema = z.strictObject({});
export type DashboardSessionParams = z.infer<typeof DashboardSessionParamsSchema>;
export const DashboardOverviewParamsSchema = z.strictObject({
  since,
  /**
   * Protocol 2.200: the protocol a caller with a credential (a hub) reads the host part in, as
   * `operator.hostResources` takes it. The dashboard's own page needs none. A daemon without
   * the parameter refuses it: it goes only to one that lists this method in `hello.hostReadingMethods`.
   */
  protocol: ProtocolVersionSchema.optional(),
});
export type DashboardOverviewParams = z.infer<typeof DashboardOverviewParamsSchema>;
export const DashboardRunsParamsSchema = z.strictObject({
  /** Keep only these display statuses, applied by the daemon to the whole store. Absent: all of them. */
  status: z.array(DisplayStatusSchema).min(1).max(DISPLAY_STATUSES.length).optional(),
  /** The `nextCursor` of the page before, handed back as received. */
  cursor: ProjectionCursorSchema.optional(),
  limit,
  since,
  daemon,
});
export type DashboardRunsParams = z.infer<typeof DashboardRunsParamsSchema>;
export const DashboardRunParamsSchema = z.strictObject({ runId: ProjectionIdSchema, since, daemon });
export type DashboardRunParams = z.infer<typeof DashboardRunParamsSchema>;
export const DashboardAttentionParamsSchema = z.strictObject({
  cursor: ProjectionCursorSchema.optional(),
  limit,
  since,
  daemon,
});
export type DashboardAttentionParams = z.infer<typeof DashboardAttentionParamsSchema>;
export const DashboardAgentsParamsSchema = z.strictObject({ since, daemon });
export type DashboardAgentsParams = z.infer<typeof DashboardAgentsParamsSchema>;
export const DashboardFleetParamsSchema = z.strictObject({});
export type DashboardFleetParams = z.infer<typeof DashboardFleetParamsSchema>;
export const DashboardFilesParamsSchema = z.strictObject({ runId: ProjectionIdSchema, since, daemon });
export type DashboardFilesParams = z.infer<typeof DashboardFilesParamsSchema>;

// ----------------------------------------------------------------------------------------------
// Invalidations (#2007, protocol 2.94): what to reread, and nothing of it.

/**
 * `dashboard.watch {}`: start hearing `dashboard.invalidated` on this connection. Like
 * `subscribe` it exists only where the daemon can push, so over the WebSocket endpoint with a
 * bearer credential; over `/rpc` it is refused with `NOT_SUPPORTED`. A connection holds one
 * watch: calling again answers the same and starts no second one. Closing the connection ends it.
 */
export const DASHBOARD_WATCH_METHOD = "dashboard.watch";
/** The notification a watching caller receives. It names what to reread and carries no content. */
export const DASHBOARD_INVALIDATED = "dashboard.invalidated";

/**
 * What an invalidation can name. Each is reread with the method beside it:
 *
 * | Collection | Reread | Named when |
 * | --- | --- | --- |
 * | `overview` | `dashboard.overview` | a run, a step, an ask or an agent's health changed |
 * | `runs` | `dashboard.runs`, and `dashboard.run` for `runId` | a run or one of its steps changed |
 * | `attention` | `dashboard.attention`, and `dashboard.run` for `runId` | an ask opened, was answered or lapsed, or a run changed |
 * | `agents` | `dashboard.agents` | an agent's health changed, or a step began or ended |
 * | `fleet` | `dashboard.fleet`, and a read relayed to `daemon` | what the caller sees of a hub's member changed (#2012). A standalone daemon never names it. |
 * | `session` | `dashboard.session`, then everything | the caller's own grants changed, or the daemon dropped the watch |
 */
export const DASHBOARD_COLLECTIONS = ["overview", "runs", "attention", "agents", "fleet", "session"] as const;
export type DashboardCollection = (typeof DASHBOARD_COLLECTIONS)[number];
/** The collections an invalidation can narrow to one run. Every other is reread whole. */
export const DASHBOARD_RUN_COLLECTIONS = ["runs", "attention"] as const satisfies readonly DashboardCollection[];

/**
 * Why, as a fixed word for logs and tests. It is never shown, and it never says what changed:
 * - `changed`: something the collection reads changed.
 * - `grant-changed`: the caller's own permissions or scope changed. Always on `session`.
 * - `overflow`: more of what the caller may see changed than the daemon holds for one watcher,
 *   or its connection stopped reading. Always on `session`.
 */
export const DASHBOARD_INVALIDATION_REASONS = ["changed", "grant-changed", "overflow"] as const;
export type DashboardInvalidationReason = (typeof DASHBOARD_INVALIDATION_REASONS)[number];

/** A daemon sends at most one invalidation for one collection and one run in this long. */
export const DASHBOARD_INVALIDATION_INTERVAL_MS = PROJECTION_INVALIDATION_INTERVAL_MS;

/**
 * The params of `dashboard.invalidated`: reread `collection`, or one run of it. Names and ids
 * only. It carries no title, no status, no text, no count and no time, and no subscription id:
 * a connection holds one watch.
 *
 * - `runId` narrows `runs` or `attention` to one run. A consumer showing that run rereads
 *   `dashboard.run`; one showing the list rereads the list. The other collections take none.
 * - `seq` is that run's own event position, the `observedSeq` of the run's row, and comes only
 *   with a `runId`. A consumer holding the run at that position or later rereads nothing.
 * - `daemon` names the member a hub's invalidation is about (#2012). A standalone daemon never
 *   sends it. A hub sends `fleet` with `daemon` when what this caller sees of that member moved:
 *   its state, its reason, its release, or a part of its overview the caller holds the grant for
 *   (counted as the fleet revision counts it, without times). A change confined to a part the
 *   caller may not read, or to a caller whose scope is restricted, sends nothing. A consumer
 *   showing a read relayed to that member rereads it then too, and otherwise on its own
 *   schedule: the hub does not follow a member's own invalidations.
 *
 * **What it is sent for.** The daemon derives it from its run, step, ask and agent notifications,
 * each checked against the watcher's grants as they stand at that moment: an invalidation that
 * a run caused reaches only a caller whose own reads show that run, so it says nothing a reread
 * would not. Several changes to one collection and run within
 * {@link DASHBOARD_INVALIDATION_INTERVAL_MS} are one invalidation.
 *
 * **What it is not sent for.** Anything only the clock changes: a run whose lease lapsed, a
 * host metric that turned stale, an age. Those are the absence of an event, and a consumer that
 * shows them rereads on its own schedule (`since` makes that an `unchanged` answer).
 *
 * **`session` ends the watch.** After a `session` invalidation the daemon sends this watcher
 * nothing more: the caller rereads `dashboard.session` and every collection it shows, and
 * watches again. Nothing missed is replayed, here or after a dropped connection.
 */
export const DashboardInvalidatedParamsSchema = projectionInvalidation(
  DASHBOARD_COLLECTIONS,
  DASHBOARD_RUN_COLLECTIONS,
  DASHBOARD_INVALIDATION_REASONS,
)
  .safeExtend({ daemon: ProjectionIdSchema.optional() })
  .refine((params) => (params.reason === "changed") !== (params.collection === "session"), {
    path: ["reason"],
    message: "a session invalidation says why the watch ended, and no other does",
  });
export type DashboardInvalidatedParams = z.infer<typeof DashboardInvalidatedParamsSchema>;

export const DashboardWatchParamsSchema = z.strictObject({});
export type DashboardWatchParams = z.infer<typeof DashboardWatchParamsSchema>;
/** The answer to `dashboard.watch`: what this daemon announces, and how often at most. */
export const DashboardWatchResultSchema = z.object({
  /**
   * The collections this daemon names in an invalidation. One that is absent is never announced
   * (`fleet` on a standalone daemon), so a consumer showing it rereads on its own schedule.
   */
  collections: z.array(z.enum(DASHBOARD_COLLECTIONS)).max(DASHBOARD_COLLECTIONS.length),
  /** At most one invalidation for one collection and one run in this many milliseconds. */
  intervalMs: ProjectionCountSchema.min(1),
});
export type DashboardWatchResult = z.infer<typeof DashboardWatchResultSchema>;

/**
 * Where a browser session hears the same invalidations: `GET` this path on the dashboard's own
 * origin, with the session cookie, and read server-sent events (#2007). It is an HTTP route like
 * the session routes, not a protocol method, so `hello.methods` does not list it. Each event is
 *
 * ```
 * event: dashboard.invalidated
 * data: <one DashboardInvalidatedParams, as JSON on one line>
 * ```
 *
 * and a line that starts with `:` is a comment (the heartbeat), which carries nothing. A daemon
 * sends a session only the collections it can reread through the methods a browser may call:
 * today `session`, `overview`, `runs`, `attention` and `agents` (never `fleet`). The
 * stream never replays: a page that connects or reconnects rereads what it shows. It ends when
 * the session or its credential does, and after a `session` invalidation. The request carries
 * the dashboard's own header (`X-Orrery-Dashboard: 1`), so a page reads it with `fetch`, not
 * `EventSource`.
 */
export const DASHBOARD_EVENTS_PATH = "/dashboard/api/events";
/** The stream sends a comment at least this often, so a dropped connection is noticed. */
export const DASHBOARD_EVENTS_HEARTBEAT_MS = 15_000;
/** Event streams one browser session may hold open at once. One more is refused with `WATCH_LIMITED`. */
export const DASHBOARD_EVENT_STREAMS_PER_SESSION = 4;

/** Characters of one event a page reads. An event is about a hundred; a longer one is not read. */
export const DASHBOARD_EVENT_LENGTH = 4096;

/** What a page makes of what the event stream sent. */
export type DashboardStreamSignal =
  | { readonly kind: "invalidated"; readonly params: DashboardInvalidatedParams }
  /**
   * Something arrived that this build cannot read: an event of another name, params the contract
   * refuses, or an event past {@link DASHBOARD_EVENT_LENGTH}. The page rereads everything it shows.
   */
  | { readonly kind: "unreadable" };

/**
 * Reads the text of a `GET` {@link DASHBOARD_EVENTS_PATH} response as it arrives. `push` takes
 * the next piece, cut anywhere, and answers the events that are now whole, in order. A comment
 * (the heartbeat) answers nothing. Nothing an event holds is kept beyond the params the contract
 * names, and nothing is ever evaluated: `data` is JSON, read by {@link parseDashboardInvalidated}.
 */
export function dashboardEventDecoder(): { push(text: string): DashboardStreamSignal[] } {
  let buffer = "";
  /** The rest of an event that was too long is skipped up to its end. */
  let skipping = false;
  const read = (block: string): DashboardStreamSignal | undefined => {
    let name = "message";
    const data: string[] = [];
    for (const line of block.split("\n")) {
      if (!line || line.startsWith(":")) continue;
      const colon = line.indexOf(":");
      const field = colon < 0 ? line : line.slice(0, colon);
      const value = colon < 0 ? "" : line.slice(colon + 1).replace(/^ /, "");
      if (field === "event") name = value;
      else if (field === "data") data.push(value);
    }
    // Only comments: a heartbeat.
    if (name === "message" && !data.length) return undefined;
    if (name !== DASHBOARD_INVALIDATED) return { kind: "unreadable" };
    let value: unknown;
    try {
      value = JSON.parse(data.join("\n"));
    } catch {
      return { kind: "unreadable" };
    }
    const parsed = parseDashboardInvalidated(value);
    return parsed.ok ? { kind: "invalidated", params: parsed.value } : { kind: "unreadable" };
  };
  return {
    push(text) {
      const out: DashboardStreamSignal[] = [];
      buffer += text.replaceAll("\r\n", "\n").replaceAll("\r", "\n");
      for (;;) {
        const end = buffer.indexOf("\n\n");
        if (end < 0) break;
        const block = buffer.slice(0, end);
        buffer = buffer.slice(end + 2);
        if (skipping) {
          skipping = false;
          continue;
        }
        const signal = block.length > DASHBOARD_EVENT_LENGTH ? ({ kind: "unreadable" } as const) : read(block);
        if (signal) out.push(signal);
      }
      if (buffer.length > DASHBOARD_EVENT_LENGTH) {
        // Too long to be an event of this contract: say so once and drop it as it arrives.
        if (!skipping) out.push({ kind: "unreadable" });
        skipping = true;
        buffer = buffer.slice(-1);
      }
      return out;
    },
  };
}

/** The code of the refusal to start one more watch (`DASHBOARD_ERROR_CODES` in errors.ts). */
export const DASHBOARD_WATCH_LIMITED = "WATCH_LIMITED";
/**
 * The `details` of a `WATCH_LIMITED` refusal: which limit is full. `session`: the event streams
 * of this browser session ({@link DASHBOARD_EVENT_STREAMS_PER_SESSION}). `credential`: the
 * watches made from this credential. `daemon`: every watch on this daemon. It is retryable: the
 * same call succeeds once a watch that counts against that limit has ended. Nothing was started.
 */
export const DashboardWatchLimitDetailsSchema = z.object({
  retryable: z.literal(true),
  limit: z.enum(["session", "credential", "daemon"]),
});
export type DashboardWatchLimitDetails = z.infer<typeof DashboardWatchLimitDetailsSchema>;

/**
 * Validate the `params` of a `dashboard.invalidated` notification. The value returned holds only
 * the members this contract names. A refusal is not a reason to ignore the notification: a
 * consumer that cannot read one rereads everything it holds.
 */
export function parseDashboardInvalidated(value: unknown): DashboardDecodeResult<DashboardInvalidatedParams> {
  const bounds = projectionOutOfBounds(value);
  if (bounds) return projectionRefusal(bounds);
  const parsed = DashboardInvalidatedParamsSchema.safeParse(value);
  return parsed.success ? { ok: true, value: parsed.data } : projectionInvalid(parsed.error);
}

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
  fleet: { full: DashboardFleetPacketSchema },
  files: { full: DashboardFilesFullPacketSchema, unchanged: DashboardFilesUnchangedPacketSchema },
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
