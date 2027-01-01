/**
 * Dry run of a draft (#183): simulate one exact workflow definition with deterministic fixtures,
 * so an author can see which way it routes - and which branch it never takes - before anything
 * real runs.
 *
 * A dry run is a real run tree in the run store, every run of it tagged `dryRun` on its
 * `run.created` (see `DryRunSchema`), driven by an orchestrator of its own that is built to stay
 * inside Orrery:
 *
 * - **No agent.** An agent step resolves its inputs and renders its prompt as it would live, then
 *   records the fixture artifacts it was given, or the documented placeholder (below), instead
 *   of opening a session: its deliverables, then its typed result (`output`). A code review or
 *   command step (`review`, `command`) sends no prompt and records its findings or its command's
 *   result the same way; nothing is reviewed and no command runs (#1809). The session factory,
 *   the secret use check and the human input port of that orchestrator refuse outright, so a path
 *   that reached one would fail, not act.
 * - **Simulated choices.** A gate whose `autoApproveWhen` holds is decided by it, as live;
 *   otherwise it takes the fixture choice, or by default its `autoOption`, else its first
 *   option. A decision by expression or artifact field is evaluated as live; one a person, an
 *   agent or the plan would make takes the fixture choice, or by default its `defaultOption`,
 *   else its first option. Each is recorded as `dry-run:fixture` or `dry-run:default` and
 *   never as an answer: no pending gate is created, so nothing real can be approved by it.
 * - **Nothing outside.** No workspace is provisioned (the run gets a placeholder that names no
 *   directory), no Request or work item is bound, and planning intake goes to a scratch plan
 *   that the dry run alone sees. Container nodes (loop, parallel, subworkflow) run their
 *   children as dry runs. Every other executor - the planning and program nodes, any installed
 *   plugin's custom node - is blocked and named (`DRY_RUN_UNSUPPORTED`); its code never runs.
 * - **Never selectable.** The simulated definition stays out of the workflow-version store, where
 *   live admission and version discovery look. Its runs resolve it from the dry run's own
 *   registry, and the exact definition each run walked is kept privately in the execution store
 *   (`dryRunDefinitionKey`, by run id) before that run is created - which no launch path reads.
 * - **Bounded.** Fixtures are checked against the definition before anything is written; a
 *   step budget across the whole tree stops a cycle that never exits (`DRY_RUN_LIMIT`); and a
 *   dry run can be cancelled like any run.
 *
 * Placeholder artifacts: a required deliverable without a fixture is a document whose front
 * matter sets `dryRun: true` and each validated field - to the first value its `fieldValues`
 * allows, else to `dry-run` - with a body long enough for `minBodyLength`. A decision reading a
 * field the placeholder could not choose for (`dry-run` is rarely an option) falls to its
 * `defaultOption`, which is often the very branch worth seeing; give a fixture to take another.
 *
 * What the engine itself records for a step is keyed in the fixtures by its artifact's name, as
 * later steps read it: the `name` of the step's `output`, `review` or `command`, else its node id.
 * A typed result's text is JSON checked against `output.schema`, and its placeholder is shaped by
 * that schema (`placeholderOutput`); where none can be worked out, nothing is recorded and the
 * assumption says so. A command's text is JSON `{ exitCode?, stdout?, stderr? }`, exit code 0
 * unless given; any other code fails the step once recorded, as live. A review's is its findings.
 *
 * What it proves, and what it does not: a dry run shows that the routing, expressions,
 * templates and artifact contracts do what was meant with these fixtures. A simulated success
 * is no evidence that a live agent will produce those artifacts, that a tool or an
 * integration is available, or that a person would choose as the fixtures did.
 */
import type { AgentSession } from "@orrery/agents";
import {
  capabilityManifestKey,
  checkStepOutput,
  composeAgentPrompt,
  extractStructuredData,
  evaluateVars,
  OrreryError,
  parseFrontMatter,
  redactCapabilityManifest,
  sha256,
  silentLogger,
  WorkflowRegistry,
  type AgentNode,
  type ArtifactSpec,
  type DecisionNode,
  type DryRun,
  DryRunFixturesSchema,
  type DryRunAgentFixture,
  type DryRunFixtures,
  type DryRunReport,
  type DryRunSimulatedPrompts,
  DRY_RUN_MAX_PROMPT_BYTES,
  DRY_RUN_MAX_PROMPTS_BYTES,
  type GateNode,
  type MutationActor,
  type NodeDef,
  type OrreryEvent,
  type ParallelNode,
  type RunOverrides,
  type RunState,
  type WorkflowDefinition,
  type WorkflowGraph,
  type Workspace,
} from "@orrery/core";
import { memoryStores } from "@orrery/store";
import { z } from "zod";
import { binaryDeliverableType, textRulesOnBinary } from "./binary-artifact.js";
import { agentInstructions, resolveNodeCapabilities } from "./capabilities.js";
import { planDeliverables, validateArtifact } from "./executors/agent-step.js";
import { decisionExecutor, endExecutor, setExecutor, startExecutor } from "./executors/basic.js";
import { loopExecutor, parallelExecutor, subworkflowExecutor } from "./executors/containers.js";
import {
  completed,
  failed,
  NodeExecutorRegistry,
  type NodeExecutor,
  type ResolvedArtifact,
  type StepContext,
  type StepOutcome,
} from "./executors/types.js";
import type { HumanInputPort } from "./human-input.js";
import { dryRunDefinitionKey, INLINE_SEP, Orchestrator, workflowRevision } from "./orchestrator.js";
import { PlanService } from "./plan/service.js";
import { placeholderOutput, serializeOutput } from "./step-output-placeholder.js";
import type { WorkspaceProvider } from "./workspace/provider.js";

