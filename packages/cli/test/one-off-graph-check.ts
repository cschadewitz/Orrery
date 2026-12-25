/**
 * The graph format a model is shown for one-off workflows, and the check of what it wrote (#2441,
 * step 1 of #2440). The check is `checkOneOffWorkflow` (#2442), the one a coordinator's graph goes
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

/** What the model is told a one-off graph is: the whole format, and nothing a one-off graph may not use. */
export const ONE_OFF_GRAPH_FORMAT = `The whole graph, as one JSON object: { "start", "nodes", "edges", "vars"? }. A field not listed here is refused.

"nodes" maps a step id (letters, digits, - and _) to a step. Every step has "type", and may have "name" and "description". The types:
- start: exactly one in each graph, named by "start". No edge leads to it.
- end: "outcome" is success (the default), failure or cancelled; "message"?. No edge leaves it. Each graph needs at least one.
- agent: an agent does a piece of work. "agent": {"id": "..."} or {"role": "..."}; "prompt": the full instructions. "produces"?: files it must write, each {"kind", "name", "path", "validate"?: {"requiredFields"?: [...], "fieldValues"?: {"field": ["allowed", ...]}}}. "inputs"?: files from earlier steps, each {"name", "required"?}; use "required": false when it may not exist yet. Agents share the workspace but not their conversations, so pass findings on as files. A field to route on goes in the file's YAML front matter: list it in "validate" and ask for it in the prompt. "kind" is one of plan, implementation, test-report, review, decision, generic.
- decision: picks a branch. "options": [ids]; "defaultOption"?; "source": {"kind": "artifact", "artifact": file name, "field"}, or {"kind": "expression", "expr"}, or {"kind": "human", "question"}.
- gate: waits for the person's answer. "question"; "options"? (default ["approve", "reject"]).
- set: "vars": {"round": "=vars.round + 1"}. A text value starting with = is an expression. First values go in the graph's "vars".
- loop: repeats "body". "mode": "until" or "while" with "condition", or "forEach" with "items" (an expression giving a list; the body reads vars.item). "maxIterations" (default 10). Reaching it is not a failure: check the result after the loop.
- parallel: runs every one of "branches": {"name": body, ...} at the same time and waits for all, or runs "forEach": {"items", "body"} once per item. "concurrency"? (default 4).
- subworkflow: runs a published workflow. "workflow": its id; "vars"?.
A body is {"graph": {"start", "nodes", "edges"}}, a complete graph with its own start and end, or {"workflow": published id}.

"edges" is a list of {"from", "to", "when"?, "label"?}. Every step except end needs an edge out. A step's edges are tried in order: the first whose "when" is true is taken, else the one without "when", and a step has at most one without. After a decision or gate, test its answer: "choice == 'approve'". An edge may lead back to an earlier step; bound that with a set step and a variable.

Expressions read vars.x and artifacts.NAME.data.FIELD (a file's front matter; write artifacts['test-report'].data.passed when a name has a hyphen), with == != < <= > >= + - && || ! and 'single quoted' text. A prompt, question or path may hold {{ expression }}.

Not allowed: custom or plugin steps, command or review steps, hooks, secrets.

Example:
{"start": "start", "nodes": {"start": {"type": "start"}, "tidy": {"type": "agent", "agent": {"role": "builder"}, "prompt": "Sort CHANGELOG.md by date and list what you moved.", "produces": [{"kind": "generic", "name": "moved", "path": ".orrery/work/moved.md"}]}, "done": {"type": "end"}}, "edges": [{"from": "start", "to": "tidy"}, {"from": "tidy", "to": "done"}]}`;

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
