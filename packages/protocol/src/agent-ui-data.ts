/**
 * Agent-designed UI: the shape of a binding's answer (#1965; the method that carries it,
 * `ui.data.query`, arrives with #1968 in protocol 2.142). ADR 0016.
 *
 * It is defined with the contract, ahead of the method, because two hosts are written against
 * it at once: the daemon's resolvers produce it and the app's renderer draws it from canned
 * answers (`fixtures/agent-ui-v1/data/`).
 *
 * A binding answers on its own: `ok` with the shapes its source has, `forbidden` (the caller
 * lacks the permission the source's method needs), `not-found` (a named run or plan the caller
 * cannot see, the same answer as one that does not exist) or `unavailable` (this daemon does
 * not know the source, or could not read it). An answer is self-describing: each shape lists
 * its fields with their types once, then values by field name, so a reader that does not have
 * the catalog entry (an older app, another renderer) still knows what each value is.
 *
 * A value is a string (status, health, schedule, time, machine, text), a number (duration in
 * milliseconds, count), `{ id, name? }` (a typed id) or `null` when the read model has none.
 * Nothing else: no nested data, no markup, no URL. `readUiCell` turns a value and its field
 * into a typed cell and answers `undefined` for anything that does not fit its type.
 *
 * Node-free: the renderer bundles this module.
 */
import { z } from "zod";
import { AGENT_HEALTH_STATES, type AgentHealthState } from "./agents.js";
import { ITEM_CLASSIFICATIONS, type ItemClassification } from "./plan.js";
import { DISPLAY_STATUSES, type DisplayStatus } from "./status.js";
import { UI_ID_KINDS, type UiIdKind } from "./agent-ui-catalog.js";
import { UI_DATA_LIMITS, UI_LIMITS, UiFieldNameSchema, UiIdSchema } from "./agent-ui-limits.js";

/** Reserved for #1968: the one method that turns a stored revision's bindings into values. */
export const UI_DATA_QUERY_METHOD = "ui.data.query";

export const UiCellValueSchema = z.union([
  z.string().max(1024),
  z.number(),
  z.strictObject({ id: z.string().min(1).max(512), name: z.string().max(UI_DATA_LIMITS.cellChars).optional() }),
  z.null(),
]);
export type UiCellValue = z.infer<typeof UiCellValueSchema>;

/**
 * A field as an answer describes it. `type` is open text on purpose: a newer daemon may send a
 * type this reader does not know, and the reader then draws nothing for that field.
 */
export const UiResultFieldSchema = z.object({
  type: z.string().min(1).max(40),
  idKind: z.string().min(1).max(40).optional(),
});
export type UiResultField = z.infer<typeof UiResultFieldSchema>;

const Fields = z.record(UiFieldNameSchema, UiResultFieldSchema);
/** One row, record or group: values by field name. A field with no value is absent or `null`. */
export const UiRowSchema = z.record(UiFieldNameSchema, UiCellValueSchema);
export type UiRow = z.infer<typeof UiRowSchema>;

/**
 * The one object every row of an answer belongs to (2.188): the run whose steps these are, the
 * workflow whose nodes. `idKind` is open text, as a field's type is: a reader links the kinds it
 * knows and ignores the rest. A run also names the workflow it ran, so a reader can tell whether
 * its steps are steps at the nodes of the workflow it draws: node ids are unique only within one.
 */
export const UiSubjectSchema = z.object({
  idKind: z.string().min(1).max(40),
  id: z.string().min(1).max(512),
  /** With `idKind: "run"`: the id of the workflow the run ran, as the daemon read it. */
  workflowId: z.string().min(1).max(512).optional(),
});
export type UiSubject = z.infer<typeof UiSubjectSchema>;

export const UiRowsDataSchema = z.object({
  fields: Fields,
  /** As the daemon read it, never as the spec wrote it. Absent from most sources and from a daemon without 2.188. */
  subject: UiSubjectSchema.optional(),
  items: z.array(UiRowSchema).max(UI_LIMITS.rows),
  /** How many rows match for this caller, before the row limit: what `$count` shows. */
  total: z.number().int().nonnegative(),
  /** True when rows were left out for the row limit or the byte limit. */
  truncated: z.boolean(),
});
export type UiRowsData = z.infer<typeof UiRowsDataSchema>;

export const UiRecordDataSchema = z.object({ fields: Fields, values: UiRowSchema });
export type UiRecordData = z.infer<typeof UiRecordDataSchema>;

