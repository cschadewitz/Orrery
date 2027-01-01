/**
 * Static validation of workflow definitions. Runs at load time and from
 * `orrery validate` so authoring mistakes surface before any agent is spawned.
 */
import { validateRevisionCapability } from "../model/revision-input.js";
import { stepOutputSchemaProblem } from "../model/artifact.js";
import { checkExpression } from "../expr/index.js";
import type { AgentSelector, CapabilityScope } from "../model/agent.js";
import type { NodeDef, WorkflowDefinition, WorkflowGraph } from "../model/workflow.js";
import { checkTemplate } from "../template/render.js";
import { outgoing, reachable } from "./graph.js";
import { phoneGateOf } from "./phone-gate.js";
import { varExpression } from "./vars.js";
import { featureEnabled, featureTurnOn } from "../features.js";
import { PEER_COLLABORATION_FLAG } from "../peers/scope.js";
import type { NodeCollaboration } from "../peers/collaboration.js";

export interface ValidationIssue {
  path: string;
  message: string;
}

export interface ValidationResult {
  ok: boolean;
  errors: ValidationIssue[];
  warnings: ValidationIssue[];
}

/**
 * One thing a plugin has to say about a custom node's fields. `path` is relative to the node
 * (`.rubric`, `.questions.conflict`), the way the validator's own sub-paths are; a bare
 * segment (`rubric`) is accepted and prefixed. Absent means the node as a whole.
 */
export interface NodeIssue {
  path?: string | undefined;
  message: string;
}

/** What a custom node's validator reports (#308). Both lists may be empty or absent. */
export interface NodeValidation {
  errors?: NodeIssue[] | undefined;
  warnings?: NodeIssue[] | undefined;
}

export interface ValidationContext {
  /** Resolve referenced workflow ids (subworkflow / loop / parallel refs). */
  hasWorkflow?: (id: string) => boolean;
  /** Resolve template ids. */
  hasTemplate?: (id: string) => boolean;
  /** Resolve agent ids / roles. */
  hasAgent?: (selector: string | { id: string } | { role: string }) => boolean;
  /**
   * Check a `custom:*` node's own fields (#308). The core schema keeps custom nodes loose, so
   * this is where a registered executor's schema gets a say at load time rather than when the
   * run reaches the node. Return `undefined` when nothing has an opinion about this type.
   */
  validateCustomNode?: (node: NodeDef) => NodeValidation | undefined;
  /**
   * Resolve one agent step's scoped capabilities (#335) with the same resolver a launch and a
   * session open use. `workflowPath` and `nodePath` prefix the issues it returns. Absent (no
   * config at hand, as in a bare `orrery validate` of one file) skips the check.
   */
  checkCapabilities?: (input: CapabilityCheck) => { errors: ValidationIssue[]; warnings: ValidationIssue[] };
  /**
   * Resolve one agent step's peer collaboration (#373) against the configuration's
   * `collaboration` with the resolver a launch and a session open use. `nodePath` prefixes the
   * issues it returns. Absent (no config at hand) skips the cross-check; the flag is still checked.
   */
  checkCollaboration?: (input: CollaborationCheck) => { errors: ValidationIssue[]; warnings: ValidationIssue[] };
}

export interface CollaborationCheck {
  nodeId: string;
  collaboration: NodeCollaboration;
  /** The path of the node's `collaboration` field. */
  path: string;
}

export interface CapabilityCheck {
  agent: AgentSelector;
  workflow: CapabilityScope | undefined;
  workflowPath: string;
  nodeId: string;
  node: CapabilityScope | undefined;
  nodePath: string;
}

/** The workflow scope travels with the context into nested graphs. */
interface GraphContext extends ValidationContext {
  workflowCapabilities?: { scope: CapabilityScope | undefined; path: string };
  /** The root workflow's launch inputs: what a step's `secretEnv` may name (#363). */
  launchInputs?: WorkflowDefinition["inputSchema"];
}

