/**
 * The resolvers (#1968): one per data source in the catalog (`UI_DATA_SOURCES`), each turning a
 * binding's validated params into a call to the source's own daemon method and projecting what
 * comes back through the source's field allowlist.
 *
 * Rules every resolver holds:
 * - It reaches data only through `env.invoke`, which is the guarded method table called as the
 *   viewer. No resolver reads a store or a read model.
 * - It sends only what the binding's strict params allow: enumerations, ids, booleans, and a
 *   relative window resolved here against the daemon's clock. Nothing free-form.
 * - An aggregate counts what the viewer's own calls answer: the `total` of the viewer's
 *   `runs.list`, or the viewer's own rows. Never a store-wide number.
 * - A count is whole or says so: a group count that stopped at the scan bound is `truncated`.
 *
 * Spec 1.1 (#1976) added four: `runs.countByTime`, `plan.dependencies`, `workflow.nodes` and
 * `workflow.edges`. They hold the same rules. A count over time answers only buckets it counted
 * in full: where the scan bound stopped it, the buckets it could not finish are left out and the
 * answer says `truncated`.
 */
import {
  AGENTS_LIST_METHOD,
  CLAIMS_LIST_METHOD,
  DEPENDENCIES_LIST_METHOD,
  DISPLAY_STATUSES,
  INPUTS_LIST_METHOD,
  ITEMS_LIST_METHOD,
  PLANS_LIST_METHOD,
  RUNS_GET_METHOD,
  RUNS_LIST_METHOD,
  SCHEDULE_GET_METHOD,
  UI_DATA_SOURCES,
  UI_TIME_BUCKETS,
  UI_WINDOW_MS,
  WORKFLOWS_GET_METHOD,
  WORKFLOWS_LIST_METHOD,
  type DisplayStatus,
  type UiTimeBucket,
  type UiTimeWindow,
  type UiDataSourceId,
  type UiGroupsData,
  type UiRow,
  type UiRowsData,
  type UiShapeDefinition,
  type UiSubject,
  type UiWindow,
} from "@orrery/protocol";
import { projectRow, resultFields, typedCell, valueAt } from "./project.js";
import type { UiDataAnswer, UiDataEnv, UiDataRequest, UiDataResolver } from "./types.js";

/** The most rows one underlying list call is asked for (`runs.list` and `items.list` cap at 500). */
const PAGE = 500;
/** Pages a group count reads before it answers with what it has and says `truncated`. */
const SCAN_PAGES = 10;

type Params = Readonly<Record<string, unknown>>;

const shapeOf = (source: UiDataSourceId, shape: "rows" | "record" | "groups"): UiShapeDefinition => {
  const found = (UI_DATA_SOURCES[source].shapes as Partial<Record<string, UiShapeDefinition>>)[shape];
  if (!found) throw new Error(`data source ${source} declares no ${shape}`);
  return found;
};

/** The array at `key` of a method's result; a result without one answers nothing. */
const listAt = (result: unknown, key: string): unknown[] => {
  const value = valueAt(result, key);
  return Array.isArray(value) ? value : [];
};

const asOfOf = (result: unknown, env: UiDataEnv): string => {
  const asOf = valueAt(result, "asOf");
  return typeof asOf === "string" && asOf.length <= 64 && !Number.isNaN(Date.parse(asOf))
    ? asOf
    : env.now().toISOString();
};

const countOf = (result: unknown, key: string, fallback: number): number => {
  const value = valueAt(result, key);
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : fallback;
};

/** The one object the rows of `result` belong to, where the catalog says a source has one. */
function subjectOf(shape: UiShapeDefinition, result: unknown): UiSubject | undefined {
  if (shape.subject === undefined) return undefined;
  const { idKind, from, workflowFrom } = shape.subject;
  const idAt = (path: string): string | undefined => {
    const cell = typedCell({ type: "id" }, valueAt(result, path));
    return typeof cell === "object" && cell !== null ? cell.id : undefined;
  };
  const id = idAt(from);
  if (id === undefined) return undefined;
  const workflowId = workflowFrom === undefined ? undefined : idAt(workflowFrom);
  return { idKind, id, ...(workflowId === undefined ? {} : { workflowId }) };
}

/** `models` through the rows shape of `source`: at most `limit` of them, and how many there were. */
function rowsOf(source: UiDataSourceId, models: readonly unknown[], limit: number, total = models.length): UiRowsData {
  const shape = shapeOf(source, "rows");
  const items = models.slice(0, limit).map((model) => projectRow(shape, model));
  return { fields: resultFields(shape), items, total, truncated: total > items.length };
}