/** The most steps a dry run's whole tree may take unless the request says otherwise. */
export const DRY_RUN_DEFAULT_MAX_STEPS = 500;
/** The most a request may raise it to. */
export const DRY_RUN_MAX_STEPS = 5_000;

/** The version suffix a simulated definition is kept under, so it never collides with a real one. */
export const DRY_RUN_VERSION_MARK = "+dryrun.";

export { DryRunFixturesSchema, type DryRunAgentFixture, type DryRunFixtures, type DryRunReport } from "@orrery/core";

export interface DryRunRequest {
  /** The exact definition to simulate: a draft's, or a published one. */
  definition: WorkflowDefinition;
  /** Launch inputs, validated as a live launch would validate them. */
  vars?: Record<string, unknown>;
  fixtures?: DryRunFixtures;
  /** The draft revision the definition was taken from (#180), recorded with the run. */
  draftRevision?: number;
  overrides?: RunOverrides;
  actor?: MutationActor;
  /** Most steps across the whole tree; `DRY_RUN_DEFAULT_MAX_STEPS` when absent. */
  maxSteps?: number;
  /**
   * Called with the root's id once its `run.created` is written and before anything drives it:
   * where a daemon persists who owns the run. If it throws, the run is cancelled undriven and
   * the error is rethrown.
   */
  beforeDrive?: (runId: string) => Promise<void>;
}

export interface DryRunHandle {
  runId: string;
  /** The identity the run is bound to, as recorded on its `run.created`. */
  dryRun: DryRun;
  /** Settles with the root run's final state once the whole tree has stopped. */
  done: Promise<RunState>;
  cancel(reason?: string): Promise<void>;
  /**
   * The prompts its agent visits would have sent so far (#1380): held in memory for the caller
   * that started it, never persisted. Complete once `done` settles.
   */
  simulatedPrompts(): DryRunSimulatedPrompts;
}

/** The refusal for anything a dry run cannot simulate safely. */
export function dryRunUnsupported(nodeId: string, type: string, why: string): StepOutcome {
  return failed(
    "DRY_RUN_UNSUPPORTED",
    `a dry run cannot simulate node '${nodeId}' (${type}): ${why}`,
    { nodeId, nodeType: type },
    false,
    "none",
  );
}

function fixtureInvalid(message: string, details?: Record<string, unknown>): OrreryError {
  return new OrreryError("DRY_RUN_FIXTURE_INVALID", message, details);
}

/** Every node of a definition, nested inline graphs included, under its qualified id. */
function qualifiedNodes(graph: WorkflowGraph, prefix = ""): { qualifiedId: string; node: NodeDef }[] {
  const out: { qualifiedId: string; node: NodeDef }[] = [];
  for (const [id, node] of Object.entries(graph.nodes)) {
    const qualifiedId = prefix ? `${prefix}${INLINE_SEP}${id}` : id;
    out.push({ qualifiedId, node });
    if (node.type === "loop" && "graph" in node.body) out.push(...qualifiedNodes(node.body.graph, qualifiedId));
    if (node.type === "parallel") {
      if (node.forEach?.body && "graph" in node.forEach.body)
        out.push(...qualifiedNodes(node.forEach.body.graph, qualifiedId));
      for (const [branch, ref] of Object.entries(node.branches ?? {}))
        if ("graph" in ref) out.push(...qualifiedNodes(ref.graph, `${qualifiedId}${INLINE_SEP}${branch}`));
    }
  }
  return out;
}

/** A node's own id, without the inline path it is qualified by. */
const localId = (qualifiedId: string): string => qualifiedId.split(INLINE_SEP).at(-1)!;

/** The ids of the options a person, an agent or the plan would choose from at this node, if any. */
function simulatedOptions(node: NodeDef): string[] | undefined {
  if (node.type === "gate") return node.options.map((o) => o.id);
  if (node.type === "decision" && node.source.kind !== "expression" && node.source.kind !== "artifact")
    return node.options.map((o) => o.id);
  return undefined;
}

/** The artifact names a fixture may give an agent step: its deliverables, and what the engine records for it. */
function fixtureNames(id: string, node: AgentNode): string[] {
  return [
    ...node.produces.map((p) => p.name ?? p.kind),
    ...[node.output, node.review, node.command].flatMap((own) => (own ? [own.name ?? id] : [])),
  ];
}

