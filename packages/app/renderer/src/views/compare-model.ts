/**
 * Compare two revisions of a view (#1972): which nodes were added, which were removed and
 * which changed, by node id, with the changed props named. Not a picture diff: two specs that
 * read the same are the same, however they would be drawn.
 *
 * Both specs are ones `readSpec` has read, so everything compared is a validated node and
 * nothing here looks at a raw value. A node is the same node when its id is the same.
 *
 * - **Added, removed**: an id only one side has.
 * - **Changed**: an id both have whose own props differ. Each differing prop is named
 *   (`columns`, `title`, `kind`). A container's children are not one of its props: a child that
 *   came or went is named as that child, and its parent is not "changed" for it.
 * - **Moved**: an id both have under another parent, or in another place among the siblings
 *   both sides share. Counted among the changed, and said as "moved".
 * - **Data**: bindings by id, added, removed or changed, with the changed keys named, since a
 *   block can read something else without a prop of its own changing.
 * - **The view**: its title and summary.
 */
import type { UiNode, UiViewSpec } from "@orrery/protocol";
import { describeNode, type NodeInfo } from "../agent-ui/outline.js";

export interface NodeChange {
  readonly node: NodeInfo;
  /** The props whose values differ, in the order the later revision writes them. */
  readonly props: readonly string[];
  /** Under another parent, or elsewhere among the same siblings. */
  readonly moved: boolean;
}

export interface BindingChange {
  readonly id: string;
  readonly props: readonly string[];
}

export interface SpecDiff {
  readonly added: readonly NodeInfo[];
  readonly removed: readonly NodeInfo[];
  readonly changed: readonly NodeChange[];
  readonly bindings: {
    readonly added: readonly string[];
    readonly removed: readonly string[];
    readonly changed: readonly BindingChange[];
  };
  /** The view's own fields that differ: `title`, `summary`. */
  readonly view: readonly string[];
  /** Nothing above differs. */
  readonly same: boolean;
}

export type DiffMark = "added" | "removed" | "changed" | "moved";

/** A value as canonical JSON: keys sorted, so two objects written in another order are equal. */
function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`;
  if (typeof value === "object" && value !== null) {
    const record = value as Record<string, unknown>;
    return `{${Object.keys(record)
      .sort()
      .map((key) => `${JSON.stringify(key)}:${canonical(record[key])}`)
      .join(",")}}`;
  }
  return JSON.stringify(value) ?? "null";
}

interface Placed {
  node: UiNode;
  info: NodeInfo;
  parent: string | undefined;
  children: readonly string[];
}

function place(root: UiNode): Map<string, Placed> {
  const found = new Map<string, Placed>();
  const walk = (node: UiNode, depth: number, parent: string | undefined): void => {
    const children = "children" in node ? node.children : [];
    found.set(node.id, { node, info: describeNode(node, depth), parent, children: children.map((child) => child.id) });
    for (const child of children) walk(child, depth + 1, node.id);
  };
  walk(root, 1, undefined);
  return found;
}

/** The keys of `after` and `before` whose values differ, `skip` left out. */
function differing(before: object, after: object, skip: ReadonlySet<string>): string[] {
  const a = before as Record<string, unknown>;
  const b = after as Record<string, unknown>;
  const keys = [...Object.keys(b), ...Object.keys(a).filter((key) => !Object.hasOwn(b, key))];
  return keys.filter((key) => !skip.has(key) && canonical(a[key]) !== canonical(b[key]));
}

/** The members of `now` that are not in one longest run shared, in order, with `before`. */
function outOfOrder(before: readonly string[], now: readonly string[]): Set<string> {
  const rows = before.length;
  const columns = now.length;
  const length: number[][] = Array.from({ length: rows + 1 }, () => new Array<number>(columns + 1).fill(0));
  for (let i = rows - 1; i >= 0; i--) {
    for (let j = columns - 1; j >= 0; j--) {
      length[i]![j] =
        before[i] === now[j] ? length[i + 1]![j + 1]! + 1 : Math.max(length[i + 1]![j]!, length[i]![j + 1]!);
    }
  }
  const moved = new Set(now);
  for (let i = 0, j = 0; i < rows && j < columns;) {
    if (before[i] === now[j]) {
      moved.delete(now[j]!);
      i += 1;
      j += 1;
    } else if (length[i + 1]![j]! >= length[i]![j + 1]!) i += 1;
    else j += 1;
  }
  return moved;
}

const NODE_SKIP: ReadonlySet<string> = new Set(["id", "children"]);
const NO_SKIP: ReadonlySet<string> = new Set();

/** What differs between two read specs, `before` to `after`. */
export function compareSpecs(before: UiViewSpec, after: UiViewSpec): SpecDiff {
  const was = place(before.root);
  const is = place(after.root);

  const added = [...is.values()].filter((placed) => !was.has(placed.info.id)).map((placed) => placed.info);
  const removed = [...was.values()].filter((placed) => !is.has(placed.info.id)).map((placed) => placed.info);

  /* Moved within a parent both sides have: the siblings both lists share, in each one's order. */
  const moved = new Set<string>();
  for (const [id, now] of is) {
    const then = was.get(id);
    if (then === undefined) continue;
    const shared = (list: readonly string[], other: readonly string[]): string[] =>
      list.filter((child) => other.includes(child));
    for (const child of outOfOrder(shared(then.children, now.children), shared(now.children, then.children))) {
      moved.add(child);
    }
  }

  const changed: NodeChange[] = [];
  for (const [id, now] of is) {
    const then = was.get(id);
    if (then === undefined) continue;
    const props = differing(then.node, now.node, NODE_SKIP);
    const elsewhere = then.parent !== now.parent || moved.has(id);
    if (props.length > 0 || elsewhere) changed.push({ node: now.info, props, moved: elsewhere });
  }

  const wasData = before.data ?? {};
  const isData = after.data ?? {};
  const bindings = {
    added: Object.keys(isData).filter((id) => !Object.hasOwn(wasData, id)),
    removed: Object.keys(wasData).filter((id) => !Object.hasOwn(isData, id)),
    changed: Object.keys(isData)
      .filter((id) => Object.hasOwn(wasData, id))
      .map((id) => ({ id, props: differing(wasData[id]!, isData[id]!, NO_SKIP) }))
      .filter((change) => change.props.length > 0),
  };

  const view = (["title", "summary"] as const).filter((key) => before[key] !== after[key]);
  const same =
    added.length + removed.length + changed.length + view.length === 0 &&
    bindings.added.length + bindings.removed.length + bindings.changed.length === 0;
  return { added, removed, changed, bindings, view, same };
}

/** How each node of one side is marked when it is drawn: the earlier side, or the later. */
export function marksFor(diff: SpecDiff, side: "before" | "after"): ReadonlyMap<string, DiffMark> {
  const marks = new Map<string, DiffMark>();
  for (const node of side === "before" ? diff.removed : diff.added) {
    marks.set(node.id, side === "before" ? "removed" : "added");
  }
  for (const change of diff.changed) marks.set(change.node.id, change.props.length > 0 ? "changed" : "moved");
  return marks;
}
