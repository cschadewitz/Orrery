/**
 * `GraphFigure` — a graph drawn read-only inside a view (#1976): a workflow's graph or a plan's
 * dependency graph, as a block among other blocks.
 *
 * It is the two canvases' drawing (`workflow/workflow-canvas.tsx`, `plan/dependency-graph.tsx`)
 * with the hands taken off, and it shares their parts rather than copying them: `layoutGraph`
 * for the layers, `useCanvasView` for zoom and pan, `CanvasControls` and `GraphMinimap` in the
 * corner, the canvas's own classes for the scene, and whichever node the caller draws
 * (`WorkflowNode`, `DependencyNode`) in each box.
 *
 * **A window, not the graph's height.** The drawing is read through a window of
 * `view-graph-height` and is panned and zoomed inside it; a graph larger than the window
 * opens fitted. A view may hold four of these, and none of them can push the rest out of reach.
 *
 * **One tab stop, and the keys are the figure's own.** The window is a `listbox` of nodes with
 * `aria-activedescendant`, as its originals are: the arrows move the selection along a layer
 * and across layers, `Enter` opens the selected node's object, `+`, `-` and `0` zoom, and `⇧`
 * with an arrow pans. They are answered here and not registered on the keyboard map: the map
 * takes one binding per key per scope, and there may be several figures on screen (and Compare
 * draws a view twice).
 *
 * **Never the only way to read it.** Under the window the selected node is printed in full
 * (the caller's `readout`), and "Show as a table" draws every node as a row of a `DataTable`
 * with what it leads to in words: the drawing's text equivalent. An edge's kind is its stroke
 * and its state its colour, as on the plan graph (rule 4), and both are words in the table.
 *
 * **Nothing is moved, added or removed.** There is no drag, no edit and no selection that
 * leaves the figure. The direction and the minimap are this figure's while it is on screen and
 * are not written to anybody's preferences.
 *
 * The graph given is drawn as given, within reason: a second node with an id already seen is
 * left out, as is an edge with an end that is not a node. Ids never reach the DOM as ids or
 * classes: a box's DOM id is its position.
 */
