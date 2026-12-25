/**
 * Agent-designed UI: the two closed catalogs of view spec v1 (#1965, protocol 2.140; incubating
 * flag `agent-ui`, ADR 0016). Spec minor 1.1 (#1976, protocol 2.145) added four sources and three
 * kinds, each marked `since: 1`: a spec uses one only when it says `spec.minor` 1 or later.
 *
 * A view is a tree of components bound by name to data. Both come from here and from nowhere
 * else:
 *
 * - `UI_COMPONENTS`: the component kinds. Each has a strict props schema, says whether it takes
 *   children and which data shape it draws, and has exactly one implementation per host (the
 *   app's registry is held equal to this one by a test).
 * - `UI_DATA_SOURCES`: the typed, read-only data sources. Each names the daemon method it
 *   reads and the permission that method needs, a strict params schema of enumerated values,
 *   typed ids and fixed windows, the shapes it answers with a type for every field, and the
 *   notifications that make an answer stale. Each has exactly one resolver in the daemon.
 *
 * Pluggable means: a new kind or source is one entry here, one implementation per host, one
 * fixture and one line in `UI_SPEC_MINORS`. It is additive, so it is a spec minor.
 *
 * What is deliberately absent: inputs, forms, buttons, links, images, icons, HTML or markdown,
 * dialogs, menus, tabs, a free colour or tone, a styled heading, a chart with chosen axes; and
 * any source over event text, agent output, artifact bodies, configuration, secrets, memory or
 * host telemetry. No field is one the runtime does not have (no percentage, ETA or cost).
 *
 * Node-free: the renderer bundles this module.
 */
import { z } from "zod";
// The node-free subpath, not the package root: the renderer bundles this package. See runs.ts.
import { DependencyStatusSchema, RunOutcomeSchema, WorkItemStatusSchema } from "@orrery/core/schemas";
import { AGENTS_LIST_METHOD, AgentViewSchema, SessionSlotsViewSchema } from "./agents.js";
import { CLAIMS_LIST_METHOD, ClaimViewSchema } from "./claims.js";
import { INPUTS_LIST_METHOD, InputKindSchema, OpenInputViewSchema } from "./inputs.js";
import {
  DEPENDENCIES_LIST_METHOD,
  DependencyViewSchema,
  ITEMS_LIST_METHOD,
  ITEM_CLASSIFICATIONS,
  ItemClassificationSchema,
  PLANS_LIST_METHOD,
  PlanItemViewSchema,
  PlanViewSchema,
  SCHEDULE_GET_METHOD,
  ScheduleViewSchema,
} from "./plan.js";
import { RUNS_GET_METHOD, RUNS_LIST_METHOD, RunSummaryViewSchema, StepViewSchema } from "./runs.js";
import { DISPLAY_STATUSES, DisplayStatusSchema, type DisplayStatus } from "./status.js";
import {
  AGENT_CHANGED,
  INPUT_ANSWERED,
  INPUT_INVALIDATED,
  INPUT_OPENED,
  PLAN_CHANGED,
  RUN_CHANGED,
  STEP_CHANGED,
  WORKFLOWS_CHANGED,
} from "./subscriptions.js";
import {
  WORKFLOWS_GET_METHOD,
  WORKFLOWS_LIST_METHOD,
  WorkflowEdgeViewSchema,
  WorkflowSummaryViewSchema,
  type WorkflowNodeView,
} from "./workflows.js";
import {
  UI_LIMITS,
  UiFieldNameSchema,
  UiIdSchema,
  UiRefIdSchema,
  UiTimeFieldSchema,
  UiTimeWindowSchema,
  UiWindowSchema,
  uiText,
} from "./agent-ui-limits.js";

/** What each spec minor added, oldest first. A reader knows the entries up to its own minor. */
export const UI_SPEC_MINORS: readonly { minor: number; added: string }[] = [
  { minor: 0, added: "The ten component kinds and twelve data sources of v1." },
  {
    minor: 1,
    added:
      "Sources runs.countByTime, plan.dependencies, workflow.nodes and workflow.edges; kinds timeline, workflow-graph and dependency-graph.",
  },
];

// ---------------------------------------------------------------- field types

/**
 * What a field of a data source is. The type, never the spec, decides how a value is drawn:
 * machine text is mono, a name is sans, a status is a glyph and a word.
 *
 * - `id`: a typed id the daemon returned, with the object's name when it has one.
 * - `status`: one of the eight run statuses.
 * - `health`: an agent's health state.
 * - `schedule`: a plan item's schedule class.
 * - `time`: an instant (ISO 8601). `duration`: milliseconds. `count`: a whole number.
 * - `machine`: an id-like word the engine wrote (a workflow id, an error code, a host).
 * - `text`: a name or sentence the engine recorded, cut to a bound, drawn as inert text.
 */