/** A source that is one list call: its params, where its rows are, and its total when it has one. */
function listResolver(
  source: UiDataSourceId,
  method: string,
  options: {
    params: (params: Params, limit: number, env: UiDataEnv) => Record<string, unknown>;
    rows: string;
    total?: string;
  },
): UiDataResolver {
  return {
    methods: [method],
    async resolve({ params, limit }, env) {
      const result = await env.invoke(method, options.params(params, limit, env));
      const models = listAt(result, options.rows);
      const total = options.total ? countOf(result, options.total, models.length) : models.length;
      const subject = subjectOf(shapeOf(source, "rows"), result);
      return {
        rows: { ...rowsOf(source, models, limit, total), ...(subject === undefined ? {} : { subject }) },
        asOf: asOfOf(result, env),
      };
    },
  };
}

/** Only the keys of `params` that are set: an absent filter is not sent as `undefined`. */
const pick = (params: Params, keys: readonly string[]): Record<string, unknown> =>
  Object.fromEntries(keys.filter((key) => params[key] !== undefined).map((key) => [key, params[key]]));

const RUN_FILTER_KEYS = ["status", "outcome", "workflowId", "roots", "parentRunId", "requestId", "workItemId"] as const;

/** A binding's run filters as `runs.list` takes them, with its window turned into an instant. */
function runFilters(params: Params, env: UiDataEnv): Record<string, unknown> {
  const filters = pick(params, RUN_FILTER_KEYS);
  const window = params["createdWithin"];
  if (typeof window === "string" && Object.hasOwn(UI_WINDOW_MS, window))
    filters["createdFrom"] = new Date(env.now().getTime() - UI_WINDOW_MS[window as UiWindow]).toISOString();
  return filters;
}

/** Groups of `source` from counts by key: non-empty groups only, each key through its field's type. */
function groupsOf(
  source: UiDataSourceId,
  counts: readonly (readonly [key: string, count: number])[],
  truncated: boolean,
): UiGroupsData {
  const shape = shapeOf(source, "groups");
  const key = shape.key!;
  const keyField = shape.fields[key]!;
  const items: UiRow[] = [];
  let dropped = false;
  for (const [value, count] of counts) {
    if (count <= 0) continue;
    const cell = typedCell(keyField, value);
    if (cell === undefined) continue;
    if (items.length >= (shape.max ?? Infinity)) {
      dropped = true;
      break;
    }
    items.push({ [key]: cell, count });
  }
  return { fields: resultFields(shape), key, items, truncated: truncated || dropped };
}

/** Every run the filters match for the viewer, a page at a time, up to the scan bound. */
async function scanRuns(
  filters: Record<string, unknown>,
  env: UiDataEnv,
): Promise<{ first: unknown; runs: unknown[]; whole: boolean }> {
  const first = await env.invoke(RUNS_LIST_METHOD, { ...filters, limit: PAGE });
  const runs = [...listAt(first, "runs")];
  let cursor = valueAt(first, "nextCursor");
  for (let page = 1; typeof cursor === "string" && page < SCAN_PAGES; page++) {
    const next = await env.invoke(RUNS_LIST_METHOD, { ...filters, limit: PAGE, cursor });
    const rows = listAt(next, "runs");
    if (rows.length === 0) break;
    runs.push(...rows);
    cursor = valueAt(next, "nextCursor");
  }
  return { first, runs, whole: typeof cursor !== "string" };
}

const runsCountByStatus: UiDataResolver = {
  methods: [RUNS_LIST_METHOD],
  async resolve({ params }, env): Promise<UiDataAnswer> {
    const filters = runFilters(params, env);
    const first = await env.invoke(RUNS_LIST_METHOD, { ...filters, limit: PAGE });
    const runs = listAt(first, "runs");
    const counts = new Map<string, number>();
    if (countOf(first, "total", runs.length) <= runs.length) {
      // Every matching run is in hand: count the viewer's own rows.
      for (const run of runs) {
        const status = valueAt(run, "status");
        if (typeof status === "string") counts.set(status, (counts.get(status) ?? 0) + 1);
      }
    } else {
      // More than a page: ask the viewer's own list for each status's total. Still exact, and
      // still only what a direct call would tell this caller.
      for (const status of DISPLAY_STATUSES) {
        const of = await env.invoke(RUNS_LIST_METHOD, { ...filters, status: [status], limit: 1 });
        counts.set(status, countOf(of, "total", 0));
      }
    }
    return {
      groups: groupsOf(
        "runs.countByStatus",
        DISPLAY_STATUSES.map((status) => [status, counts.get(status) ?? 0] as const),
        false,
      ),
      asOf: asOfOf(first, env),
    };
  },
};

