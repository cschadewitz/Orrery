/**
 * The check of what a model wrote when it was shown `ONE_OFF_GRAPH_FORMAT` (#2441, step 1 of
 * #2440). The check is `checkOneOffWorkflow` (#2442), the one a coordinator's graph goes
 * through, so what is measured here is what a real one would meet.
 */
import {
  checkOneOffWorkflow,
  type NodeDef,
  type OneOffCheckContext,
  type OneOffGraph,
  type ValidationIssue,
  type WorkflowGraph,
} from "@orrery/core";

export interface OneOffGraphCheck {
  /** What stops the graph; empty when it is valid. */
  problems: ValidationIssue[];
  warnings: ValidationIssue[];
  /** The graph as Orrery reads it, when it is valid. */
  graph?: OneOffGraph;
}

/** Checks one graph as a model sent it. Never throws: whatever is wrong is a problem with its place. */
export function checkOneOffGraph(raw: unknown, context: OneOffCheckContext): OneOffGraphCheck {
  // The tool's own arguments say `graph` is an object; the check takes it from there.
  if (typeof raw !== "object" || raw === null || Array.isArray(raw))
    return { problems: [{ path: "graph", message: "must be a JSON object" }], warnings: [] };
  const checked = checkOneOffWorkflow({ graph: raw as Record<string, unknown>, inputs: {} }, context);
  const { errors, warnings } = checked.validation;
  return { problems: errors, warnings, ...(checked.ok ? { graph: checked.graph } : {}) };
}

/** Every graph in `graph`, itself first, with its place. */
export function graphsIn(graph: WorkflowGraph, path = ""): { graph: WorkflowGraph; path: string }[] {
  const inside = Object.entries(graph.nodes).flatMap(([id, node]) =>
    bodiesOf(node).flatMap(({ ref, field }) =>
      "graph" in ref ? graphsIn(ref.graph, `${path}nodes.${id}.${field}.graph.`) : [],
    ),
  );
  return [{ graph, path }, ...inside];
}

/** What a loop or a parallel step runs. */
export function bodiesOf(node: NodeDef) {
  if (node.type === "loop") return [{ ref: node.body, field: "body" }];
  if (node.type !== "parallel") return [];
  return [
    ...Object.entries(node.branches ?? {}).map(([name, ref]) => ({ ref, field: `branches.${name}` })),
    ...(node.forEach?.body ? [{ ref: node.forEach.body, field: "forEach.body" }] : []),
  ];
}