export const UI_FIELD_TYPES = [
  "id",
  "status",
  "health",
  "schedule",
  "time",
  "duration",
  "count",
  "machine",
  "text",
] as const;
export const UiFieldTypeSchema = z.enum(UI_FIELD_TYPES);
export type UiFieldType = z.infer<typeof UiFieldTypeSchema>;

/** How a column or value may ask for a field to be presented (`as`). */
export const UI_PRESENTATIONS = [
  "text",
  "machine",
  "object",
  "status",
  "health",
  "schedule",
  "time",
  "duration",
  "count",
] as const;
export const UiPresentationSchema = z.enum(UI_PRESENTATIONS);
export type UiPresentation = z.infer<typeof UiPresentationSchema>;

/**
 * The presentations each field type allows; the first is what a node gets when it names none.
 * One each in v1, on purpose: a status is only ever a status chip, an id only ever an object
 * link. The validator refuses any other pairing (`presentation-not-allowed`).
 */
export const UI_PRESENTATIONS_FOR: Readonly<Record<UiFieldType, readonly UiPresentation[]>> = {
  id: ["object"],
  status: ["status"],
  health: ["health"],
  schedule: ["schedule"],
  time: ["time"],
  duration: ["duration"],
  count: ["count"],
  machine: ["machine"],
  text: ["text"],
};

/** The kinds of object a typed id may name. A row links to its object from this and the id. */
export const UI_ID_KINDS = ["run", "step", "gate", "workItem", "plan", "agent", "workflow"] as const;
export const UiIdKindSchema = z.enum(UI_ID_KINDS);
export type UiIdKind = z.infer<typeof UiIdKindSchema>;

export const UI_DATA_SHAPES = ["rows", "record", "groups"] as const;
export const UiDataShapeSchema = z.enum(UI_DATA_SHAPES);
export type UiDataShape = z.infer<typeof UiDataShapeSchema>;

export interface UiFieldDefinition {
  readonly type: UiFieldType;
  /** For an `id`: what it names. */
  readonly idKind?: UiIdKind;
  /** One line for whoever designs a view. */
  readonly description: string;
  /**
   * Where the resolver reads the value on the read model the shape projects: a dotted path
   * (`risk.level`). Absent for a group's count, which is counted.
   */
  readonly from?: string;
  /** For an `id`: the path of the object's display name on the same row. */
  readonly nameFrom?: string;
  /** `length`: the value is how many entries the array at `from` holds. `count`: rows in the group. */
  readonly derive?: "length" | "count";
}

export interface UiShapeDefinition {
  /** The read model whose rows (or single record) this shape projects through `fields`. */
  readonly model: z.ZodObject;
  /** The allowlist: a value not named here never leaves the daemon through a view. */
  readonly fields: Readonly<Record<string, UiFieldDefinition>>;
  /** `rows` and `groups`: the most items one binding answers. */
  readonly max?: number;
  /** `rows`: what a binding with no `limit` answers. */
  readonly default?: number;
  /**
   * `rows`, when every row belongs to one object the binding names (a run's steps, a workflow's
   * nodes): what kind of object it is, and the dotted path of its id on the method's own result.
   * The answer carries it once as `rows.subject` (protocol 2.188), so a renderer can link a row
   * whose own id means something only inside that object. It is not a field: no spec can name it.
   * `workflowFrom` is the path of the workflow a run ran, which `subject` carries beside the run.
   */
  readonly subject?: { readonly idKind: UiIdKind; readonly from: string; readonly workflowFrom?: string };
  /** `groups`: the field a group is keyed by. */
  readonly key?: string;
  /**
   * `groups` made from one record instead of from rows: the model paths whose array lengths are
   * the counts, in group order. Each is also a value of the key field.
   */
  readonly keyPaths?: readonly string[];
}

export interface UiDataSourceDefinition {
  /** The spec minor the source arrived in. */
  readonly since: number;
  /** One line for whoever designs a view. */
  readonly summary: string;
  /** The daemon method the resolver calls, through the guarded table, as the viewer. */
  readonly method: string;
  /** The permission that method needs (`OPERATIONS`; a daemon test holds the two equal). */
  readonly permission: string;
  /** Strict: enumerated values, typed ids, booleans and fixed windows only. */
  readonly params: z.ZodObject;
  readonly shapes: Readonly<Partial<Record<UiDataShape, UiShapeDefinition>>>;
  /** Notifications after which a client asks again. */
  readonly refreshOn: readonly string[];
}

