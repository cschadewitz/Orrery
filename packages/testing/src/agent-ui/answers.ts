/**
 * A canned `ui.data.query` answer for any spec, as full as its bindings allow (#1975): what a
 * renderer's load and hostile-text tests draw from. The catalog arrives as a parameter
 * (`UI_DATA_SOURCES` from `@orrery/protocol` fits), so this imports nothing.
 *
 * `hostile` fills every name, text and machine cell with `HOSTILE_TEXTS`, raw: the answer of a
 * daemon less trusted than the app, which did not make its text inert. `overfill` answers that
 * many rows whatever the binding asked for: a daemon that ignores a limit.
 */
import { HOSTILE_TEXTS } from "./texts.js";
import type { Json } from "./specs.js";

interface AnswerShape {
  readonly fields: Readonly<Record<string, { readonly type: string; readonly idKind?: string }>>;
  readonly max?: number;
  readonly default?: number;
  readonly key?: string;
}
export type AnswerSources = Readonly<
  Record<
    string,
    {
      readonly shapes: { readonly rows?: AnswerShape; readonly record?: AnswerShape; readonly groups?: AnswerShape };
      readonly refreshOn: readonly string[];
    }
  >
>;

/** The enumerated values an answer cycles through; the protocol's own lists, held equal by its test. */
export const ANSWER_VALUES = {
  status: ["running", "waiting", "succeeded", "failed", "cancelled", "blocked", "held", "stale"],
  health: ["unknown", "ok", "degraded", "down"],
  schedule: ["ready", "running", "waiting", "held", "unschedulable", "done", "failed"],
} as const;
const AS_OF = "2026-12-10T12:00:00.000Z";
const TEXTS = Object.values(HOSTILE_TEXTS);

export function loadAnswer(
  spec: Json,
  sources: AnswerSources,
  options: { hostile?: boolean; overfill?: number } = {},
): Json {
  const text = (index: number, plain: string): string =>
    options.hostile ? TEXTS[index % TEXTS.length]!.slice(0, 200) : plain;
  const cell = (type: string, name: string, index: number): unknown => {
    switch (type) {
      case "id":
        return { id: `${name}_${String(index).padStart(26, "0")}`, name: text(index, `${name} ${index + 1}`) };
      case "status":
      case "health":
      case "schedule":
        return ANSWER_VALUES[type][index % ANSWER_VALUES[type].length];
      case "time":
        return new Date(Date.parse(AS_OF) - index * 60_000).toISOString();
      case "duration":
        return index * 1000;
      case "count":
        return index;
      case "machine":
        return text(index, `${name}-${index + 1}`);
      default:
        return text(index, `${name} ${index + 1}`);
    }
  };
  const fieldsOf = (shape: AnswerShape): Json =>
    Object.fromEntries(
      Object.entries(shape.fields).map(([name, field]) => [
        name,
        { type: field.type, ...(field.idKind ? { idKind: field.idKind } : {}) },
      ]),
    );
  const row = (shape: AnswerShape, index: number): Json =>
    Object.fromEntries(Object.entries(shape.fields).map(([name, field]) => [name, cell(field.type, name, index)]));

  const bindings: Json = {};
  for (const [id, binding] of Object.entries(spec.data as Record<string, { source: string; limit?: number }>)) {
    const source = Object.hasOwn(sources, binding.source) ? sources[binding.source] : undefined;
    if (!source) {
      bindings[id] = { state: "unavailable" };
      continue;
    }
    const { rows, record, groups } = source.shapes;
    const count = options.overfill ?? binding.limit ?? rows?.default ?? rows?.max ?? 0;
    bindings[id] = {
      state: "ok",
      ...(rows
        ? {
            rows: {
              fields: fieldsOf(rows),
              items: Array.from({ length: count }, (_, index) => row(rows, index)),
              total: count * 3,
              truncated: true,
            },
          }
        : {}),
      ...(record ? { record: { fields: fieldsOf(record), values: row(record, 7) } } : {}),
      ...(groups
        ? {
            groups: {
              fields: fieldsOf(groups),
              key: groups.key ?? Object.keys(groups.fields)[0],
              items: Array.from({ length: options.overfill ?? groups.max ?? 0 }, (_, index) => row(groups, index)),
              truncated: false,
            },
          }
        : {}),
      asOf: AS_OF,
      refreshOn: [...source.refreshOn],
    };
  }
  return { viewId: "view_01JZ0000000000000000000000", revision: 1, bindings, asOf: AS_OF };
}
