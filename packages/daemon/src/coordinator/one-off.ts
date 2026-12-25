/**
 * One-off workflows for the coordinator (#2442, #2445; incubating flag `one-off-workflows`, which
 * also needs `coordinator`): the check of a graph, the daemon's reading of one it proposes, and the
 * last check before an approved one starts.
 *
 * The two tools are the coordinator's own. They are not in the shared operator registry, so an
 * outside MCP client never sees them, and their schemas name no `daemon`, so neither is ever routed
 * to a linked daemon.
 *
 * - `check_one_off_workflow` is a read. It answers `checkOneOffWorkflow` against the configuration in
 *   force, with the guards of a valid graph, and writes nothing.
 * - `run_one_off_workflow` is always a card. An invalid graph is answered to the agent and never
 *   reaches a person. A valid one is proposed with what the graph alone does not say under `checked`:
 *   each prompt's agent, host, model, shell access and template text, where a person is asked, every
 *   published workflow the run can reach with its revision and the same facts, the turn limit, the
 *   graph's digest and the configuration generation. The approval's `argsDigest` covers all of it. When the approved start is due, the graph is checked
 *   and everything is read again; any difference starts nothing.
 *
 * Both need the person's own authority to write a workflow and start it (`CoordinatorOneOffOptions.holds`),
 * asked afresh at every step. The start itself (#2444) is given as `start`; without one, only the
 * check is offered.
 */
import { isDeepStrictEqual } from "node:util";
import { z } from "zod";
import { loadEffectivePermissionPolicy } from "@orrery/agents";
import {
  CHECK_ONE_OFF_WORKFLOW_TOOL,
  checkOneOffWorkflow,
  CheckOneOffWorkflowArgsSchema,
  COORDINATOR_ACTION_ARGS_MAX,
  isOrreryError,
  ONE_OFF_DEFAULT_MAX_TURNS,
  oneOffParts,
  oneOffReach,
  oneOffWorkflowsEnabled,
  RUN_ONE_OFF_WORKFLOW_TOOL,
  RunOneOffWorkflowArgsSchema,
  templateReferences,
  unverifiedExecuteAllowed,
  type AgentSpec,
  type CoordinatorAction,
  type CoordinatorVia,
  type MutationActor,
  type OneOffCheck,
  type OneOffCheckContext,
  type OneOffPart,
  type PermissionPolicy,
  type RunOneOffWorkflowArgs,
  type RunTurnLimit,
  type TemplateRegistry,
  type ValidationContext,
  type ValidationIssue,
} from "@orrery/core";
import { workflowRevision, type GenerationMaterial } from "@orrery/engine";
import {
  COORDINATOR_CHECKED_ONE_OFF_KEY,
  CoordinatorCheckedOneOffSchema,
  CoordinatorOneOffActionArgsSchema,
  type CheckOneOffWorkflowResult,
  type CoordinatorCheckedOneOff,
  type CoordinatorToolView,
  type OneOffShell,
} from "@orrery/protocol";

export type CoordinatorOneOffTool = typeof CHECK_ONE_OFF_WORKFLOW_TOOL | typeof RUN_ONE_OFF_WORKFLOW_TOOL;

export function isCoordinatorOneOffTool(name: string): name is CoordinatorOneOffTool {
  return name === CHECK_ONE_OFF_WORKFLOW_TOOL || name === RUN_ONE_OFF_WORKFLOW_TOOL;
}

/** What an approved graph is started with (#2444). */
export interface OneOffStartInput {
  task: string;
  graph: Record<string, unknown>;
  inputs: Record<string, unknown>;
  turnLimit: RunTurnLimit;
  /** What the approval names. The start refuses any other graph, generation or workflow itself. */
  graphRevision: string;
  configGeneration: string;
  workflows: { id: string; version: string; revision: string }[];
  /** The person who approved it, whose run it is. */
  approver: MutationActor;
  /** The thread and action it was approved in: one action starts one run. */
  via: CoordinatorVia;
  /**
   * Asked synchronously just before the first durable write. It throws when the approval lapsed or
   * the approver may no longer start this: then nothing is written.
   */
  check: () => void;
}

export type OneOffStartAnswer =
  | { state: "started"; runId: string; operationId?: string | undefined }
  | { state: "refused"; code: string; message: string }
  /** It may have started. Never made again. */
  | { state: "unknown"; message: string; runId?: string | undefined };

export type OneOffStart = (input: OneOffStartInput) => Promise<OneOffStartAnswer>;