const field = (
  type: Exclude<UiFieldType, "id">,
  description: string,
  from: string,
  derive?: "length",
): UiFieldDefinition => ({ type, description, from, ...(derive ? { derive } : {}) });
const idField = (idKind: UiIdKind, description: string, from: string, nameFrom?: string): UiFieldDefinition => ({
  type: "id",
  idKind,
  description,
  from,
  ...(nameFrom ? { nameFrom } : {}),
});
const groupCount: UiFieldDefinition = {
  type: "count",
  description: "How many rows are in the group.",
  derive: "count",
};

/** A filter over enumerated values: at least one, no repeats. */
const oneOrMore = <T extends z.ZodType<string>>(value: T) =>
  z
    .array(value)
    .min(1)
    .max(UI_LIMITS.filterValues)
    .refine((values) => new Set(values).size === values.length, "lists a value twice");

/** The run filters `runs.list` and the two run counts share. */
const RUN_FILTERS = {
  /** Finished runs with one of these outcomes. */
  outcome: oneOrMore(RunOutcomeSchema).optional(),
  workflowId: UiRefIdSchema.optional(),
  /** Only runs with no parent. */
  roots: z.boolean().optional(),
  parentRunId: UiRefIdSchema.optional(),
  requestId: UiRefIdSchema.optional(),
  workItemId: UiRefIdSchema.optional(),
  /** Only runs created within this window before the query. */
  createdWithin: UiWindowSchema.optional(),
};

const RUN_REFRESH = [RUN_CHANGED] as const;

const bucketCount = z.number().int().nonnegative();
/**
 * One bucket of `runs.countByTime` (spec 1.1), as its resolver counts it: the read model its
 * rows project. A bucket is `[start, end)`; every count is of the caller's own rows.
 */
export const UiTimeBucketSchema = z.object({
  start: z.string(),
  end: z.string(),
  total: bucketCount,
  running: bucketCount,
  waiting: bucketCount,
  succeeded: bucketCount,
  failed: bucketCount,
  cancelled: bucketCount,
  blocked: bucketCount,
  held: bucketCount,
  stale: bucketCount,
} satisfies Record<"start" | "end" | "total" | DisplayStatus, z.ZodType>);
export type UiTimeBucket = z.infer<typeof UiTimeBucketSchema>;

/**
 * The part of a `WorkflowNodeView` a view may read (spec 1.1): which node, what type, and the
 * author's name for it. Never `fields` (prompts, questions, vars, commands), a description or a
 * nested graph.
 */
export const UiWorkflowNodeHeadSchema = z.object({
  id: z.string(),
  type: z.string(),
  name: z.string().optional(),
  // Held to the node view at build time: a key here that is not a key there does not compile.
} satisfies Partial<Record<keyof WorkflowNodeView, z.ZodType>>);

const statusCount = (status: DisplayStatus): UiFieldDefinition =>
  field("count", `Runs in the bucket that are ${status} now.`, status);

/**
 * The data-source catalog. A binding names one of these ids; nothing else can be queried.
 * Aggregates (`runs.countByStatus`, `runs.countByWorkflow`, `$count`) count the rows the caller
 * can see, never a store-wide total.
 */