/** Check fixtures against the definition before anything is written. */
function checkFixtures(def: WorkflowDefinition, fixtures: DryRunFixtures): void {
  const nodes = qualifiedNodes(def);
  const named = (key: string) =>
    nodes.filter((n) => n.qualifiedId === key || n.qualifiedId.endsWith(`${INLINE_SEP}${key}`));
  for (const [key, given] of Object.entries(fixtures.agents ?? {})) {
    const found = named(key);
    if (!found.length || found.some((n) => n.node.type !== "agent"))
      throw fixtureInvalid(`agent fixture '${key}' names no agent step of '${def.id}'`, { node: key });
    for (const fixture of Array.isArray(given) ? given : [given])
      for (const name of Object.keys(fixture.artifacts ?? {}))
        if (!found.some((n) => fixtureNames(localId(n.qualifiedId), n.node as AgentNode).includes(name)))
          throw fixtureInvalid(`agent fixture '${key}' gives '${name}', which that step does not produce`, {
            node: key,
            artifact: name,
          });
  }
  for (const [key, given] of Object.entries(fixtures.choices ?? {})) {
    const found = named(key);
    const options = found.map((n) => simulatedOptions(n.node));
    if (!found.length || options.some((o) => o === undefined))
      throw fixtureInvalid(
        `choice fixture '${key}' names no gate, or decision made by a person, an agent or the plan, in '${def.id}'`,
        { node: key },
      );
    for (const choice of Array.isArray(given) ? given : [given])
      if (options.some((o) => !o!.includes(choice)))
        throw fixtureInvalid(`choice fixture '${key}': '${choice}' is not one of its options`, {
          node: key,
          choice,
          options: options[0],
        });
  }
}

function canonicalJson(value: unknown): string {
  if (value === null || typeof value !== "object") return JSON.stringify(value) ?? "null";
  if (Array.isArray(value)) return `[${value.map(canonicalJson).join(",")}]`;
  const entries = Object.entries(value as Record<string, unknown>)
    .filter(([, v]) => v !== undefined)
    .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0));
  return `{${entries.map(([k, v]) => `${JSON.stringify(k)}:${canonicalJson(v)}`).join(",")}}`;
}

/** One placeholder document for a deliverable, satisfying its validation rules. */
export function placeholderArtifact(spec: ArtifactSpec, nodeId: string): string {
  const fields: Record<string, unknown> = { dryRun: true };
  for (const [f, allowed] of Object.entries(spec.validate?.fieldValues ?? {})) if (allowed[0]) fields[f] = allowed[0];
  for (const f of spec.validate?.requiredFields ?? []) fields[f] ??= "dry-run";
  const sentence = `Dry-run placeholder for the ${spec.kind} of step '${nodeId}': no agent wrote this. `;
  const min = spec.validate?.minBodyLength ?? 0;
  const body = sentence.repeat(Math.max(1, Math.ceil((min + 1) / sentence.length))).trim();
  if (isJson(spec)) return JSON.stringify({ ...fields, body });
  const front = Object.entries(fields).map(([k, v]) => `${JSON.stringify(k)}: ${JSON.stringify(v)}`);
  return `---\n${front.join("\n")}\n---\n${body}\n`;
}

function isJson(spec: ArtifactSpec): boolean {
  return spec.mediaType === "application/json" || spec.path.endsWith(".json");
}

const utf8 = new TextEncoder();

/** The UTF-8 bytes `value` takes on the wire, as JSON: escapes and multibyte characters counted. */
export function jsonBytes(value: unknown): number {
  return utf8.encode(JSON.stringify(value)).length;
}

/**
 * The longest prefix of `text` whose JSON encoding fits in `max` UTF-8 bytes, never ending in
 * the first half of a surrogate pair. `text` itself when it fits.
 */
export function cutToJsonBytes(text: string, max: number): string {
  if (jsonBytes(text) <= max) return text;
  const prefix = (n: number): string => {
    const code = n > 0 ? text.charCodeAt(n - 1) : 0;
    return text.slice(0, code >= 0xd800 && code <= 0xdbff ? n - 1 : n);
  };
  // The encoded size of a prefix never shrinks as it grows, so the longest one that fits is found
  // by bisection.
  let lo = 0;
  let hi = text.length;
  while (lo < hi) {
    const mid = Math.ceil((lo + hi) / 2);
    if (jsonBytes(prefix(mid)) <= max) lo = mid;
    else hi = mid - 1;
  }
  return prefix(lo);
}

/**
 * The prompts a dry run's agent visits would have sent (#1380), held in memory for the caller
 * that started it. Bounded on the wire, not in characters: each text's JSON encoding takes at most
 * `DRY_RUN_MAX_PROMPT_BYTES` UTF-8 bytes (cut at a character boundary, `truncated`), and the
 * whole `DryRunSimulatedPrompts` value at most `DRY_RUN_MAX_PROMPTS_BYTES`; a visit that would
 * pass that is counted in `omitted` instead.
 */
