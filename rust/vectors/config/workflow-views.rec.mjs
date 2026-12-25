// What a client is shown of a workflow: `workflowView` and `workflowSummaryView` over the workflows that ship,
// the ones the TypeScript tests use, one of every node type, odd names and values, and random graphs.
import { readFileSync } from "node:fs";
import { parseWorkflow } from "@orrery/core";
import { inlineWorkflowDefinition } from "../../../packages/engine/src/orchestrator.js";
import { workflowSummaryView, workflowView } from "../../../packages/daemon/src/workflow-model.js";

const root = new URL("../../../", import.meta.url);
const EVERY = "rust/vectors/core/workflow-every.yaml";
const SHIPPED = ["address-feedback", "ai-sdlc", "memory-consolidate", "plan-resume", "program"].map(
  (id) => `workflows/${id}.yaml`,
);

/** Hooks are behind a flag, which only the workflow that has some is read with. */
const withHooks = (read) => {
  const before = process.env.ORRERY_EXPERIMENTAL;
  process.env.ORRERY_EXPERIMENTAL = "hooks";
  try {
    return read();
  } finally {
    if (before === undefined) delete process.env.ORRERY_EXPERIMENTAL;
    else process.env.ORRERY_EXPERIMENTAL = before;
  }
};

/** A case names a file of this repository, or has the workflow's YAML, or the workflow itself. */
const definition = ({ file, text, definition: written, inline }) => {
  const def =
    file !== undefined
      ? parseWorkflow(readFileSync(new URL(file, root), "utf8"), file)
      : text !== undefined
        ? withHooks(() => parseWorkflow(text))
        : parseWorkflow(JSON.stringify(written), "w.json");
  return inline === undefined ? def : inlineWorkflowDefinition(def, inline);
};

/** The value a client reads off the wire. */
const wire = (value) => JSON.parse(JSON.stringify(value));

/** packages/daemon/test/workflow-view-hooks-1947.test.ts */
const HOOKED = `
id: hooked
name: hooked
capabilities: { hooks: true }
hooks:
  - id: wf-hook
    event: run.finished
    command: { program: "/opt/hooks/node-hook-canary-3b9e-wf.sh" }
start: s
nodes:
  s: { type: start }
  plugin:
    type: "custom:plan-await"
    phase: build
    hooks:
      - id: custom-hook
        event: step.finished
        command: { program: "/opt/hooks/notify.sh", args: ["node-hook-canary-3b9e"] }
  work:
    type: agent
    agent: { id: scripted }
    prompt: hi
    hooks:
      - id: agent-hook
        event: step.started
        command: { program: "/opt/hooks/notify.sh", args: ["node-hook-canary-3b9e"] }
  done: { type: end }
edges:
  - { from: s, to: plugin }
  - { from: plugin, to: work }
  - { from: work, to: done }
`;

/** packages/daemon/test/workflow-inputs.test.ts */
const TYPED = `
id: typed
name: typed
version: "3"
inputs: { count: How many }
vars: { apiKey: sk-workflow-secret, mode: fast }
inputSchema:
  fields:
    count: { type: integer, required: true, minimum: 1 }
    apiKey: { type: string, sensitive: true, default: sk-default-secret, enum: [sk-default-secret, sk-workflow-secret] }
    mode: { type: string, enum: [fast, slow] }
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges:
  - { from: s, to: e }
`;
const DESCENDANTS = TYPED.replace(
  /vars:[\s\S]*?(?=start:)/,
  `
vars:
  credentials: { token: VAR_SECRET, label: visible }
  accounts: [{ token: ARRAY_VAR_SECRET }]
  tokens: [ITEM_VAR_SECRET]
  mode: fast
inputSchema:
  fields:
    credentials:
      type: object
      default: { token: DEFAULT_SECRET, label: visible }
      properties:
        token: { type: string, sensitive: true }
        label: { type: string }
    accounts:
      type: array
      default: [{ token: ARRAY_DEFAULT_SECRET }]
      items:
        type: object
        properties:
          token: { type: string, sensitive: true }
    tokens:
      type: array
      default: [ITEM_DEFAULT_SECRET]
      items: { type: string, sensitive: true }
    mode: { type: string, default: fast }
`,
);
const DOCUMENTED = TYPED.replace(/inputSchema:[\s\S]*?(?=start:)/, "");

