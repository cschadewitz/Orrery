/**
 * What the approval card of a one-off workflow says (#2445, incubating flag `one-off-workflows`),
 * as data: the app's card and `orrery coordinator chat` draw the same facts from this one reading.
 *
 * It keeps three rules:
 *
 * - **The whole graph, or no card.** Every step, arrow, prompt, variable and input is in the
 *   reading. A field without words of its own is shown by its name. Arguments that cannot be shown
 *   whole are refused with a reason, and a client offers no approval for them.
 * - **Two voices, kept apart.** `checked` on a step or on the card is what the daemon read when the
 *   action was proposed. Everything else is the agent's own words. The two must name the same
 *   prompts, templates, questions and published workflows, one for one.
 * - **No promise it cannot keep.** A gate that can answer itself says so and is never described as a
 *   stop for a person. A published workflow says what it may do that the graph may not.
 * - **Nothing invisible.** A character that would not show, or that would reorder the text around
 *   it, is written out as `[U+202E]`.
 */
import { WorkflowDefinitionSchema } from "@orrery/core/schemas";
import { CoordinatorOneOffActionArgsSchema, type CoordinatorCheckedOneOff, type OneOffShell } from "./one-off.js";

/** One thing the agent wrote about a step or the workflow. `prose` is for a person to read. */
export interface OneOffFact {
  label: string;
  value: string;
  prose?: boolean;
}

/** Where a step leads, and the condition under which it does. */
export interface OneOffArrow {
  to: string;
  when?: string;
  label?: string;
}

export interface OneOffCardAgent {
  agentId: string;
  hostId: string;
  model?: string;
  shell: OneOffShell;
  /** The template the prompt comes from, whole. */
  template?: { id: string; text: string };
}

/** A place that asks a person. `automatic`: it answers itself with `option` whenever `when` holds. */
export interface OneOffCardQuestion {
  automatic?: { when: string; option: string };
}

/** A published workflow a step runs. `OneOffCard.workflows` has the rest of it. */
export interface OneOffCardRun {
  /** Which part of the step runs it, for a step with several: `branch suite`. */
  slot?: string;
  id: string;
  name: string;
  version: string;
}

/** A published workflow the run can reach, itself or through another, as the daemon read it. */
export interface OneOffCardWorkflow {
  id: string;
  name: string;
  version: string;
  agents: (OneOffCardAgent & { path: string })[];
  questions: (OneOffCardQuestion & { path: string })[];
  /** The ids of the published workflows it runs in turn. */
  runs: string[];
  /** What it may do that the graph itself may not, in words, and where. */
  extras: { words: string; path: string }[];
}

export interface OneOffCardStep {
  /** Where it is in the arguments, unique on the card. */
  path: string;
  id: string;
  type: string;
  /** The agent's name for it. */
  name?: string;
  /** The prompt the agent wrote, whole. A step with a template has the template's text instead. */
  prompt?: string;
  facts: OneOffFact[];
  arrows: OneOffArrow[];
  checked: { agent?: OneOffCardAgent; question?: OneOffCardQuestion; runs: OneOffCardRun[] };
}

/** One graph: the workflow's own, or one inside a loop or a parallel step. */
export interface OneOffCardGraph {
  path: string;
  /** The step that holds it and which part of that step it is. Absent for the workflow's own. */
  within?: { step: string; slot: string };
  start: string;
  steps: OneOffCardStep[];
}

export interface OneOffCard {
  /** The agent's words for the whole. */
  task: string;
  /** The launch inputs, then the variables and input rules of the graph. */
  inputs: OneOffFact[];
  settings: OneOffFact[];
  /** The workflow's own graph first, then each nested one after the graph that holds it. */
  graphs: OneOffCardGraph[];
  /** Every published workflow it can reach. */
  workflows: OneOffCardWorkflow[];
  checked: { maxTurns: number; configGeneration: string };
  /** Some text held a character that is written out as its code. */
  revealed: boolean;
}

