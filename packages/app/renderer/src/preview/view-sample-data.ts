/**
 * Canned answers for a view's bindings, in the wire's own shape (`UiBindingResult`).
 *
 * The `#preview` gallery and the renderer's tests draw views with no daemon. This makes, for
 * any binding of a spec, the answer a daemon would give in form: the fields its source
 * declares in the protocol's catalog (`UI_DATA_SOURCES`), with their declared types, and
 * rows of fixed values of those types. The values are made from the field's type and the
 * row's position and from nothing else, so a gallery drawn twice is the same picture.
 *
 * It is not a resolver and stands in for none: it reads no params and applies no filter. A
 * source the catalog does not hold is answered `unavailable`, which is also what a daemon
 * older than the spec says.
 */
import {
  AGENT_HEALTH_STATES,
  DISPLAY_STATUSES,
  ITEM_CLASSIFICATIONS,
  uiDataSource,
  type UiBindingResult,
  type UiFieldDefinition,
  type UiResultField,
  type UiRow,
  type UiShapeDefinition,
} from "@orrery/protocol";

/** The instant every canned answer was "read" at. */
export const SAMPLE_AS_OF = "2026-12-10T14:02:00.000Z";

const ID_PREFIX: Readonly<Record<string, string>> = {
  run: "run",
  step: "step",
  gate: "hi",
  workItem: "wi",
  plan: "plan",
};

const NAMES = ["Database schema", "Auth API", "Billing export", "Nightly dependency refresh", "Search index"];
const MACHINE = ["feature-delivery", "bug-fix", "release", "nightly-audit", "docs"];
const TEXT = [
  "Approve the migration plan?",
  "Allow pnpm install in the worktree?",
  "The build passed on the second attempt.",
  "Waiting on a decision about the schema.",
  "Nothing further to do.",
];

const pick = <T>(values: readonly T[], index: number): T => values[index % values.length]!;

/** A ULID-shaped body that differs in its tail, as real ids minted together do. */
const body = (index: number): string => `01JF2Q8ZK4M7N9P3R5T7V9X${String(index + 1).padStart(3, "0")}`;

function value(name: string, field: UiFieldDefinition, index: number): UiRow[string] {
  switch (field.type) {
    case "id": {
      /* A run's id is minted; a workflow's and an agent's are the names their files give them. */
      const prefix = ID_PREFIX[field.idKind ?? ""];
      const named = field.idKind === "workflow" ? pick(MACHINE, index) : `agent-${index + 1}`;
      const id = prefix === undefined ? named : `${prefix}_${body(index)}`;
      return field.nameFrom === undefined ? { id } : { id, name: pick(NAMES, index) };
    }
    case "status":
      return pick(DISPLAY_STATUSES, index);
    case "health":
      return pick(AGENT_HEALTH_STATES, index + 1);
    case "schedule":
      return pick(ITEM_CLASSIFICATIONS, index);
    case "time":
      return new Date(Date.parse(SAMPLE_AS_OF) - (index + 1) * 7 * 60_000).toISOString();
    case "duration":
      return 4_200 + index * 61_000;
    case "count":
      return index * 3 + 1;
    case "machine":
      return name === "host" ? `host-${index + 1}` : pick(MACHINE, index);
    case "text":
      return pick(TEXT, index);
  }
}

function fieldsOf(shape: UiShapeDefinition): Record<string, UiResultField> {
  const fields: Record<string, UiResultField> = {};
  for (const [name, field] of Object.entries(shape.fields)) {
    fields[name] = { type: field.type, ...(field.idKind === undefined ? {} : { idKind: field.idKind }) };
  }
  return fields;
}

function row(shape: UiShapeDefinition, index: number): UiRow {
  const values: UiRow = {};
  for (const [name, field] of Object.entries(shape.fields)) values[name] = value(name, field, index);
  return values;
}

/**
 * The canned answer for a binding of `source`: every shape the source answers in, `count`
 * rows (or groups) each. `count` of zero is an answer with nothing in it.
 */
export function sampleAnswer(source: string, count = 5): UiBindingResult {
  const definition = uiDataSource(source);
  if (definition === undefined) return { state: "unavailable" };
  const { rows, record, groups } = definition.shapes;
  const answer: Extract<UiBindingResult, { state: "ok" }> = {
    state: "ok",
    asOf: SAMPLE_AS_OF,
    refreshOn: [...definition.refreshOn],
  };
  if (rows !== undefined) {
    const shown = Math.min(count, rows.max ?? count);
    answer.rows = {
      fields: fieldsOf(rows),
      items: Array.from({ length: shown }, (_, index) => row(rows, index)),
      total: shown,
      truncated: false,
    };
  }
  if (record !== undefined) answer.record = { fields: fieldsOf(record), values: row(record, 1) };
  if (groups !== undefined) {
    const key = groups.key ?? "";
    answer.groups = {
      fields: fieldsOf(groups),
      key,
      items: Array.from({ length: Math.min(count, groups.max ?? count) }, (_, index) => row(groups, index)),
      truncated: false,
    };
  }
  return answer;
}

/** A canned answer for every binding of a spec's `data`, by binding id. */
export function sampleAnswers(
  data: Readonly<Record<string, { source: string }>>,
  count = 5,
): Record<string, UiBindingResult> {
  return Object.fromEntries(Object.entries(data).map(([id, binding]) => [id, sampleAnswer(binding.source, count)]));
}