export function validateWorkflow(def: WorkflowDefinition, ctx: ValidationContext = {}): ValidationResult {
  const errors: ValidationIssue[] = [];
  const warnings: ValidationIssue[] = [];
  const path = `workflow(${def.id})`;
  validateGraph(
    def,
    path,
    { ...ctx, workflowCapabilities: { scope: def.capabilities, path }, launchInputs: def.inputSchema },
    errors,
    warnings,
  );
  // A workflow-scope problem is found again at every agent step; report it once.
  const unique = (issues: ValidationIssue[]) => {
    const seen = new Set<string>();
    return issues.filter((i) => {
      const key = `${i.path}\0${i.message}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
  };
  const all = unique(errors);
  return { ok: all.length === 0, errors: all, warnings: unique(warnings) };
}

function validateGraph(
  graph: WorkflowGraph,
  path: string,
  ctx: GraphContext,
  errors: ValidationIssue[],
  warnings: ValidationIssue[],
): void {
  const err = (p: string, message: string) => errors.push({ path: p, message });
  const warn = (p: string, message: string) => warnings.push({ path: p, message });
  const ids = Object.keys(graph.nodes);
  for (const [id, node] of Object.entries(graph.nodes)) {
    if ((node.type === "gate" || node.type === "decision") && node.revision)
      errors.push(...validateRevisionCapability(graph, id, node.revision).errors);
  }

  const start = graph.nodes[graph.start];
  if (!start) err(`${path}.start`, `start node '${graph.start}' does not exist`);
  else if (start.type !== "start") err(`${path}.start`, `start node '${graph.start}' must have type 'start'`);
  const starts = ids.filter((id) => graph.nodes[id]!.type === "start");
  if (starts.length !== 1) err(`${path}.nodes`, `graph must contain exactly one start node (found ${starts.length})`);
  // A custom node may end the run itself (its executor returns an outcome), so it counts as a possible terminus.
  if (!ids.some((id) => mayBeTerminal(graph.nodes[id]!)))
    err(`${path}.nodes`, "graph must contain at least one end node (or a custom node that ends the run)");

  graph.edges.forEach((e, i) => {
    const p = `${path}.edges[${i}]`;
    if (!graph.nodes[e.from]) err(p, `edge source '${e.from}' does not exist`);
    if (!graph.nodes[e.to]) err(p, `edge target '${e.to}' does not exist`);
    if (e.when) {
      const m = checkExpression(e.when);
      if (m) err(`${p}.when`, m);
    }
    const from = graph.nodes[e.from];
    if (from?.type === "end") err(p, `end node '${e.from}' cannot have outgoing edges`);
    if (e.to === graph.start) err(p, "edges cannot target the start node");
  });

  for (const [id, n] of Object.entries(graph.nodes)) {
    const p = `${path}.nodes.${id}`;
    const outs = outgoing(graph, id);
    if (!mayBeTerminal(n) && outs.length === 0) err(p, `node '${id}' has no outgoing edges`);
    if (n.type === "decision" || n.type === "gate") {
      const unconditional = outs.filter((e) => !e.when);
      if (unconditional.length > 1) err(p, "decision nodes may have at most one unconditional (default) edge");
      if (outs.length > 0 && outs.every((e) => !e.when))
        warn(p, "decision node has no conditional edges; every choice goes the same way");
      // A gate a phone may answer: what each of its two options does is proved from the graph.
      const phone = phoneGateOf(graph, id);
      if (phone && !phone.ok) for (const problem of phone.problems) err(`${p}.phone`, problem);
    } else if (
      n.type === "start" ||
      n.type === "agent" ||
      n.type === "set" ||
      n.type === "loop" ||
      n.type === "parallel" ||
      n.type === "subworkflow"
    ) {
      const unconditional = outs.filter((e) => !e.when);
      if (outs.length > 1 && unconditional.length > 1)
        err(p, `node '${id}' has multiple unconditional outgoing edges; add 'when' conditions or use a parallel node`);
    }
    validateNode(n, id, p, graph, ctx, errors, warnings);
  }

  const seen = reachable(graph);
  for (const id of ids) if (!seen.has(id)) warn(`${path}.nodes.${id}`, `node '${id}' is unreachable from start`);
}

/** Node types that may end a run: `end`, and custom nodes whose executor can return an outcome. */
function mayBeTerminal(n: NodeDef): boolean {
  return n.type === "end" || n.type.startsWith("custom:");
}

function validateNode(
  n: NodeDef,
  id: string,
  p: string,
  graph: WorkflowGraph,
  ctx: GraphContext,
  errors: ValidationIssue[],
  warnings: ValidationIssue[],
): void {
  const err = (message: string, sub = "") => errors.push({ path: p + sub, message });
  const warn = (message: string, sub = "") => warnings.push({ path: p + sub, message });
  const checkRef = (ref: { workflow: string } | { graph: WorkflowGraph }, sub: string) => {
    if ("workflow" in ref) {
      if (ctx.hasWorkflow && !ctx.hasWorkflow(ref.workflow))
        err(`referenced workflow '${ref.workflow}' is not registered`, sub);
    } else validateGraph(ref.graph, p + sub, ctx, errors, warnings);
  };
  const checkAgentPrompt = (
    o: {
      template?: string | undefined;
      prompt?: string | undefined;
      agent: string | { id: string } | { role: string };
      capabilities?: CapabilityScope | undefined;
    },
    sub: string,
    noPrompt?: "review" | "command",
  ) => {
    // A code review step (#1176) or a command step (#1180) sends no prompt.
    const what = noPrompt === "review" ? "a code review step (review)" : "a command step (command)";
    if (noPrompt && (o.template || o.prompt)) err(`${what} sends no prompt: remove 'template' and 'prompt'`, sub);
    if (!noPrompt && !o.template && !o.prompt) err("agent step needs a 'template' id or an inline 'prompt'", sub);
    if (o.template && o.prompt) err("agent step must not set both 'template' and 'prompt'", sub);
    if (o.template && ctx.hasTemplate && !ctx.hasTemplate(o.template))
      err(`template '${o.template}' is not registered`, `${sub}.template`);
    if (o.prompt) {
      const m = checkTemplate(o.prompt);
      if (m) err(m, `${sub}.prompt`);
    }
    if (ctx.hasAgent && !ctx.hasAgent(o.agent))
      err(`agent selector ${JSON.stringify(o.agent)} cannot be resolved`, `${sub}.agent`);
    else if (ctx.checkCapabilities) {
      const checked = ctx.checkCapabilities({
        agent: o.agent,
        workflow: ctx.workflowCapabilities?.scope,
        workflowPath: ctx.workflowCapabilities?.path ?? "workflow",
        nodeId: id,
        node: o.capabilities,
        nodePath: p + sub,
      });
      errors.push(...checked.errors);
      warnings.push(...checked.warnings);
    }
  };
  /** Every vars-bearing node (set, agent, subworkflow) evaluates "="-prefixed values as expressions. */
  const checkVars = (vars: Record<string, unknown>) => {
    for (const [k, v] of Object.entries(vars)) {
      const expr = varExpression(v);
      if (expr === undefined) continue;
      const m = checkExpression(expr);
      if (m) err(m, `.vars.${k}`);
    }
  };
  switch (n.type) {
    case "agent":
      checkAgentPrompt(n, "", n.review ? "review" : n.command ? "command" : undefined);
      checkVars(n.vars);
      for (const [name, input] of Object.entries(n.secretEnv ?? {}))
        if (ctx.launchInputs?.fields[input]?.type !== "secret")
          err(`'${input}' is not a launch input of type 'secret' in this workflow's inputSchema`, `.secretEnv.${name}`);
      n.inputs.forEach((r, i) => {
        if (r.fromNode && !graph.nodes[r.fromNode])
          err(`input references unknown node '${r.fromNode}'`, `.inputs[${i}]`);
        if (!r.kind && !r.name && !r.fromNode) err("artifact ref needs kind, name or fromNode", `.inputs[${i}]`);
      });
      n.produces.forEach((s, i) => {
        const m = checkTemplate(s.path);
        if (m) err(m, `.produces[${i}].path`);
      });
      if (n.collaboration) {
        // Peer collaboration (#373) is refused, never ignored, while its flag is off.
        if (!featureEnabled(PEER_COLLABORATION_FLAG))
          err(
            `peer collaboration is experimental and off here: it needs ${featureTurnOn(PEER_COLLABORATION_FLAG)}`,
            ".collaboration",
          );
        else if (n.review || n.command)
          err("a code review or command step has no prompt turn, so it cannot collaborate", ".collaboration");
        else if (ctx.checkCollaboration) {
          const checked = ctx.checkCollaboration({
            nodeId: id,
            collaboration: n.collaboration,
            path: `${p}.collaboration`,
          });
          errors.push(...checked.errors);
          warnings.push(...checked.warnings);
        }
      }
      // A fork (#1140) branches the session of an agent step of the same graph.
      if (n.fork) {
        const source = graph.nodes[n.fork.from];
        if (!source) err(`fork references unknown node '${n.fork.from}'`, ".fork.from");
        else if (n.fork.from === id) err("a step cannot fork its own session", ".fork.from");
        else if (source.type !== "agent") err(`fork.from '${n.fork.from}' is not an agent node`, ".fork.from");
      }
      if (n.output) {
        const m = stepOutputSchemaProblem(n.output.schema);
        if (m) err(m, ".output.schema");
        // An artifact-present step is cancelled once its files exist, before any final answer.
        if (n.completion.mode === "artifact-present")
          err("a step with a typed result (output) needs completion.mode 'turn-end'", ".output");
      }
      // Role subagents (#1141): one definition per role.
      if (n.subagents) {
        const roles = new Set<string>();
        n.subagents.forEach((s, i) => {
          if (roles.has(s.role)) err(`role '${s.role}' is defined as a subagent twice`, `.subagents[${i}].role`);
          roles.add(s.role);
        });
      }
      if (n.review) {
        // The review is the whole turn, read-only: nothing to render into a prompt, no files written.
        if (n.inputs.length) err("a code review step (review) sends no prompt, so it takes no inputs", ".inputs");
        if (n.produces.length)
          err("a code review step (review) cannot write, so it has no deliverables (produces)", ".produces");
        if (n.output)
          err("a code review step (review) records its findings; it takes no typed result (output)", ".output");
        if (n.completion.mode !== "turn-end")
          err("a code review step (review) needs completion.mode 'turn-end'", ".completion.mode");
      }
      if (n.command) {
        // The command is the whole step: no prompt to render, nothing else asked of the agent.
        if (n.review) err("a step is a command step (command) or a code review step (review), not both", ".command");
        if (n.inputs.length) err("a command step (command) sends no prompt, so it takes no inputs", ".inputs");
        if (n.produces.length)
          err("a command step (command) records its output; it has no deliverables (produces)", ".produces");
        if (n.output) err("a command step (command) records its output; it takes no typed result (output)", ".output");
        if (n.completion.mode !== "turn-end")
          err("a command step (command) needs completion.mode 'turn-end'", ".completion.mode");
      }
      // artifact-present only ever waits for *required* deliverables; with none there is nothing to
      // watch and the step silently behaves like turn-end.
      if (n.completion.mode === "artifact-present" && !n.produces.some((s) => s.required)) {
        warn(
          "completion.mode 'artifact-present' has no required deliverable to wait for; the step behaves like 'turn-end' (mark a deliverable required: true or use mode: turn-end)",
          ".completion.mode",
        );
      }
      break;
    case "decision": {
      const s = n.source;
      if (s.kind === "expression") {
        const m = checkExpression(s.expr);
        if (m) err(m, ".source.expr");
      } else if (s.kind === "agent") checkAgentPrompt(s, ".source");
      // Options are `{ id, label, ... }` since #247, and `defaultOption` names an id - the
      // same thing an edge's `when: choice == '...'` compares, not the words on the button.
      if (n.defaultOption && !n.options.some((o) => o.id === n.defaultOption))
        err("defaultOption must be one of options", ".defaultOption");
      break;
    }
    case "gate":
      if (n.autoApproveWhen) {
        const m = checkExpression(n.autoApproveWhen);
        if (m) err(m, ".autoApproveWhen");
        // An id, for the same reason `defaultOption` is one.
        if (n.autoOption && !n.options.some((o) => o.id === n.autoOption))
          err("autoOption must be one of options", ".autoOption");
      }
      break;
    case "set":
      checkVars(n.vars);
      break;
    case "loop":
      if (n.mode === "forEach") {
        if (!n.items) err("forEach loop needs 'items'", ".items");
        else {
          const m = checkExpression(n.items);
          if (m) err(m, ".items");
        }
      } else {
        if (!n.condition) err(`${n.mode} loop needs 'condition'`, ".condition");
        else {
          const m = checkExpression(n.condition);
          if (m) err(m, ".condition");
        }
      }
      checkRef(n.body, ".body");
      break;
    case "parallel":
      if (!n.branches && !n.forEach) err("parallel node needs 'branches' or 'forEach'");
      if (n.branches && n.forEach) err("parallel node must not set both 'branches' and 'forEach'");
      if (n.branches) for (const [b, ref] of Object.entries(n.branches)) checkRef(ref, `.branches.${b}`);
      if (n.forEach) {
        for (const field of ["items", "key", "dependsOn", "workflow", "workItemId"] as const) {
          const expr = n.forEach[field];
          if (!expr) continue;
          const m = checkExpression(expr);
          if (m) err(m, `.forEach.${field}`);
        }
        if (n.forEach.dependsOn && !n.forEach.key)
          warn(
            "forEach.dependsOn without forEach.key compares against item indexes; set 'key' to something stable",
            ".forEach.dependsOn",
          );
        if (!n.forEach.body && !n.forEach.workflow)
          err("forEach needs a 'body' to run per item, a 'workflow' expression naming one, or both", ".forEach");
        if (n.forEach.body) checkRef(n.forEach.body, ".forEach.body");
      }
      break;
    case "subworkflow":
      checkRef({ workflow: n.workflow }, ".workflow");
      checkVars(n.vars);
      break;
    case "start":
    case "end":
      break;
    default:
      if (!String(n.type).startsWith("custom:")) err(`unknown node type '${String((n as { type: string }).type)}'`);
      else if (ctx.validateCustomNode) {
        const r = ctx.validateCustomNode(n);
        for (const i of r?.errors ?? []) err(i.message, issuePath(i.path));
        for (const i of r?.warnings ?? []) warn(i.message, issuePath(i.path));
      }
  }
}

/** A plugin's node-relative issue path as the validator's sub-path: `rubric` and `.rubric` both read `.rubric`. */
function issuePath(path: string | undefined): string {
  if (!path) return "";
  return path.startsWith(".") || path.startsWith("[") ? path : `.${path}`;
}
