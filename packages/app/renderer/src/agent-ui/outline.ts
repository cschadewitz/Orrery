/**
 * A view's nodes, named: what a screen outside the renderer may know about a node (#1972).
 *
 * Comments and Compare point at a view's nodes by id. To say which node they mean in words,
 * they get this and nothing more of it: the node's id, the word for its kind, and its own
 * title or label when its kind has one. Every one of those is drawn as text.
 *
 * The words are this app's, one per catalog kind, and the type holds the table to the catalog:
 * a kind added to `UI_COMPONENTS` does not compile until it has a word here. A node of a kind
 * this app does not draw is "block".
 */
import { UI_PLACEHOLDER_KIND, type UiComponentKind, type UiNode } from "@orrery/protocol";

export interface NodeInfo {
  readonly id: string;
  /** The catalog kind, or `undefined` for a kind this app does not draw. */
  readonly kind: UiComponentKind | undefined;
  /** What the kind is called in a sentence: "table", "status counts", "block". */
  readonly word: string;
  /** The node's own title or label, when its kind has one and the spec gave it. */
  readonly label?: string;
  /** How deep the node sits, the root being 1. */
  readonly depth: number;
}

export const KIND_WORDS: Readonly<Record<UiComponentKind, string>> = {
  stack: "stack",
  grid: "grid",
  section: "section",
  note: "note",
  stat: "figure",
  "status-counts": "status counts",
  "bar-list": "bar list",
  table: "table",
  list: "list",
  "key-value": "key-value list",
  timeline: "timeline",
  "workflow-graph": "workflow graph",
  "dependency-graph": "dependency graph",
};

const UNKNOWN_WORD = "block";

/** The title or label a node carries, for the kinds that have one. */
function labelOf(node: UiNode): string | undefined {
  switch (node.kind) {
    case "section":
      return node.title;
    case "stat":
    case "status-counts":
    case "timeline":
    case "workflow-graph":
    case "dependency-graph":
      return node.label;
    default:
      return undefined;
  }
}

export function describeNode(node: UiNode, depth: number): NodeInfo {
  const kind = node.kind !== UI_PLACEHOLDER_KIND && Object.hasOwn(KIND_WORDS, node.kind) ? node.kind : undefined;
  const label = labelOf(node);
  return {
    id: node.id,
    kind,
    word: kind === undefined ? UNKNOWN_WORD : KIND_WORDS[kind],
    ...(label === undefined ? {} : { label }),
    depth,
  };
}

/** Every node of a read spec in reading order: a node, then its children. */
export function outlineOf(root: UiNode): readonly NodeInfo[] {
  const found: NodeInfo[] = [];
  const walk = (node: UiNode, depth: number): void => {
    found.push(describeNode(node, depth));
    if ("children" in node) for (const child of node.children) walk(child, depth + 1);
  };
  walk(root, 1);
  return found;
}

/** A node in a sentence: its kind's word, then its label, or its id when it has none. */
export const nodeName = (node: NodeInfo): string => `${node.word} ${node.label ?? node.id}`;
