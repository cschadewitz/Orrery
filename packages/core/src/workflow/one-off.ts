/**
 * What a one-off graph may hold, and the check of one (#2442; `model/one-off.ts`).
 *
 * The same function answers `check_one_off_workflow`, runs before a graph is proposed, and runs
 * again when an approved graph is started. It is pure and writes nothing.
 *
 * It is stricter than loading a workflow file in two ways, both because a person approves the graph
 * from a card that has to show everything it does:
 *
 * - **Fields are allowed by name.** Each step type lists the fields a one-off graph may set, so a
 *   field added to workflows later is refused here until someone decides how the card shows it.
 * - **Nothing is dropped.** The workflow schema leaves out keys it does not know. Here such a key is
 *   an error, so what the agent wrote is what runs. The exception is a workflow's own labels at the
 *   top (`IGNORED_FIELDS`): agents write them by habit and they change nothing, so they only warn.
 *
 * A path is where the thing is in the arguments: `graph.nodes.fix.body.graph.nodes.build.prompt`.
 * The workflow validator's own paths leave out a nested graph's `graph` key; `fromGraph` puts it back.
 */
import type { z } from "zod";
import type { AgentSelector } from "../model/agent.js";
import { COORDINATOR_ACTION_ARGS_MAX } from "../model/coordinator.js";
import { ONE_OFF_MAX_ISSUES, type CheckOneOffWorkflowArgs } from "../model/one-off.js";
import type { WorkflowInputDeclaration } from "../model/workflow-inputs.js";
import {
  AgentNodeSchema,
  DecisionNodeSchema,
  EdgeSchema,
  EndNodeSchema,
  GateNodeSchema,
  LoopNodeSchema,
  ParallelNodeSchema,
  SetNodeSchema,
  StartNodeSchema,
  SubworkflowNodeSchema,
  WorkflowDefinitionSchema,
  type AgentNode,
  type DecisionSource,
  type SubworkflowRef,
  type WorkflowDefinition,
  type WorkflowGraph,
} from "../model/workflow.js";
import { sha256 } from "../util/hash.js";
import { validateWorkflowInputs } from "./inputs.js";
import { validateWorkflow, type ValidationContext, type ValidationIssue, type ValidationResult } from "./validate.js";

/** A graph as Orrery reads it, defaults filled in. Orrery sets the rest of the definition. */
export type OneOffGraph = Pick<WorkflowDefinition, "start" | "nodes" | "edges" | "vars" | "inputSchema">;

/** The validator's context, where the three lookups that say what exists cannot be left out. */
export type OneOffCheckContext = ValidationContext &
  Required<Pick<ValidationContext, "hasWorkflow" | "hasTemplate" | "hasAgent">>;

export type OneOffCheck =
  | {
      ok: true;
      validation: ValidationResult;
      graph: OneOffGraph;
      revision: string;
      /** The vars the run starts with: the graph's, with the inputs over them. */
      vars: Record<string, unknown>;
    }
  | { ok: false; validation: ValidationResult };

type Json = Record<string, unknown>;

/** How deep the arguments may nest. Far past a real graph; it bounds the walks below. */
const MAX_DEPTH = 64;

const COMMON = ["type", "name", "description", "maxAttempts"];
const PROMPT = ["agent", "template", "prompt", "inputs", "produces"];