const small = (more = {}) => ({
  id: "w",
  name: "W",
  start: "s",
  nodes: { s: { type: "start" }, e: { type: "end" } },
  edges: [{ from: "s", to: "e" }],
  ...more,
});
const inner = (nodes = {}) => ({
  graph: {
    start: "in",
    nodes: { in: { type: "start" }, ...nodes, out: { type: "end" } },
    edges: [{ from: "in", to: "out" }],
  },
});
const withNode = (node, id = "n") => small({ nodes: { s: { type: "start" }, [id]: node, e: { type: "end" } } });

/** One of each node, in its shortest form and in its fullest, and what a client must read exactly. */
const NODES = {
  "end with a message": { type: "end", outcome: "failure", message: "" },
  "a named start": { type: "start", name: "", description: "", maxAttempts: 3, meta: { note: "never sent" } },
  "agent by id": { type: "agent", agent: "claude", prompt: "" },
  "agent by an id object": { type: "agent", agent: { id: "claude" }, template: "t/one" },
  "agent by role": { type: "agent", agent: { role: "builder" }, prompt: "p", template: "" },
  "agent with every field": {
    type: "agent",
    agent: { role: "builder" },
    prompt: "Do {{ vars.x }}",
    inputs: [{ kind: "plan" }, { kind: "plan", optional: true }, {}],
    produces: [
      { kind: "plan", path: "p.md" },
      { kind: "report", path: "r.json", required: false },
    ],
    completion: { mode: "artifact-present", maxFollowUps: 0, maxAttempts: 2, timeoutMs: 1000 },
    vars: { b: 1, a: "=vars.x", 10: "ten", 2: "two" },
    limits: { maxTurns: 3 },
    capabilities: { mcpServers: { enable: ["docs"] }, skills: { disable: ["lint"] } },
    secretEnv: { API_KEY: "apiKey" },
    meta: { private: true },
  },
  "decision by expression": {
    type: "decision",
    source: { kind: "expression", expr: "vars.x" },
    options: ["yes", { id: "no", label: "No", description: "Not now" }],
    defaultOption: "no",
  },
  "decision by artifact": { type: "decision", source: { kind: "artifact", artifact: "a" }, options: ["yes"] },
  "decision by agent": {
    type: "decision",
    source: { kind: "agent", agent: { role: "judge" }, prompt: "?", inputs: [{ kind: "plan" }] },
    options: ["yes"],
    defaultOption: "",
  },
  "decision by a person": { type: "decision", source: { kind: "human", question: "Well?" }, options: ["yes"] },
  "decision by matrix": { type: "decision", source: { kind: "matrix" }, options: ["yes"] },
  gate: { type: "gate", question: "Go?" },
  "gate that may answer itself": {
    type: "gate",
    question: "",
    options: ["go", { id: "stop", label: "Stop" }],
    autoApproveWhen: "vars.auto",
    autoOption: "go",
  },
  set: { type: "set", vars: {} },
  "set with odd values": {
    type: "set",
    vars: {
      z: null,
      a: [1, 2.5, 1e21, 1e-7, 100000000000000000000, -5],
      7: { 3: "x", 1: "y" },
      "": "",
      é: "🐋",
      nested: { b: {}, a: [] },
    },
  },
  "loop that names a workflow": {
    type: "loop",
    mode: "while",
    condition: "iteration < 2",
    body: { workflow: "child" },
  },
  "loop over items": {
    type: "loop",
    mode: "forEach",
    items: "vars.items",
    itemVar: "it",
    indexVar: "i",
    maxIterations: 1,
    breakOnFailure: false,
    body: inner({ work: { type: "set", vars: { x: 1 } } }),
  },
  "loop with both bodies": { type: "loop", mode: "until", condition: "x", body: { workflow: "child", ...inner() } },
  "parallel with nothing": { type: "parallel" },
  "parallel with no branches": { type: "parallel", branches: {} },
  "parallel with branches": {
    type: "parallel",
    branches: { 10: inner(), two: { workflow: "child" }, 2: inner({ gate: { type: "gate", question: "?" } }) },
    concurrency: 1,
    join: "any",
    failFast: false,
  },
  "parallel over items": {
    type: "parallel",
    forEach: { items: "vars.items", body: { workflow: "child" } },
  },
  "parallel over items by name": {
    type: "parallel",
    forEach: {
      items: "vars.items",
      itemVar: "it",
      indexVar: "i",
      key: "it.id",
      dependsOn: "it.after",
      workflow: "it.workflow",
      workItemId: "it.item",
    },
  },
  "parallel over items and branches": {
    type: "parallel",
    forEach: {
      items: "vars.items",
      itemVar: "",
      body: inner({ again: { type: "loop", mode: "until", condition: "x", body: inner() } }),
    },
    branches: { a: inner(), "": inner(), "a::b": inner(), "é 🐋": inner(), constructor: inner() },
  },
  subworkflow: { type: "subworkflow", workflow: "child" },
  "subworkflow with vars": { type: "subworkflow", workflow: "child", vars: { a: "=vars.b" } },
  "custom with nothing": { type: "custom:hello" },
  "custom with everything": {
    type: "custom:9-lives",
    name: "Nine",
    description: "Lives",
    maxAttempts: 9,
    meta: { hidden: true },
    z: 1,
    a: { type: "kept", name: "kept", meta: "kept", hooks: ["kept"] },
    10: [null, false],
    2: "",
    agent: { role: "r" },
    body: { graph: "not one" },
    constructor: "kept",
    fields: {},
    id: "own",
    nested: [1],
  },
};