export class SimulatedPromptCollector {
  private readonly prompts: DryRunSimulatedPrompts["prompts"] = [];
  private omitted = 0;
  /** The encoded size of the value so far, with room for the largest `omitted` count. */
  private bytes = jsonBytes({ prompts: [], omitted: Number.MAX_SAFE_INTEGER });

  record(runId: string, nodeId: string, prompt: string): void {
    const text = cutToJsonBytes(prompt, DRY_RUN_MAX_PROMPT_BYTES);
    const entry = { runId, nodeId, text, ...(text.length < prompt.length ? { truncated: true as const } : {}) };
    // An entry after the first is preceded by a comma.
    const cost = jsonBytes(entry) + (this.prompts.length > 0 ? 1 : 0);
    if (this.bytes + cost > DRY_RUN_MAX_PROMPTS_BYTES) {
      this.omitted++;
      return;
    }
    this.bytes += cost;
    this.prompts.push(entry);
  }

  value(): DryRunSimulatedPrompts {
    return { prompts: this.prompts.map((p) => ({ ...p })), omitted: this.omitted };
  }
}

/** What a dry run's executors share across its tree. */
class Simulation {
  private steps = 0;
  private readonly visits = new Map<string, number>();
  constructor(
    readonly fixtures: DryRunFixtures,
    readonly maxSteps: number,
  ) {}

  /** What each agent visit would have sent: request-scoped and bounded. */
  readonly prompts = new SimulatedPromptCollector();

  /** Count a step against the budget; false once it is spent. */
  step(): boolean {
    return ++this.steps <= this.maxSteps;
  }

  /**
   * The fixture for this visit of a node: under its qualified id if one is given, else its plain
   * id. Visits are counted per node across the whole tree, in the order steps reach it.
   */
  take<T>(table: "agents" | "choices", ctx: StepContext): T | undefined {
    const given = this.fixtures[table] as Record<string, T | T[]> | undefined;
    const qualified = qualifiedId(ctx);
    const key = given?.[qualified] !== undefined ? qualified : ctx.nodeId;
    const counter = `${table}\u0000${qualified}`;
    const visit = this.visits.get(counter) ?? 0;
    this.visits.set(counter, visit + 1);
    const entry = given?.[key];
    if (entry === undefined) return undefined;
    return Array.isArray(entry) ? entry[Math.min(visit, entry.length - 1)] : entry;
  }
}

/** The node's id qualified by the inline path of the graph it is in (`loop::build`). */
function qualifiedId(ctx: StepContext): string {
  const path = ctx.definition.id.split(INLINE_SEP).slice(1);
  return [...path, ctx.nodeId].join(INLINE_SEP);
}

function assumption(kind: "fixture" | "default", detail: string): Record<string, unknown> {
  return { dryRun: { assumption: kind, detail } };
}

async function simulateChoice(
  ctx: StepContext,
  sim: Simulation,
  options: string[],
  fallback: string,
  what: string,
): Promise<StepOutcome> {
  const given = sim.take<string>("choices", ctx);
  const choice = given ?? fallback;
  const source = given !== undefined ? "dry-run:fixture" : "dry-run:default";
  await ctx.emit({ type: "decision.resolved", payload: { stepRunId: ctx.step.id, choice, source } });
  return completed({
    choice,
    data: assumption(
      given !== undefined ? "fixture" : "default",
      given !== undefined
        ? `${what} chose '${choice}' from the fixtures`
        : `${what} took '${choice}' by default (of ${options.join(", ")})`,
    ),
  });
}

/** The refusal of a fixture, or a placeholder, that breaks the step's own rules. */
function invalidContent(ctx: StepContext, name: string, given: boolean, reason: string): StepOutcome {
  return failed(
    "DRY_RUN_FIXTURE_INVALID",
    `the ${given ? "fixture" : "placeholder"} for '${name}' of '${ctx.nodeId}' is invalid: ${reason}`,
    { nodeId: ctx.nodeId, artifact: name },
    false,
    "none",
  );
}

/** What a dry run says of an agent step it completed: what came from fixtures and what it made up. */
function deliveredAssumption(supplied: string[], placeholders: string[], missing?: string): Record<string, unknown> {
  const detail = [
    supplied.length ? `fixture ${supplied.join(", ")}` : "",
    placeholders.length ? `placeholder ${placeholders.join(", ")}` : "",
    missing ?? "",
  ]
    .filter(Boolean)
    .join("; ");
  return assumption(
    placeholders.length || missing ? "default" : "fixture",
    `no agent ran; ${detail || "nothing to deliver"}`,
  );
}

/** What a command step's fixture may say its command did; what it leaves out is a clean, silent exit. */
const CommandFixtureSchema = z.strictObject({
  exitCode: z.number().int().default(0),
  stdout: z.string().default(""),
  stderr: z.string().default(""),
});

/**
 * A code review or command step (#1809): no prompt is sent live, so none is simulated, and what the
 * engine would record of the review or the command comes from the fixture or a placeholder.
 */
