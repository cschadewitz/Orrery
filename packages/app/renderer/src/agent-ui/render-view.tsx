/**
 * `RenderView` — a view spec, drawn.
 *
 * The one place an untrusted spec becomes elements, and the order is the containment:
 *
 * 1. **Read.** `readSpec` measures the raw value against the render budget, checks the
 *    version and the structure. A spec that fails draws one fixed state and nothing of its
 *    own: not its title, not a node.
 * 2. **Walk.** Each node is looked up in the registry by its kind. A kind that is there is
 *    drawn by its one component; a kind that is not draws the placeholder. The walk counts
 *    nodes and depth itself as it goes and stops at the budget, whatever `readSpec` said.
 * 3. **Contain.** Every node is inside its own error boundary, keyed by its id, so a block
 *    that throws costs that block.
 *
 * What cannot happen here, by construction and held by `agent-ui-guard.test.ts`: no string
 * from a spec is parsed as markup, used as a URL, a style or a class name, or evaluated.
 * Spec strings reach the page as text nodes and `title` attributes through the design
 * system's primitives, and as nothing else.
 *
 * Reading and tab order are the spec's order: children are drawn in the order written and no
 * component reorders them. A refresh re-renders with new data and touches nothing else: it
 * never moves focus, and the view is not a live region.
 *
 * **A frame around each node is the screen's, not the view's** (#1972). A screen that points
 * at a view's nodes (Comment, Compare) hands in one component, and each node is drawn inside
 * it. The frame is told the node's id, its kind's word and its label (`outline.ts`) and
 * nothing else of the spec, and what it draws is the screen's own code. Without one, a view
 * is drawn exactly as before.
 */
import { useMemo, type ComponentType, type JSX, type ReactNode } from "react";
import { UI_PLACEHOLDER_KIND, uiNodeDrawnRows, type UiNode } from "@orrery/protocol";
import { StateView } from "../ui/index.js";
import { VIEW_BUDGET } from "./budget.js";
import type { ViewContext } from "./kind.js";
import { NodeBoundary } from "./node-boundary.js";
import { describeNode, type NodeInfo } from "./outline.js";
import { Placeholder } from "./placeholder.js";
import { kindComponent } from "./registry.js";
import { readSpec, type SpecRefusal } from "./spec.js";
import type { ViewData } from "./view-data.js";
import "./agent-ui.css";

/** What a screen draws around each node: the node drawn is its children. */
export type NodeFrame = ComponentType<{ node: NodeInfo; children: ReactNode }>;

export interface RenderViewProps {
  /** The spec, as it arrived. It is read here; nothing upstream is trusted to have done so. */
  spec: unknown;
  /** Each binding's state, from `useViewData`. */
  data: ViewData;
  /** Who designed the revision shown, as the daemon recorded it. Names a note's author. */
  author: string;
  /** Open an `orrery://` URL: where an id cell goes. Absent, nothing in the view is a control. */
  onOpen?: (url: string) => void;
  /** What a time shows: both halves while live, the absolute time otherwise. */
  timeShow?: "both" | "absolute";
  /** The screen's frame around each node (Comment's target, Compare's mark). */
  frame?: NodeFrame | undefined;
}

const REFUSALS: Readonly<Record<SpecRefusal["reason"], { title: string; body: string }>> = {
  invalid: {
    title: "This view cannot be shown",
    body: "Its description is not one Orrery can draw. Nothing from it is shown.",
  },
  "over-budget": {
    title: "This view is too large to show",
    body: "It holds more than one view may. Nothing from it is shown.",
  },
  "unsupported-version": {
    title: "This view needs a different version of Orrery",
    body: "It is written in a version of the view format this app does not read.",
  },
};

/** What the walk has spent. One per render, so every node of a view draws against one count. */
interface Spent {
  nodes: number;
  notes: number;
  graphs: number;
}

function draw(node: UiNode, view: ViewContext, depth: number, spent: Spent, Frame: NodeFrame | undefined): JSX.Element {
  spent.nodes += 1;
  if (node.kind === "note") spent.notes += 1;
  if (node.kind === "workflow-graph" || node.kind === "dependency-graph") spent.graphs += 1;
  let body: ReactNode;
  if (
    spent.nodes > VIEW_BUDGET.nodes ||
    depth > VIEW_BUDGET.depth ||
    spent.notes > VIEW_BUDGET.notes ||
    spent.graphs > VIEW_BUDGET.graphs
  ) {
    body = <Placeholder reason="over-budget" />;
  } else if (node.kind === UI_PLACEHOLDER_KIND) {
    body = <Placeholder reason="unknown-kind" kind={node.of} />;
  } else {
    const Kind = kindComponent(node.kind);
    body =
      Kind === undefined ? (
        <Placeholder reason="unknown-kind" />
      ) : (
        <Kind node={node} view={view}>
          {"children" in node ? node.children.map((child) => draw(child, view, depth + 1, spent, Frame)) : undefined}
        </Kind>
      );
  }
  const bounded = <NodeBoundary attempt={view.data}>{body}</NodeBoundary>;
  return (
    <div key={node.id} className="orrery-agentui__node" data-view-node={node.id}>
      {Frame === undefined ? bounded : <Frame node={describeNode(node, depth)}>{bounded}</Frame>}
    </div>
  );
}

export function RenderView({ spec, data, author, onOpen, timeShow = "both", frame }: RenderViewProps): JSX.Element {
  const reading = useMemo(() => readSpec(spec), [spec]);
  if (!reading.ok) {
    const { title, body } = REFUSALS[reading.reason];
    return <StateView kind="error" title={title} body={body} />;
  }
  const bindings = reading.spec.data;
  /* The second line of defence behind the daemon's own limit: no node draws more rows than its spec budgeted. */
  const drawn = (node: UiNode): number => uiNodeDrawnRows(node, bindings);
  return <ViewTree root={reading.spec.root} view={{ data, author, onOpen, timeShow, drawn }} frame={frame} />;
}

/**
 * The walk, over a tree `readSpec` has read. A screen draws a view with `RenderView`, never
 * with this: it is exported for the test that the walk holds the budget by its own count,
 * with the reading taken away.
 */
export function ViewTree({
  root,
  view,
  frame,
}: {
  root: UiNode;
  view: ViewContext;
  frame?: NodeFrame | undefined;
}): JSX.Element {
  return draw(root, view, 1, { nodes: 0, notes: 0, graphs: 0 }, frame);
}