const NAMES = [
  "a",
  "B",
  "b_1",
  "a-b",
  "10",
  "2",
  "constructor",
  "toString",
  "hasOwnProperty",
  "valueOf",
  "x".repeat(300),
];

/** Every way a workflow can say what it may be given, none of which a client is shown. */
const SCOPED = {
  capabilities: { mcpServers: { disable: ["docs"], enable: ["db"] }, skills: { replace: [] } },
  usageLimits: { holdBelowPercentLeft: 12.5 },
  meta: { note: "never sent" },
};

const DECLARED = {
  inputs: { title: "What to do", 5: "five", 1: "one" },
  vars: { title: "t", token: "canary-value", 5: 5, 1: [1], secretId: "canary-value", deep: { key: "canary-value" } },
  inputSchema: {
    unknown: "reject",
    fields: {
      title: { type: "string", description: "Title", required: true, minLength: 1, maxLength: 80, pattern: "^[A-Z]" },
      5: { type: "integer", minimum: -1, maximum: 10, default: 5, enum: [1, 5] },
      1: { type: "array", items: { type: "number", minimum: 0.5 }, minItems: 0, maxItems: 3, default: [1.5, 2] },
      token: { type: "string", sensitive: true, default: "canary-value", enum: ["canary-value"] },
      secretId: { type: "string", sensitive: true, description: "Shown", nullable: true },
      deep: {
        type: "object",
        additionalProperties: false,
        default: { key: "canary-value" },
        properties: {
          label: { type: "string", minLength: 0 },
          key: { type: "string", sensitive: true, enum: ["canary-value"] },
        },
      },
      open: { type: "object", default: { b: 1, a: { 2: 2, 1: 1 } }, sensitive: false },
      flag: { type: "boolean", nullable: true, default: null },
      credential: { type: "secret", required: false },
    },
  },
};