async function simulateRecordedStep(
  ctx: StepContext,
  own: { kind: string; name?: string | undefined },
  what: "review" | "command",
  fixture: DryRunAgentFixture | undefined,
): Promise<StepOutcome> {
  const name = own.name ?? ctx.nodeId;
  const given = fixture?.artifacts?.[name];
  const placeholder = `Dry-run placeholder for the ${what} of step '${ctx.nodeId}': `;
  let content: string;
  let exitCode = 0;
  if (what === "review") {
    content = given ?? `${placeholder}nothing was reviewed.`;
    if (!content.trim()) return invalidContent(ctx, name, true, "a code review needs its findings");
  } else {
    let value: unknown = { stdout: `${placeholder}no command ran.` };
    try {
      if (given !== undefined) value = JSON.parse(given);
    } catch {
      return invalidContent(ctx, name, true, "a command's result is JSON: { exitCode, stdout, stderr }");
    }
    const result = CommandFixtureSchema.safeParse(value);
    if (!result.success)
      return invalidContent(
        ctx,
        name,
        true,
        result.error.issues.map((i) => `${i.path.join(".") || "(root)"}: ${i.message}`).join("; "),
      );
    exitCode = result.data.exitCode;
    content = JSON.stringify(result.data, null, 2);
  }
  const mediaType = what === "review" ? "text/markdown" : "application/json";
  const artifact = await ctx.recordArtifact({ kind: own.kind, name, path: "", mediaType, required: true }, content);
  if (exitCode !== 0)
    return failed(
      "COMMAND_FAILED",
      `step ${ctx.nodeId}: the simulated command exited with ${exitCode}`,
      { exitCode, artifactId: artifact.id },
      false,
      "none",
    );
  return completed({
    artifactIds: [artifact.id],
    data: given !== undefined ? deliveredAssumption([name], []) : deliveredAssumption([], [name]),
  });
}

function simulatedFailure(ctx: StepContext, reason: string): StepOutcome {
  return failed("DRY_RUN_AGENT_FAILED", `simulated failure of '${ctx.nodeId}': ${reason}`, {}, false, "none");
}

async function simulateAgent(ctx: StepContext & { node: AgentNode }, sim: Simulation): Promise<StepOutcome> {
  const n = ctx.node;
  const fixture = sim.take<DryRunAgentFixture>("agents", ctx);
  if (n.review || n.command) {
    if (fixture?.fail) return simulatedFailure(ctx, fixture.fail);
    return n.review
      ? simulateRecordedStep(ctx, n.review, "review", fixture)
      : simulateRecordedStep(ctx, n.command!, "command", fixture);
  }
  // Inputs and the prompt as live, so a missing input or a template that does not render fails here.
  const resolved = await ctx.resolveInputs(n.inputs);
  const inputs = resolved.filter((a): a is ResolvedArtifact => a !== undefined);
  const views: Record<string, ResolvedArtifact> = {};
  n.inputs.forEach((ref, i) => {
    const a = resolved[i];
    if (a) views[ref.as ?? a.name] = a;
  });
  const vars = await evaluateVars(n.vars, (expr) => ctx.evaluate(expr));
  const extra = { inputs: views, vars: { ...ctx.run.state.run.vars, ...vars } };
  // The deliverables as live plans them - under the placeholder workspace - and the prompt as
  // live composes it (#1380): the task, the fencing paragraph and the deliverables block.
  const deliverables = await planDeliverables(ctx, n.agent, n.produces, extra);
  const pack = ctx.run.state.run.overrides?.templatePack;
  const body = n.template ? ctx.templates.get(n.template, pack ? { pack } : {}).body : (n.prompt ?? "");
  const prompt = composeAgentPrompt((await ctx.render(body, { ...extra, deliverables })).trim(), deliverables);
  // Kept for the caller that started the dry run only (#1380 review): the durable step keeps the hash.
  sim.prompts.record(ctx.run.id, ctx.nodeId, prompt);
  if (fixture?.fail) return simulatedFailure(ctx, fixture.fail);
  const artifactIds: string[] = [];
  const supplied: string[] = [];
  const placeholders: string[] = [];
  for (const [i, spec] of n.produces.entries()) {
    const name = spec.name ?? spec.kind;
    const given = fixture?.artifacts?.[name];
    if (given === undefined && !spec.required) continue;
    const content = given ?? placeholderArtifact(spec, ctx.nodeId);
    // A binary deliverable as live collects one (#2535): the text stands in for its bytes, and
    // rules about text cannot be met.
    const binary = binaryDeliverableType(spec, deliverables[i]!.path);
    const mediaType = binary ?? (isJson(spec) ? "application/json" : (spec.mediaType ?? "text/markdown"));
    let reason: string | undefined;
    try {
      reason = binary
        ? textRulesOnBinary(spec, binary)
        : validateArtifact(spec, extractStructuredData(content, mediaType), parseFrontMatter(content).body);
    } catch (error) {
      reason = `could not parse its structured data: ${(error as Error).message}`;
    }
    if (reason) return invalidContent(ctx, name, given !== undefined, reason);
    const parents = inputs.map((a) => a.id);
    const artifact = binary
      ? await ctx.recordBinaryArtifact({ ...spec, mediaType }, Buffer.from(content, "utf8"), { parents })
      : await ctx.recordArtifact({ ...spec, mediaType }, content, { parents });
    artifactIds.push(artifact.id);
    (given !== undefined ? supplied : placeholders).push(name);
  }
  // The typed result (#1809), recorded after the deliverables as live, from an answer that passes the same check.
  let missing: string | undefined;
  if (n.output) {
    const name = n.output.name ?? ctx.nodeId;
    // A deliverable of the same name takes the fixture: the name cannot tell the two apart.
    const taken = n.produces.some((spec) => (spec.name ?? spec.kind) === name);
    const given = taken ? undefined : fixture?.artifacts?.[name];
    let value: Record<string, unknown> | undefined;
    if (given === undefined) value = placeholderOutput(n.output.schema);
    else {
      const checked = checkStepOutput(n.output.schema, given);
      if ("problem" in checked) return invalidContent(ctx, name, true, checked.problem);
      value = checked.value;
    }
    if (value) {
      const artifact = await ctx.recordArtifact(
        { kind: n.output.kind, name, path: "", mediaType: "application/json", required: true },
        serializeOutput(value),
        { parents: inputs.map((a) => a.id) },
      );
      artifactIds.push(artifact.id);
      (given !== undefined ? supplied : placeholders).push(name);
    } else missing = `no typed result '${name}': no placeholder fits its schema, so give it a fixture`;
  }
  return completed({
    artifactIds,
    data: { promptHash: sha256(prompt), ...deliveredAssumption(supplied, placeholders, missing) },
  });
}

