/**
 * The graph format a model is shown for one-off workflows, and the check of what it wrote (#2441,
 * step 1 of #2440). Test code: it measures whether a real Claude can write a whole graph before
 * the coordinator's `check_one_off_workflow` (#2442) is built, and #2442 is meant to start from it.
 *
 * The check is `WorkflowDefinitionSchema` and `validateWorkflow`, as for any workflow, plus three
 * things a one-off graph needs:
 *
 * - **Problems a model can act on.** The schema reads a step as a union of every type, and
 *   for a mistake anywhere in one it answers that `type` must match `custom:...`. Here the step's
 *   own `type` picks the form it is read against, and each problem names the field.
 * - **Nothing dropped in silence.** The schema ignores a field it does not know (`condition` on an
 *   edge, say), and the graph then runs differently from what was written. That is a problem here.
 * - **Only the steps the design allows** (#2440): no plugin, command or code review steps, hooks or
 *   secrets, and no workflow picked while the run goes.
 */
import {
  AgentNodeSchema,
  DecisionNodeSchema,
  EndNodeSchema,
  GateNodeSchema,
  LoopNodeSchema,
  ParallelNodeSchema,
  SetNodeSchema,
  StartNodeSchema,
  SubworkflowNodeSchema,
  validateWorkflow,
  WorkflowDefinitionSchema,
  type NodeDef,
  type ValidationContext,
  type ValidationIssue,
  type WorkflowDefinition,
  type WorkflowGraph,
} from "@orrery/core";

/** One action's arguments at most (docs/COORDINATOR.md, "Limits"). */
const MAX_BYTES = 64 * 1024;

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

/** What the check looks names up in. */
export interface OneOffGraphContext {
  /** Agent ids. */
  agents: readonly string[];
  /** Agent roles. */
  roles: readonly string[];
  /** Published workflow ids. */
  workflows: readonly string[];
}

export interface OneOffGraphCheck {
  /** What stops the graph; empty when it is valid. */
  problems: ValidationIssue[];
  warnings: ValidationIssue[];
  /** The graph as Orrery reads it, when the schema took it. */
  workflow?: WorkflowDefinition;
}

const isObject = (v: unknown): v is Record<string, unknown> => typeof v === "object" && v !== null && !Array.isArray(v);

/** Checks one graph as a model sent it. Never throws: whatever is wrong is a problem with its place. */
export function checkOneOffGraph(raw: unknown, context: OneOffGraphContext): OneOffGraphCheck {
  const refuse = (message: string): OneOffGraphCheck => ({ problems: [{ path: "", message }], warnings: [] });
  if (!isObject(raw)) return refuse(`the graph must be a JSON object, not ${raw === null ? "null" : typeof raw}`);
  if (Buffer.byteLength(JSON.stringify(raw), "utf8") > MAX_BYTES) return refuse(`the graph is over ${MAX_BYTES} bytes`);
  // What the workflow is called is Orrery's to set, and changes nothing about a run: a model that names
  // it by habit has made no mistake.
  const { id: _id, version: _version, name: _name, description: _description, ...graph } = raw;
  const document = { ...graph, id: "one-off", name: "One-off", version: "1" };
  const parsed = WorkflowDefinitionSchema.safeParse(document);
  if (!parsed.success)
    return { problems: unique(parsed.error.issues.flatMap((i) => schemaProblems(i, [], document))), warnings: [] };
  const workflow = parsed.data;
  const validation: ValidationContext = {
    hasWorkflow: (id) => context.workflows.includes(id),
    hasTemplate: () => false,
    hasAgent: (selector) =>
      typeof selector === "string"
        ? context.agents.includes(selector) || context.roles.includes(selector)
        : "id" in selector
          ? context.agents.includes(selector.id)
          : context.roles.includes(selector.role),
  };
  const checked = validateWorkflow(workflow, validation);
  const problems = unique([
    ...droppedFields(document, workflow, ""),
    ...forbidden(workflow),
    ...checked.errors.map(relative),
  ]);
  return { problems, warnings: checked.warnings.map(relative), workflow };
}

/** The validator's `workflow(one-off).nodes.x` as `nodes.x`, the way the model wrote it. */
const relative = (i: ValidationIssue): ValidationIssue => ({
  path: i.path.replace(/^workflow\([^)]*\)\.?/, ""),
  message: i.message,
});

function unique(issues: ValidationIssue[]): ValidationIssue[] {
  return [...new Map(issues.map((i) => [`${i.path}\0${i.message}`, i])).values()];
}

/** The parts of a schema issue read here. */
interface SchemaIssue {
  readonly code?: string | undefined;
  readonly path: readonly PropertyKey[];
  readonly message: string;
  /** A union's issues, one list for each form tried. */
  readonly errors?: readonly (readonly SchemaIssue[])[];
}

