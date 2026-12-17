/**
 * Projection by allowlist (#1968): a read model's row becomes the cells its catalog entry
 * declares, and nothing else. A field the entry does not name never leaves the daemon through a
 * view, whatever the read model holds beside it.
 *
 * Every cell is typed by the catalog and checked here: an id is `{ id, name? }`, a status is one
 * of the eight, a time parses, a count is a whole number. A value that does not fit its type is
 * left out rather than passed along, and every name and machine word goes through `uiInertText`
 * (NFC, invisible characters out, one line, cut to a bound), so a string the engine recorded from
 * somewhere else is drawn as inert text.
 */
import {
  AGENT_HEALTH_STATES,
  DISPLAY_STATUSES,
  ITEM_CLASSIFICATIONS,
  UI_DATA_LIMITS,
  uiInertText,
  type UiCellValue,
  type UiFieldDefinition,
  type UiResultField,
  type UiRow,
  type UiShapeDefinition,
} from "@orrery/protocol";

/** The longest id a cell carries (`UiCellValueSchema`). A longer one is not an id Orrery minted. */
const ID_MAX = 512;
/** The longest instant a cell carries; an ISO 8601 time is far shorter. */
const TIME_MAX = 64;

const ENUMS: Readonly<Record<string, readonly string[]>> = {
  status: DISPLAY_STATUSES,
  health: AGENT_HEALTH_STATES,
  schedule: ITEM_CLASSIFICATIONS,
};

/** The value at a dotted path of own, plain properties; `undefined` when any step is missing. */
export function valueAt(model: unknown, path: string): unknown {
  let value = model;
  for (const key of path.split(".")) {
    if (value === null || typeof value !== "object" || Array.isArray(value) || !Object.hasOwn(value, key))
      return undefined;
    value = (value as Record<string, unknown>)[key];
  }
  return value;
}

/** `value` as the cell of a field of `type`, or `undefined` when it does not fit. */
export function typedCell(
  field: Pick<UiFieldDefinition, "type">,
  value: unknown,
  name?: unknown,
): UiCellValue | undefined {
  if (value === null || value === undefined) return undefined;
  switch (field.type) {
    case "id": {
      if (typeof value !== "string" || value.length === 0 || value.length > ID_MAX) return undefined;
      const label = typeof name === "string" ? uiInertText(name) : "";
      return label ? { id: value, name: label } : { id: value };
    }
    case "status":
    case "health":
    case "schedule":
      return typeof value === "string" && ENUMS[field.type]!.includes(value) ? value : undefined;
    case "time":
      return typeof value === "string" && value.length <= TIME_MAX && !Number.isNaN(Date.parse(value))
        ? value
        : undefined;
    case "duration":
      return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : undefined;
    case "count":
      return typeof value === "number" && Number.isSafeInteger(value) && value >= 0 ? value : undefined;
    case "machine":
    case "text": {
      if (typeof value !== "string") return undefined;
      const text = uiInertText(value, UI_DATA_LIMITS.cellChars);
      return text ? text : undefined;
    }
  }
}

/** One declared field of `model`, read where the catalog says it is. */
function cellOf(field: UiFieldDefinition, model: unknown): UiCellValue | undefined {
  if (field.from === undefined) return undefined;
  const value = valueAt(model, field.from);
  if (field.derive === "length") return Array.isArray(value) ? value.length : undefined;
  return typedCell(field, value, field.nameFrom === undefined ? undefined : valueAt(model, field.nameFrom));
}

/** `model` through the shape's allowlist: only declared fields, only values that fit their type. */
export function projectRow(shape: UiShapeDefinition, model: unknown): UiRow {
  const row: UiRow = {};
  for (const [name, field] of Object.entries(shape.fields)) {
    const cell = cellOf(field, model);
    if (cell !== undefined) row[name] = cell;
  }
  return row;
}

/** A shape's fields as an answer describes them: the type of each, and what an id names. */
export function resultFields(shape: UiShapeDefinition): Record<string, UiResultField> {
  return Object.fromEntries(
    Object.entries(shape.fields).map(([name, field]) => [
      name,
      { type: field.type, ...(field.idKind ? { idKind: field.idKind } : {}) },
    ]),
  );
}