export type OneOffCardReading = { ok: true; card: OneOffCard } | { ok: false; reason: string };

type Json = Record<string, unknown>;

const STEP_TYPES = ["start", "end", "agent", "decision", "gate", "set", "loop", "parallel", "subworkflow"];
/** Labels a workflow file has at its top. Orrery ignores them here (`checkOneOffWorkflow`). */
const IGNORED = ["id", "version", "name", "description"];

const LABELS: Readonly<Record<string, string>> = {
  description: "Description",
  maxAttempts: "Most attempts",
  outcome: "Ends as",
  message: "Message",
  agent: "Agent asked for",
  template: "Template asked for",
  inputs: "Reads",
  produces: "Produces",
  output: "Typed result",
  completion: "Done when",
  vars: "Sets",
  limits: "Step limits",
  options: "Choices",
  defaultOption: "Choice when unclear",
  question: "Question",
  autoApproveWhen: "Answers itself when",
  autoOption: "Answers itself with",
  expr: "Expression",
  artifact: "Artifact",
  field: "Field read",
  condition: "Condition",
  items: "Once for each of",
  itemVar: "Item variable",
  indexVar: "Index variable",
  maxIterations: "Most rounds",
  breakOnFailure: "Stops when a round fails",
  key: "Branch key",
  dependsOn: "Waits for",
  concurrency: "At the same time",
  join: "Succeeds when",
  failFast: "Stops once that is decided",
};
const PROSE = new Set(["description", "message", "question"]);
/** Settings that matter to a decision and have a default: shown when the agent left them out too. */
const ALWAYS = new Set(["outcome", "options", "maxIterations", "breakOnFailure", "concurrency", "join", "failFast"]);
const DECIDED_BY: Readonly<Record<string, string>> = {
  expression: "an expression",
  artifact: "a field of an artifact",
  agent: "an agent",
  human: "a person",
  matrix: "a decision matrix",
};

/** What a published workflow may do that a one-off graph may not. A name not here is shown as it is. */
const EXTRAS: Readonly<Record<string, string>> = {
  command: "Runs a command",
  hooks: "Has hooks, which can run commands",
  plugin: "Has a plugin step",
  secretEnv: "Gives an agent a secret",
  secretInput: "Takes a secret or sensitive input",
  capabilities: "Changes an agent's MCP servers or skills",
  collaboration: "Lets agents message each other",
  fork: "Copies an agent's session",
  subagents: "Gives an agent subagents",
  review: "Has a code review step",
};

class Unshowable extends Error {}

/** Read a proposed action's arguments for its card, or say why they cannot be shown whole. */
export function readOneOffCard(args: unknown): OneOffCardReading {
  try {
    return { ok: true, card: new Reader().read(args) };
  } catch (error) {
    // Anything else (a graph nested too deep to walk, say) is not shown either.
    return { ok: false, reason: error instanceof Unshowable ? error.message : "its graph could not be read" };
  }
}

class Reader {
  private revealed = false;
  private readonly graphs: OneOffCardGraph[] = [];
  private agents = new Map<string, CoordinatorCheckedOneOff["agents"][number]>();
  private questions = new Map<string, CoordinatorCheckedOneOff["questions"][number]>();
  private runs = new Map<string, CoordinatorCheckedOneOff["runs"][number]>();
  private workflows = new Map<string, CoordinatorCheckedOneOff["workflows"][number]>();