const runsCountByWorkflow: UiDataResolver = {
  methods: [RUNS_LIST_METHOD],
  async resolve({ params }, env): Promise<UiDataAnswer> {
    const { first, runs, whole } = await scanRuns(runFilters(params, env), env);
    const counts = new Map<string, number>();
    for (const run of runs) {
      const workflowId = valueAt(run, "workflowId");
      if (typeof workflowId === "string") counts.set(workflowId, (counts.get(workflowId) ?? 0) + 1);
    }
    // Largest first, then by id so equal counts keep one order between calls.
    const ordered = [...counts].sort((a, b) => b[1] - a[1] || (a[0] < b[0] ? -1 : a[0] > b[0] ? 1 : 0));
    return { groups: groupsOf("runs.countByWorkflow", ordered, !whole), asOf: asOfOf(first, env) };
  },
};

const agentsSessionSlots: UiDataResolver = {
  methods: [AGENTS_LIST_METHOD],
  async resolve(_request, env): Promise<UiDataAnswer> {
    const result = await env.invoke(AGENTS_LIST_METHOD, {});
    const shape = shapeOf("agents.sessionSlots", "record");
    return {
      record: { fields: resultFields(shape), values: projectRow(shape, valueAt(result, "sessionSlots") ?? {}) },
      asOf: asOfOf(result, env),
    };
  },
};

const planSchedule: UiDataResolver = {
  methods: [SCHEDULE_GET_METHOD],
  async resolve({ params }, env): Promise<UiDataAnswer> {
    const result = await env.invoke(SCHEDULE_GET_METHOD, pick(params, ["planId"]));
    const schedule = valueAt(result, "schedule") ?? {};
    const record = shapeOf("plan.schedule", "record");
    const groups = shapeOf("plan.schedule", "groups");
    return {
      record: { fields: resultFields(record), values: projectRow(record, schedule) },
      groups: groupsOf(
        "plan.schedule",
        (groups.keyPaths ?? []).map((path) => [path, listAt(schedule, path).length] as const),
        false,
      ),
      asOf: asOfOf(result, env),
    };
  },
};

const HOUR_MS = 3_600_000;
/** The run filters a count over time passes on: `runs.list`'s own, without a status or a window. */
const TIME_FILTER_KEYS = RUN_FILTER_KEYS.filter((key) => key !== "status");

/** An instant a run summary carries, in milliseconds; `undefined` when it has none that parses. */
const instantAt = (run: unknown, key: string): number | undefined => {
  const value = valueAt(run, key);
  if (typeof value !== "string" || value.length > 64) return undefined;
  const at = Date.parse(value);
  return Number.isNaN(at) ? undefined : at;
};

/**
 * `runs.countByTime` (spec 1.1): the viewer's runs per bucket of a fixed window, by the status
 * each has now.
 *
 * The window ends at the end of the daemon's current clock hour and is cut into the buckets
 * `UI_TIME_BUCKETS` fixes for it, so the buckets stand still between two refreshes in one hour;
 * the last one is in progress (its `end` is later than `asOf`). Buckets are oldest first.
 *
 * Every count is of rows the viewer's own `runs.list` answered. The scan reads newest first and
 * stops at the scan bound; what it could not finish is not answered:
 * - by creation, the rows are in the order the buckets are, so every bucket newer than the one
 *   the scan stopped in is whole and is answered, and the rest are left out;
 * - by finish, a run of any age may have finished in any bucket, so a scan that stopped early
 *   answers no bucket at all.
 * Either way the answer says `truncated`, and a bucket that is answered is never a partial count.
 */