import {
  useCallback,
  useId,
  useMemo,
  useRef,
  useState,
  type JSX,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from "react";
import { GRAPH_GEOMETRY, type DependencyState, type RunStatus } from "@orrery/design";
import {
  DEFAULT_DIRECTION,
  labelTransform,
  layoutGraph,
  stepSelection,
  type Arrow,
  type GraphMetrics,
  type LayoutDirection,
} from "../workflow/layout.js";
import { Button } from "./button.js";
import { CanvasControls } from "./canvas-controls.js";
import { counted } from "./count.js";
import { DataTable, type DataTableColumn, type DataTableRow } from "./data-table.js";
import { GraphMinimap, type MinimapNode, type MinimapTone } from "./graph-minimap.js";
import { textClass } from "./text.js";
import { useCanvasView, type ViewportMeasurer } from "./use-canvas-view.js";
import "../workflow/workflow.css";

const METRICS: GraphMetrics = {
  nodeW: GRAPH_GEOMETRY["node-w"],
  nodeH: GRAPH_GEOMETRY["node-h"],
  layerGap: GRAPH_GEOMETRY["layer-gap"],
  rankGap: GRAPH_GEOMETRY["rank-gap"],
};
const PAD = METRICS.rankGap;
const PAN_STEP = METRICS.nodeW + METRICS.layerGap;

export interface GraphFigureNode {
  /** Unique within the figure. A second node with the same id is not drawn. */
  id: string;
  /** The box's tone in the minimap. */
  tone?: MinimapTone;
}

/** The kinds of dependency an edge may be: its stroke, as on the plan graph. */
export type GraphFigureEdgeKind = "blocks" | "soft" | "informs";

export interface GraphFigureEdge {
  from: string;
  to: string;
  /** A dependency edge: its kind is the stroke and its state the colour. Absent, a plain edge. */
  dependency?: { kind: GraphFigureEdgeKind; state?: DependencyState };
  /** The condition or the author's word on the edge, drawn along it as the workflow canvas does. */
  label?: string | undefined;
}

/** What a box is drawn with: the caller draws its own node with these. */
export interface GraphFigureBox {
  /** The DOM id the box's `option` must carry, which the window names as its active descendant. */
  domId: string;
  selected: boolean;
  select: () => void;
}

export interface GraphFigureProps<N extends GraphFigureNode> {
  /** The figure's accessible name. */
  label: string;
  /** Printed above the window when the block was given a label of its own. */
  caption?: string | undefined;
  nodes: readonly N[];
  edges: readonly GraphFigureEdge[];
  /** Layer 0, for a graph with a known entry. */
  roots?: readonly string[];
  /** One node, drawn: a `WorkflowNode` or a `DependencyNode` with the box's id and selection. */
  renderNode: (node: N, box: GraphFigureBox) => ReactNode;
  /** The selected node, in full, under the window. */
  readout: (node: N) => ReactNode;
  /** `Enter` on the selection. Absent, or answering nothing, `Enter` does nothing. */
  onOpen?: ((node: N) => void) | undefined;
  /** A sentence under the window for what the rows hold and the drawing does not. */
  note?: string | undefined;
  /** Every node as a row: the drawing's text equivalent. */
  table: { columns: readonly DataTableColumn[]; rows: readonly DataTableRow[] };
  /** How the window is measured. The document by default; a test injects a size. */
  measure?: ViewportMeasurer;
}

/**
 * A node's box in the minimap from the status a run left it in: the four overlay states
 * `WorkflowNode` draws, as the workflow canvas maps them.
 */
export function runTone(status: RunStatus): MinimapTone {
  switch (status) {
    case "running":
      return "running";
    case "waiting":
    case "blocked":
    case "held":
      return "waiting";
    case "failed":
    case "cancelled":
      return "failed";
    case "succeeded":
    case "stale":
      return "strong";
  }
}

/** A dependency node's box in the minimap: its state's colour, as the plan graph maps it. */
export const DEPENDENCY_TONE: Readonly<Record<DependencyState, MinimapTone>> = {
  open: "plain",
  satisfied: "succeeded",
  failed: "failed",
  waived: "faint",
};

const ARROWS: Readonly<Record<string, Arrow>> = {
  ArrowUp: "up",
  ArrowDown: "down",
  ArrowLeft: "left",
  ArrowRight: "right",
};

const PAN: Readonly<Record<Arrow, readonly [number, number]>> = {
  up: [0, PAN_STEP],
  down: [0, -PAN_STEP],
  left: [PAN_STEP, 0],
  right: [-PAN_STEP, 0],
};

const EDGE_KIND: Readonly<Record<GraphFigureEdgeKind, string>> = {
  blocks: "orrery-dep-edge--blocks",
  soft: "orrery-dep-edge--soft",
  informs: "orrery-dep-edge--informs",
};
const EDGE_STATE: Readonly<Record<DependencyState, string>> = {
  open: "orrery-dep-edge--open",
  satisfied: "orrery-dep-edge--satisfied",
  failed: "orrery-dep-edge--failed",
  waived: "orrery-dep-edge--waived",
};

export function GraphFigure<N extends GraphFigureNode>({
  label,
  caption,
  nodes,
  edges,
  roots,
  renderNode,
  readout,
  onOpen,
  note,
  table,
  measure,
}: GraphFigureProps<N>): JSX.Element {
  const base = useId();
  const [direction, setDirection] = useState<LayoutDirection>(DEFAULT_DIRECTION);
  const [minimap, setMinimap] = useState(false);
  const [picked, setPicked] = useState<string | undefined>(undefined);
  const [tabled, setTabled] = useState(false);

  /* The graph as it can be drawn: each id once, and only the edges between nodes that are here. */
  const graph = useMemo(() => {
    const seen = new Set<string>();
    const kept = nodes.filter((node) => (seen.has(node.id) ? false : (seen.add(node.id), true)));
    const drawable = edges.filter((edge) => seen.has(edge.from) && seen.has(edge.to) && edge.from !== edge.to);
    const known = roots?.filter((root) => seen.has(root));
    return { nodes: kept, edges: drawable, ...(known !== undefined && known.length > 0 ? { roots: known } : {}) };
  }, [nodes, edges, roots]);

  const layout = useMemo(() => layoutGraph(graph, METRICS, direction), [graph, direction]);
  const content = useMemo(
    () => ({ width: layout.width + PAD * 2, height: layout.height + PAD * 2 }),
    [layout.width, layout.height],
  );
  const canvas = useCanvasView({ content, panStep: PAN_STEP, fitOnOpen: true, ...(measure ? { measure } : {}) });

  const position = useMemo(() => new Map(graph.nodes.map((node, index) => [node.id, index])), [graph.nodes]);
  const domId = (id: string): string => `${base}-node-${position.get(id) ?? 0}`;
  const selected = picked !== undefined && position.has(picked) ? picked : undefined;
  const shown = selected === undefined ? undefined : graph.nodes[position.get(selected)!];

  const { zoomIn, zoomOut, rest, step, panBy } = canvas;
  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>): void => {
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    const arrow = Object.hasOwn(ARROWS, event.key) ? ARROWS[event.key] : undefined;
    if (arrow !== undefined && event.shiftKey) step(...PAN[arrow]);
    else if (arrow !== undefined) {
      const from = layout.nodes.find((placed) => placed.node.id === selected);
      const next = from === undefined ? layout.nodes[0] : stepSelection(layout.nodes, from, arrow, direction);
      if (next !== undefined) setPicked(next.node.id);
    } else if (event.key === "+" || event.key === "=") zoomIn();
    else if (event.key === "-") zoomOut();
    else if (event.key === "0") rest();
    else if (event.key === "Enter" && !event.shiftKey && shown !== undefined && onOpen !== undefined) onOpen(shown);
    else return;
    event.preventDefault();
    event.stopPropagation();
  };

  /* An empty patch of the window pans; a press on a node selects it and never moves it. */
  const drag = useRef<{ x: number; y: number } | null>(null);
  const onPointerDown = useCallback((event: ReactPointerEvent<HTMLDivElement>) => {
    if (event.target !== event.currentTarget) return;
    drag.current = { x: event.clientX, y: event.clientY };
    event.currentTarget.setPointerCapture?.(event.pointerId);
  }, []);
  const onPointerMove = useCallback(
    (event: ReactPointerEvent<HTMLDivElement>) => {
      const from = drag.current;
      if (!from) return;
      panBy(event.clientX - from.x, event.clientY - from.y);
      drag.current = { x: event.clientX, y: event.clientY };
    },
    [panBy],
  );
  const onPointerUp = useCallback((event: ReactPointerEvent<HTMLDivElement>) => {
    drag.current = null;
    if (event.currentTarget.hasPointerCapture?.(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
  }, []);

  const overview: MinimapNode[] = layout.nodes.map((placed) => ({
    id: placed.node.id,
    x: placed.x + PAD,
    y: placed.y + PAD,
    width: METRICS.nodeW,
    height: METRICS.nodeH,
    tone: placed.node.tone ?? "plain",
    selected: placed.node.id === selected,
  }));

  const { width, height } = content;
  const sizes = `${counted(graph.nodes.length, "node")} · ${counted(graph.edges.length, "edge")}`;

  return (
    <div className="orrery-viewgraph" role="group" aria-label={label}>
      {caption !== undefined && (
        <span className={`orrery-viewgraph__label orrery-truncate ${textClass("caption")}`} title={caption}>
          {caption}
        </span>
      )}
      <div className="orrery-viewgraph__window orrery-wfcanvas" data-direction={direction}>
        <div className="orrery-wfcanvas__stage">
          <div
            ref={canvas.ref}
            className="orrery-wfcanvas__viewport"
            role="listbox"
            aria-label={`${label}, ${sizes}`}
            {...(selected === undefined ? {} : { "aria-activedescendant": domId(selected) })}
            tabIndex={0}
            onKeyDown={onKeyDown}
            onPointerDown={onPointerDown}
            onPointerMove={onPointerMove}
            onPointerUp={onPointerUp}
            onPointerCancel={onPointerUp}
          >
            <div
              className={`orrery-wfcanvas__scene${canvas.eased ? " orrery-wfcanvas__scene--eased" : ""}`}
              role="presentation"
              style={{ transform: canvas.transform }}
            >
              <div
                className="orrery-wfcanvas__plane"
                role="presentation"
                style={{ width: `${width}px`, height: `${height}px` }}
              >
                <svg
                  className="orrery-wfcanvas__edges"
                  viewBox={`${-PAD} ${-PAD} ${width} ${height}`}
                  width={width}
                  height={height}
                  aria-hidden="true"
                  focusable="false"
                >
                  {layout.edges.map((placed) => {
                    const classes = ["orrery-edge"];
                    const dependency = placed.edge.dependency;
                    if (dependency !== undefined) {
                      classes.push(EDGE_KIND[dependency.kind]);
                      if (dependency.state !== undefined) classes.push(EDGE_STATE[dependency.state]);
                    }
                    if (placed.isBack) classes.push("orrery-edge--back");
                    return (
                      <g key={placed.key}>
                        <path className={classes.join(" ")} d={placed.path} />
                        {placed.edge.label !== undefined && (
                          <text
                            className={`orrery-edge__label ${textClass("mono-id")}`}
                            x={placed.labelX}
                            y={placed.labelY}
                            transform={labelTransform(placed)}
                            textAnchor="middle"
                          >
                            {placed.edge.label}
                          </text>
                        )}
                      </g>
                    );
                  })}
                </svg>
                {layout.nodes.map((placed) => (
                  <div
                    key={placed.node.id}
                    className="orrery-wfcanvas__box"
                    role="presentation"
                    style={{ left: `${placed.x + PAD}px`, top: `${placed.y + PAD}px` }}
                  >
                    {renderNode(placed.node, {
                      domId: domId(placed.node.id),
                      selected: placed.node.id === selected,
                      select: () => setPicked(placed.node.id),
                    })}
                  </div>
                ))}
              </div>
            </div>
          </div>
          <div className="orrery-wfcanvas__corner">
            {minimap && (
              <GraphMinimap
                content={content}
                nodes={overview}
                view={canvas.view}
                viewport={canvas.viewport}
                onPan={canvas.panTo}
              />
            )}
            <CanvasControls
              label={`${label} view`}
              scale={canvas.view.scale}
              onZoomIn={canvas.zoomIn}
              onZoomOut={canvas.zoomOut}
              onRest={canvas.rest}
              onFit={canvas.fit}
              direction={direction}
              onToggleDirection={() => {
                setDirection((was) => (was === "horizontal" ? "vertical" : "horizontal"));
                rest();
              }}
              minimap={minimap}
              onToggleMinimap={() => setMinimap((was) => !was)}
            />
          </div>
        </div>
      </div>
      {/* Not a live region: the window's own option says the same to a screen reader, and a
          refresh that changes a node announces nothing (rule 11). */}
      <div className="orrery-viewgraph__readout">
        <span className={`orrery-viewgraph__sizes ${textClass("caption")}`}>{sizes}</span>
        {shown !== undefined && readout(shown)}
      </div>
      {note !== undefined && <p className={`orrery-viewgraph__note ${textClass("caption")}`}>{note}</p>}
      <div className="orrery-viewgraph__more">
        <Button size="sm" tone="ghost" aria-expanded={tabled} onClick={() => setTabled((was) => !was)}>
          {tabled ? "Hide the table" : "Show as a table"}
        </Button>
      </div>
      {tabled && <DataTable label={`${label}, by node`} columns={[...table.columns]} rows={[...table.rows]} />}
    </div>
  );
}