function* fixed() {
  for (const file of [...SHIPPED, EVERY]) yield { name: file, input: { file } };
  for (const [name, text] of Object.entries({
    hooked: HOOKED,
    typed: TYPED,
    descendants: DESCENDANTS,
    documented: DOCUMENTED,
  }))
    yield { name, input: { text, versions: ["3"] } };
  for (const id of ["program::decide"]) yield { name: id, input: { file: "workflows/program.yaml", inline: id } };
  for (const id of ["every::loop", "every::fan::two"])
    yield { name: id, input: { file: EVERY, inline: id, versions: [], pinned: true } };
  yield { name: "small", input: { definition: small() } };
  yield {
    name: "described",
    input: { definition: small({ description: "", version: "", vars: {}, inputs: {}, inputSchema: { fields: {} } }) },
  };
  yield {
    name: "pinned",
    input: {
      definition: small({ description: "é\n🐋", version: "1.10" }),
      versions: ["1", "10", "2", ""],
      pinned: true,
    },
  };
  yield { name: "scoped", input: { definition: small(SCOPED) } };
  yield { name: "declared", input: { definition: small(DECLARED) } };
  yield {
    name: "edges",
    input: {
      definition: small({
        edges: [
          { from: "s", to: "e", when: "x", label: "" },
          { from: "s", to: "gone", label: "x", more: "dropped" },
          { from: "s", to: "e" },
          { from: "s", to: "e" },
        ],
      }),
    },
  };
  yield { name: "no edges", input: { definition: small({ edges: undefined }) } };
  yield { name: "no nodes", input: { definition: small({ nodes: {}, edges: [] }) } };
  for (const [name, node] of Object.entries(NODES)) yield { name, input: { definition: withNode(node) } };
  for (const name of NAMES) {
    const id = name.length > 20 ? "a long name" : `named ${name}`;
    yield {
      name: id,
      input: {
        definition: withNode(
          { type: "loop", mode: "while", condition: "x", body: inner({ [name]: { type: "end" } }) },
          name,
        ),
      },
    };
  }
}

/** The cases above, each of them a workflow: a refusal would show nothing. */
function* readable() {
  for (const each of fixed()) {
    definition(each.input);
    yield each;
  }
}