  read(raw: unknown): OneOffCard {
    const parsed = CoordinatorOneOffActionArgsSchema.safeParse(raw);
    if (!parsed.success) throw new Unshowable("its arguments are not a one-off workflow this version can read");
    const { task, graph, inputs, maxTurns, checked } = parsed.data;
    if (maxTurns !== undefined && maxTurns !== checked.turnLimit.max)
      throw new Unshowable("the turn limit it asks for is not the one Orrery checked");
    this.agents = byPath(checked.agents);
    this.questions = byPath(checked.questions);
    this.runs = byPath(checked.runs);
    this.workflows = new Map(checked.workflows.map((workflow) => [workflow.id, workflow]));

    const body = Object.fromEntries(Object.entries(graph).filter(([key]) => !IGNORED.includes(key)));
    const definition = WorkflowDefinitionSchema.safeParse({ ...body, id: "one-off", name: "one-off" });
    if (!definition.success) throw new Unshowable("its graph is not a workflow this version can read");
    const read = definition.data as unknown as Json;
    if (drops(body, read)) throw new Unshowable("its graph holds something this version does not know");

    this.graph(body, read, "graph");
    if (this.agents.size + this.questions.size + this.runs.size > 0)
      throw new Unshowable("what Orrery checked names a step that is not in the graph");

    const known = ["start", "nodes", "edges", "vars", "inputSchema"];
    const fields = isObject(read.inputSchema) && isObject(read.inputSchema.fields) ? read.inputSchema.fields : {};
    return {
      task: this.show(task),
      inputs: Object.entries(inputs).map(([name, value]) => ({ label: this.show(name), value: this.value(value) })),
      settings: [
        ...this.named("Variable", isObject(body.vars) ? body.vars : {}),
        ...this.named("Input rule", fields),
        ...Object.entries(isObject(body.inputSchema) ? body.inputSchema : {})
          .filter(([key]) => key !== "fields")
          .map(([key, value]) => ({ label: `Input rules, ${this.show(key)}`, value: this.value(value) })),
        ...Object.entries(body)
          .filter(([key]) => !known.includes(key))
          .map(([key, value]) => ({ label: this.show(key), value: this.value(value) })),
        ...Object.entries(graph)
          .filter(([key]) => IGNORED.includes(key))
          .map(([key, value]) => ({ label: `${key} (Orrery ignores it)`, value: this.value(value) })),
      ],
      graphs: this.graphs,
      workflows: checked.workflows.map((workflow) => this.published(workflow)),
      checked: { maxTurns: checked.turnLimit.max, configGeneration: this.show(checked.configGeneration) },
      revealed: this.revealed,
    };
  }

  private graph(raw: Json, read: Json, path: string, within?: OneOffCardGraph["within"]): void {
    const nodes = read.nodes as Record<string, Json>;
    const rawNodes = raw.nodes as Record<string, Json>;
    const edges = read.edges as { from: string; to: string; when?: string; label?: string }[];
    const start = read.start as string;
    const has = (id: string) => Object.hasOwn(nodes, id);
    if (!has(start) || edges.some((edge) => !has(edge.from) || !has(edge.to)))
      throw new Unshowable("its graph has an arrow to a step that is not there");

    const drawn: OneOffCardGraph = { path, ...(within ? { within } : {}), start, steps: [] };
    this.graphs.push(drawn);
    for (const [id, node] of Object.entries(nodes)) {
      const type = node.type as string;
      if (!STEP_TYPES.includes(type)) throw new Unshowable(`it has a step of type ${this.show(type)}`);
      const at = `${path}.nodes.${id}`;
      const name = typeof node.name === "string" ? this.show(node.name) : undefined;
      const step: OneOffCardStep = {
        path: at,
        id,
        type,
        ...(name !== undefined ? { name } : {}),
        facts: [],
        arrows: edges
          .filter((edge) => edge.from === id)
          .map((edge) => ({
            to: edge.to,
            ...(edge.when !== undefined ? { when: this.show(edge.when) } : {}),
            ...(edge.label !== undefined ? { label: this.show(edge.label) } : {}),
          })),
        checked: { runs: [] },
      };
      drawn.steps.push(step);
      this.step(step, rawNodes[id]!, node, at);
    }
  }