export const UI_DATA_SOURCES = {
  "runs.list": {
    since: 0,
    summary: "Runs, newest first.",
    method: RUNS_LIST_METHOD,
    permission: "runs.read",
    params: z.strictObject({ status: oneOrMore(DisplayStatusSchema).optional(), ...RUN_FILTERS }),
    shapes: {
      rows: {
        model: RunSummaryViewSchema,
        default: UI_LIMITS.rowsDefault,
        max: UI_LIMITS.rows,
        fields: {
          run: idField("run", "The run, by name.", "id", "name"),
          status: field("status", "The run's status.", "status"),
          outcome: field("machine", "How a finished run ended: success, failure or cancelled.", "outcome"),
          workflowId: field("machine", "The workflow the run runs.", "workflowId"),
          workflowVersion: field("machine", "The version of that workflow.", "workflowVersion"),
          waitingOn: field("machine", "What a parked run is parked on.", "waitingOn"),
          waitingSince: field("time", "When the run entered the wait it is in.", "waitingSince"),
          createdAt: field("time", "When the run was created.", "createdAt"),
          startedAt: field("time", "When the run started.", "startedAt"),
          finishedAt: field("time", "When the run finished.", "finishedAt"),
          durationMs: field("duration", "Start to finish, or start to now while it runs.", "durationMs"),
          agentId: field("machine", "The agent of the run's most recent session.", "agentId"),
          workItem: idField("workItem", "The work item the run is about.", "workItem.id", "workItem.title"),
          errorCode: field("machine", "The error code of a failed run.", "error.code"),
        },
      },
    },
    refreshOn: RUN_REFRESH,
  },
  "runs.countByStatus": {
    since: 0,
    summary: "How many runs are in each status.",
    method: RUNS_LIST_METHOD,
    permission: "runs.read",
    params: z.strictObject(RUN_FILTERS),
    shapes: {
      groups: {
        model: RunSummaryViewSchema,
        key: "status",
        max: DISPLAY_STATUSES.length,
        fields: { status: field("status", "The status the group counts.", "status"), count: groupCount },
      },
    },
    refreshOn: RUN_REFRESH,
  },
  "runs.countByWorkflow": {
    since: 0,
    summary: "How many runs each workflow has, largest first; the top twenty.",
    method: RUNS_LIST_METHOD,
    permission: "runs.read",
    params: z.strictObject({ status: oneOrMore(DisplayStatusSchema).optional(), ...RUN_FILTERS }),
    shapes: {
      groups: {
        model: RunSummaryViewSchema,
        key: "workflowId",
        max: UI_LIMITS.groups,
        fields: { workflowId: field("machine", "The workflow the group counts.", "workflowId"), count: groupCount },
      },
    },
    refreshOn: RUN_REFRESH,
  },
  "run.steps": {
    since: 0,
    summary: "The step attempts of one run, in scheduling order.",
    method: RUNS_GET_METHOD,
    permission: "runs.read",
    params: z.strictObject({ runId: UiRefIdSchema }),
    shapes: {
      rows: {
        model: StepViewSchema,
        subject: { idKind: "run", from: "run.id", workflowFrom: "run.workflowId" },
        default: UI_LIMITS.rowsDefault,
        max: UI_LIMITS.rows,
        fields: {
          step: idField("step", "The step attempt, by its node.", "id", "nodeId"),
          nodeId: field("machine", "The workflow node the step ran.", "nodeId"),
          status: field("status", "The step's status.", "status"),
          attempt: field("count", "Which attempt at the node this is.", "attempt"),
          startedAt: field("time", "When the step started.", "startedAt"),
          durationMs: field("duration", "Start to finish, or start to now while it runs.", "durationMs"),
          agentId: field("machine", "The agent the step ran on.", "agentId"),
        },
      },
    },
    refreshOn: [STEP_CHANGED],
  },
  "inputs.list": {
    since: 0,
    summary: "Open inputs: what is waiting on a person.",
    method: INPUTS_LIST_METHOD,
    permission: "runs.read",
    params: z.strictObject({ kind: oneOrMore(InputKindSchema).optional(), runId: UiRefIdSchema.optional() }),
    shapes: {
      rows: {
        model: OpenInputViewSchema,
        default: UI_LIMITS.rowsDefault,
        max: UI_LIMITS.rows,
        fields: {
          gate: idField("gate", "The open input.", "id"),
          kind: field("machine", "decision, permission or question.", "kind"),
          run: idField("run", "The run that is waiting.", "runId", "runName"),
          question: field("text", "What is being asked, cut to 200 characters.", "question"),
          openedAt: field("time", "When the input opened.", "requestedAt"),
        },
      },
    },
    refreshOn: [INPUT_OPENED, INPUT_ANSWERED, INPUT_INVALIDATED],
  },
  "agents.list": {
    since: 0,
    summary: "The configured agents and their health.",
    method: AGENTS_LIST_METHOD,
    permission: "agents.read",
    params: z.strictObject({}),
    shapes: {
      rows: {
        model: AgentViewSchema,
        default: UI_LIMITS.rowsDefault,
        max: UI_LIMITS.rows,
        fields: {
          agent: idField("agent", "The agent, by name.", "id", "name"),
          kind: field("machine", "Which coding agent it is.", "kind"),
          host: field("machine", "The host it runs on.", "hostId"),
          health: field("health", "Its handshake health.", "state"),
          defaultModel: field("machine", "The model it runs when a step names none.", "defaultModel"),
        },
      },
    },
    refreshOn: [AGENT_CHANGED],
  },
  "agents.sessionSlots": {
    since: 0,
    summary: "Agent sessions open and queued, and the cap when one is set.",
    method: AGENTS_LIST_METHOD,
    permission: "agents.read",
    params: z.strictObject({}),
    shapes: {
      record: {
        model: SessionSlotsViewSchema,
        fields: {
          inUse: field("count", "Agent sessions open now.", "inUse.total"),
          queued: field("count", "Steps queued for a session.", "queued"),
          max: field("count", "The daemon-wide session cap, when one is configured.", "limits.maxAgentSessions"),
        },
      },
    },
    refreshOn: [AGENT_CHANGED],
  },
  "claims.list": {
    since: 0,
    summary: "Work items claimed by a run.",
    method: CLAIMS_LIST_METHOD,
    permission: "runs.read",
    params: z.strictObject({ runId: UiRefIdSchema.optional() }),
    shapes: {
      rows: {
        model: ClaimViewSchema,
        default: UI_LIMITS.rowsDefault,
        max: UI_LIMITS.rows,
        fields: {
          workItem: idField("workItem", "The claimed work item.", "workItemId", "workItem.title"),
          run: idField("run", "The run holding the claim.", "owner.runId", "owner.name"),
          claimedAt: field("time", "When it was claimed.", "claimedAt"),
        },
      },
    },
    refreshOn: RUN_REFRESH,
  },
  "plans.list": {
    since: 0,
    summary: "The plans in this workspace.",
    method: PLANS_LIST_METHOD,
    permission: "plan.read",
    params: z.strictObject({}),
    shapes: {
      rows: {
        model: PlanViewSchema,
        default: UI_LIMITS.rowsDefault,
        max: UI_LIMITS.rows,
        fields: {
          plan: idField("plan", "The plan, by title.", "id", "title"),
          key: field("machine", "The plan's key.", "key"),
        },
      },
    },
    refreshOn: [PLAN_CHANGED],
  },
  "plan.items": {
    since: 0,
    summary: "The work items of one plan.",
    method: ITEMS_LIST_METHOD,
    permission: "plan.read",
    params: z.strictObject({
      planId: UiRefIdSchema,
      status: oneOrMore(WorkItemStatusSchema).optional(),
      classification: oneOrMore(ItemClassificationSchema).optional(),
      requestId: UiRefIdSchema.optional(),
    }),
    shapes: {
      rows: {
        model: PlanItemViewSchema,
        default: UI_LIMITS.rowsDefault,
        max: UI_LIMITS.rows,
        fields: {
          item: idField("workItem", "The work item, by title.", "id", "title"),
          slug: field("machine", "The item's key within its request.", "slug"),
          status: field("machine", "The item's own status (not a run status).", "status"),
          classification: field("schedule", "Where the scheduler puts the item.", "classification"),
          priorityBand: field("machine", "critical, high, normal or low.", "priorityBand"),
          riskLevel: field("machine", "The item's risk exposure level.", "risk.level"),
          claimRun: idField("run", "The run holding a claim on the item.", "claim.runId"),
          updatedAt: field("time", "When the item last changed.", "updatedAt"),
        },
      },
    },
    refreshOn: [PLAN_CHANGED],
  },
  "plan.schedule": {
    since: 0,
    summary: "One plan's schedule: how many items are in each class, open risks and open decisions.",
    method: SCHEDULE_GET_METHOD,
    permission: "plan.read",
    params: z.strictObject({ planId: UiRefIdSchema }),
    shapes: {
      record: {
        model: ScheduleViewSchema,
        fields: {
          ready: field("count", "Items ready to run.", "ready", "length"),
          running: field("count", "Items running.", "running", "length"),
          waiting: field("count", "Items waiting on dependencies.", "waiting", "length"),
          held: field("count", "Items held for risk.", "held", "length"),
          unschedulable: field("count", "Items that cannot be scheduled.", "unschedulable", "length"),
          done: field("count", "Items done.", "done", "length"),
          failed: field("count", "Items failed.", "failed", "length"),
          openRisks: field("count", "Open risks.", "risk.open"),
          highestRiskLevel: field("machine", "The highest level among open risks.", "risk.highestLevel"),
          openDecisions: field("count", "Decisions not made yet.", "openDecisions", "length"),
        },
      },
      groups: {
        model: ScheduleViewSchema,
        key: "classification",
        keyPaths: ITEM_CLASSIFICATIONS,
        max: ITEM_CLASSIFICATIONS.length,
        fields: {
          classification: { type: "schedule", description: "The schedule class the group counts." },
          count: groupCount,
        },
      },
    },
    refreshOn: [PLAN_CHANGED],
  },
  "workflows.list": {
    since: 0,
    summary: "The registered workflows.",
    method: WORKFLOWS_LIST_METHOD,
    permission: "workflows.read",
    params: z.strictObject({}),
    shapes: {
      rows: {
        model: WorkflowSummaryViewSchema,
        default: UI_LIMITS.rowsDefault,
        max: UI_LIMITS.rows,
        fields: {
          workflow: idField("workflow", "The workflow, by name.", "id", "name"),
          version: field("machine", "The version on disk.", "version"),
          nodeCount: field("count", "Nodes in its top-level graph.", "nodeCount"),
          edgeCount: field("count", "Edges in its top-level graph.", "edgeCount"),
        },
      },
    },
    refreshOn: [WORKFLOWS_CHANGED],
  },
  // ---- spec 1.1 (#1976)
  "runs.countByTime": {
    since: 1,
    summary: "Runs per hour over a day, or per day over a week or thirty days, counted by the status each run has now.",
    method: RUNS_LIST_METHOD,
    permission: "runs.read",
    params: z.strictObject({
      /** The window counted, ending at the end of the daemon's current clock hour: P1D by the hour, P7D and P30D by the day. */
      window: UiTimeWindowSchema,
      /** Which instant puts a run in a bucket: when it was created (the default) or when it finished. */
      by: UiTimeFieldSchema.optional(),
      outcome: RUN_FILTERS.outcome,
      workflowId: RUN_FILTERS.workflowId,
      roots: RUN_FILTERS.roots,
      parentRunId: RUN_FILTERS.parentRunId,
      requestId: RUN_FILTERS.requestId,
      workItemId: RUN_FILTERS.workItemId,
    }),
    shapes: {
      rows: {
        model: UiTimeBucketSchema,
        // Every bucket of the window is one row: a binding takes no smaller `limit` to mean "the first few".
        default: UI_LIMITS.timeBuckets,
        max: UI_LIMITS.timeBuckets,
        fields: {
          start: field("time", "When the bucket starts.", "start"),
          end: field("time", "When the bucket ends; later than the answer's asOf for the bucket in progress.", "end"),
          total: field("count", "Runs in the bucket.", "total"),
          running: statusCount("running"),
          waiting: statusCount("waiting"),
          succeeded: statusCount("succeeded"),
          failed: statusCount("failed"),
          cancelled: statusCount("cancelled"),
          blocked: statusCount("blocked"),
          held: statusCount("held"),
          stale: statusCount("stale"),
        },
      },
    },
    refreshOn: RUN_REFRESH,
  },
  "plan.dependencies": {
    since: 1,
    summary: "The dependencies of one plan: the edges its dependency graph draws, oldest first.",
    method: DEPENDENCIES_LIST_METHOD,
    permission: "plan.read",
    params: z.strictObject({ planId: UiRefIdSchema, status: oneOrMore(DependencyStatusSchema).optional() }),
    shapes: {
      rows: {
        model: DependencyViewSchema,
        default: UI_LIMITS.rows,
        max: UI_LIMITS.rows,
        fields: {
          from: idField("workItem", "The dependent work item.", "from", "fromSlug"),
          to: idField(
            "workItem",
            "The work item it depends on, when the target is one.",
            "target.workItemId",
            "target.slug",
          ),
          targetKind: field("machine", "What it depends on: work-item, decision or external.", "target.kind"),
          type: field("machine", "blocks, soft or informs.", "type"),
          requiredBy: field(
            "machine",
            "The dependent's phase by which it must hold; start means before dispatch.",
            "requiredBy",
          ),
          status: field("machine", "The stored status: open, satisfied, failed or waived.", "status"),
          state: field(
            "machine",
            "The scheduler's live evaluation: satisfied, waiting, failed or waived.",
            "evaluation.state",
          ),
          updatedAt: field("time", "When the dependency last changed.", "updatedAt"),
        },
      },
    },
    refreshOn: [PLAN_CHANGED],
  },
  "workflow.nodes": {
    since: 1,
    summary: "The nodes of one workflow's top-level graph, as written on disk.",
    method: WORKFLOWS_GET_METHOD,
    permission: "workflows.read",
    params: z.strictObject({ workflowId: UiRefIdSchema }),
    shapes: {
      rows: {
        model: UiWorkflowNodeHeadSchema,
        subject: { idKind: "workflow", from: "workflow.id" },
        default: UI_LIMITS.rows,
        max: UI_LIMITS.rows,
        fields: {
          node: field("machine", "The node's id within its workflow.", "id"),
          type: field("machine", "The node's type: start, end, agent, decision, gate and so on.", "type"),
          name: field("text", "The author's name for the node, when it has one.", "name"),
        },
      },
    },
    refreshOn: [WORKFLOWS_CHANGED],
  },
  "workflow.edges": {
    since: 1,
    summary: "The edges of one workflow's top-level graph, by node id.",
    method: WORKFLOWS_GET_METHOD,
    permission: "workflows.read",
    params: z.strictObject({ workflowId: UiRefIdSchema }),
    shapes: {
      rows: {
        model: WorkflowEdgeViewSchema,
        default: UI_LIMITS.rows,
        max: UI_LIMITS.rows,
        fields: {
          from: field("machine", "The node the edge leaves.", "from"),
          to: field("machine", "The node the edge enters.", "to"),
        },
      },
    },
    refreshOn: [WORKFLOWS_CHANGED],
  },
} as const satisfies Record<string, UiDataSourceDefinition>;

