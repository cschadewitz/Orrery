/**
 * `workflow-graph` (spec 1.1): one workflow's graph, read-only, from two `rows` bindings of
 * the same workflow (`workflow.nodes`, `workflow.edges`) and optionally a third of one run's
 * steps (`run.steps`), which draws each node with the status of its latest step.
 *
 * The drawing is the workflow viewer's (`GraphFigure` over `WorkflowNode`): the same layout,
 * the same node, the same view controls, in a window. Nothing is edited and nothing expands.
 *
 * What is drawn is what the rows say and no more (rule 12). A node is a row with an id; an
 * edge is a row whose two ends are nodes here. With steps bound, a node's status is its latest
 * step's (the highest attempt, the later row between equals); a node with no step is "not
 * taken" only when the daemon sent every step, and says nothing when the answer was cut
 * short. No edge is drawn as taken: the rows do not say which edges a run crossed.
 *
 * A node opens what it stands for (#2253): the step a run made at it, where one is overlaid, and
 * otherwise the node in the workflow viewer. Both addresses are made from the run or the workflow
 * the daemon said the rows belong to (`subject`, protocol 2.188) and never from a string in the
 * spec (`links.ts`, through `cells.ts`). A run the daemon says is of another workflow is not overlaid, and
 * where it does not say which workflow a run is of, no node opens a step. A daemon from before 2.188 names neither, and its nodes open nothing.
 */
import type { JSX } from "react";
import type { RunStatus } from "@orrery/design";
import { readUiCell, type UiRowsData, type UiWorkflowGraphNode } from "@orrery/protocol";
import {
  Button,
  GraphFigure,
  MachineText,
  StatusChip,
  WorkflowNode,
  asNodeType,
  runTone,
  textClass,
  type DataCell,
  type DataTableColumn,
  type DataTableRow,
  type GraphFigureEdge,
  type GraphFigureNode,
} from "../../ui/index.js";
import { BoundAll, EmptyBlock, Shown } from "../bound.js";
import { VIEW_BUDGET, drawnCap } from "../budget.js";
import { countOf, machineOf, nodeOpenerOf, ranWorkflow, type NodeOpener } from "../cells.js";
import type { KindProps } from "../kind.js";

interface Visit {
  status: RunStatus;
  attempt: number | undefined;
}

interface FlowNode extends GraphFigureNode {
  type: string;
  name: string | undefined;
  visit: Visit | undefined;
  /** A run is overlaid, every step of it was sent, and none is at this node. */
  untaken: boolean;
}

/** Each node's latest step: the highest attempt, and the later row between equals. */
function visitsOf(steps: UiRowsData): Map<string, Visit> {
  const visits = new Map<string, Visit>();
  for (const row of steps.items.slice(0, VIEW_BUDGET.rows)) {
    const nodeId = machineOf(steps.fields["nodeId"], row["nodeId"]);
    const status = readUiCell(steps.fields["status"], row["status"]);
    if (nodeId === undefined || status?.type !== "status") continue;
    const attempt = countOf(steps.fields["attempt"], row["attempt"]);
    const held = visits.get(nodeId);
    if (held !== undefined && (held.attempt ?? 0) > (attempt ?? 0)) continue;
    visits.set(nodeId, { status: status.value, attempt });
  }
  return visits;
}

function nodesOf(rows: UiRowsData, steps: UiRowsData | undefined, most: number): FlowNode[] {
  const visits = steps === undefined ? undefined : visitsOf(steps);
  const whole = steps !== undefined && !steps.truncated && steps.items.length <= VIEW_BUDGET.rows;
  const nodes: FlowNode[] = [];
  for (const row of rows.items.slice(0, most)) {
    const id = machineOf(rows.fields["node"], row["node"]);
    if (id === undefined) continue;
    const name = readUiCell(rows.fields["name"], row["name"]);
    const visit = visits?.get(id);
    nodes.push({
      id,
      type: machineOf(rows.fields["type"], row["type"]) ?? "",
      name: name?.type === "text" && name.value !== "" ? name.value : undefined,
      visit,
      untaken: whole && visit === undefined,
      tone: visit === undefined ? (whole ? "faint" : "plain") : runTone(visit.status),
    });
  }
  return nodes;
}

function edgesOf(rows: UiRowsData, most: number): GraphFigureEdge[] {
  const edges: GraphFigureEdge[] = [];
  for (const row of rows.items.slice(0, most)) {
    const from = machineOf(rows.fields["from"], row["from"]);
    const to = machineOf(rows.fields["to"], row["to"]);
    if (from !== undefined && to !== undefined) edges.push({ from, to });
  }
  return edges;
}

const OTHER_WORKFLOW = "The run this view names is of another workflow, so its steps are not shown here.";

const NONE: DataCell = { as: "none" };

