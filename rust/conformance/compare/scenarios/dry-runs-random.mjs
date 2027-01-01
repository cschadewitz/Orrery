/**
 * Dry runs (#183) of workflows made up at random: steps with deliverables, typed results, code reviews and
 * commands, choices of every kind, loops, branches and workflows inside others, with made-up fixtures, some
 * of them wrong. Nothing real runs, so what each simulation says is all there is to compare.
 * `ORRERY_COMPARE_SEED=<n>` makes up others, `DRY_RUNS=<n>` more.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { parseWorkflow, validateWorkflow } from "../../../../packages/core/dist/index.js";
import { seeded } from "../random.mjs";

export const about = "dry runs of made-up workflows with made-up fixtures";

const [SEED, COUNT] = [Number(process.env.ORRERY_COMPARE_SEED ?? 1), Number(process.env.DRY_RUNS ?? 40)];
const { chance, upTo, pick, some, maybe } = seeded(SEED);

const KINDS = ["note", "plan", "report", "decision", "generic"];
const WORDS = ["yes", "no", "later"];
/** What later steps, choices and conditions read: there or not, of this step's kind or not. */
const NAMES = ["n1", "n2", "n3", "m1", "k1", "note", "findings", "answer", "told"];

const typeOf = {
  string: () => ({
    type: "string",
    ...maybe(0.2, () => ({ minLength: 3 + upTo(12) })),
    ...maybe(0.2, () => ({ maxLength: 5 + upTo(9) })),
    ...maybe(0.15, () => ({ format: pick(["date", "email", "uuid", "uri", "date-time"]) })),
    ...maybe(0.1, () => ({ pattern: pick(["^d", "^z"]) })),
  }),
  number: () => ({
    type: pick(["integer", "number"]),
    ...maybe(0.4, () => ({ [pick(["minimum", "exclusiveMinimum"])]: pick([-7, 0, 0.5, 3]) })),
    ...maybe(0.4, () => ({ [pick(["maximum", "exclusiveMaximum"])]: pick([-1, 0.75, 4, 20]) })),
    ...maybe(0.2, () => ({ multipleOf: pick([2, 0.25, 5]) })),
  }),
  boolean: () => ({ type: "boolean" }),
  words: () => ({ enum: some([null, ...WORDS], 0.7) }),
  one: () => ({ const: pick(["yes", 4, null, [1, { a: "b" }]]) }),
  given: () => ({ type: "string", default: pick(["mine", "no"]) }),
  list: (deep) => ({
    type: "array",
    items: schemaOf(deep - 1),
    ...maybe(0.3, () => ({ minItems: upTo(3) })),
    ...maybe(0.2, () => ({ maxItems: upTo(2) })),
  }),
  record: (deep) => record(deep - 1),
  either: (deep) => ({ [pick(["anyOf", "oneOf"])]: [{ type: "null" }, schemaOf(deep - 1)] }),
  types: () => ({ type: ["null", pick(["string", "integer"])] }),
  self: () => ({ $ref: pick(["#", "#/$defs/part", "#/$defs/none"]) }),
};
const schemaOf = (deep) =>
  typeOf[pick(deep > 0 ? Object.keys(typeOf) : ["string", "number", "boolean", "words", "one"])](deep);
/** Whether a definition of `part` is only itself, which the Rust daemon refuses (DIFFERENCES.md). */
const isItself = ({ $ref, anyOf = [], oneOf = [] }) =>
  $ref === "#/$defs/part" || [...anyOf, ...oneOf].some((either) => isItself(either));

function record(deep) {
  const names = some(["choice", "why", "score", "parts", "10", "2"], 0.5);
  return {
    type: "object",
    properties: Object.fromEntries(names.map((name) => [name, name === "choice" ? { enum: WORDS } : schemaOf(deep)])),
    ...maybe(0.8, () => ({ required: some(names, 0.6) })),
    ...maybe(0.5, () => ({ additionalProperties: false })),
  };
}

const PROMPTS = [
  "Go on.",
  "Read {{ inputs.told.content }}, then {{ vars.topic }}.",
  "It was {{ inputs.told.data.choice }} with {{ inputs.told.data.exitCode }}.",
  "Said: {{ artifacts.findings.content }} and {{ json(artifacts.n1.data) }}, {{ artifacts.n2.data.exitCode + 1 }}.",
  "{{#if artifacts.answer}}{{ artifacts.answer.data }}{{else}}Nothing was {{ artifacts.nothing.data.told }}.{{/if}}",
  "{{#each artifacts.n1.data.parts as part, i}}{{ i }}: {{ part }}\n{{/each}}So {{ inputs.told.data }}.",
];
const text = (kind) => `---\nchoice: ${pick(WORDS)}\nscore: ${upTo(9)}\n---\nA ${kind} of some length.\n`;

