/**
 * The render budget: how much of anything a view spec may be before the app will look at it.
 *
 * A spec reaches the renderer from a daemon, and the app does not trust that the daemon
 * validated it (a view may come from a daemon less trusted than this app). So before the
 * schema validator runs, and before React sees anything, this measures the raw value and
 * refuses one that is too big, too deep or too wordy to draw responsively. It is the cheap
 * gate in front of the precise one: the validator decides whether a spec is *right*, this
 * decides whether it is *small enough to ask*.
 *
 * Three properties, each tested:
 *
 * - **It never throws and never recurses.** The walk is an explicit stack, so a value nested
 *   ten thousand deep costs ten thousand loop turns and no call stack. Anything that is not
 *   plain JSON (a function, a symbol, a bigint, an object with a prototype of its own) is
 *   refused, not coerced, and so is a value that throws when it is looked at.
 * - **It stops at the first limit.** A hostile value is not measured to its end: the walk
 *   returns as soon as any count passes its limit, so the work done is bounded by the limits
 *   and not by the input.
 * - **It is never stricter than the limits a spec is saved under.** The numbers are the
 *   design's (64 KiB, 200 nodes, depth 8, 16 bindings, 8 columns, bounded strings), and the
 *   byte count is a lower bound of the spec's JSON, so a spec the daemon accepted is never
 *   refused here for size.
 */
import { UI_LIMITS, uiNodeDrawnRows, type UiNode, type UiViewSpec } from "@orrery/protocol";

/**
 * The limits a view is drawn under: the protocol's own (`UI_LIMITS`), so this gate and the
 * validator behind it cannot disagree about a number.
 */
export const VIEW_BUDGET = {
  /** The spec as JSON, in UTF-8. */
  bytes: UI_LIMITS.specBytes,
  /** Component nodes in the tree. */
  nodes: UI_LIMITS.nodes,
  /** Levels of component nodes, the root being the first. */
  depth: UI_LIMITS.depth,
  /** Named data bindings. */
  bindings: UI_LIMITS.bindings,
  /** Columns of one table. */
  columns: UI_LIMITS.columns,
  /** Characters in any one string: a note is the longest a spec may hold. */
  text: UI_LIMITS.noteChars,
  /** Rows of one binding that are drawn, whatever the daemon sent. */
  rows: UI_LIMITS.rows,
  /** Rows of a bar list that are drawn. */
  groups: UI_LIMITS.groups,
  /** Pairs of a key-value that are drawn. */
  pairs: UI_LIMITS.pairs,
  /** Notes in one view that are drawn. */
  notes: UI_LIMITS.notes,
  /** Embedded graphs in one view that are drawn (spec 1.1). */
  graphs: UI_LIMITS.graphs,
  /** Buckets of one timeline that are drawn, whatever the daemon sent (spec 1.1). */
  timeBuckets: UI_LIMITS.timeBuckets,
  /** JSON levels of any kind. Far above what a valid spec nests; here to bound the walk. */
  nesting: 64,
} as const;

export type BudgetCode =
  | "not-a-spec"
  | "too-large"
  | "too-many-nodes"
  | "too-deep"
  | "too-many-bindings"
  | "too-many-columns"
  | "text-too-long";

export type BudgetVerdict =
  { ok: true; nodes: number; depth: number; bytes: number } | { ok: false; code: BudgetCode; limit: number };

const refuse = (code: BudgetCode, limit = 0): BudgetVerdict => ({ ok: false, code, limit });

/** A plain JSON object: `{}` or `Object.create(null)`, and nothing with behaviour of its own. */
function isPlainObject(value: unknown): value is Record<string, unknown> {
  if (typeof value !== "object" || value === null || Array.isArray(value)) return false;
  const prototype: unknown = Object.getPrototypeOf(value);
  return prototype === Object.prototype || prototype === null;
}

/** UTF-8 length without allocating: a lower bound is enough, and a lone surrogate counts as three. */
function utf8Length(text: string): number {
  let bytes = 0;
  for (let i = 0; i < text.length; i++) {
    const unit = text.charCodeAt(i);
    if (unit < 0x80) bytes += 1;
    else if (unit < 0x800) bytes += 2;
    else if (unit >= 0xd800 && unit <= 0xdbff && i + 1 < text.length) {
      bytes += 4;
      i += 1;
    } else bytes += 3;
  }
  return bytes;
}