function tableOf(
  nodes: readonly FlowNode[],
  edges: readonly GraphFigureEdge[],
  overlaid: boolean,
): { columns: DataTableColumn[]; rows: DataTableRow[] } {
  const columns: DataTableColumn[] = [
    { key: "node", label: "Node" },
    { key: "type", label: "Type" },
    { key: "name", label: "Name" },
    ...(overlaid ? [{ key: "status", label: "Status" }] : []),
    { key: "next", label: "Leads to" },
  ];
  const rows: DataTableRow[] = nodes.map((node, index) => {
    const next = edges.filter((edge) => edge.from === node.id).map((edge) => edge.to);
    return {
      key: String(index),
      cells: {
        node: { as: "machine", text: node.id },
        type: node.type === "" ? NONE : { as: "machine", text: node.type },
        name: node.name === undefined ? NONE : { as: "text", text: node.name },
        status: node.visit === undefined ? NONE : { as: "status", status: node.visit.status },
        next: next.length === 0 ? NONE : { as: "machine", text: next.join(", ") },
      },
    };
  });
  return { columns, rows };
}

/** The selected node's way out, beside its facts: what `Enter` on the drawing does. */
function OpenNode({ opener }: { opener: NodeOpener | undefined }): JSX.Element | null {
  if (opener === undefined) return null;
  return (
    <Button size="sm" tone="ghost" onClick={opener.follow}>
      {opener.words}
    </Button>
  );
}

export function WorkflowGraphKind({ node, view }: KindProps<UiWorkflowGraphNode>): JSX.Element {
  const bindings = [
    view.data[node.nodes],
    view.data[node.edges],
    ...(node.steps === undefined ? [] : [view.data[node.steps]]),
  ];
  return (
    <BoundAll bindings={bindings} timeShow={view.timeShow}>
      {([nodeRows, edgeRows, stepRows]) => {
        const rows = nodeRows?.result.rows;
        const sent = stepRows?.result.rows;
        /* A run of another workflow says nothing about this one, whatever its nodes are called. */
        const foreign = ranWorkflow(sent?.subject, rows?.subject) === false;
        const steps = foreign ? undefined : sent;
        /*
         * The graph's rows are its nodes and its edges together, as the render budget counted
         * them: the nodes are read first, and the edges get what the nodes left.
         */
        const most = drawnCap(node, view.bindings, 2 * VIEW_BUDGET.rows);
        const mostNodes = Math.min(most, VIEW_BUDGET.rows);
        const mostEdges = Math.min(most - Math.min(rows?.items.length ?? 0, mostNodes), VIEW_BUDGET.rows);
        const nodes = rows === undefined ? [] : nodesOf(rows, steps, mostNodes);
        if (rows === undefined || nodes.length === 0) return <EmptyBlock line={node.empty} />;
        const links = edgeRows?.result.rows;
        const edges = links === undefined ? [] : edgesOf(links, mostEdges);
        const cut = rows.items.length > mostNodes || (links !== undefined && links.items.length > mostEdges);
        const owners = { run: steps?.subject, workflow: rows.subject };
        const openerAt = (one: FlowNode): NodeOpener | undefined => nodeOpenerOf(one.id, one.visit, owners, view);
        const start = nodes.find((one) => one.type === "start");
        return (
          <>
            <GraphFigure
              label={node.label ?? "Workflow graph"}
              {...(foreign ? { note: OTHER_WORKFLOW } : {})}
              caption={node.label}
              nodes={nodes}
              edges={edges}
              {...(start === undefined ? {} : { roots: [start.id] })}
              renderNode={(one, box) => (
                <WorkflowNode
                  id={box.domId}
                  type={asNodeType(one.type)}
                  typeLabel={one.type}
                  name={one.name ?? one.id}
                  selected={box.selected}
                  {...(one.visit === undefined
                    ? {}
                    : {
                        runState: {
                          status: one.visit.status,
                          ...(one.visit.attempt !== undefined && one.visit.attempt > 1
                            ? { attempts: one.visit.attempt }
                            : {}),
                        },
                      })}
                  {...(one.untaken ? { untaken: true } : {})}
                  onOpen={box.select}
                />
              )}
              readout={(one) => (
                <>
                  <MachineText text={one.id} />
                  {one.type !== "" && (
                    <span className={`orrery-viewgraph__fact ${textClass("caption")}`}>{one.type}</span>
                  )}
                  {one.name !== undefined && <span className={`${textClass("label")}`}>{one.name}</span>}
                  {one.visit !== undefined && <StatusChip status={one.visit.status} />}
                  {one.visit?.attempt !== undefined && one.visit.attempt > 1 && (
                    <span className={`orrery-viewgraph__fact ${textClass("caption")}`}>
                      attempt {one.visit.attempt}
                    </span>
                  )}
                  {one.untaken && <span className={`orrery-viewgraph__fact ${textClass("caption")}`}>not taken</span>}
                  <OpenNode opener={openerAt(one)} />
                </>
              )}
              onOpen={(one) => openerAt(one)?.follow()}
              table={tableOf(nodes, edges, steps !== undefined)}
            />
            <Shown shown={nodes.length} total={rows.total} truncated={rows.truncated || cut} />
          </>
        );
      }}
    </BoundAll>
  );
}