export const UiGroupsDataSchema = z.object({
  fields: Fields,
  /** The field a group is keyed by. */
  key: UiFieldNameSchema,
  items: z.array(UiRowSchema).max(UI_LIMITS.rows),
  truncated: z.boolean(),
});
export type UiGroupsData = z.infer<typeof UiGroupsDataSchema>;

export const UI_BINDING_STATES = ["ok", "forbidden", "not-found", "unavailable"] as const;
export type UiBindingState = (typeof UI_BINDING_STATES)[number];

export const UiBindingResultSchema = z.discriminatedUnion("state", [
  z.object({
    state: z.literal("ok"),
    rows: UiRowsDataSchema.optional(),
    record: UiRecordDataSchema.optional(),
    groups: UiGroupsDataSchema.optional(),
    /** The daemon's clock when it read the source. */
    asOf: z.string().max(64),
    /** Notifications after which a client asks again, at most once a second a binding. */
    refreshOn: z.array(z.string().max(80)).max(16),
  }),
  z.object({
    state: z.literal("forbidden"),
    /** The permission the source's method needs, so a screen can say what is missing. */
    permission: z.string().max(80).optional(),
  }),
  z.object({ state: z.literal("not-found") }),
  z.object({ state: z.literal("unavailable") }),
]);
export type UiBindingResult = z.infer<typeof UiBindingResultSchema>;

/**
 * `ui.data.query`'s params: a revision of a view the caller owns, and optionally which of its
 * bindings to answer (all of them when absent). A caller cannot send a source or params of its
 * own: only queries that sit in a stored, validated revision can run.
 */
export const UiDataQueryParamsSchema = z.strictObject({
  viewId: z.string().min(1).max(200),
  revision: z.number().int().positive(),
  bindings: z.array(UiIdSchema).min(1).max(UI_LIMITS.bindings).optional(),
});
export type UiDataQueryParams = z.infer<typeof UiDataQueryParamsSchema>;

export const UiDataQueryResultSchema = z.object({
  viewId: z.string(),
  revision: z.number().int().positive(),
  /** One answer per binding asked for, by binding id. */
  bindings: z.record(UiIdSchema, UiBindingResultSchema),
  asOf: z.string(),
});
export type UiDataQueryResult = z.infer<typeof UiDataQueryResultSchema>;

/** A value with its type, as a renderer draws it. */
export type UiCell =
  | { type: "id"; idKind: UiIdKind; id: string; name?: string }
  | { type: "status"; value: DisplayStatus }
  | { type: "health"; value: AgentHealthState }
  | { type: "schedule"; value: ItemClassification }
  | { type: "time"; value: string }
  | { type: "duration"; ms: number }
  | { type: "count"; value: number }
  | { type: "machine"; value: string }
  | { type: "text"; value: string };

const isOneOf = <T extends string>(values: readonly T[], value: unknown): value is T =>
  typeof value === "string" && (values as readonly string[]).includes(value);

/**
 * The typed cell for `value` under `field`, or `undefined` when there is no value, the field's
 * type is one this reader does not know, or the value does not fit its type. Never throws.
 */
export function readUiCell(field: UiResultField | undefined, value: unknown): UiCell | undefined {
  if (!field || value === null || value === undefined) return undefined;
  switch (field.type) {
    case "id": {
      if (typeof value !== "object" || Array.isArray(value)) return undefined;
      const { id, name } = value as { id?: unknown; name?: unknown };
      if (typeof id !== "string" || id.length === 0 || !isOneOf(UI_ID_KINDS, field.idKind)) return undefined;
      return { type: "id", idKind: field.idKind, id, ...(typeof name === "string" && name ? { name } : {}) };
    }
    case "status":
      return isOneOf(DISPLAY_STATUSES, value) ? { type: "status", value } : undefined;
    case "health":
      return isOneOf(AGENT_HEALTH_STATES, value) ? { type: "health", value } : undefined;
    case "schedule":
      return isOneOf(ITEM_CLASSIFICATIONS, value) ? { type: "schedule", value } : undefined;
    case "time":
      return typeof value === "string" && !Number.isNaN(Date.parse(value)) ? { type: "time", value } : undefined;
    case "duration":
      return typeof value === "number" && Number.isFinite(value) && value >= 0
        ? { type: "duration", ms: value }
        : undefined;
    case "count":
      return typeof value === "number" && Number.isInteger(value) && value >= 0 ? { type: "count", value } : undefined;
    case "machine":
      return typeof value === "string" ? { type: "machine", value } : undefined;
    case "text":
      return typeof value === "string" ? { type: "text", value } : undefined;
    default:
      return undefined;
  }
}