/** The executors of a dry run over the ones live runs use: only what is safe to simulate runs. */
function simulationExecutors(live: NodeExecutorRegistry, sim: Simulation): NodeExecutorRegistry {
  const registry = new NodeExecutorRegistry();
  const guarded = (type: string, execute: (ctx: StepContext) => Promise<StepOutcome>): NodeExecutor => ({
    type: type as NodeDef["type"],
    execute: async (ctx) => {
      if (!sim.step())
        return failed(
          "DRY_RUN_LIMIT",
          `the dry run took more than ${sim.maxSteps} steps; a cycle may never exit with these fixtures`,
          { maxSteps: sim.maxSteps },
          false,
          "none",
        );
      return execute(ctx);
    },
  });
  // Pure control flow, and containers whose children are dry runs of this same orchestrator.
  for (const executor of [startExecutor, endExecutor, setExecutor, loopExecutor, subworkflowExecutor])
    registry.register(guarded(executor.type, (ctx) => executor.execute(ctx as never)));
  registry.register(
    guarded("parallel", (ctx) => {
      const node = ctx.node as ParallelNode;
      if (node.forEach?.workItemId !== undefined)
        return Promise.resolve(dryRunUnsupported(ctx.nodeId, "parallel", "its branches are bound to work items"));
      return parallelExecutor.execute(ctx as never);
    }),
  );
  registry.register(guarded("agent", (ctx) => simulateAgent(ctx as StepContext & { node: AgentNode }, sim)));
  registry.register(
    guarded("decision", (ctx) => {
      const node = ctx.node as DecisionNode;
      if (node.source.kind === "expression" || node.source.kind === "artifact")
        return decisionExecutor.execute(ctx as never);
      const ids = node.options.map((o) => o.id);
      return simulateChoice(ctx, sim, ids, node.defaultOption ?? ids[0]!, `decision by ${node.source.kind}`);
    }),
  );
  registry.register(
    guarded("gate", async (ctx) => {
      const node = ctx.node as GateNode;
      const ids = node.options.map((o) => o.id);
      if (node.autoApproveWhen && (await ctx.evaluate(node.autoApproveWhen))) {
        const choice = node.autoOption ?? ids[0]!;
        await ctx.emit({ type: "decision.resolved", payload: { stepRunId: ctx.step.id, choice, source: "gate:auto" } });
        return completed({ choice });
      }
      return simulateChoice(ctx, sim, ids, node.autoOption ?? ids[0]!, "gate");
    }),
  );
  // A dry run is bound to no work item, so there is never a dependency to wait for.
  registry.register(
    guarded("custom:plan-await", () =>
      Promise.resolve(
        completed({
          data: { skipped: "no work item", ...assumption("default", "a dry run waits on no plan dependency") },
        }),
      ),
    ),
  );
  // Every other type - the planning and program nodes, and any installed plugin's - is blocked
  // and named. A plugin's code gets the whole step context, stores included, so nothing short of
  // an enforced boundary of its own could keep a callback of it inside the simulation.
  for (const type of live.types()) {
    if (registry.get(type)) continue;
    registry.register(
      guarded(type, (ctx) =>
        Promise.resolve(
          dryRunUnsupported(
            ctx.nodeId,
            type,
            type.startsWith("custom:plan-") ||
              type === "custom:materialize-work-items" ||
              type === "custom:decision-matrix"
              ? "it acts on the plan or on real work items"
              : "a plugin's node runs code a dry run cannot keep from acting outside Orrery",
          ),
        ),
      ),
    );
  }
  return registry;
}