/** The fields each step type may set. A step type that is not here is refused. */
const STEP_FIELDS: Readonly<Record<string, readonly string[]>> = {
  start: COMMON,
  end: [...COMMON, "outcome", "message"],
  agent: [...COMMON, ...PROMPT, "output", "completion", "vars", "limits"],
  decision: [...COMMON, "source", "options", "defaultOption"],
  gate: [...COMMON, "question", "options", "autoApproveWhen", "autoOption"],
  set: [...COMMON, "vars"],
  loop: [
    ...COMMON,
    ...["mode", "condition", "items", "itemVar", "indexVar", "maxIterations", "breakOnFailure", "body"],
  ],
  parallel: [...COMMON, "branches", "forEach", "concurrency", "join", "failFast"],
  subworkflow: [...COMMON, "workflow", "vars"],
};
const STEP_SCHEMAS: Readonly<Record<string, z.ZodType>> = {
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
const SOURCE_FIELDS: Readonly<Record<string, readonly string[]>> = {
  expression: ["kind", "expr"],
  artifact: ["kind", "artifact", "field"],
  agent: ["kind", ...PROMPT, "field"],
  human: ["kind", "question"],
  matrix: ["kind", "artifact"],
};
const FOR_EACH_FIELDS = ["items", "itemVar", "indexVar", "key", "dependsOn", "body"];
const GRAPH_FIELDS = ["start", "nodes", "edges"];
const ROOT_FIELDS = [...GRAPH_FIELDS, "vars", "inputSchema"];
const IGNORED_FIELDS = ["id", "version", "name", "description"];

/** Why a field that workflows have is not one a one-off graph may set. */
const NOT_ALLOWED: Readonly<Record<string, string>> = {
  capabilities: "a one-off workflow cannot change an agent's MCP servers or skills",
  collaboration: "a one-off workflow cannot use peer collaboration",
  command: "a one-off workflow cannot have command steps; describe the work in an agent step's prompt",
  decision: "a one-off run belongs to no plan, so there is no plan decision to record",
  fork: "a one-off workflow cannot fork an agent's session",
  hooks: "a one-off workflow cannot have hooks",
  meta: "a one-off workflow cannot carry extension data",
  review: "a one-off workflow cannot have code review steps; ask for the review in an agent step's prompt",
  revision: "a one-off workflow cannot offer revisions",
  secretEnv: "a one-off workflow cannot use secrets",
  subagents: "a one-off workflow cannot give an agent subagents",
  usageLimits: "a one-off workflow cannot set usage limits",
  workItemId: "a one-off run belongs to no plan, so its branches have no work items",
  workflow: "a one-off workflow cannot choose a workflow while it runs; use a 'body'",
};

/** A child reference and graph that parse, put where a nested one is read on its own. */
const STUB_REF = { workflow: "stub" };

const isObject = (value: unknown): value is Json =>
  value !== null && typeof value === "object" && !Array.isArray(value);

/** Every problem of a raw graph's shape, before it is read as a workflow. */
class ShapeCheck {
  readonly issues: ValidationIssue[] = [];

  root(raw: Json): void {
    this.fields(pick(raw, IGNORED_FIELDS, false), ROOT_FIELDS, "graph", "a one-off graph");
    this.graph(raw, "graph");
    if (raw.vars !== undefined && !isObject(raw.vars)) this.add("graph.vars", "must be an object of names to values");
  }

  private add(path: string, message: string): void {
    this.issues.push({ path, message });
  }

  private fields(raw: Json, allowed: readonly string[], path: string, what: string): void {
    for (const key of Object.keys(raw))
      if (!allowed.includes(key))
        this.add(
          `${path}.${key}`,
          own(NOT_ALLOWED, key) ?? `${what} has no field '${key}'; it may set ${list(allowed)}`,
        );
  }

  private graph(raw: Json, path: string): void {
    if (typeof raw.start !== "string" || !raw.start) this.add(`${path}.start`, "must name the start step");
    if (!isObject(raw.nodes)) this.add(`${path}.nodes`, "must be an object of step ids to steps");
    else for (const [id, node] of Object.entries(raw.nodes)) this.step(id, node, `${path}.nodes.${id}`);
    if (raw.edges === undefined) return;
    if (!Array.isArray(raw.edges)) return this.add(`${path}.edges`, "must be a list");
    raw.edges.forEach((edge, i) => this.parse(EdgeSchema, edge, `${path}.edges[${i}]`));
  }

  private step(id: string, raw: unknown, path: string): void {
    if (!/^[A-Za-z0-9_-]+$/.test(id) || id === "__proto__") this.add(path, "a step id is letters, digits, '_' and '-'");
    if (!isObject(raw)) return this.add(path, "a step is an object with a 'type'");
    const type = typeof raw.type === "string" ? raw.type : "";
    const allowed = own(STEP_FIELDS, type);
    if (!allowed)
      return this.add(
        `${path}.type`,
        type.startsWith("custom:")
          ? "a one-off workflow cannot have plugin steps"
          : `must be one of ${list(Object.keys(STEP_FIELDS))}`,
      );
    this.fields(raw, allowed, path, `${/^[aeiou]/.test(type) ? "an" : "a"} ${type} step`);
    const node: Json = { ...raw };
    // A field refused above is left out here, so that it is answered once.
    for (const key of Object.keys(node)) if (!allowed.includes(key)) delete node[key];
    if (type === "loop") node.body = this.ref(raw.body, `${path}.body`);
    if (type === "subworkflow" && typeof raw.workflow === "string") this.workflowId(raw.workflow, `${path}.workflow`);
    if (type === "parallel") {
      if (isObject(raw.branches))
        node.branches = Object.fromEntries(
          Object.entries(raw.branches).map(([name, ref]) => [name, this.ref(ref, `${path}.branches.${name}`)]),
        );
      if (isObject(raw.forEach)) {
        this.fields(raw.forEach, FOR_EACH_FIELDS, `${path}.forEach`, "forEach");
        const forEach = pick(raw.forEach, FOR_EACH_FIELDS);
        node.forEach = { ...forEach, body: this.ref(raw.forEach.body, `${path}.forEach.body`) };
      }
    }
    if (type === "decision" && isObject(raw.source)) {
      const fields = typeof raw.source.kind === "string" ? own(SOURCE_FIELDS, raw.source.kind) : undefined;
      if (fields) {
        this.fields(raw.source, fields, `${path}.source`, `a decision made by '${String(raw.source.kind)}'`);
        node.source = pick(raw.source, fields);
      }
    }
    this.parse(own(STEP_SCHEMAS, type)!, node, path);
  }

  /** Check what a container runs, and answer a stand-in for it to parse the container with. */
  private ref(raw: unknown, path: string): unknown {
    if (!isObject(raw) || (raw.graph === undefined) === (raw.workflow === undefined))
      this.add(path, "must be either { graph: { start, nodes, edges } } or { workflow: '<published workflow id>' }");
    else if (raw.workflow !== undefined) {
      this.fields(raw, ["workflow"], path, "a workflow reference");
      if (typeof raw.workflow === "string") this.workflowId(raw.workflow, path);
      else this.add(`${path}.workflow`, "'workflow' must be a published workflow's id");
    } else {
      this.fields(raw, ["graph"], path, "a nested graph");
      if (!isObject(raw.graph)) this.add(path, "'graph' must be an object with start, nodes and edges");
      else {
        this.fields(raw.graph, GRAPH_FIELDS, `${path}.graph`, "a nested graph");
        this.graph(raw.graph, `${path}.graph`);
      }
    }
    return STUB_REF;
  }

  private workflowId(id: string, path: string): void {
    if (!/^[a-z0-9][a-z0-9-]*$/.test(id))
      this.add(path, "must be a published workflow's exact id; a workflow cannot be chosen while the run is under way");
  }

  private parse(schema: z.ZodType, raw: unknown, path: string): void {
    const parsed = schema.safeParse(raw);
    if (!parsed.success) for (const issue of parsed.error.issues) this.add(join(path, issue.path), zodMessage(issue));
    else for (const at of droppedFields(raw, parsed.data)) this.add(join(path, at), "is not a field Orrery reads here");
  }
}

/**
 * Check `args` against what a one-off graph may hold, what this configuration has (`context`), and
 * the graph's own input declarations. As many problems as can be found are answered together.
 */
export function checkOneOffWorkflow(args: CheckOneOffWorkflowArgs, context: OneOffCheckContext): OneOffCheck {
  const size = sizeProblem(args);
  if (size) return refused([{ path: "graph", message: size }]);

  const shape = new ShapeCheck();
  shape.root(args.graph);
  const parsed = WorkflowDefinitionSchema.safeParse({
    ...pick(args.graph, ROOT_FIELDS),
    id: "one-off",
    name: "one-off",
  });
  if (!parsed.success) {
    // What the walk did not say already: the input declarations, and anything only the whole shows.
    const said = shape.issues.length > 0;
    for (const issue of parsed.error.issues)
      if (!said || issue.path[0] === "inputSchema")
        shape.issues.push({ path: join("graph", issue.path), message: zodMessage(issue) });
    return refused(shape.issues);
  }

  const { start, nodes, edges, vars, inputSchema } = parsed.data;
  const graph: OneOffGraph = { start, nodes, edges, vars, ...(inputSchema ? { inputSchema } : {}) };
  const errors = [...shape.issues];
  for (const [name, declaration] of Object.entries(inputSchema?.fields ?? {}))
    for (const path of secretInputs(declaration, `graph.inputSchema.fields.${name}`))
      errors.push({ path, message: "a one-off workflow cannot take secret or sensitive inputs" });
  const checked = validateWorkflow(parsed.data, context);
  const inputs = validateWorkflowInputs(graph, args.inputs);
  errors.push(...checked.errors.map(fromGraph), ...inputs.validation.errors.map(fromInputs));
  const ignored = Object.keys(pick(args.graph, IGNORED_FIELDS)).map((field) => ({
    path: `graph.${field}`,
    message: "is ignored: Orrery sets a one-off workflow's id and version and names it after the task",
  }));
  const warnings = [...ignored, ...checked.warnings.map(fromGraph), ...inputs.validation.warnings.map(fromInputs)];
  if (errors.length) return refused(errors, warnings);
  return {
    ok: true,
    validation: { ok: true, errors: [], warnings: capped(warnings) },
    graph,
    revision: oneOffRevision(graph),
    vars: inputs.vars,
  };
}

/** The digest of a checked graph: the same graph has the same one, however it was written. */
export const oneOffRevision = (graph: OneOffGraph): string => `sha256:${sha256(JSON.stringify(graph, sortedKeys))}`;

const sortedKeys = (_: string, value: unknown): unknown =>
  isObject(value) ? Object.fromEntries(Object.entries(value).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))) : value;