export interface CoordinatorOneOffOptions {
  /** The configuration generation in force. */
  material: () => GenerationMaterial;
  /** What a workflow is validated against in that same generation (`ConfigurationGenerations.validationContext`). */
  context: () => ValidationContext;
  /** The saved permission files an agent's session reads beside its configured rules. */
  permissionFiles: readonly string[];
  /** Absent: a graph can be checked and not run. */
  start?: OneOffStart | undefined;
  /**
   * Whether `actor`'s credential is in force and still theirs, and may both write any workflow and
   * start one. Never throws, never cached.
   */
  holds: (actor: MutationActor) => boolean;
}

/** What `coordinator.approvals` allows now, asked afresh at every check. */
export interface CoordinatorOneOffPolicy {
  readonly reads: boolean;
  readonly runs: boolean;
}

/** What proposing a graph came to: the arguments the action stores, or why nothing was proposed. */
export type OneOffProposal =
  | { ok: true; args: Record<string, unknown> }
  | { ok: false; outcome: "error" | "denied"; code: string; message: string };

const GRAPH_FORMAT = `The graph is { start, nodes, edges, vars?, inputSchema? }.
- nodes maps a step id to a step with a "type": start, end (outcome?: success or failure, message?), agent, decision, gate, set, loop, parallel or subworkflow. start names the start step.
- edges is a list of { from, to, when? }. when is an expression over vars, and over choice after a decision or a gate.
- agent: agent is an agent id or { "role": "<role>" }, with either prompt or template. inputs takes earlier files, produces declares the files it writes.
- decision: options, defaultOption?, and source, whose kind is expression, artifact, agent, human or matrix.
- gate asks the person: question, options?. set assigns vars; a value that starts with "=" is an expression.
- loop: mode, condition or items, maxIterations and body. parallel: branches, a map of names to bodies, or forEach { items, body }.
- A body or branch is { "graph": { start, nodes, edges } } or { "workflow": "<published workflow id>" }. subworkflow runs a published workflow: workflow, vars?.
Command steps, plugin steps, code review steps, hooks and secrets are refused. Name agents, roles and templates from list_launch_choices, and workflows from list_workflows.`;

const TOOLS: Record<CoordinatorOneOffTool, { effect: "read" | "run"; description: string; schema: z.ZodType<object> }> =
  {
    [CHECK_ONE_OFF_WORKFLOW_TOOL]: {
      effect: "read",
      description:
        "Check a workflow graph you wrote for one task, and the inputs it would start with. Answers every problem found and where it is, " +
        "or the guards of a valid graph. Stores nothing and asks nobody.\n" +
        GRAPH_FORMAT,
      schema: CheckOneOffWorkflowArgsSchema,
    },
    [RUN_ONE_OFF_WORKFLOW_TOOL]: {
      effect: "run",
      description:
        "Propose to run a workflow graph you wrote for one task, without saving it as a workflow. Always a card: the person sees the whole graph and approves once. " +
        "Use it only when they ask for work that no published workflow fits, and check the graph with check_one_off_workflow first, which describes the format. " +
        "task is one plain line saying what the run is for. maxTurns is the most agent turns the whole run may take; leave it out for the configured limit.",
      schema: RunOneOffWorkflowArgsSchema,
    },
  };

const ISSUES_TOLD = 20;

/** A check's issues as one bounded line. */
function issuesLine(issues: readonly ValidationIssue[]): string {
  const told = issues
    .slice(0, ISSUES_TOLD)
    .map((issue) => `${issue.path}: ${issue.message.replace(/\s+/g, " ").slice(0, 160)}`);
  const more = issues.length > ISSUES_TOLD ? `; and ${issues.length - ISSUES_TOLD} more` : "";
  return `${told.join("; ")}${more}`;
}

/** The agent's call a stored action was made for: its arguments without the daemon's reading. */
export function agentOneOffArgs(args: Readonly<Record<string, unknown>>): Record<string, unknown> {
  const { [COORDINATOR_CHECKED_ONE_OFF_KEY]: _checked, ...rest } = args;
  return rest;
}

/** Two titles no rule is written for: an allow whose pattern matches both allows any command. */
const ANY_TITLES = ["zq7-orrery-probe --one", "Xw9 orrery probe two"];

/**
 * Which commands `policy` allows without a person. The first rule that matches a call decides it, so
 * a rule for every command ends the search. A place (`scope`, `path`) says where a command runs and
 * not what it does, so only a title pattern makes an allow a narrow one. A judged rule never allows a
 * command (`judged-lane.ts`), so none is read here.
 */
