/**
 * The specs at each limit of view spec v1, built rather than written by hand (#1965). The files
 * under `fixtures/agent-ui-v1/limits/` are exactly what these builders return: the spec test
 * fails when they differ, and `ORRERY_WRITE_FIXTURES=1` rewrites them.
 */
import { UI_LIMITS, canonicalJson, utf8Bytes } from "@orrery/protocol";

type Json = Record<string, unknown>;
const VERSION = { major: 1, minor: 0 };
const SLOTS = { slots: { source: "agents.sessionSlots" } };
const stat = (id: string): Json => ({
  id,
  kind: "stat",
  label: "Agent sessions in use",
  value: { data: "slots", field: "inUse" },
});
const view = (title: string, data: Json, root: Json): Json => ({ spec: VERSION, title, data, root });

/** A root stack and `count - 1` stats under it. */
function nodes(count: number): Json {
  return view(`${count} components`, SLOTS, {
    id: "root",
    kind: "stack",
    children: Array.from({ length: count - 1 }, (_, index) => stat(`stat-${index + 1}`)),
  });
}

/** `levels` levels of nesting: stacks, with one stat at the bottom. */
function depth(levels: number): Json {
  let node = stat("leaf");
  for (let level = levels - 1; level >= 1; level--) node = { id: `level-${level}`, kind: "stack", children: [node] };
  return view(`${levels} levels`, SLOTS, node);
}

function bindings(count: number): Json {
  const ids = Array.from({ length: count }, (_, index) => `runs${index + 1}`);
  return view(
    `${count} bindings`,
    Object.fromEntries(ids.map((id) => [id, { source: "runs.list", limit: UI_LIMITS.rows }])),
    {
      id: "root",
      kind: "stack",
      children: ids.map((id) => ({
        id: `count-${id}`,
        kind: "stat",
        label: "Runs",
        value: { data: id, field: "$count" },
        noun: "run",
      })),
    },
  );
}

const RUN_FIELDS = ["run", "status", "workflowId", "waitingOn", "createdAt", "startedAt", "durationMs", "agentId"];
const wide = (id: string, labelChars: number): Json => ({
  id,
  kind: "table",
  data: "runs",
  empty: "e".repeat(UI_LIMITS.emptyChars),
  columns: RUN_FIELDS.slice(0, UI_LIMITS.columns).map((field) => ({ field, label: "L".repeat(labelChars) })),
});

/** Rows each table of the byte-limit specs draws: a hundred such tables are within the render budget. */
const BYTES_ROWS = Math.floor(UI_LIMITS.drawnRows / 100);

/** The longest strings and widest table a spec may hold, each exactly at its limit. */
function strings(): Json {
  return {
    spec: VERSION,
    title: "T".repeat(UI_LIMITS.titleChars),
    summary: "s".repeat(UI_LIMITS.summaryChars),
    data: { runs: { source: "runs.list" }, byWorkflow: { source: "runs.countByWorkflow" } },
    root: {
      id: `r${"o".repeat(UI_LIMITS.idChars - 1)}`,
      kind: "stack",
      children: [
        {
          id: "section",
          kind: "section",
          title: "S".repeat(UI_LIMITS.labelChars),
          children: [wide("table", UI_LIMITS.labelChars)],
        },
        ...Array.from({ length: UI_LIMITS.notes }, (_, index) => ({
          id: `note-${index + 1}`,
          kind: "note",
          text: Array.from({ length: UI_LIMITS.noteLines }, () =>
            "n".repeat(UI_LIMITS.noteChars / UI_LIMITS.noteLines - 1),
          ).join("\n"),
        })),
        {
          id: "bars",
          kind: "bar-list",
          data: "byWorkflow",
          label: { field: "workflowId" },
          value: { field: "count" },
          noun: "n".repeat(UI_LIMITS.nounChars),
        },
        {
          id: "grid-1",
          kind: "grid",
          columns: UI_LIMITS.gridColumns,
          children: [{ id: "grid-2", kind: "grid", columns: 1, children: [wide("inner", 4)] }],
        },
      ],
    },
  };
}

/**
 * Wide tables until the spec is the largest that fits (`over: false`) or the first that does not.
 * The binding asks for few rows, so that many tables stay within the render budget
 * (`UI_LIMITS.drawnRows`, #1975) and bytes are the only limit in play.
 */
function bytes(over: boolean): Json {
  const build = (tables: number, pad: number): Json =>
    view(
      over ? "One table too many" : "As large as a spec gets",
      { runs: { source: "runs.list", limit: BYTES_ROWS } },
      {
        id: "root",
        kind: "stack",
        children: [
          ...Array.from({ length: tables }, (_, index) => wide(`table-${index + 1}`, UI_LIMITS.labelChars)),
          { id: "pad", kind: "section", title: "p".repeat(pad), children: [wide("last", 1)] },
        ],
      },
    );
  const size = (spec: Json) => utf8Bytes(canonicalJson(spec));
  let tables = 0;
  while (size(build(tables + 1, 1)) <= UI_LIMITS.specBytes) tables += 1;
  if (over) return build(tables + 1, 1);
  let pad = 1;
  while (pad < UI_LIMITS.labelChars && size(build(tables, pad + 1)) <= UI_LIMITS.specBytes) pad += 1;
  return build(tables, pad);
}

export interface LimitFixture {
  file: string;
  valid: boolean;
  /** For an invalid one: the issue codes it must produce, sorted. */
  codes?: string[];
  build: () => Json;
}

export const LIMIT_FIXTURES: LimitFixture[] = [
  { file: "limits/nodes-at-limit.json", valid: true, build: () => nodes(UI_LIMITS.nodes) },
  { file: "limits/nodes-over.json", valid: false, codes: ["too-many-nodes"], build: () => nodes(UI_LIMITS.nodes + 1) },
  { file: "limits/depth-at-limit.json", valid: true, build: () => depth(UI_LIMITS.depth) },
  { file: "limits/depth-over.json", valid: false, codes: ["too-deep"], build: () => depth(UI_LIMITS.depth + 1) },
  { file: "limits/bindings-at-limit.json", valid: true, build: () => bindings(UI_LIMITS.bindings) },
  {
    file: "limits/bindings-over.json",
    valid: false,
    codes: ["too-many-bindings"],
    build: () => bindings(UI_LIMITS.bindings + 1),
  },
  { file: "limits/strings-at-limit.json", valid: true, build: strings },
  { file: "limits/bytes-at-limit.json", valid: true, build: () => bytes(false) },
  { file: "limits/bytes-over.json", valid: false, codes: ["too-large"], build: () => bytes(true) },
];