/** A graph of graphs, with every node type, optional fields there or not, and names that JavaScript orders or knows. */
function randomDefinition(random) {
  const pick = (list) => list[Math.floor(random() * list.length)];
  const maybe = (key, make, chance = 0.4) => (random() < chance ? { [key]: make() } : {});
  const words = ["", "x", "Two words", "é🐋", "line\nline", "=vars.a", "{{ vars.a }}", "constructor", '"\\'];
  const value = (depth = 2) =>
    random() < 0.6 || depth === 0
      ? pick([null, true, false, 0, 1, -1, 1.5, 1e21, 0.1, ...words])
      : random() < 0.5
        ? Array.from({ length: Math.floor(random() * 4) }, () => value(depth - 1))
        : record(() => value(depth - 1));
  const keys = ["b", "a", "10", "9", "x y", "type", "name", "é", "vars", "constructor", "__proto__", "-1", "01"];
  const record = (make, names = keys) => {
    // `fromEntries` makes an ordinary field of `__proto__`, as reading JSON does.
    return Object.fromEntries(Array.from({ length: Math.floor(random() * 4) }, () => [pick(names), make()]));
  };
  const text = () => pick(words);
  const said = () => pick(["x", "vars.a > 1", "é"]);
  const agent = () => pick(["claude", { id: "claude" }, { role: "builder" }, { role: "a", id: "b" }]);
  const options = () =>
    Array.from({ length: 1 + Math.floor(random() * 3) }, () =>
      pick(["yes", { id: "no", label: "No" }, { id: "x", label: "X", description: "" }]),
    );
  const body = (depth) =>
    depth === 0 || random() < 0.4 ? { workflow: pick(["child", "other"]) } : { graph: graph(depth - 1) };
  const kinds = {
    start: () => ({}),
    end: () => ({ ...maybe("outcome", () => pick(["success", "failure", "cancelled"])), ...maybe("message", text) }),
    agent: () => ({
      agent: agent(),
      ...maybe("template", text),
      ...maybe("prompt", text),
      ...maybe("inputs", () => [{ kind: "plan", ...maybe("optional", () => true) }]),
      ...maybe("produces", () => [{ kind: "plan", path: "p.md", ...maybe("required", () => false) }]),
      ...maybe("completion", () => ({ ...maybe("mode", () => "artifact-present"), ...maybe("timeoutMs", () => 5) })),
      ...maybe("vars", () => record(value)),
    }),
    decision: () => ({
      source: pick([
        { kind: "expression", expr: "x" },
        { kind: "artifact", artifact: "a", ...maybe("field", text) },
        { kind: "human", question: text() },
        { kind: "matrix", ...maybe("decision", text) },
        { kind: "agent", agent: agent(), ...maybe("prompt", text) },
      ]),
      options: options(),
      ...maybe("defaultOption", text),
    }),
    gate: () => ({
      question: text(),
      ...maybe("options", options),
      ...maybe("autoApproveWhen", said),
      ...maybe("autoOption", text),
    }),
    set: () => ({ vars: record(value) }),
    loop: (depth) => ({
      mode: pick(["while", "until", "forEach"]),
      body: body(depth),
      ...maybe("condition", said),
      ...maybe("items", said),
      ...maybe("itemVar", text),
      ...maybe("indexVar", text),
      ...maybe("maxIterations", () => 7),
      ...maybe("breakOnFailure", () => random() < 0.5),
    }),
    parallel: (depth) => ({
      ...maybe("branches", () => record(() => body(depth)), 0.7),
      ...maybe("forEach", () => ({
        items: said(),
        ...maybe("itemVar", text),
        ...maybe("key", said),
        ...maybe("dependsOn", said),
        ...maybe("workflow", said),
        ...maybe("workItemId", said),
        ...maybe("body", () => body(depth)),
      })),
      ...maybe("concurrency", () => 2),
      ...maybe("join", () => "any"),
      ...maybe("failFast", () => false),
    }),
    subworkflow: () => ({ workflow: "child", ...maybe("vars", () => record(value)) }),
    "custom:thing": () =>
      record(
        value,
        keys.filter((key) => key !== "type" && key !== "name"),
      ),
  };
  const node = (depth) => {
    const type = pick(Object.keys(kinds));
    return {
      type,
      ...maybe("name", text, 0.3),
      ...maybe("description", text, 0.2),
      ...maybe("maxAttempts", () => 2, 0.2),
      ...maybe("meta", () => record(value), 0.1),
      ...kinds[type](depth),
    };
  };
  const ids = ["s", "a", "10", "9", "B", "a-b", "a_b", "constructor", "__proto__", "x1"];
  const graph = (depth) => {
    const nodes = Object.fromEntries(
      Array.from({ length: 1 + Math.floor(random() * 4) }, () => [pick(ids), node(depth)]),
    );
    return {
      start: pick(ids),
      nodes,
      ...maybe(
        "edges",
        () =>
          Array.from({ length: Math.floor(random() * 3) }, () => ({
            from: pick(ids),
            to: pick(ids),
            ...maybe("when", said),
            ...maybe("label", text),
          })),
        0.8,
      ),
    };
  };
  return {
    id: pick(["w", "9-lives", "a-b"]),
    name: text() || "w",
    ...maybe("version", text),
    ...maybe("description", text),
    ...maybe("vars", () => record(value)),
    ...maybe("inputs", () => record(text)),
    ...graph(2),
  };
}

const run = (input) => {
  const def = definition(input);
  return wire(workflowView(def, input.versions ?? [def.version], input.pinned));
};

const parses = (written) => {
  try {
    definition({ definition: written });
    return true;
  } catch {
    return false;
  }
};

export default {
  view: {
    run,
    *cases({ random }) {
      yield* readable();
      for (let i = 0; i < 150;) {
        const written = randomDefinition(random);
        if (!parses(written)) continue;
        i++;
        yield { input: { definition: written } };
      }
    },
  },
  summary: {
    run: (input) => workflowSummaryView(definition(input)),
    cases: readable,
  },
};