function commandsAllowed(policy: PermissionPolicy): "any" | "some" | "none" {
  if (!unverifiedExecuteAllowed(policy)) return "none";
  let some = false;
  // A call the agent left unclassified (`other`) may be a command too.
  for (const kind of ["execute", "other"] as const) {
    let decided = false;
    for (const { match, decision } of policy.rules) {
      if (match.kind !== undefined && match.kind !== kind) continue;
      const { kind: _kind, ...conditions } = match;
      if (decision !== "allow") {
        if (Object.values(conditions).some((value) => value !== undefined)) continue;
        decided = true;
        break;
      }
      if (match.titlePattern === undefined) return "any";
      try {
        const pattern = new RegExp(match.titlePattern);
        if (ANY_TITLES.every((title) => pattern.test(title))) return "any";
        some = true;
      } catch {
        // A pattern that is not a regular expression never allows.
      }
    }
    if (!decided && policy.default === "allow") return "any";
  }
  return some ? "some" : "none";
}

/**
 * Whether `agent` may run shell commands without asking a person, under the rules in force now.
 * `some` and `none` are answered only for the Claude Agent SDK route, where the daemon itself decides
 * every call in process and a failure denies (`docs/agent-hook-coverage.md`). On an ACP route the
 * agent's own settings may allow more than Orrery's rules say, which is `unknown`. Opting into
 * `nativeToolHook: experimental` does not change that: it is a setting, not proof of coverage.
 */
export async function oneOffShell(agent: AgentSpec, permissionFiles: readonly string[]): Promise<OneOffShell> {
  // Its steps run under another daemon's rules.
  if (agent.type === "orrery-daemon") return "unknown";
  // Codex runs commands inside its own sandbox and asks only to leave it.
  if (agent.driver === "codex-app-server") return "any";
  let readable = true;
  const policy = await loadEffectivePermissionPolicy(agent, permissionFiles, () => {
    readable = false;
  });
  if (!readable) return "unknown";
  const allowed = commandsAllowed(policy);
  if (allowed === "any") return "any";
  return agent.driver === "claude-agent-sdk" ? allowed : "unknown";
}

/** A template's body, then the body of each template it includes, once each, under its id. */
function templateText(templates: TemplateRegistry, id: string): string {
  const { body } = templates.get(id);
  const parts = [body];
  const seen = new Set([id]);
  const include = (from: string): void => {
    for (const name of templateReferences(from)) {
      const partial = seen.has(name) ? undefined : templates.find(name);
      if (!partial) continue;
      seen.add(name);
      parts.push(`--- included template: ${name} ---\n${partial.body}`);
      include(partial.body);
    }
  };
  include(body);
  return parts.join("\n\n");
}

/** The published workflow a run started now would use for `id`. */
const publishedWorkflow = (material: GenerationMaterial, id: string) =>
  material.workflows.has(id) ? material.workflows.get(id) : undefined;

export class CoordinatorOneOff {
  constructor(private readonly options: CoordinatorOneOffOptions) {}

  /** Whether `tool` is offered to `actor` now, under the `coordinator.approvals` in force. */
  offers(actor: MutationActor, tool: CoordinatorOneOffTool, policy: CoordinatorOneOffPolicy): boolean {
    return (
      policy.reads &&
      (tool === CHECK_ONE_OFF_WORKFLOW_TOOL || (policy.runs && this.options.start !== undefined)) &&
      this.holds(actor)
    );
  }

  /** Whether `actor` may still write and start a one-off workflow. */
  holds(actor: MutationActor): boolean {
    return oneOffWorkflowsEnabled() && this.options.holds(actor);
  }

  tools(actor: MutationActor, policy: CoordinatorOneOffPolicy): CoordinatorToolView[] {
    return (Object.keys(TOOLS) as CoordinatorOneOffTool[])
      .filter((tool) => this.offers(actor, tool, policy))
      .map((name) => ({
        name,
        description: TOOLS[name].description,
        effect: TOOLS[name].effect,
        inputSchema: {
          ...z.toJSONSchema(TOOLS[name].schema, { io: "input", unrepresentable: "any" }),
          type: "object",
        },
      }));
  }