function refusingProvider(): WorkspaceProvider {
  return {
    name: "dry-run",
    provision: () => Promise.reject(new OrreryError("NOT_SUPPORTED", "a dry run provisions no workspace")),
  };
}

const refusingHumanInput: HumanInputPort = {
  ask: () => Promise.reject(new OrreryError("NOT_SUPPORTED", "a dry run asks nobody; its choices are simulated")),
};

/** The placeholder workspace a dry run's runs carry: it names no directory anything may use. */
export const DRY_RUN_WORKSPACE: Workspace = { hostId: "dry-run", cwd: "dry-run:", provider: "dry-run" };

/**
 * Start a dry run of `request.definition` beside `base`, on its stores and its current
 * configuration. Refuses invalid fixtures or launch inputs before anything is written; once it
 * resolves, the run exists and `done` settles when it stops.
 */
export async function startDryRun(base: Orchestrator, request: DryRunRequest): Promise<DryRunHandle> {
  const fixtures = DryRunFixturesSchema.safeParse(request.fixtures ?? {});
  if (!fixtures.success)
    throw fixtureInvalid(
      `dry-run fixtures are invalid: ${fixtures.error.issues.map((i) => `${i.path.join(".") || "fixtures"}: ${i.message}`).join("; ")}`,
    );
  const maxSteps = request.maxSteps ?? DRY_RUN_DEFAULT_MAX_STEPS;
  if (!Number.isInteger(maxSteps) || maxSteps < 1 || maxSteps > DRY_RUN_MAX_STEPS)
    throw fixtureInvalid(`maxSteps must be a whole number from 1 to ${DRY_RUN_MAX_STEPS}`);
  const draft = request.definition;
  if (draft.id.includes(INLINE_SEP) || draft.version.includes(DRY_RUN_VERSION_MARK))
    throw new OrreryError("WORKFLOW_INVALID", "a dry run takes a root workflow definition");
  checkFixtures(draft, fixtures.data);

  const generation = base.generations?.current;
  const agents = (generation?.agents ?? base.agents).withOverrides(request.overrides);
  const definitionRevision = workflowRevision(draft);
  // Kept under a version of its own, content-addressed, so it never meets a real one.
  const simulated: WorkflowDefinition = {
    ...draft,
    version: `${draft.version}${DRY_RUN_VERSION_MARK}${definitionRevision.slice("sha256:".length, "sha256:".length + 16)}`,
  };
  const workflows = new WorkflowRegistry();
  for (const def of (generation?.workflows ?? base.workflows).list()) workflows.register(def);
  workflows.register(simulated);

  const capabilities = agentInstructions(draft)
    .filter((step) => agents.canResolve(step.agent))
    .map((step) => {
      const { agent } = agents.resolve(step.agent);
      const manifest = resolveNodeCapabilities({
        registry: agents,
        agent,
        workflow: draft.capabilities,
        nodeId: step.nodeId,
        node: step.scope,
        nodePath: step.nodePath,
        digests: true,
      }).manifest;
      return `${step.qualifiedId}=${capabilityManifestKey(redactCapabilityManifest(manifest))}`;
    })
    .sort();
  const dryRun: DryRun = {
    definitionRevision,
    ...(request.draftRevision !== undefined ? { draftRevision: request.draftRevision } : {}),
    ...(generation ? { configGeneration: generation.snapshot.id } : {}),
    fixtures: `sha256:${sha256(canonicalJson(fixtures.data))}`,
    capabilities: `sha256:${sha256(capabilities.join("\n"))}`,
  };

  const sim = new Simulation(fixtures.data, maxSteps);
  const refuseSession = (): Promise<AgentSession> =>
    Promise.reject(new OrreryError("NOT_SUPPORTED", "a dry run opens no agent session"));
  const orchestrator = new Orchestrator({
    stores: base.stores,
    agents: generation?.agents ?? base.agents,
    workflows,
    templates: generation?.templates ?? base.templates,
    executors: simulationExecutors(generation?.executors ?? base.executors, sim),
    humanInput: refusingHumanInput,
    workspaceProvider: refusingProvider(),
    sessionFactory: refuseSession,
    // Set, so a step using a secret reference is not refused at launch; never satisfied.
    secretUse: () => Promise.reject(new OrreryError("NOT_SUPPORTED", "a dry run resolves no secret")),
    plan: new PlanService({
      stores: memoryStores(),
      clock: base.clock,
      logger: silentLogger,
      defaults: base.plan.defaults,
    }),
    clock: base.clock,
    logger: base.logger.child({ component: "dry-run" }),
    dryRun,
  });
  let runId: string;
  try {
    runId = await orchestrator.startRun({
      workflowId: simulated.id,
      workflowVersion: simulated.version,
      vars: request.vars ?? {},
      workspace: { ...DRY_RUN_WORKSPACE },
      ...(request.overrides ? { overrides: request.overrides } : {}),
      ...(request.actor ? { actor: request.actor } : {}),
    });
  } catch (error) {
    orchestrator.detach();
    throw error;
  }
  if (request.beforeDrive)
    try {
      await request.beforeDrive(runId);
    } catch (error) {
      try {
        await orchestrator.cancel(runId, "dry run refused before it started", request.actor);
      } finally {
        orchestrator.detach();
      }
      throw error;
    }
  const done = orchestrator.run(runId).finally(() => orchestrator.detach());
  return {
    runId,
    dryRun,
    done,
    cancel: (reason = "dry run cancelled") => orchestrator.cancel(runId, reason, request.actor),
    simulatedPrompts: () => sim.prompts.value(),
  };
}

