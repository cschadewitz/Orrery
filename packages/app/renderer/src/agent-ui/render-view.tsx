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
 */
import { useMemo, type JSX, type ReactNode } from "react";
import { UI_PLACEHOLDER_KIND, type UiNode } from "@orrery/protocol";
import { StateView } from "../ui/index.js";
import { VIEW_BUDGET } from "./budget.js";
import type { ViewContext } from "./kind.js";
import { NodeBoundary } from "./node-boundary.js";
import { Placeholder } from "./placeholder.js";
import { kindComponent } from "./registry.js";
import { readSpec, type SpecRefusal } from "./spec.js";
import type { ViewData } from "./view-data.js";
import "./agent-ui.css";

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
}

function draw(node: UiNode, view: ViewContext, depth: number, spent: Spent): JSX.Element {
  spent.nodes += 1;
  if (node.kind === "note") spent.notes += 1;
  let body: ReactNode;
  if (spent.nodes > VIEW_BUDGET.nodes || depth > VIEW_BUDGET.depth || spent.notes > VIEW_BUDGET.notes) {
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
          {"children" in node ? node.children.map((child) => draw(child, view, depth + 1, spent)) : undefined}
        </Kind>
      );
  }
  return (
    <div key={node.id} className="orrery-agentui__node" data-view-node={node.id}>
      <NodeBoundary attempt={view.data}>{body}</NodeBoundary>
    </div>
  );
}

export function RenderView({ spec, data, author, onOpen, timeShow = "both" }: RenderViewProps): JSX.Element {
  const reading = useMemo(() => readSpec(spec), [spec]);
  if (!reading.ok) {
    const { title, body } = REFUSALS[reading.reason];
    return <StateView kind="error" title={title} body={body} />;
  }
  return <ViewTree root={reading.spec.root} view={{ data, bindings: reading.spec.data, author, onOpen, timeShow }} />;
}

/**
 * The walk, over a tree `readSpec` has read. A screen draws a view with `RenderView`, never
 * with this: it is exported for the test that the walk holds the budget by its own count,
 * with the reading taken away.
 */
export function ViewTree({ root, view }: { root: UiNode; view: ViewContext }): JSX.Element {
  return draw(root, view, 1, { nodes: 0, notes: 0 });
}