/** The definition a checked graph runs as, under the id the start path gives it. */
export const oneOffDefinition = (graph: OneOffGraph, as: { id: string; task: string }): WorkflowDefinition => ({
  ...structuredClone(graph),
  id: as.id,
  name: as.task,
  version: "1",
  inputs: {},
});

/** One thing in a graph that a card has to name: a prompt sent to an agent, or a published workflow. */
export type OneOffPart =
  | {
      kind: "agent";
      path: string;
      nodeId: string;
      agent: AgentSelector;
      step: AgentNode | Extract<DecisionSource, { kind: "agent" }>;
    }
  | { kind: "workflow"; path: string; nodeId: string; workflowId: string };

/** Every such part of `graph`, nested graphs included, with the paths the check's issues use. */
export function oneOffParts(graph: WorkflowGraph, path = "graph"): OneOffPart[] {
  return Object.entries(graph.nodes).flatMap(([nodeId, node]): OneOffPart[] => {
    const at = `${path}.nodes.${nodeId}`;
    const ref = (to: SubworkflowRef, sub: string): OneOffPart[] =>
      "graph" in to
        ? oneOffParts(to.graph, `${at + sub}.graph`)
        : [{ kind: "workflow", path: at + sub, nodeId, workflowId: to.workflow }];
    switch (node.type) {
      case "agent": {
        const step = node;
        return [{ kind: "agent", path: at, nodeId, agent: step.agent, step }];
      }
      case "decision": {
        const { source } = node as { source: DecisionSource };
        return source.kind === "agent"
          ? [{ kind: "agent", path: `${at}.source`, nodeId, agent: source.agent, step: source }]
          : [];
      }
      case "loop":
        return ref((node as { body: SubworkflowRef }).body, ".body");
      case "parallel": {
        const { branches, forEach } = node as {
          branches?: Record<string, SubworkflowRef>;
          forEach?: { body?: SubworkflowRef };
        };
        return [
          ...Object.entries(branches ?? {}).flatMap(([name, to]) => ref(to, `.branches.${name}`)),
          ...(forEach?.body ? ref(forEach.body, ".forEach.body") : []),
        ];
      }
      case "subworkflow":
        return ref({ workflow: (node as { workflow: string }).workflow }, ".workflow");
      default:
        return [];
    }
  });
}