/**
 * The exact definition a run of a dry run walked - root, inline graph or registered child - from
 * the snapshot taken before its `run.created`. Never the workflow catalog: a registered child may
 * have changed or gone since.
 */
export async function dryRunDefinition(
  orchestrator: Orchestrator,
  state: RunState,
): Promise<WorkflowDefinition | undefined> {
  if (!state.run.dryRun) return undefined;
  const kept = (await orchestrator.stores.execution.getGeneration(dryRunDefinitionKey(state.run.id))) as
    WorkflowDefinition | undefined;
  return kept && kept.id === state.run.workflowId && kept.version === state.run.workflowVersion ? kept : undefined;
}

// --------------------------------------------------------------------------- report

export const DRY_RUN_LIMITS =
  "Simulated with fixtures: no agent, tool, integration or person took part. This shows how the workflow routes with " +
  "these fixtures; it is not evidence that a live run would produce them.";

/**
 * Trace a dry run's tree from its logs: the choices made and by whom, the branches never taken,
 * the assumptions behind them, and what failed. Read-only; refuses a run that is not a dry run.
 */
export async function dryRunReport(orchestrator: Orchestrator, runId: string): Promise<DryRunReport> {
  const root = await orchestrator.getState(runId);
  if (!root.run.dryRun) throw new OrreryError("RUN_STATE", `run ${runId} is not a dry run`, { runId });
  const report: DryRunReport = {
    runId,
    status: root.run.status,
    ...(root.run.outcome ? { outcome: root.run.outcome } : {}),
    dryRun: root.run.dryRun,
    runs: [],
    choices: [],
    untakenOptions: [],
    untakenEdges: [],
    unreachedNodes: [],
    assumptions: [],
    failures: [],
    limits: DRY_RUN_LIMITS,
  };
  const queue = [root];
  for (let i = 0; i < queue.length && i < 10_000; i++) {
    const state = queue[i]!;
    const id = state.run.id;
    report.runs.push({ runId: id, workflowId: state.run.workflowId, status: state.run.status });
    const events: OrreryEvent[] = await orchestrator.stores.events.read(id);
    const stepNode = new Map(Object.values(state.steps).map((s) => [s.id, s.nodeId]));
    const chosen = new Map<string, Set<string>>();
    for (const e of events)
      if (e.type === "decision.resolved") {
        const nodeId = stepNode.get(e.payload.stepRunId) ?? "?";
        report.choices.push({ runId: id, nodeId, choice: e.payload.choice, source: e.payload.source });
        chosen.set(nodeId, (chosen.get(nodeId) ?? new Set()).add(e.payload.choice));
      }
    const order = state.stepOrder.map((s) => state.steps[s]!).filter((s) => !s.reusedFrom);
    for (const step of order) {
      const dry = (step.result?.data as { dryRun?: { assumption: string; detail: string } } | undefined)?.dryRun;
      if (dry) report.assumptions.push({ runId: id, nodeId: step.nodeId, ...dry });
      if (step.status === "failed" && step.error)
        report.failures.push({ runId: id, nodeId: step.nodeId, code: step.error.code, message: step.error.message });
      for (const child of step.childRunIds) queue.push(await orchestrator.getState(child));
    }
    const def = await dryRunDefinition(orchestrator, state);
    if (!def) continue;
    const visited = new Set(order.map((s) => s.nodeId));
    const followed = new Set<string>();
    for (let k = 1; k < order.length; k++) followed.add(`${order[k - 1]!.nodeId}\u0000${order[k]!.nodeId}`);
    for (const [nodeId, node] of Object.entries(def.nodes)) {
      if (!visited.has(nodeId)) continue;
      if (node.type === "gate" || node.type === "decision") {
        const untaken = node.options.map((o) => o.id).filter((o) => !chosen.get(nodeId)?.has(o));
        if (untaken.length) report.untakenOptions.push({ runId: id, nodeId, options: untaken });
      }
    }
    for (const edge of def.edges)
      if (visited.has(edge.from) && !followed.has(`${edge.from}\u0000${edge.to}`))
        report.untakenEdges.push({
          runId: id,
          from: edge.from,
          to: edge.to,
          ...(edge.label ? { label: edge.label } : {}),
        });
    const unreached = Object.keys(def.nodes).filter((n) => !visited.has(n));
    if (unreached.length) report.unreachedNodes.push({ runId: id, nodeIds: unreached });
  }
  return report;
}
