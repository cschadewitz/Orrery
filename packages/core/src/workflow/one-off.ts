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
 * Those limits hold for the graph itself, **not for a published workflow it runs**: that one was
 * reviewed as a file and may hold command steps, hooks, plugin steps and the rest. `oneOffReach`
 * lists every published workflow a graph can reach and what each may do that the graph may not, for
 * the card to show. A published workflow that chooses its next one while it runs cannot be listed
 * that way, so a graph that reaches one is refused.
 *
 * A path is where the thing is in the arguments: `graph.nodes.fix.body.graph.nodes.build.prompt`.
 * The workflow validator's own paths leave out a nested graph's `graph` key; `fromGraph` puts it back.
 */
import type { z } from "zod";
import type { AgentSelector } from "../model/agent.js";
import { parseExpression, type Expr } from "../expr/index.js";
import type { ArtifactRef, ArtifactSpec } from "../model/artifact.js";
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
  type NodeDef,
  type ParallelForEach,
  type SubworkflowRef,
  type WorkflowDefinition,
  type WorkflowGraph,
} from "../model/workflow.js";
import { templateValues } from "../template/render.js";
import { sha256 } from "../util/hash.js";
import { validateWorkflowInputs } from "./inputs.js";
import { validateWorkflow, type ValidationContext, type ValidationIssue, type ValidationResult } from "./validate.js";

/** A graph as Orrery reads it, defaults filled in. Orrery sets the rest of the definition. */
export type OneOffGraph = Pick<WorkflowDefinition, "start" | "nodes" | "edges" | "vars" | "inputSchema">;

/** The validator's context, where the lookups that say what exists cannot be left out. */
export type OneOffCheckContext = Omit<ValidationContext, "hasWorkflow"> &
  Required<Pick<ValidationContext, "hasTemplate" | "hasAgent">> & {
    /** The published workflow a run started now would use for `id`. */
    workflow: (id: string) => WorkflowDefinition | undefined;
  };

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
  const { workflow, ...rest } = context;
  const checked = validateWorkflow(parsed.data, { ...rest, hasWorkflow: (id) => workflow(id) !== undefined });
  const inputs = validateWorkflowInputs(graph, args.inputs);
  errors.push(...checked.errors.map(fromGraph), ...inputs.validation.errors.map(fromInputs));
  const reach = oneOffReach(graph, workflow);
  errors.push(...reach.problems);
  // A published workflow's files can be read too, and are not listed here.
  const unmade = reach.reached.length ? [] : unmadeFiles(graph);
  errors.push(...unmade, ...unseenFiles(graph, new Set(unmade.map((issue) => issue.path))));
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

/** One thing in a graph that a card has to name. */
export type OneOffPart =
  /** A prompt sent to an agent. */
  | {
      kind: "agent";
      path: string;
      nodeId: string;
      agent: AgentSelector;
      step: AgentNode | Extract<DecisionSource, { kind: "agent" }>;
    }
  /** A published workflow it runs. */
  | { kind: "workflow"; path: string; nodeId: string; workflowId: string }
  /** A published workflow chosen by an expression while it runs. Never in a checked one-off graph. */
  | { kind: "choice"; path: string; nodeId: string }
  /** A place a person is asked, unless `automatic`: then it answers itself with `option` when `when` holds. */
  | { kind: "question"; path: string; nodeId: string; automatic: OneOffAutomatic | null };

export interface OneOffAutomatic {
  when: string;
  option: string;
}