/** The steps a one-off graph may use, each with its own schema. */
const STEP_SCHEMAS = {
  start: StartNodeSchema,
  end: EndNodeSchema,
  agent: AgentNodeSchema,
  decision: DecisionNodeSchema,
  gate: GateNodeSchema,
  set: SetNodeSchema,
  loop: LoopNodeSchema,
  parallel: ParallelNodeSchema,
  subworkflow: SubworkflowNodeSchema,
};

/** The step `path` is at or in its `type`, if any: a place in `nodes`, or in the `nodes` of a step's body. */
function stepPath(path: readonly PropertyKey[]): readonly PropertyKey[] | undefined {
  let i = 0;
  while (path[i] === "nodes" && path.length >= i + 2) {
    i += 2;
    if (path.length === i || (path.length === i + 1 && path[i] === "type")) return path.slice(0, i);
    i += path[i] === "branches" || path[i] === "forEach" ? 2 : 1;
    if (path[i++] !== "graph") return undefined;
  }
  return undefined;
}

const valueAt = (root: unknown, path: readonly PropertyKey[]) =>
  path.reduce<unknown>((v, key) => (v as Record<PropertyKey, unknown> | undefined)?.[key], root);

/**
 * One schema issue as problems with their place. The step union blames `type` for a mistake anywhere
 * in a step (it reports the plugin form's issue), so a step is read again against its own form.
 */
function schemaProblems(issue: SchemaIssue, above: readonly PropertyKey[], root: unknown): ValidationIssue[] {
  const path = [...above, ...issue.path];
  const place = path.map(String).join(".");
  const step = stepPath(path);
  if (step) {
    const raw = valueAt(root, step);
    if (!isObject(raw)) return [{ path: step.map(String).join("."), message: "a step must be a JSON object" }];
    const types = Object.keys(STEP_SCHEMAS);
    if (typeof raw.type !== "string" || !types.includes(raw.type))
      return [{ path: [...step, "type"].map(String).join("."), message: `must be one of ${types.join(", ")}` }];
    const read = STEP_SCHEMAS[raw.type as keyof typeof STEP_SCHEMAS].safeParse(raw);
    if (!read.success) return read.error.issues.flatMap((i) => schemaProblems(i, step, root));
  }
  if (issue.code === "invalid_union" && issue.errors?.length) {
    // Any other union: the form that got furthest in before it failed.
    const depth = (form: readonly SchemaIssue[]) => Math.min(...form.map((i) => i.path.length));
    const [best] = issue.errors.filter((form) => form.length > 0).sort((a, b) => depth(b) - depth(a));
    if (best) return best.flatMap((i) => schemaProblems(i, path, root));
  }
  return [{ path: place, message: issue.message }];
}

/** Every field the schema read past: in `raw`, not in what it became. */
function droppedFields(raw: unknown, read: unknown, path: string): ValidationIssue[] {
  if (Array.isArray(raw) && Array.isArray(read))
    return raw.flatMap((v, i) => droppedFields(v, read[i], `${path}[${i}]`));
  if (!isObject(raw) || !isObject(read)) return [];
  return Object.entries(raw).flatMap(([key, value]) => {
    const place = path ? `${path}.${key}` : key;
    return key in read
      ? droppedFields(value, read[key], place)
      : [{ path: place, message: `'${key}' is not a field here; it would be ignored` }];
  });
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

/** What the schema takes and a one-off graph may not hold (#2440). */
function forbidden(workflow: WorkflowDefinition): ValidationIssue[] {
  const problems: ValidationIssue[] = [];
  const not = (path: string, what: string) =>
    problems.push({ path, message: `${what} not allowed in a one-off workflow` });
  if (workflow.hooks) not("hooks", "hooks are");
  if (Object.values(workflow.inputSchema?.fields ?? {}).some((f) => f.type === "secret"))
    not("inputSchema", "secret inputs are");
  for (const { graph, path } of graphsIn(workflow))
    for (const [id, node] of Object.entries(graph.nodes)) {
      const p = `${path}nodes.${id}`;
      if (node.type.startsWith("custom:")) not(`${p}.type`, "plugin steps are");
      if (node.hooks) not(`${p}.hooks`, "hooks are");
      if (node.type === "agent") {
        if (node.command) not(`${p}.command`, "command steps are");
        if (node.review) not(`${p}.review`, "code review steps are");
        if (node.secretEnv) not(`${p}.secretEnv`, "secrets are");
      }
      if (node.type === "parallel" && node.forEach?.workflow)
        not(`${p}.forEach.workflow`, "a workflow picked while the run goes is");
    }
  return problems;
}