interface Frame {
  value: unknown;
  /** JSON nesting, the spec being 1. */
  nesting: number;
  /** Component depth of the nearest node at or above this value; 0 outside the tree. */
  depth: number;
  /** This value is an element of some node's `children`: it is a node. */
  node: boolean;
}

/**
 * Measure a value that claims to be a view spec. `ok` means it is small enough to hand to
 * the validator; it says nothing about whether the spec is valid.
 */
export function measureSpec(input: unknown): BudgetVerdict {
  try {
    return measure(input);
  } catch {
    /* Only a value with behaviour of its own (a proxy, a getter that throws) gets here. */
    return refuse("not-a-spec");
  }
}

function measure(input: unknown): BudgetVerdict {
  if (!isPlainObject(input)) return refuse("not-a-spec");

  const data = input["data"];
  if (isPlainObject(data) && Object.keys(data).length > VIEW_BUDGET.bindings) {
    return refuse("too-many-bindings", VIEW_BUDGET.bindings);
  }

  let bytes = 0;
  let nodes = 0;
  let deepest = 0;
  const stack: Frame[] = [];
  for (const [key, value] of Object.entries(input)) {
    bytes += utf8Length(key) + 3;
    stack.push({ value, nesting: 2, depth: key === "root" ? 1 : 0, node: key === "root" });
  }

  while (stack.length > 0) {
    const frame = stack.pop()!;
    const { value, nesting } = frame;
    if (bytes > VIEW_BUDGET.bytes) return refuse("too-large", VIEW_BUDGET.bytes);
    if (nesting > VIEW_BUDGET.nesting) return refuse("too-deep", VIEW_BUDGET.depth);

    if (typeof value === "string") {
      if (value.length > VIEW_BUDGET.text) return refuse("text-too-long", VIEW_BUDGET.text);
      bytes += utf8Length(value) + 2;
      continue;
    }
    if (value === null || typeof value === "boolean") {
      bytes += 4;
      continue;
    }
    if (typeof value === "number") {
      if (!Number.isFinite(value)) return refuse("not-a-spec");
      bytes += 1;
      continue;
    }
    if (Array.isArray(value)) {
      bytes += 1 + value.length;
      /* Before its elements are queued: an array of a million of anything is refused here. */
      if (bytes > VIEW_BUDGET.bytes) return refuse("too-large", VIEW_BUDGET.bytes);
      /* Elements are pushed in reverse so they are measured in source order. */
      for (let i = value.length - 1; i >= 0; i--) {
        stack.push({ value: value[i], nesting: nesting + 1, depth: frame.depth, node: false });
      }
      continue;
    }
    if (!isPlainObject(value)) return refuse("not-a-spec");

    if (frame.node) {
      nodes += 1;
      if (nodes > VIEW_BUDGET.nodes) return refuse("too-many-nodes", VIEW_BUDGET.nodes);
      if (frame.depth > VIEW_BUDGET.depth) return refuse("too-deep", VIEW_BUDGET.depth);
      deepest = Math.max(deepest, frame.depth);
    }
    bytes += 2;
    for (const [key, child] of Object.entries(value)) {
      bytes += utf8Length(key) + 3;
      if (frame.node && key === "children" && Array.isArray(child)) {
        bytes += 1 + child.length;
        if (child.length > VIEW_BUDGET.nodes) return refuse("too-many-nodes", VIEW_BUDGET.nodes);
        for (let i = child.length - 1; i >= 0; i--) {
          stack.push({ value: child[i], nesting: nesting + 2, depth: frame.depth + 1, node: true });
        }
        continue;
      }
      if (frame.node && key === "columns" && Array.isArray(child) && child.length > VIEW_BUDGET.columns) {
        return refuse("too-many-columns", VIEW_BUDGET.columns);
      }
      stack.push({ value: child, nesting: nesting + 1, depth: frame.depth, node: false });
    }
  }

  if (bytes > VIEW_BUDGET.bytes) return refuse("too-large", VIEW_BUDGET.bytes);
  return { ok: true, nodes, depth: deepest, bytes };
}

/**
 * The most rows `node` draws: what the validator counted for it against the view's row budget
 * (`uiNodeDrawnRows`, #1975), and never more than one block's own ceiling. A table, list or
 * bar-list slices what the daemon sent to this after decoding it, so surplus rows in an
 * answer are not drawn.
 */
export function drawnCap(node: UiNode, bindings: UiViewSpec["data"], ceiling: number): number {
  const counted = uiNodeDrawnRows(node, bindings);
  return Number.isFinite(counted) ? Math.max(0, Math.min(counted, ceiling)) : 0;
}