  /** What `check_one_off_workflow` answers, or undefined when `args` do not fit its schema. */
  check(args: unknown): CheckOneOffWorkflowResult | undefined {
    const parsed = CheckOneOffWorkflowArgsSchema.safeParse(args);
    if (!parsed.success) return undefined;
    const material = this.options.material();
    const configGeneration = material.snapshot.id;
    const checked = checkOneOffWorkflow(parsed.data, this.context(material));
    return {
      validation: checked.validation,
      ...(checked.ok ? { guards: { graphRevision: checked.revision, configGeneration } } : {}),
      asOf: new Date().toISOString(),
    };
  }

  /** Asked with no await after `material`, so both are the same generation. */
  private context(material: GenerationMaterial): OneOffCheckContext {
    return {
      ...this.options.context(),
      hasTemplate: (id) => material.templates.has(id),
      hasAgent: (selector) => material.agents.canResolve(selector),
      workflow: (id) => publishedWorkflow(material, id),
    };
  }

  /** Check the graph `args` propose and read what its card needs. Writes nothing. */
  async propose(args: unknown, defaultMaxTurns: number | undefined): Promise<OneOffProposal> {
    const refuse = (code: string, message: string): OneOffProposal => ({ ok: false, outcome: "error", code, message });
    const parsed = RunOneOffWorkflowArgsSchema.safeParse(args);
    if (!parsed.success)
      return refuse("PROTOCOL_MESSAGE", "invalid arguments; consult this tool's input schema. Nothing was proposed.");
    const read = await this.read(parsed.data, parsed.data.maxTurns ?? defaultMaxTurns ?? ONE_OFF_DEFAULT_MAX_TURNS);
    if (!read.ok)
      return refuse(
        "WORKFLOW_INVALID",
        `the graph cannot run as it is, so nothing was proposed. Fix every problem (check_one_off_workflow lists them whole) and propose it again: ${issuesLine(read.validation.errors)}`,
      );
    const stored = { ...(args as Record<string, unknown>), [COORDINATOR_CHECKED_ONE_OFF_KEY]: read.checked };
    if (Buffer.byteLength(JSON.stringify(stored)) > COORDINATOR_ACTION_ARGS_MAX)
      return refuse(
        "PROTOCOL_MESSAGE",
        `this graph, with the templates and published workflows its card has to show, is over the ${COORDINATOR_ACTION_ARGS_MAX / 1024} KiB an action holds. Make it smaller (shorter prompts, fewer steps, shorter templates, fewer published workflows) and propose it again. Nothing was proposed.`,
      );
    return { ok: true, args: stored };
  }

  /**
   * Start the graph an approved action holds, once. Everything the card showed is read again first
   * and must be the same. Never throws: a start that fails without an answer is `unknown`.
   */
  async start(
    approver: MutationActor,
    stored: unknown,
    via: CoordinatorVia,
    due: () => boolean,
    mayRun: () => boolean,
  ): Promise<OneOffStartAnswer> {
    const refused = (code: string, message: string): OneOffStartAnswer => ({ state: "refused", code, message });
    const start = this.options.start;
    if (!start || !mayRun())
      return refused("AUTH_FORBIDDEN", "the approver may no longer start one-off workflows, or they are turned off");
    const parsed = CoordinatorOneOffActionArgsSchema.safeParse(stored);
    if (!parsed.success) return refused("NOT_EXECUTABLE", "the approved action does not hold a checked graph");
    const { [COORDINATOR_CHECKED_ONE_OFF_KEY]: approved, ...args } = parsed.data;
    let now: Awaited<ReturnType<CoordinatorOneOff["read"]>>;
    try {
      now = await this.read(args, approved.turnLimit.max);
    } catch (error) {
      return refused(
        isOrreryError(error) ? error.code : "INTERNAL",
        "Orrery could not check the graph again; nothing was started",
      );
    }
    if (!now.ok || !isDeepStrictEqual(now.checked, approved))
      return refused("ONE_OFF_CHANGED", "what would run is no longer what the card showed; nothing was started");
    const check = (): void => {
      if (!due()) throw new OneOffStartRefused("lapsed", "the approval lapsed before the run was started");
      if (!mayRun())
        throw new OneOffStartRefused("AUTH_FORBIDDEN", "the approver may no longer start one-off workflows");
    };
    try {
      check();
    } catch (error) {
      return refused((error as OneOffStartRefused).code, (error as OneOffStartRefused).message);
    }
    try {
      return await start({
        task: args.task,
        graph: args.graph,
        inputs: args.inputs,
        turnLimit: approved.turnLimit,
        graphRevision: approved.graphRevision,
        configGeneration: approved.configGeneration,
        workflows: approved.workflows.map(({ id, version, revision }) => ({ id, version, revision })),
        approver,
        via,
        check,
      });
    } catch (error) {
      // The start's own last check, thrown through it: nothing was written.
      if (error instanceof OneOffStartRefused) return refused(error.code, error.message);
      return { state: "unknown", message: "the start failed before it answered; whether a run started is not known" };
    }
  }