const agent = (more) => ({ type: "agent", agent: { id: "scripted" }, ...more });
const deliverable = () => {
  const kind = pick(KINDS);
  return {
    kind,
    path: `out/${kind}.${pick(["md", "md", "md", "json", "json", "png"])}`,
    ...maybe(0.3, () => ({ name: pick(["note", "answer", "n2"]) })),
    ...maybe(0.2, () => ({ required: false })),
    ...maybe(0.3, () => ({
      validate: {
        ...maybe(0.5, () => ({ requiredFields: ["choice"] })),
        ...maybe(0.5, () => ({ fieldValues: { choice: WORDS } })),
        ...maybe(0.3, () => ({ minBodyLength: 10 * upTo(30) })),
      },
    })),
  };
};
const inputs = () => [
  {
    ...pick([{ name: pick(NAMES) }, { kind: pick([...KINDS, "review", "command"]) }]),
    as: "told",
    required: chance(0.05),
  },
];
const own = () => maybe(0.4, () => ({ name: pick(["findings", "answer", "n1"]) }));

const makes = {
  written: () =>
    agent({ prompt: pick(PROMPTS), inputs: inputs(), produces: Array.from({ length: 1 + upTo(1) }, deliverable) }),
  typed: () => {
    const part = schemaOf(1);
    const schema = { ...record(2), $defs: { part: isItself(part) ? {} : part } };
    return agent({
      prompt: pick(PROMPTS),
      inputs: inputs(),
      ...maybe(0.25, () => ({ produces: [deliverable()] })),
      output: { schema, ...maybe(0.5, () => ({ kind: pick(KINDS) })), ...own() },
    });
  },
  review: () =>
    agent({
      review: { ...pick([{ target: "uncommitted-changes" }, { target: "commit", sha: "abcdef12" }]), ...own() },
    }),
  command: () => agent({ command: { run: ["pnpm", "test"], ...maybe(0.3, () => ({ kind: "report" })), ...own() } }),
  gate: () => ({
    type: "gate",
    question: "Go on?",
    options: WORDS,
    ...maybe(0.3, () => ({ autoApproveWhen: pick(["vars.quick", "artifacts.answer.data.choice == 'yes'"]) })),
    ...maybe(0.4, () => ({ autoOption: pick(WORDS) })),
  }),
  decision: () => ({
    type: "decision",
    source: pick([
      { kind: "expression", expr: pick(["vars.quick ? 'yes' : 'no'", "artifacts.n2.data.choice", "vars.topic"]) },
      { kind: "artifact", artifact: pick(NAMES), field: pick(["choice", "exitCode", "why"]) },
      { kind: "agent", agent: { id: "scripted" }, prompt: "Choose." },
      { kind: "human", question: "Which?" },
      { kind: "matrix" },
    ]),
    options: WORDS,
    ...maybe(0.6, () => ({ defaultOption: pick(WORDS) })),
  }),
  set: () => ({
    type: "set",
    vars: { topic: pick(["=artifacts.n1.data.choice", "=iteration", "tides"]), quick: chance(0.5) },
  }),
  loop: (deep) => ({
    type: "loop",
    ...pick([
      { mode: "forEach", items: pick(["['a', 'b']", "vars.none"]) },
      { mode: "while", condition: "index < 2" },
      { mode: "until", condition: pick(["index >= 1", "artifacts.answer.data.choice == 'yes'"]) },
    ]),
    maxIterations: 1 + upTo(3),
    ...maybe(0.3, () => ({ breakOnFailure: false })),
    body: inside(deep),
  }),
  branches: (deep) => ({
    type: "parallel",
    concurrency: 1,
    ...maybe(0.3, () => ({ join: "any" })),
    ...maybe(0.3, () => ({ failFast: false })),
    ...pick([
      { branches: { a: inside(deep), b: inside(deep) } },
      { forEach: { items: "['x', 'y']", ...maybe(0.5, () => ({ key: "item" })), body: inside(deep) } },
    ]),
  }),
  other: () => ({
    type: "subworkflow",
    workflow: pick(INNER),
    vars: { topic: "=vars.topic", quick: chance(0.5) },
  }),
  odd: () => ({ type: "custom:odd" }),
};
const STEPS = ["written", "typed", "typed", "review", "command", "command"];
const inside = (deep) => (chance(0.15) ? { workflow: pick(INNER) } : { graph: graph(deep - 1, 1 + upTo(1)) });

/** Those that others go into. They go into none themselves, or a dry run ends only at its most steps. */
const INNER = ["dry-1", "dry-2", "dry-3"];
/** What the steps of a graph are called: two of one name are in graphs beside each other. */
const LEVELS = ["k", "m", "n"];

/** Steps one after the other, some of which are passed over by what was chosen or by how the one before went. */
function graph(deep, length) {
  const names = Array.from({ length }, (_, i) => `${LEVELS[deep]}${i + 1}`);
  const nodes = { s: { type: "start" } };
  for (const name of names) {
    const kind = pick([
      ...STEPS,
      "gate",
      "decision",
      "set",
      ...(deep > 0 ? ["loop", "branches", "other"] : []),
      ...(deep > 0 && chance(0.05) ? ["odd"] : []),
    ]);
    nodes[name] = makes[kind](deep);
  }
  const edges = [{ from: "s", to: names[0] }];
  names.forEach((from, i) => {
    const rest = [...names.slice(i + 1), "done"];
    const chooses = ["gate", "decision"].includes(nodes[from].type);
    if (chooses) edges.push({ from, to: pick([...rest, "ill"]), when: `choice == '${pick(WORDS)}'` });
    else if (chance(0.2))
      edges.push({ from, to: pick(rest), when: pick(["vars.quick", "artifacts.answer.data.choice == 'no'"]) });
    edges.push({ from, to: rest[0] });
  });
  nodes.done = { type: "end", outcome: "success" };
  if (edges.some(({ to }) => to === "ill")) nodes.ill = { type: "end", outcome: "failure" };
  return { start: "s", nodes, edges };
}