/** Every such part of `graph`, nested graphs included, with the paths the check's issues use. */
export function oneOffParts(graph: WorkflowGraph, path = "graph"): OneOffPart[] {
  return walk(graph, path, (node, at, nodeId): OneOffPart[] => {
    const named = (sub: string, workflowId: string): OneOffPart => ({
      kind: "workflow",
      path: at + sub,
      nodeId,
      workflowId,
    });
    const ref = (to: SubworkflowRef, sub: string) => ("workflow" in to ? [named(sub, to.workflow)] : []);
    switch (node.type) {
      case "agent": {
        const step = node;
        return [{ kind: "agent", path: at, nodeId, agent: step.agent, step }];
      }
      case "decision": {
        const { source } = node as { source: DecisionSource };
        if (source.kind === "agent")
          return [{ kind: "agent", path: `${at}.source`, nodeId, agent: source.agent, step: source }];
        return source.kind === "human" ? [{ kind: "question", path: at, nodeId, automatic: null }] : [];
      }
      case "gate": {
        const { autoApproveWhen: when, autoOption, options } = node;
        // As the gate's executor: an empty condition never holds, and the first option is the default.
        const automatic = when ? { when, option: autoOption ?? options[0]!.id } : null;
        return [{ kind: "question", path: at, nodeId, automatic }];
      }
      case "loop":
        return ref((node as { body: SubworkflowRef }).body, ".body");
      case "parallel": {
        const { branches, forEach } = node as { branches?: Record<string, SubworkflowRef>; forEach?: ParallelForEach };
        // A quoted literal names its workflow. Anything with an escape is left as a choice.
        const literal = /^\s*(['"])([^'"\\]+)\1\s*$/.exec(forEach?.workflow ?? "")?.[2];
        const chosen = `${at}.forEach.workflow`;
        return [
          ...Object.entries(branches ?? {}).flatMap(([name, to]) => ref(to, `.branches.${name}`)),
          ...(forEach?.body ? ref(forEach.body, ".forEach.body") : []),
          ...(literal ? [named(".forEach.workflow", literal)] : []),
          ...(forEach?.workflow && !literal ? [{ kind: "choice" as const, path: chosen, nodeId }] : []),
        ];
      }
      case "subworkflow":
        return [named(".workflow", (node as { workflow: string }).workflow)];
      default:
        return [];
    }
  });
}

/** `visit` every step of `graph` and of the graphs nested in it, each step before what it contains. */
function walk<T>(graph: WorkflowGraph, path: string, visit: (node: NodeDef, at: string, id: string) => T[]): T[] {
  return Object.entries(graph.nodes).flatMap(([id, node]) => {
    const at = `${path}.nodes.${id}`;
    const inside = (to: SubworkflowRef | undefined, sub: string) =>
      to && "graph" in to ? walk(to.graph, `${at + sub}.graph`, visit) : [];
    const { body, branches, forEach } = node as {
      body?: SubworkflowRef;
      branches?: Record<string, SubworkflowRef>;
      forEach?: ParallelForEach;
    };
    return [
      ...visit(node, at, id),
      ...(node.type === "loop" ? inside(body, ".body") : []),
      ...(node.type === "parallel"
        ? [
            ...Object.entries(branches ?? {}).flatMap(([name, to]) => inside(to, `.branches.${name}`)),
            ...inside(forEach?.body, ".forEach.body"),
          ]
        : []),
    ];
  });
}

/** How many names a message lists, and how much of each: a graph may hold long ones, and many issues. */
const LISTED = 8;
const LISTED_CHARS = 40;

const shortened = (name: string): string => {
  const chars = Array.from(name);
  return `'${chars.length > LISTED_CHARS ? `${chars.slice(0, LISTED_CHARS).join("")}…` : name}'`;
};
const listed = (names: ReadonlySet<string>): string => {
  const left = names.size - LISTED;
  return [...names].slice(0, LISTED).map(shortened).join(", ") + (left > 0 ? ` and ${left} more` : "");
};

/**
 * Files a step cannot do without that no step of `graph` makes, by the name or kind the step asks
 * for: such a run stops there, after the person approved it. Whether the step that makes one comes
 * first is not said.
 */
function unmadeFiles(graph: WorkflowGraph): ValidationIssue[] {
  const names = new Set<string>();
  const kinds = new Set<string>();
  const make = (file: { name?: string | undefined; kind: string }, name = file.kind) => {
    names.add(file.name ?? name);
    kinds.add(file.kind);
  };
  // As the engine finds them: an input by its name, else its kind; a decision's file by either.
  const wanted = walk(graph, "graph", (node, at, id): { path: string; name?: string; kind?: string }[] => {
    const needs = (inputs: readonly ArtifactRef[], path: string) =>
      inputs.flatMap(({ name, kind, required }, i) => {
        if (!required || !(name || kind)) return [];
        return [{ path: `${path}.inputs[${i}]`, ...(name ? { name } : { kind: kind! }) }];
      });
    if (node.type === "agent") {
      for (const file of node.produces) make(file);
      if (node.output) make(node.output, id);
      return needs(node.inputs, at);
    }
    if (node.type !== "decision") return [];
    const { source } = node as { source: DecisionSource };
    switch (source.kind) {
      case "artifact":
        return [{ path: `${at}.source.artifact`, name: source.artifact, kind: source.artifact }];
      case "matrix": {
        const { artifact: name } = source;
        return [{ path: `${at}.source.artifact`, name, kind: name === "decisionMatrix" ? "decision-matrix" : name }];
      }
      case "agent":
        make(source.produces ?? { kind: "decision" });
        return needs(source.inputs, `${at}.source`);
      default:
        return [];
    }
  });
  const none = "no step of this graph makes a file";
  const named = names.size ? `the files this graph's steps make are named ${listed(names)}` : none;
  const ofKind = kinds.size ? `the files this graph's steps make are of kind ${listed(kinds)}` : none;
  return wanted
    .filter(({ name, kind }) => !(name !== undefined && names.has(name)) && !(kind !== undefined && kinds.has(kind)))
    .map(({ path, name, kind }) => {
      if (name === undefined) return { path, message: `needs a file of kind ${shortened(kind!)}, but ${ofKind}` };
      const or = kind !== undefined && kind !== name ? ` or of kind ${shortened(kind)}` : "";
      return { path, message: `needs a file named ${shortened(name)}${or}, but ${named}` };
    });
}

/** What a prompt's text shows of the run's files: by `inputs.<name>`, `artifacts.<name>` or `artifactsByKind.<kind>`. */
interface Shown {
  inputs: Set<string>;
  artifacts: Set<string>;
  artifactsByKind: Set<string>;
  /** It goes through them all, or picks one while it runs. */
  any: boolean;
}

/** The expressions `e` is made of, from left to right. */
function below(e: Expr): Expr[] {
  switch (e.t) {
    case "member":
      return [e.obj];
    case "index":
      return [e.obj, e.idx];
    case "call":
      return [...e.args];
    case "unary":
      return [e.x];
    case "bin":
      return [e.l, e.r];
    case "cond":
      return [e.c, e.a, e.b];
    case "list":
      return [...e.items];
    default:
      return [];
  }
}

function shownFiles(prompt: string): Shown {
  const shown: Shown = { inputs: new Set(), artifacts: new Set(), artifactsByKind: new Set(), any: false };
  const files = (e: Expr) =>
    e.t === "ident" && (e.name === "inputs" || e.name === "artifacts" || e.name === "artifactsByKind")
      ? shown[e.name]
      : undefined;
  for (const src of templateValues(prompt)) {
    let waiting: Expr[];
    try {
      waiting = [parseExpression(src)];
    } catch {
      continue; // The validator says what is wrong with it.
    }
    // The last is the next: a stack of its own, since `a + b + …` is as deep as it is long.
    for (let e = waiting.pop(); e; e = waiting.pop()) {
      const of = e.t === "member" || e.t === "index" ? files(e.obj) : undefined;
      if (of && e.t === "member") of.add(e.prop);
      else if (of && e.t === "index" && e.idx.t === "lit" && typeof e.idx.v === "string") of.add(e.idx.v);
      else if (files(e)) shown.any = true;
      else waiting.push(...below(e).reverse());
    }
  }
  return shown;
}

/** A path as a prompt would write it. */
const plainPath = (path: string): string => path.trim().replace(/^\.\//, "");

/** Whether `text` names `path`, and not a longer path or word that holds it. */
function names(text: string, path: string): boolean {
  // `notes` is a word. A path under `.orrery/` may follow the workspace's own.
  if (!/[./]/.test(path)) return false;
  const before = path.startsWith(".orrery/") ? /[\w.-]$/ : /[\w./-]$/;
  for (let at = text.indexOf(path); at !== -1; at = text.indexOf(path, at + 1)) {
    const end = at + path.length;
    if (!before.test(text.slice(Math.max(0, at - 1), at)) && !/^(?:[\w-]|[./]\w)/.test(text.slice(end, end + 2)))
      return true;
  }
  return false;
}

/**
 * Files an agent is told of and never gets. Orrery keeps a produced file with the run, not at its
 * `path`, and an input is only in the prompt where an expression puts it. So each of these runs to
 * its end, and the agent works without what the step before it found (#2770). `unmade` holds the
 * paths of inputs that were answered already.
 */
function unseenFiles(graph: WorkflowGraph, unmade: ReadonlySet<string>): ValidationIssue[] {
  interface Turn {
    at: string;
    prompt?: string | undefined;
    template?: string | undefined;
    inputs: readonly ArtifactRef[];
    paths: string[];
  }
  const made: { name: string; kind: string; path: string }[] = [];
  const turns = walk(graph, "graph", (node, at, id): Turn[] => {
    const turn = (step: Omit<Turn, "at" | "paths">, files: readonly ArtifactSpec[], path: string): Turn[] => {
      const own = files.map(({ name, kind, path }) => ({ name: name ?? kind, kind, path: plainPath(path) }));
      made.push(...own);
      return [{ ...step, at: path, paths: own.map((file) => file.path) }];
    };
    if (node.type === "agent") {
      // A typed result has no path.
      if (node.output) made.push({ name: node.output.name ?? id, kind: node.output.kind, path: "" });
      return turn(node, node.produces, at);
    }
    if (node.type !== "decision") return [];
    const { source } = node as { source: DecisionSource };
    return source.kind === "agent" ? turn(source, source.produces ? [source.produces] : [], `${at}.source`) : [];
  });
  const byPath = new Map<string, string[]>();
  for (const { path, name } of made) byPath.set(path, [...(byPath.get(path) ?? []), name]);
  const ofKind = (kind: string | undefined) =>
    made.filter((file) => !kind || file.kind === kind).map(({ name }) => name);
  const show = (name: string) => `{{ inputs[${shortened(name)}].content }}`;

  return turns.flatMap(({ at, prompt, template, inputs, paths }) => {
    // A template is not read here, so what it shows is not known.
    if (template || prompt === undefined) return [];
    const shown = shownFiles(prompt);
    for (const kind of shown.artifactsByKind) for (const name of ofKind(kind)) shown.artifacts.add(name);
    const issues: ValidationIssue[] = [];
    inputs.forEach(({ as, name, kind }, i) => {
      const path = `${at}.inputs[${i}]`;
      const alias = as ?? name;
      // Which file one without a name turns out to be is not known, so any that is shown may be it.
      const seen =
        shown.any ||
        (alias ? shown.inputs.has(alias) : shown.inputs.size > 0) ||
        (name ? shown.artifacts.has(name) : shown.artifacts.size + shown.artifactsByKind.size > 0) ||
        (kind !== undefined && shown.artifactsByKind.has(kind));
      if (seen || unmade.has(path)) return;
      const put = show(alias ?? ofKind(kind)[0] ?? kind ?? "NAME");
      issues.push({ path, message: `the agent does not see this file: put ${put} in the prompt` });
    });
    if (inputs.every(({ as, name }) => as ?? name))
      for (const name of shown.inputs)
        if (!inputs.some((input) => (input.as ?? input.name) === name))
          issues.push({
            path: `${at}.prompt`,
            message: `inputs[${shortened(name)}] is empty here: list the file under 'inputs' of this step`,
          });
    const told = new Set([
      ...shown.inputs,
      ...shown.artifacts,
      ...inputs.flatMap(({ name, kind }) => (name ? [name] : ofKind(kind))),
    ]);
    for (const [path, files] of byPath) {
      if (shown.any || paths.includes(path) || files.some((name) => told.has(name)) || !names(prompt, path)) continue;
      const own = path.startsWith(".orrery/")
        ? ""
        : "; if the workspace has a file of its own there, change that 'path'";
      const file = files[0]!;
      issues.push({
        path: `${at}.prompt`,
        message: `names ${shortened(path)}, where Orrery does not keep the file ${shortened(file)}: list it under 'inputs' and put ${show(file)} in the prompt${own}`,
      });
    }
    return issues;
  });
}

/** Something a published workflow has that a one-off graph may not: `what` is the field, or `plugin`. */
export interface OneOffExtra {
  path: string;
  what: string;
}

/** One published workflow a one-off graph can reach, itself or through another. */
export interface OneOffReached {
  definition: WorkflowDefinition;
  /** Its own parts, with paths that begin `workflow(<id>)`. */
  parts: OneOffPart[];
  extras: OneOffExtra[];
}

/**
 * Every published workflow `graph` can reach, once each, and why that list cannot be complete, if
 * it cannot. The walk follows published workflows into each other; one that leads back to itself is
 * not followed twice.
 */
export function oneOffReach(
  graph: WorkflowGraph,
  workflow: OneOffCheckContext["workflow"],
): { reached: OneOffReached[]; problems: ValidationIssue[] } {
  const reached = new Map<string, OneOffReached>();
  const problems: ValidationIssue[] = [];
  const follow = (parts: OneOffPart[], from?: string): void => {
    for (const part of parts) {
      // A problem below the graph is told where the graph leads to it, and names the place itself.
      const path = from ?? part.path;
      if (part.kind === "choice")
        problems.push({
          path,
          message: `${part.path} chooses a workflow while it runs, so what would run cannot be shown for approval`,
        });
      if (part.kind !== "workflow" || reached.has(part.workflowId)) continue;
      const definition = workflow(part.workflowId);
      if (!definition) {
        // The validator says this of the graph's own references.
        if (from) problems.push({ path, message: `${part.path} names unknown workflow '${part.workflowId}'` });
        continue;
      }
      const at = `workflow(${part.workflowId})`;
      const found = { definition, parts: oneOffParts(definition, at), extras: extras(definition, at) };
      reached.set(part.workflowId, found);
      follow(found.parts, path);
    }
  };
  follow(oneOffParts(graph));
  return { reached: [...reached.values()], problems };
}

/** Fields that let a workflow do nothing more: labels, tighter limits, and what a person may ask for. */
const NO_EXTRA = ["meta", "revision", "usageLimits", ...IGNORED_FIELDS, "inputs"];

/**
 * What `definition` holds that a one-off graph may not. It goes by the same lists as the check, so
 * a field added to workflows later is reported here until someone decides otherwise.
 */
function extras(definition: WorkflowDefinition, at: string): OneOffExtra[] {
  const beyond = (raw: object, allowed: readonly string[], path: string): OneOffExtra[] =>
    Object.entries(raw)
      .filter(([key, value]) => value !== undefined && !allowed.includes(key) && !NO_EXTRA.includes(key))
      .map(([what]) => ({ path: `${path}.${what}`, what }));
  const { capabilities, ...rest } = definition;
  // `hooks: true` there only marks that the workflow has hooks, which are reported themselves.
  const { hooks: _marker, ...scope } = capabilities ?? {};
  return [
    ...beyond(rest, ROOT_FIELDS, at),
    ...(Object.keys(scope).length ? [{ path: `${at}.capabilities`, what: "capabilities" }] : []),
    ...Object.entries(definition.inputSchema?.fields ?? {}).flatMap(([name, input]) =>
      secretInputs(input, `${at}.inputSchema.fields.${name}`).map((path) => ({ path, what: "secretInput" })),
    ),
    ...walk(definition, at, (node, path): OneOffExtra[] => {
      const allowed = own(STEP_FIELDS, node.type);
      if (!allowed)
        return [{ path, what: "plugin" }, ...(node.hooks ? [{ path: `${path}.hooks`, what: "hooks" }] : [])];
      const { source, forEach } = node as { source?: DecisionSource; forEach?: ParallelForEach };
      return [
        ...beyond(node, allowed, path),
        ...(node.type === "decision" && source
          ? beyond(source, own(SOURCE_FIELDS, source.kind) ?? [], `${path}.source`)
          : []),
        // `workflow` is a part of its own, or a reason to refuse the graph.
        ...(node.type === "parallel" && forEach
          ? beyond(forEach, [...FOR_EACH_FIELDS, "workflow"], `${path}.forEach`)
          : []),
      ];
    }),
  ];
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