  /** The daemon's reading of a graph, all of it from one configuration generation. */
  private async read(
    args: RunOneOffWorkflowArgs,
    maxTurns: number,
  ): Promise<{ ok: true; checked: CoordinatorCheckedOneOff } | Extract<OneOffCheck, { ok: false }>> {
    const material = this.options.material();
    const context = this.context(material);
    const check = checkOneOffWorkflow({ graph: args.graph, inputs: args.inputs }, context);
    if (!check.ok) return check;
    const { reached } = oneOffReach(check.graph, context.workflow);
    const parts = oneOffParts(check.graph);
    const shells = await this.shells(material, [parts, ...reached.map((r) => r.parts)].flat());

    const prompts = (of: OneOffPart[]) =>
      of.flatMap((part) => {
        if (part.kind !== "agent") return [];
        const { agent } = material.agents.resolve(part.agent);
        return {
          step: part.step,
          fact: {
            path: part.path,
            agentId: agent.id,
            // A remote daemon's agent runs on the remote or pool it names, not on its own `hostId`.
            hostId: agent.type === "orrery-daemon" ? (agent.profile ?? agent.pool ?? agent.hostId) : agent.hostId,
            ...(agent.defaultModel ? { model: agent.defaultModel } : {}),
            shell: shells.get(agent.id) ?? "unknown",
          },
        };
      });
    const questions = (of: OneOffPart[]) =>
      of.flatMap((part) => (part.kind === "question" ? { path: part.path, automatic: part.automatic } : []));
    const runs = (of: OneOffPart[]) =>
      of.flatMap((part) => (part.kind === "workflow" ? { path: part.path, id: part.workflowId } : []));

    const checked = CoordinatorCheckedOneOffSchema.parse({
      graphRevision: check.revision,
      configGeneration: material.snapshot.id,
      turnLimit: { max: maxTurns },
      agents: prompts(parts).map(({ step, fact }) => ({
        ...fact,
        ...(step.template
          ? { template: { id: step.template, text: templateText(material.templates, step.template) } }
          : {}),
      })),
      questions: questions(parts),
      runs: runs(parts),
      workflows: reached.map(({ definition, parts: own, extras }) => ({
        id: definition.id,
        name: definition.name,
        version: definition.version,
        revision: workflowRevision(definition),
        agents: prompts(own).map(({ fact }) => fact),
        questions: questions(own),
        runs: [...new Set(runs(own).map(({ id }) => id))],
        extras,
      })),
    });
    return { ok: true, checked };
  }

  /** `oneOffShell` of every agent `parts` prompt, by agent id. */
  private async shells(material: GenerationMaterial, parts: OneOffPart[]): Promise<Map<string, OneOffShell>> {
    const shells = new Map<string, OneOffShell>();
    for (const part of parts) {
      if (part.kind !== "agent") continue;
      const { agent } = material.agents.resolve(part.agent);
      if (!shells.has(agent.id)) shells.set(agent.id, await oneOffShell(agent, this.options.permissionFiles));
    }
    return shells;
  }
}

/** The last check before a start's first write refused it. */
export class OneOffStartRefused extends Error {
  constructor(
    readonly code: string,
    message: string,
  ) {
    super(message);
  }
}

/** How an approved start came out, for the agent's next turn; undefined for what every action is told alike. */
export function oneOffNotice(
  action: Pick<CoordinatorAction, "tool" | "outcome" | "code" | "receipt">,
): string | undefined {
  if (action.tool !== RUN_ONE_OFF_WORKFLOW_TOOL) return undefined;
  if (action.outcome === "ok")
    return `approved and started as the person: run ${action.receipt ?? "(not named)"}. The graph was not saved as a workflow.`;
  if (action.outcome === "unknown")
    return "approved, but Orrery could not confirm whether the run started. It was not repeated; look for it with list_runs before you propose it again.";
  if (action.code === "ONE_OFF_CHANGED")
    return "approved, but not started: the configuration, an agent's rules, a template or a published workflow changed since the card was made. Check the graph and propose it again.";
  return undefined;
}