/** Every step inside it by its path, as fixtures may name it. */
const steps = ({ nodes }, path = "") =>
  Object.entries(nodes).flatMap(([id, node]) => {
    const at = `${path}${id}`;
    const { graph: body } = node.body ?? node.forEach?.body ?? {};
    const branches = Object.entries(node.branches ?? {}).filter(([, { graph }]) => graph);
    return [
      { id, at, node },
      ...(body ? steps(body, `${at}::`) : []),
      ...branches.flatMap(([name, { graph }]) => steps(graph, `${at}::${name}::`)),
    ];
  });

const COMMANDS = [
  "{}",
  '{ "exitCode": 0, "stdout": "fine\\n" }',
  '{ "exitCode": 0, "stdout": "fine\\n" }',
  '{ "exitCode": 3, "stderr": "broken" }',
  '{ "exitCode": 1.5 }',
  '{ "exitCode": "1", "stdout": 2, "output": "x" }',
  "[]",
  "not JSON",
  '{ "exitCode": 1e300 }',
];
const TYPED = [
  '{ "choice": "no" }',
  '{ "choice": "yes", "why": "so", "score": 4, "parts": [] }',
  "{}",
  "yes",
  " ",
  "[1]",
];

function agentFixture({ id, node }) {
  if (chance(0.08)) return { fail: pick(["no luck", "It gave up."]) };
  const artifacts = {};
  for (const { name, kind } of node.produces ?? [])
    if (chance(0.6)) artifacts[name ?? kind] = pick([text(kind), '{"choice":"no"}', "Plain."]);
  if (node.output && chance(0.6)) artifacts[node.output.name ?? id] = pick(TYPED);
  if (node.review && chance(0.7))
    artifacts[node.review.name ?? id] = pick(["One finding.\n", "Two findings.\n", "  ", ""]);
  if (node.command && chance(0.7)) artifacts[node.command.name ?? id] = pick(COMMANDS);
  if (chance(0.03)) artifacts[pick(["unknown", id])] = "x";
  return { artifacts };
}

function fixtures(definition) {
  const [agents, choices] = [{}, {}];
  for (const step of steps(definition)) {
    const key = chance(0.5) ? step.id : step.at;
    const visits = (make) => (chance(0.3) ? Array.from({ length: 1 + upTo(2) }, make) : make());
    if (step.node.type === "agent" && chance(0.5)) agents[key] = visits(() => agentFixture(step));
    const { type, source } = step.node;
    const asked = type === "gate" || (type === "decision" && !["expression", "artifact"].includes(source.kind));
    if (asked && chance(0.6)) choices[key] = visits(() => pick(WORDS));
  }
  if (chance(0.04)) choices[pick(["n1", "nowhere"])] = pick(["yes", "never"]);
  return { ...maybe(0.95, () => ({ agents })), ...maybe(0.95, () => ({ choices })) };
}

const workflows = [];
while (workflows.length < COUNT) {
  const id = `dry-${workflows.length + 1}`;
  const definition = { id, name: id, version: "1", ...graph(INNER.includes(id) ? 0 : 2, 2 + upTo(3)) };
  try {
    if (!validateWorkflow(parseWorkflow(JSON.stringify(definition))).ok) continue;
  } catch {
    continue;
  }
  const request = () => ({
    vars: { topic: pick(["tides", "yes"]), quick: chance(0.5) },
    ...maybe(0.85, () => ({ fixtures: fixtures(definition) })),
    ...maybe(0.1, () => ({ maxSteps: 1 + upTo(5) })),
  });
  workflows.push({ definition, requests: Array.from({ length: 2 }, request) });
}

export function prepare(workspace) {
  const files = workflows.map(({ definition }) => {
    const file = join(workspace, `${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(config, readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n${files.join("")}`));
}

export async function run({ call, must }) {
  for (const { definition, requests } of workflows) {
    const { id: workflowId } = definition;
    const { revision: expectedRevision } = await must("workflowDrafts.open", { workflowId });
    for (const request of requests) {
      const { result } = await call("workflowDrafts.dryRun", { workflowId, expectedRevision, ...request });
      if (!result) continue;
      const { runId } = result;
      await call("runs.dryRunReport", { runId });
      await call("runs.events", { runId });
      const { artifacts } = (await call("artifacts.list", { runId })).result;
      for (const { id: artifactId } of artifacts) await call("artifacts.get", { artifactId });
    }
  }
  await call("runs.list", { dryRuns: "only", limit: 50 });
}
