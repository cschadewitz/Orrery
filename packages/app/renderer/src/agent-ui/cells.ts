/**
 * From a value the daemon sent to the one typed cell the design system draws (`DataCell`).
 *
 * **The field's type decides how a value is drawn, never the spec.** An answer lists each
 * field's type beside its values, and `readUiCell` (from `@orrery/protocol`) turns a value
 * and its field into a typed cell or into nothing: a status that is not one of the eight, a
 * time that does not parse, an id with no kind, a type this app does not know are all "no
 * value", which the design system draws as a dash. Nothing is coerced into looking like data
 * it is not (rule 12), and nothing a spec says (`as`) can make a machine string a status
 * chip: the validator already refuses an `as` its field's type does not allow, and this side
 * does not read `as` at all.
 *
 * An id is the only cell that can be a control, and only when its kind has a route
 * (`links.ts`): the URL is built from the typed id, never from anything in a spec.
 */
import { OBJECT_KINDS, type ObjectKind, type ScheduleClass } from "@orrery/design";
import { SCHEDULE_CLASSES } from "@orrery/design";
import { readUiCell, type UiResultField, type UiSubject } from "@orrery/protocol";
import type { DataCell } from "../ui/index.js";
import { objectUrl, stepOfUrl, workflowNodeOfUrl } from "./links.js";

export interface CellContext {
  /** Open an `orrery://` URL. Absent, an id cell is drawn and is not a control. */
  readonly onOpen?: ((url: string) => void) | undefined;
  /** What a time shows: both halves while live, the absolute time otherwise. */
  readonly timeShow: "both" | "absolute";
}

const NONE: DataCell = { as: "none" };

const isOneOf = <T extends string>(set: readonly T[], value: string): value is T =>
  (set as readonly string[]).includes(value);

/** The typed cell for `value` under `field`. `noun` is what a count counts, when the node says. */
export function toCell(
  field: UiResultField | undefined,
  value: unknown,
  context: CellContext,
  noun?: string,
): DataCell {
  const cell = readUiCell(field, value);
  if (cell === undefined) return NONE;
  switch (cell.type) {
    case "id": {
      const url = objectUrl(cell.id, cell.idKind);
      const open = context.onOpen;
      return {
        as: "object",
        id: cell.id,
        ...(cell.name === undefined ? {} : { name: cell.name }),
        ...(isOneOf<ObjectKind>(OBJECT_KINDS, cell.idKind) ? { kind: cell.idKind } : {}),
        ...(url === undefined || open === undefined ? {} : { onOpen: () => open(url) }),
      };
    }
    case "status":
      return { as: "status", status: cell.value };
    case "health":
      return { as: "health", health: cell.value };
    case "schedule":
      if (isOneOf<ScheduleClass>(SCHEDULE_CLASSES, cell.value)) return { as: "schedule", classification: cell.value };
      /* The two classifications that are outcomes, not places in the schedule, are statuses. */
      return { as: "status", status: cell.value === "done" ? "succeeded" : "failed" };
    case "time":
      return { as: "time", at: new Date(cell.value), show: context.timeShow };
    case "duration":
      return { as: "duration", ms: cell.ms };
    case "count":
      return noun === undefined
        ? { as: "machine", text: String(cell.value) }
        : { as: "count", value: cell.value, noun };
    case "machine":
      return cell.value === "" ? NONE : { as: "machine", text: cell.value };
    case "text":
      return cell.value === "" ? NONE : { as: "text", text: cell.value };
  }
}

/** A whole count under `field`, or `undefined`: what a stat, a bar and a status count read. */
export function countOf(field: UiResultField | undefined, value: unknown): number | undefined {
  const cell = readUiCell(field, value);
  return cell?.type === "count" ? cell.value : undefined;
}

/** The words of a value, for a bar's label: `machine` says whether they are Orrery's string. */
export function wordsOf(
  field: UiResultField | undefined,
  value: unknown,
): { text: string; machine: boolean } | undefined {
  const cell = readUiCell(field, value);
  switch (cell?.type) {
    case "text":
      return cell.value === "" ? undefined : { text: cell.value, machine: false };
    case "machine":
    case "status":
    case "health":
    case "schedule":
      return cell.value === "" ? undefined : { text: cell.value, machine: true };
    case "id":
      return cell.name === undefined ? undefined : { text: cell.name, machine: false };
    case "count":
      return { text: String(cell.value), machine: true };
    default:
      return undefined;
  }
}

/** A column of numbers is set to the right. */
export const isNumeric = (field: UiResultField | undefined): boolean =>
  field?.type === "duration" || field?.type === "count";

/** Orrery's own string under `field`, or `undefined` when there is none: a graph's node id, an edge's end. */
export function machineOf(field: UiResultField | undefined, value: unknown): string | undefined {
  const cell = readUiCell(field, value);
  return cell?.type === "machine" && cell.value !== "" ? cell.value : undefined;
}

/** A typed id under `field`, with the name the daemon sent beside it, or `undefined`. */
export function idOf(
  field: UiResultField | undefined,
  value: unknown,
): { id: string; idKind: string; name?: string } | undefined {
  const cell = readUiCell(field, value);
  if (cell?.type !== "id") return undefined;
  return { id: cell.id, idKind: cell.idKind, ...(cell.name === undefined ? {} : { name: cell.name }) };
}

/**
 * What opens the object a typed id names, or `undefined` when nothing does: the id's kind has
 * no route, the route table does not resolve it, or the view was given nothing to open with.
 */
export function openerOf(id: string, idKind: string, context: CellContext): (() => void) | undefined {
  const url = objectUrl(id, idKind);
  const open = context.onOpen;
  return url === undefined || open === undefined ? undefined : () => open(url);
}

/** What opening a workflow graph's node does, and the words of the control that does it. */
export interface NodeOpener {
  readonly words: string;
  readonly follow: () => void;
}

/**
 * Whether `run` ran `workflow`, by the ids the daemon read for each: `undefined` when it did not
 * say enough to tell.
 */
export function ranWorkflow(run: UiSubject | undefined, workflow: UiSubject | undefined): boolean | undefined {
  if (run?.idKind !== "run" || run.workflowId === undefined || workflow?.idKind !== "workflow") return undefined;
  return run.workflowId === workflow.id;
}

/**
 * Open what a node of a workflow graph stands for (#2253): the step `run` made at it when `step`
 * says it made one, else the node in `workflow`. Both owners are the answers' own `subject`.
 * A step is offered only when the daemon said the run ran this very workflow: two workflows may
 * each have a node called `build`.
 * `undefined` when neither has an address, or the view was given nothing to open with.
 */
export function nodeOpenerOf(
  nodeId: string,
  step: { readonly attempt: number | undefined } | undefined,
  owners: { readonly run: UiSubject | undefined; readonly workflow: UiSubject | undefined },
  context: CellContext,
): NodeOpener | undefined {
  const go = context.onOpen;
  if (go === undefined) return undefined;
  const made =
    step === undefined || ranWorkflow(owners.run, owners.workflow) !== true
      ? undefined
      : stepOfUrl(owners.run, nodeId, step.attempt);
  if (made !== undefined) return { words: "Open step", follow: () => go(made) };
  const node = workflowNodeOfUrl(owners.workflow, nodeId);
  return node === undefined ? undefined : { words: "Open in workflow", follow: () => go(node) };
}