const refused = (errors: ValidationIssue[], warnings: ValidationIssue[] = []): OneOffCheck => ({
  ok: false,
  validation: { ok: false, errors: capped(errors), warnings: capped(warnings) },
});

function capped(issues: ValidationIssue[]): ValidationIssue[] {
  const seen = new Set<string>();
  const unique = issues.filter(({ path, message }) => {
    const key = `${path}\0${message}`;
    return !seen.has(key) && seen.add(key);
  });
  if (unique.length <= ONE_OFF_MAX_ISSUES) return unique;
  const shown = unique.slice(0, ONE_OFF_MAX_ISSUES - 1);
  return [...shown, { path: "graph", message: `${unique.length - shown.length} more issues are not listed` }];
}

const own = <T>(record: Readonly<Record<string, T>>, key: string): T | undefined =>
  Object.hasOwn(record, key) ? record[key] : undefined;
const list = (names: readonly string[]): string => names.join(", ");
/** `raw` with only `keys`, or with everything but them. */
const pick = (raw: Json, keys: readonly string[], keep = true): Json =>
  Object.fromEntries(Object.entries(raw).filter(([key]) => keys.includes(key) === keep));

const fromGraph = (issue: ValidationIssue): ValidationIssue => ({
  ...issue,
  path: issue.path
    .replace(/^workflow\(one-off\)/, "graph")
    .replace(
      /(\.nodes\.[\w-]+\.(?:body|forEach\.body|branches\.[^.]+))(?=\.(?:nodes|edges|start)(?![\w-]))/g,
      "$1.graph",
    ),
});
const fromInputs = (issue: ValidationIssue): ValidationIssue => ({
  ...issue,
  path: issue.path.replace(/^vars/, "inputs"),
});