export type UiDataSourceId = keyof typeof UI_DATA_SOURCES;
export const UI_DATA_SOURCE_IDS = Object.keys(UI_DATA_SOURCES) as [UiDataSourceId, ...UiDataSourceId[]];

/** A source's definition, or `undefined` for an id this build does not know. Own keys only. */
export function uiDataSource(id: string): UiDataSourceDefinition | undefined {
  return Object.hasOwn(UI_DATA_SOURCES, id) ? UI_DATA_SOURCES[id as UiDataSourceId] : undefined;
}

// ---------------------------------------------------------------- components

/** A value of one binding: `{ "data": "slots", "field": "inUse" }`. */
export const UiValueRefSchema = z.strictObject({ data: UiIdSchema, field: UiFieldNameSchema });
export type UiValueRef = z.infer<typeof UiValueRefSchema>;

/** A field of the binding the component is bound to, and how to present it. */
export const UiFieldRefSchema = z.strictObject({ field: UiFieldNameSchema, as: UiPresentationSchema.optional() });
export type UiFieldRef = z.infer<typeof UiFieldRefSchema>;

/** A labelled field: a table column, a key-value pair. */
export const UiLabelledFieldSchema = z.strictObject({
  field: UiFieldNameSchema,
  label: uiText(UI_LIMITS.labelChars),
  as: UiPresentationSchema.optional(),
});
export type UiLabelledField = z.infer<typeof UiLabelledFieldSchema>;