  private step(step: OneOffCardStep, raw: Json, read: Json, at: string): void {
    const holder = step.name ?? step.id;
    /** What a container runs: a graph drawn after this one, or a published workflow. */
    const ref = (rawRef: unknown, readRef: unknown, sub: string, slot: string) => {
      const [from, to] = [rawRef as Json, readRef as Json];
      if (isObject(to.graph)) this.graph(from.graph as Json, to.graph, `${at}${sub}.graph`, { step: holder, slot });
      else step.checked.runs.push({ slot, ...this.run(`${at}${sub}`, to.workflow) });
    };

    if (step.type === "agent") this.prompt(step, read, at);
    const asks = step.type === "gate" || (step.type === "decision" && (read.source as Json).kind === "human");
    if (asks) this.question(step, read, at);
    for (const [key, value] of Object.entries(read)) {
      if (value === undefined || key === "type" || key === "name") continue;
      if (step.type === "agent" && key === "prompt") continue;
      // Said by the checked question, with the option it falls back to.
      if (step.checked.question?.automatic && (key === "autoApproveWhen" || key === "autoOption")) continue;
      if (step.type === "decision" && key === "source") {
        const source = value as Json;
        const by = source.kind as string;
        step.facts.push({ label: "Decided by", value: DECIDED_BY[by] ?? this.show(by), prose: true });
        if (by === "agent") this.prompt(step, source, `${at}.source`);
        this.facts(step, raw.source as Json, source, by === "agent" ? ["kind", "prompt"] : ["kind"]);
      } else if (step.type === "loop" && key === "body") ref(raw.body, value, ".body", "each round");
      else if (step.type === "parallel" && key === "branches")
        for (const [name, branch] of Object.entries(value as Json))
          ref((raw.branches as Json)[name], branch, `.branches.${name}`, `branch ${this.show(name)}`);
      else if (step.type === "parallel" && key === "forEach") {
        const [from, to] = [raw.forEach as Json, value as Json];
        if (to.workflow !== undefined) throw new Unshowable("it chooses a workflow while it runs");
        this.facts(step, from, to, ["body"]);
        if (to.body !== undefined) ref(from.body, to.body, ".forEach.body", "each item");
      } else if (step.type === "subworkflow" && key === "workflow")
        step.checked.runs.push(this.run(`${at}.workflow`, value));
      else this.facts(step, { [key]: raw[key] }, { [key]: value }, []);
    }
  }

  /** The agent's fields of a step in words: those it wrote, and the defaults that matter. */
  private facts(step: OneOffCardStep, raw: Json, read: Json, skip: readonly string[]): void {
    for (const [key, value] of Object.entries(read)) {
      if (skip.includes(key) || value === undefined) continue;
      if (raw[key] === undefined && !ALWAYS.has(key)) continue;
      const label = Object.hasOwn(LABELS, key) ? LABELS[key]! : this.show(key);
      if (key === "mode" && step.type === "loop") {
        const words = { until: "until the condition holds", while: "while the condition holds" } as Json;
        step.facts.push({
          label: "Repeats",
          value: (words[value as string] as string) ?? "for each item",
          prose: true,
        });
      } else if (key === "join")
        step.facts.push({
          label,
          value: value === "any" ? "any branch succeeds" : "all branches succeed",
          prose: true,
        });
      else if (key === "options") step.facts.push({ label, value: this.options(value as Json[]) });
      else if (key === "vars" && isObject(value))
        for (const [name, item] of Object.entries(value))
          step.facts.push({ label: `${label} ${this.show(name)}`, value: this.value(item) });
      else if (Array.isArray(value) && value.length > 0 && value.every(isObject))
        for (const item of value) step.facts.push({ label, value: this.pairs(item) });
      else if (typeof value === "boolean") step.facts.push({ label, value: value ? "yes" : "no", prose: true });
      else if (isObject(value) && Object.keys(value).length > 0) step.facts.push({ label, value: this.pairs(value) });
      else step.facts.push({ label, value: this.value(value), ...(PROSE.has(key) ? { prose: true } : {}) });
    }
  }