const join = (path: string, parts: readonly PropertyKey[]): string =>
  parts.reduce<string>((at, part) => (typeof part === "number" ? `${at}[${part}]` : `${at}.${String(part)}`), path);

/** What each branch of a union wanted, instead of zod's bare "Invalid input". */
function zodMessage(issue: z.core.$ZodIssue): string {
  if (issue.code !== "invalid_union" || !issue.errors.length) return issue.message;
  if (issue.path.at(-1) === "agent") return `must name an agent: "<agent id>", { id: "..." } or { role: "..." }`;
  return [
    ...new Set(
      issue.errors.map((branch) =>
        branch
          .map((i) => (i.path.length ? `${join("", i.path).slice(1)}: ${zodMessage(i)}` : zodMessage(i)))
          .join(", "),
      ),
    ),
  ].join("; or ");
}

/** The keys of `raw` that reading it as `parsed` left out, at any depth. */
function droppedFields(raw: unknown, parsed: unknown): PropertyKey[][] {
  if (Array.isArray(raw) && Array.isArray(parsed))
    return raw.flatMap((item, i) => droppedFields(item, parsed[i]).map((path) => [i, ...path]));
  if (!isObject(raw) || !isObject(parsed)) return [];
  return Object.entries(raw).flatMap(([key, value]) =>
    Object.hasOwn(parsed, key) ? droppedFields(value, parsed[key]).map((path) => [key, ...path]) : [[key]],
  );
}

function secretInputs(declaration: WorkflowInputDeclaration, path: string): string[] {
  return [
    ...(declaration.type === "secret" ? [`${path}.type`] : []),
    ...(declaration.sensitive ? [`${path}.sensitive`] : []),
    ...(declaration.items ? secretInputs(declaration.items, `${path}.items`) : []),
    ...Object.entries(declaration.properties ?? {}).flatMap(([name, property]) =>
      secretInputs(property, `${path}.properties.${name}`),
    ),
  ];
}

/** Why the arguments cannot be kept as an action, if they cannot. */
function sizeProblem(args: CheckOneOffWorkflowArgs): string | undefined {
  if (nestsPast(args, MAX_DEPTH)) return `nests deeper than ${MAX_DEPTH} levels`;
  const bytes = new TextEncoder().encode(JSON.stringify(args)).length;
  if (bytes > COORDINATOR_ACTION_ARGS_MAX)
    return `the graph and its inputs are ${bytes} bytes, over the ${COORDINATOR_ACTION_ARGS_MAX} a person can be asked to approve; shorten the prompts or split the task`;
  return undefined;
}

const nestsPast = (value: unknown, levels: number): boolean =>
  value !== null &&
  typeof value === "object" &&
  (levels === 0 || Object.values(value).some((item) => nestsPast(item, levels - 1)));