const label = uiText(UI_LIMITS.labelChars);
const noun = uiText(UI_LIMITS.nounChars);
const empty = uiText(UI_LIMITS.emptyChars);

export interface UiComponentDefinition {
  /** The spec minor the kind arrived in. */
  readonly since: number;
  /** One line for whoever designs a view. */
  readonly summary: string;
  /** Whether the kind holds child components. A kind that does needs at least one. */
  readonly children: boolean;
  /** The data shapes the kind draws; absent for layout and prose. */
  readonly data?: readonly UiDataShape[];
  /** The kind's own props, strict: everything a node of this kind holds beside `id`, `kind` and `children`. */
  readonly props: z.ZodObject;
}

/**
 * The component catalog. A node's `kind` is one of these ids; its other keys are exactly the
 * kind's props. Nothing here takes a colour, a size, a class, markup, a URL or a handler.
 */
export const UI_COMPONENTS = {
  stack: {
    since: 0,
    summary: "Children top to bottom.",
    children: true,
    props: z.strictObject({}),
  },
  grid: {
    since: 0,
    summary: "Children in one to four columns, which collapse when the view is narrow.",
    children: true,
    props: z.strictObject({ columns: z.number().int().min(1).max(UI_LIMITS.gridColumns) }),
  },
  section: {
    since: 0,
    summary: "A titled region with children.",
    children: true,
    props: z.strictObject({ title: uiText(UI_LIMITS.labelChars) }),
  },
  note: {
    since: 0,
    summary: "Short plain prose from the view's author. Never markup; a URL in it is text.",
    children: false,
    props: z.strictObject({ text: uiText(UI_LIMITS.noteChars, { multiline: true }) }),
  },
  stat: {
    since: 0,
    summary: "One count with its noun, optionally of a second count. A count field, or $count of a rows binding.",
    children: false,
    data: ["record", "rows"],
    props: z.strictObject({
      label,
      value: UiValueRefSchema,
      of: UiValueRefSchema.optional(),
      noun: noun.optional(),
    }),
  },
  "status-counts": {
    since: 0,
    summary: "Runs per status: each status present as glyph, word and count.",
    children: false,
    data: ["groups"],
    props: z.strictObject({ label: label.optional(), data: UiIdSchema }),
  },
  "bar-list": {
    since: 0,
    summary: "Labelled rows with one quiet bar each and the count printed.",
    children: false,
    data: ["groups"],
    props: z.strictObject({
      data: UiIdSchema,
      label: UiFieldRefSchema,
      value: z.strictObject({ field: UiFieldNameSchema }),
      noun: noun.optional(),
      empty: empty.optional(),
    }),
  },
  table: {
    since: 0,
    summary: "Rows and typed columns.",
    children: false,
    data: ["rows"],
    props: z.strictObject({
      data: UiIdSchema,
      columns: z.array(UiLabelledFieldSchema).min(1).max(UI_LIMITS.columns),
      empty: empty.optional(),
    }),
  },
  list: {
    since: 0,
    summary: "Compact rows: a primary field, an optional status and an optional meta.",
    children: false,
    data: ["rows"],
    props: z.strictObject({
      data: UiIdSchema,
      primary: UiFieldRefSchema,
      status: UiFieldRefSchema.optional(),
      meta: UiFieldRefSchema.optional(),
      empty: empty.optional(),
    }),
  },
  "key-value": {
    since: 0,
    summary: "Named values of one record.",
    children: false,
    data: ["record"],
    props: z.strictObject({
      data: UiIdSchema,
      pairs: z.array(UiLabelledFieldSchema).min(1).max(UI_LIMITS.pairs),
    }),
  },
  // ---- spec 1.1 (#1976)
  timeline: {
    since: 1,
    summary:
      "Runs over time: one bar per bucket with a segment per status, every count printed. Draws runs.countByTime.",
    children: false,
    data: ["rows"],
    props: z.strictObject({
      data: UiIdSchema,
      label: label.optional(),
      noun: noun.optional(),
      empty: empty.optional(),
    }),
  },
  "workflow-graph": {
    since: 1,
    summary:
      "One workflow's graph, read-only: workflow.nodes and workflow.edges of the same workflow, optionally with one run's steps (run.steps) overlaid.",
    children: false,
    data: ["rows"],
    props: z.strictObject({
      nodes: UiIdSchema,
      edges: UiIdSchema,
      /** A `run.steps` binding: each node is drawn with the status of its latest step. */
      steps: UiIdSchema.optional(),
      label: label.optional(),
      empty: empty.optional(),
    }),
  },
  "dependency-graph": {
    since: 1,
    summary: "One plan's dependency graph, read-only: plan.items and plan.dependencies of the same plan.",
    children: false,
    data: ["rows"],
    props: z.strictObject({
      items: UiIdSchema,
      edges: UiIdSchema,
      label: label.optional(),
      empty: empty.optional(),
    }),
  },
} as const satisfies Record<string, UiComponentDefinition>;