const runsCountByTime: UiDataResolver = {
  methods: [RUNS_LIST_METHOD],
  async resolve({ params, limit }, env): Promise<UiDataAnswer> {
    const window = params["window"] as UiTimeWindow;
    if (!Object.hasOwn(UI_TIME_BUCKETS, window))
      throw new Error("runs.countByTime: a window the catalog does not have");
    const { bucketMs, buckets } = UI_TIME_BUCKETS[window];
    const byFinish = params["by"] === "finished";
    const end = (Math.floor(env.now().getTime() / HOUR_MS) + 1) * HOUR_MS;
    const start = end - buckets * bucketMs;
    const filters = pick(params, TIME_FILTER_KEYS);
    // A run created before the window may have finished inside it, so only a count by creation
    // may narrow the read to the window.
    if (!byFinish) filters["createdFrom"] = new Date(start).toISOString();
    const { first, runs, whole } = await scanRuns(filters, env);

    const counted: UiTimeBucket[] = Array.from({ length: buckets }, (_, index) => ({
      start: new Date(start + index * bucketMs).toISOString(),
      end: new Date(start + (index + 1) * bucketMs).toISOString(),
      total: 0,
      ...(Object.fromEntries(DISPLAY_STATUSES.map((status) => [status, 0])) as Record<DisplayStatus, number>),
    }));
    const indexOf = (at: number): number => Math.floor((at - start) / bucketMs);
    let oldestRead = buckets;
    for (const run of runs) {
      const created = instantAt(run, "createdAt");
      if (created !== undefined) oldestRead = Math.min(oldestRead, indexOf(created));
      const at = byFinish ? instantAt(run, "finishedAt") : created;
      if (at === undefined) continue;
      const bucket = counted[indexOf(at)];
      if (!bucket) continue;
      bucket.total += 1;
      const status = valueAt(run, "status");
      if (typeof status === "string" && (DISPLAY_STATUSES as readonly string[]).includes(status))
        bucket[status as DisplayStatus] += 1;
    }
    // Which buckets were counted in full: all of them, or see the comment above.
    const from = whole ? 0 : byFinish ? buckets : Math.min(buckets, Math.max(0, oldestRead + 1));
    const answered = counted.slice(from);
    const shape = shapeOf("runs.countByTime", "rows");
    // A smaller `limit` keeps the newest buckets: the end of the window, still oldest first.
    const items = answered.slice(Math.max(0, answered.length - limit)).map((bucket) => projectRow(shape, bucket));
    return {
      rows: {
        fields: resultFields(shape),
        items,
        total: answered.length,
        truncated: !whole || items.length < answered.length,
      },
      asOf: asOfOf(first, env),
    };
  },
};

/**
 * The registry: exactly one resolver for each catalog source. The type holds the key sets equal
 * at build time, and `ui-data-registry` tests hold each resolver's methods to `OPERATIONS`.
 */
export const UI_DATA_RESOLVERS: Readonly<Record<UiDataSourceId, UiDataResolver>> = Object.freeze({
  "runs.list": listResolver("runs.list", RUNS_LIST_METHOD, {
    params: (params, limit, env) => ({ ...runFilters(params, env), limit }),
    rows: "runs",
    total: "total",
  }),
  "runs.countByStatus": runsCountByStatus,
  "runs.countByWorkflow": runsCountByWorkflow,
  "run.steps": listResolver("run.steps", RUNS_GET_METHOD, {
    params: (params) => pick(params, ["runId"]),
    rows: "steps",
  }),
  "inputs.list": listResolver("inputs.list", INPUTS_LIST_METHOD, {
    params: (params) => pick(params, ["kind", "runId"]),
    rows: "inputs",
  }),
  "agents.list": listResolver("agents.list", AGENTS_LIST_METHOD, { params: () => ({}), rows: "agents" }),
  "agents.sessionSlots": agentsSessionSlots,
  "claims.list": listResolver("claims.list", CLAIMS_LIST_METHOD, {
    params: (params) => pick(params, ["runId"]),
    rows: "claims",
  }),
  "plans.list": listResolver("plans.list", PLANS_LIST_METHOD, { params: () => ({}), rows: "plans" }),
  "plan.items": listResolver("plan.items", ITEMS_LIST_METHOD, {
    params: (params, limit) => ({ ...pick(params, ["planId", "status", "classification", "requestId"]), limit }),
    rows: "items",
    total: "total",
  }),
  "plan.schedule": planSchedule,
  "workflows.list": listResolver("workflows.list", WORKFLOWS_LIST_METHOD, {
    params: () => ({}),
    rows: "workflows",
  }),
  // ---- spec 1.1 (#1976)
  "runs.countByTime": runsCountByTime,
  "plan.dependencies": listResolver("plan.dependencies", DEPENDENCIES_LIST_METHOD, {
    params: (params) => pick(params, ["planId", "status"]),
    rows: "dependencies",
  }),
  // Two bindings over one workflow share one `workflows.get` within a query. Only the top-level
  // graph is read: a node's `fields` and nested graphs never pass the allowlist.
  "workflow.nodes": listResolver("workflow.nodes", WORKFLOWS_GET_METHOD, {
    params: (params) => ({ id: params["workflowId"] }),
    rows: "workflow.nodes",
  }),
  "workflow.edges": listResolver("workflow.edges", WORKFLOWS_GET_METHOD, {
    params: (params) => ({ id: params["workflowId"] }),
    rows: "workflow.edges",
  }),
});

/** The resolver for `source`, or `undefined` for an id this daemon does not know. Own keys only. */
export function uiDataResolver(source: string): UiDataResolver | undefined {
  return Object.hasOwn(UI_DATA_RESOLVERS, source) ? UI_DATA_RESOLVERS[source as UiDataSourceId] : undefined;
}

export type { UiDataRequest };