  private prompt(step: OneOffCardStep, read: Json, path: string): void {
    const checked = this.agents.get(path);
    if (!checked) throw new Unshowable(`Orrery did not check the agent of the step ${step.id}`);
    this.agents.delete(path);
    if (read.template !== checked.template?.id)
      throw new Unshowable(`the template of the step ${step.id} is not the one Orrery read`);
    if (typeof read.prompt === "string") step.prompt = this.show(read.prompt);
    else if (!checked.template) throw new Unshowable(`the step ${step.id} has no prompt to show`);
    const { template } = checked;
    step.checked.agent = {
      ...this.agent(checked),
      ...(template ? { template: { id: this.show(template.id), text: this.show(template.text) } } : {}),
    };
  }

  private agent(checked: CoordinatorCheckedOneOff["workflows"][number]["agents"][number]): OneOffCardAgent {
    return {
      agentId: this.show(checked.agentId),
      hostId: this.show(checked.hostId),
      ...(checked.model !== undefined ? { model: this.show(checked.model) } : {}),
      shell: checked.shell,
    };
  }

  private question(step: OneOffCardStep, read: Json, path: string): void {
    const checked = this.questions.get(path);
    if (!checked) throw new Unshowable(`Orrery did not check who answers the step ${step.id}`);
    this.questions.delete(path);
    const {
      autoApproveWhen: when,
      autoOption,
      options,
    } = read as {
      autoApproveWhen?: string;
      autoOption?: string;
      options: { id: string }[];
    };
    const option = when === undefined ? undefined : (autoOption ?? options[0]?.id);
    if (when !== checked.automatic?.when || option !== checked.automatic?.option)
      throw new Unshowable(`who answers the step ${step.id} is not what Orrery checked`);
    step.checked.question = this.answer(checked);
  }

  private answer({ automatic }: CoordinatorCheckedOneOff["questions"][number]): OneOffCardQuestion {
    return automatic ? { automatic: { when: this.show(automatic.when), option: this.show(automatic.option) } } : {};
  }

  private run(path: string, id: unknown): Omit<OneOffCardRun, "slot"> {
    const workflow = this.runs.get(path)?.id === id ? this.workflows.get(String(id)) : undefined;
    if (!workflow) throw new Unshowable(`Orrery did not check the published workflow ${this.show(String(id))}`);
    this.runs.delete(path);
    return { id: this.show(workflow.id), name: this.show(workflow.name), version: this.show(workflow.version) };
  }

  private published(workflow: CoordinatorCheckedOneOff["workflows"][number]): OneOffCardWorkflow {
    return {
      id: this.show(workflow.id),
      name: this.show(workflow.name),
      version: this.show(workflow.version),
      agents: workflow.agents.map((agent) => ({ ...this.agent(agent), path: this.show(agent.path) })),
      questions: workflow.questions.map((q) => ({ ...this.answer(q), path: this.show(q.path) })),
      runs: workflow.runs.map((id) => this.show(id)),
      extras: workflow.extras.map(({ what, path }) => ({
        words: Object.hasOwn(EXTRAS, what) ? EXTRAS[what]! : `Has ${this.show(what)}`,
        path: this.show(path),
      })),
    };
  }

  private named(what: string, values: Json): OneOffFact[] {
    return Object.entries(values).map(([name, value]) => ({
      label: `${what} ${this.show(name)}`,
      value: isObject(value) ? this.pairs(value) : this.value(value),
    }));
  }

  /** A question's choices: their ids where that is all they are, else one line for each. */
  private options(options: Json[]): string {
    const plain = options.every((o) => o.label === o.id && Object.keys(o).length === 2);
    return options.map((o) => (plain ? this.show(String(o.id)) : this.pairs(o))).join(plain ? ", " : "\n");
  }