export type UiComponentKind = keyof typeof UI_COMPONENTS;
export const UI_COMPONENT_KINDS = Object.keys(UI_COMPONENTS) as [UiComponentKind, ...UiComponentKind[]];

/** A kind's definition, or `undefined` for a kind this build does not know. Own keys only. */
export function uiComponent(kind: string): UiComponentDefinition | undefined {
  return Object.hasOwn(UI_COMPONENTS, kind) ? UI_COMPONENTS[kind as UiComponentKind] : undefined;
}

/** What a `kind` looks like, known or not: how a reader recognises a kind from a newer minor. */
export const UI_KIND_PATTERN = /^[a-z][a-z0-9-]{0,39}$/;
/** What a source id looks like, known or not. */
export const UI_SOURCE_PATTERN = /^[a-z][A-Za-z0-9]{0,39}(?:\.[a-z][A-Za-z0-9]{0,39}){0,3}$/;

/** The field types a `list`'s `status` slot may show. */
export const UI_LIST_STATUS_TYPES: readonly UiFieldType[] = ["status", "health", "schedule"];

/** A field a component needs its binding to have: the type, and for an id what it names. */
export interface UiNeededField {
  readonly type: UiFieldType;
  readonly idKind?: UiIdKind;
}

/**
 * Spec 1.1: the fields each slot of a 1.1 kind needs on the rows it is bound to. A slot is bound
 * by what a source answers, never by a source's name, so a later source with the same fields
 * fits without a change here.
 */
export const UI_NEEDED_FIELDS = {
  timeline: { data: { start: { type: "time" }, end: { type: "time" }, total: { type: "count" } } },
  "workflow-graph": {
    nodes: { node: { type: "machine" }, type: { type: "machine" } },
    edges: { from: { type: "machine" }, to: { type: "machine" } },
    steps: { nodeId: { type: "machine" }, status: { type: "status" } },
  },
  "dependency-graph": {
    items: { item: { type: "id", idKind: "workItem" } },
    edges: { from: { type: "id", idKind: "workItem" }, to: { type: "id", idKind: "workItem" } },
  },
} as const satisfies Record<string, Record<string, Record<string, UiNeededField>>>;

/**
 * Spec 1.1: the two bindings of a graph draw one object, so they must name the same one. For
 * each graph kind: its two slots and the binding param that says which object.
 */
export const UI_GRAPH_SUBJECT = {
  "workflow-graph": { slots: ["nodes", "edges"], param: "workflowId" },
  "dependency-graph": { slots: ["items", "edges"], param: "planId" },
} as const;