  /** An object's fields on one line: `kind spec, path docs/spec.md`. */
  private pairs(item: Json): string {
    return Object.entries(item)
      .filter(([, value]) => value !== undefined)
      .map(([key, value]) => {
        const plain = typeof value === "string" && /^[\w./@-]+$/.test(value);
        return `${this.show(key)} ${plain ? value : this.show(JSON.stringify(value))}`;
      })
      .join(", ");
  }

  private value(value: unknown): string {
    return this.show(typeof value === "string" ? value : JSON.stringify(value));
  }

  /** `text` with every character that would not show, or would reorder the rest, written out. */
  private show(text: string): string {
    return text.replace(/[\p{Cc}\p{Cf}\p{Cs}\p{Zl}\p{Zp}\p{Default_Ignorable_Code_Point}]/gu, (c) => {
      if (c === "\n" || c === "\t") return c;
      this.revealed = true;
      return `[U+${c.codePointAt(0)!.toString(16).toUpperCase().padStart(4, "0")}]`;
    });
  }
}

/** Whether an agent may run shell commands without asking, in words. */
export const ONE_OFF_SHELL_WORDS: Readonly<Record<OneOffShell, string>> = {
  any: "Can run any shell command without asking you",
  some: "Can run some shell commands without asking you",
  none: "Cannot run a shell command without asking you",
  unknown: "Might run shell commands without asking you: Orrery could not tell",
};

/** What the turn limit does, and what it does not. */
export const oneOffLimitWords = (maxTurns: number): string =>
  `At most ${maxTurns} agent ${maxTurns === 1 ? "turn" : "turns"}, counted over this run and every run it starts. At the limit it pauses and asks you.`;
export const ONE_OFF_SPENDING_WORDS =
  "The limit counts turns, not cost. Orrery has no spending cap that covers every agent.";
/** What the graph cannot say about commands: a card must never imply that none run. */
export const ONE_OFF_HOOKS_WORDS =
  "Hooks set in your configuration can run commands during this workflow too. They are not listed here.";
export const ONE_OFF_PUBLISHED_WORDS = "Its prompts and conditions are not shown here.";

/** The agent that runs a step, and where. */
export const oneOffAgentWords = (agent: OneOffCardAgent): string =>
  `${agent.agentId} on ${agent.hostId}${agent.model !== undefined ? `, model ${agent.model}` : ""}`;
/** Who answers a question, and when nobody is asked. */
export const oneOffQuestionWords = ({ automatic }: OneOffCardQuestion): string =>
  automatic
    ? `Answers itself with ${automatic.option} when ${automatic.when}. Then nobody is asked.`
    : "Waits for a person to answer.";
export const oneOffRunWords = (run: OneOffCardRun): string => `${run.name} (${run.id}), version ${run.version}`;
/** Where a step leads: `docs when choice == 'yes' (keep it)`. */
export const oneOffArrowWords = ({ to, when, label }: OneOffArrow): string =>
  `${to}${when !== undefined ? ` when ${when}` : ""}${label !== undefined ? ` (${label})` : ""}`;
/** What a graph's section is called. */
export const oneOffGraphTitle = ({ within }: OneOffCardGraph): string =>
  within ? `Inside ${within.step}, ${within.slot}` : "Workflow";

const isObject = (value: unknown): value is Json =>
  value !== null && typeof value === "object" && !Array.isArray(value);

function byPath<T extends { path: string }>(items: readonly T[]): Map<string, T> {
  const map = new Map(items.map((item) => [item.path, item]));
  if (map.size !== items.length) throw new Unshowable("Orrery's check names one step twice");
  return map;
}

/** Whether reading `raw` left any of its keys out, at any depth. */
function drops(raw: unknown, read: unknown): boolean {
  if (Array.isArray(raw)) return Array.isArray(read) && raw.some((item, i) => drops(item, read[i]));
  if (!isObject(raw) || !isObject(read)) return false;
  return Object.entries(raw).some(([key, value]) => !Object.hasOwn(read, key) || drops(value, read[key]));
}
