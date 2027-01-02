// One-off workflow graphs (#2442): what the check says of a graph, what a card has to name in one, and
// the published workflows it reaches. A case is a file and what to change in it, so that it stays short.
import { readFileSync } from "node:fs";
import {
  checkOneOffWorkflow,
  oneOffDefinition,
  oneOffParts,
  oneOffReach,
  parseWorkflowDocument,
  WorkflowDefinitionSchema,
} from "@orrery/core";
import { workflowRevision } from "../../../packages/engine/src/orchestrator.js";
import { edited, paths } from "./edits.mjs";

const read = (file) => parseWorkflowDocument(readFileSync(new URL(`../../../${file}`, import.meta.url), "utf8"), file);
const EVERY = "rust/vectors/core/one-off-every.yaml";
const PUBLISHED = "rust/vectors/core/one-off-published.yaml";
const WORKFLOW = "rust/vectors/core/workflow-every.yaml";
const every = read(EVERY);

const published = Object.fromEntries(
  [read(WORKFLOW), ...Object.entries(read(PUBLISHED)).map(([id, more]) => ({ id, name: id, ...more }))].map((raw) => [
    raw.id,
    WorkflowDefinitionSchema.parse(raw),
  ]),
);
// Set here because the schema refuses hooks while their flag is off, as it is in this run.
Object.assign(published.inner, { hooks: [], capabilities: { hooks: true } });
Object.assign(published.inner.nodes.deploy, { hooks: [] });

const context = {
  workflow: (id) => (Object.hasOwn(published, id) ? published[id] : undefined),
  hasTemplate: (id) => id === "sdlc/review",
  hasAgent: (agent) => ["claude", "implementer"].includes(typeof agent === "string" ? agent : (agent.id ?? agent.role)),
};

/**
 * `edits` are made in the file, or in a line of steps when there is none. `long` puts a text there so many times,
 * and `deep` a list inside so many others: neither belongs in a vector file.
 */
const args = ({ file, edits = [], long, deep, inputs = {} }) => {
  const more = [];
  if (long) more.push([long.at, long.text.repeat(long.times)]);
  if (deep) more.push([deep.at, Array.from({ length: deep.levels }).reduce((below) => [below], 1)]);
  // A copy, since an edit may change what one before it put there.
  return { graph: edited(file ? every : line({}), structuredClone([...edits, ...more])), inputs };
};

/** A graph that runs `steps` one after the other. */
const line = (steps, more = {}) => {
  const ids = ["start", ...Object.keys(steps), "end"];
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...steps, end: { type: "end" } },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
    ...more,
  };
};
/** The edits that make a line of `steps`. */
const steps = (nodes, more = {}) => Object.entries(line(nodes, more)).map(([key, value]) => [[key], value]);

const agent = { type: "agent", agent: "claude", prompt: "Do the work" };
const until = (body) => ({ type: "loop", mode: "until", condition: "true", body });
const nodes = (...path) => ["nodes", ...path];
const FIELDS = [
  ...["capabilities", "collaboration", "command", "decision", "fork", "hooks", "meta", "review", "revision"],
  ...["secretEnv", "subagents", "usageLimits", "workItemId", "workflow", "extra", "id", "constructor", "7"],
];

/** Each says one thing, or shows what happens to a name that is odd. */
const CHANGES = [
  [],
  [
    [["id"], "Not An Id"],
    [["version"], 2],
    [["name"], ""],
    [["description"], null],
  ],
  [
    [["hooks"], []],
    [["capabilities"], {}],
    [["usageLimits"], {}],
    [["inputs"], {}],
    [["meta"], {}],
  ],
  [[["vars"], []]],
  [[["vars"], null]],
  [[["inputSchema"], null]],
  [[["inputSchema"], {}]],
  [[["inputSchema", "fields", "title", "requried"], true]],
  [[["inputSchema", "fields", "title", "requried"], true], [["start"]]],
  [[["inputSchema", "fields", "key"], { type: "secret", sensitive: true }]],
  [
    [
      ["inputSchema", "fields", "tags", "items"],
      { type: "object", properties: { 2: { type: "secret" }, 1: { type: "string", sensitive: true } } },
    ],
  ],
  [
    [["inputSchema", "fields", "tags", "sensitive"], true],
    [
      ["inputSchema", "fields", "tags", "items"],
      {
        type: "object",
        properties: { 2: { type: "string", sensitive: true }, 1: { type: "string", sensitive: true } },
      },
    ],
  ],
  [[["inputSchema", "fields", "count", "default"], "two"]],
  [[["start"], "plan"]],
  [[["start"], "nowhere"]],
  [[["nodes"], []]],
  [[["nodes"], {}]],
  [[["nodes"], JSON.parse('{"start":{"type":"start"},"__proto__":{"type":"end"}}')]],
  [[["edges"]]],
  [[["edges"], {}]],
  [[["edges"], null]],
  [[["edges"], []]],
  [[["edges", 0, "why"], "?"]],
  [[["edges", 0, "to"], "nowhere"]],
  [[["edges", 0], "start"]],
  ...["a b", "é", "a.b", "", "10", "constructor", "body", "\u{1f600}"].map((id) => [[nodes(id), { type: "end" }]]),
  ...["", "Agent", "custom:deploy", "custom:", "constructor", "toString", "__proto__", 5, null].map((type) => [
    [nodes("x"), { type, more: 1 }],
  ]),
  [[nodes("x"), {}]],
  [[nodes("x"), null]],
  [[nodes("x"), [{ type: "end" }]]],
  ...FIELDS.map((field) => [[[field], "x"]]),
  ...["start", "end", "plan", "pick", "gate", "assign", "loop", "fan", "child"].map((id) =>
    FIELDS.map((field) => [nodes(id, field), "x"]),
  ),
  ...["pick", "field", "asked", "human", "matrix"].map((id) =>
    FIELDS.map((field) => [nodes(id, "source", field), "x"]),
  ),
  [...FIELDS.map((field) => [nodes("items", "forEach", field), "x"]), [nodes("items", "forEach", "body", "extra"), 1]],
  [...FIELDS.map((field) => [nodes("loop", "body", field), "x"])],
  [...FIELDS.filter((field) => field !== "workflow").map((field) => [nodes("loop", "body", field), "x"])],
  [...FIELDS.map((field) => [nodes("loop", "body", "graph", field), "x"])],
  ...[5, null, "", {}, { graph: null }, { graph: {} }, { workflow: 5 }, { workflow: "" }, { workflow: "A b" }].flatMap(
    (to) =>
      [
        ["loop", "body"],
        ["fan", "branches", "one"],
        ["items", "forEach", "body"],
      ].map((at) => [[nodes(...at), to]]),
  ),
  [[nodes("loop", "body")]],
  [[nodes("items", "forEach", "body")]],
  [[nodes("fan", "branches")]],
  [[nodes("fan", "branches"), {}]],
  [[nodes("fan", "branches"), []]],
  [[nodes("fan", "forEach"), { items: "vars.items" }]],
  [[nodes("items", "forEach"), "vars.items"]],
  ...["child", "nobody", "=vars.next", "'child'", "Child", "", "-a", "inner", "twice"].map((workflow) => [
    [nodes("child", "workflow"), workflow],
  ]),
  ...["agent", "asked"].flatMap((id) =>
    [
      5,
      null,
      "",
      "nobody",
      {},
      { id: 5 },
      { role: "nobody" },
      { id: "claude", role: "implementer" },
      { id: "claude", more: 1 },
    ].map((who) => [[id === "asked" ? nodes(id, "source", "agent") : nodes("plan", "agent"), who]]),
  ),
  [[nodes("plan", "agent")]],
  [[nodes("asked", "source", "agent")]],
  ...[null, "x", {}, { kind: "guess" }, { kind: 5 }, { kind: "constructor" }, { kind: "human" }, { kind: "agent" }].map(
    (source) => [[nodes("pick", "source"), source]],
  ),
  ...[[], [5], [{}], ["a", { id: "b", more: 1 }], [{ id: "" }], "a", ["a", "a"]].flatMap((options) => [
    [[nodes("pick", "options"), options]],
    [[nodes("gate", "options"), options]],
  ]),
  [
    [nodes("plan", "completion"), { timeout: 5 }],
    [nodes("plan", "produces"), [{ kind: "spec", path: "s.md", must: true, 3: 1 }]],
    [nodes("plan", "maxTurns"), 3],
  ],
  [[nodes("plan", "limits"), { maxTurns: 0, turns: 1 }]],
  [[nodes("plan", "inputs"), [{ fromNode: "nobody" }, {}, 5]]],
  [[nodes("plan", "output"), { schema: { type: "array" }, more: [{ a: 1 }] }]],
  [[nodes("typed", "template"), "sdlc/other"]],
  [[nodes("typed", "prompt"), "{{#if}}"]],
  [[nodes("plan", "prompt"), "{{#if}}"]],
  [[nodes("gate", "autoApproveWhen"), ""], [nodes("gate", "autoOption")]],
  [[nodes("gate", "autoApproveWhen"), "=="]],
  [[nodes("gate", "autoOption"), "maybe"]],
  [[nodes("loop", "mode"), "often"], [nodes("loop", "body")]],
];

/** Graphs of their own, not a change in the big one. */
const LINES = [
  line({ build: agent }),
  line({ build: { ...agent, prompt: "Other work" } }),
  line({ x: { type: "custom:deploy" } }),
  line({ x: { type: "agent", agent: 5, prompt: "p" }, y: { type: "loop", mode: "often" } }),
  line({
    s: {
      type: "set",
      vars: { b: 1, 10: { z: 1, 2: 2, 1: [{ y: 1, x: 1.5 }] }, 9: null, "\u{1f600}": 1, "\uffff": 2, __proto_: 0 },
    },
  }),
  // Problems inside nested graphs, where a step or a branch has the name of a field.
  ...["a", "nodes", "body", "a.b", "", "x-y", "é", "1", "a.nodes.b.body"].map((name) =>
    line({
      nodes: until({
        graph: line({
          body: {
            type: "parallel",
            branches: {
              [name]: {
                graph: { ...line({ edges: { ...agent, agent: "nobody" } }), edges: [{ from: "start", to: "gone" }] },
              },
            },
          },
        }),
      }),
    }),
  ),
  // More than are listed, and the same thing said twice.
  line(Object.fromEntries(Array.from({ length: 60 }, (_, i) => [`s${i}`, { ...agent, agent: "nobody" }]))),
  line(Object.fromEntries(Array.from({ length: 50 }, (_, i) => [`s${i}`, { ...agent, agent: "nobody" }]))),
  line({ a: agent, b: agent }, { edges: Array.from({ length: 51 }, () => ({ from: "start", to: "gone" })) }),
  line({ go: { type: "subworkflow", workflow: "chooser" }, on: { type: "subworkflow", workflow: "to-chooser" } }),
  line({ go: { type: "subworkflow", workflow: "broken" }, on: { type: "subworkflow", workflow: "gone" } }),
  line({ go: { type: "subworkflow", workflow: "twice" }, on: { type: "subworkflow", workflow: "every" } }),
  line(
    { go: { type: "subworkflow", workflow: "inner" } },
    { vars: { a: 1 }, inputSchema: { fields: { a: { type: "integer", required: true } }, unknown: "reject" } },
  ),
];

const at = nodes("build", "prompt");
const answer = ({ validation, ok, graph, revision, vars }) => ({
  validation,
  ...(ok
    ? { revision, vars, stored: workflowRevision(oneOffDefinition(graph, { id: "orrery-one-off-1", task: "Tidy up" })) }
    : {}),
});

/**
 * Whether the schema itself breaks on a value (`Cannot use 'in' operator …`): the hooks' refinement reads a nested
 * graph that is none, or the reading of an output schema breaks and its message is JavaScript's own. Rust answers
 * what the walk before it found.
 */
const breaks = (run, input) => {
  try {
    return JSON.stringify(run(input)).includes("Cannot use 'in' operator");
  } catch (e) {
    return e instanceof TypeError;
  }
};

/** Files a step needs, some of which no step makes by that name. Last, so that no other case gets another number. */
const FILES = [
  ...["summary", "summary.md", "generic", "", "shape", "typed", "verdict"].map((name) =>
    line({
      make: { ...agent, produces: [{ kind: "generic", name: "summary", path: "summary.md" }] },
      kind: { ...agent, produces: [{ kind: "review", path: "r.md" }] },
      typed: { ...agent, output: { schema: { type: "object" } } },
      shape: { ...agent, output: { schema: { type: "object" }, name: "shape" }, inputs: [{ name, required: false }] },
      read: {
        type: "decision",
        options: ["a", "b"],
        source: { kind: "artifact", artifact: name || "review", field: "ok" },
      },
      again: until({ graph: line({ use: { ...agent, inputs: [{ kind: "generic" }, { name }] } }) }),
    }),
  ),
  line({ use: { ...agent, inputs: [{ name: "x" }] } }),
  line({
    ask: {
      type: "decision",
      options: ["a", "b"],
      source: { kind: "agent", agent: "claude", prompt: "Which?", inputs: [{ name: "decision" }, { name: "x" }] },
    },
  }),
  line({ child: { type: "subworkflow", workflow: "twice" }, use: { ...agent, inputs: [{ name: "x" }] } }),
  ...[undefined, "generic", "decision-matrix", "scores", ""].map((artifact) =>
    line({
      make: {
        ...agent,
        produces: [{ kind: "generic", name: "x".repeat(41), path: "x.md" }],
        inputs: [{ kind: "plan" }],
      },
      pick: { type: "decision", options: ["a", "b"], source: { kind: "matrix", artifact } },
      use: { ...agent, inputs: [{ kind: "generic", name: "\u{1f600}".repeat(41) }, { kind: "generic" }] },
    }),
  ),
  line({
    make: {
      ...agent,
      produces: Array.from({ length: 9 }, (_, i) => ({ kind: `kind-${i}`, name: `name ${i}`, path: "x.md" })),
      inputs: [{ name: "x" }, { kind: "x" }],
    },
  }),
];

/** What counts as showing a file, and what is not known (#2770). */
const SIGHTS = [
  ..."inputs.x.content|inputs.x.path|inputs.x != null|!inputs.x|-inputs.x.content|inputs.x.content.length".split("|"),
  ..."inputs.x.data|inputs.x.data.a|inputs.x.data.a.length|inputs.x.data.a * 2|inputs.x[vars.a]".split("|"),
  ..."'a' + inputs.x|'a' + inputs.x.content|'a' + inputs.x.data|inputs.x.data.a + 1".split("|"),
  ..."inputs.x && inputs.x.content|vars.a && inputs.x.content|inputs.x || vars.a|vars.a || inputs.x".split("|"),
  ..."inputs.x ? inputs.x.content : 1|vars.a ? 1 : inputs.x|(vars.a ? inputs.x : inputs.y).content".split("|"),
  ..."exists(inputs.x) && inputs.x.content|!empty(inputs.x) ? inputs.x : 0|!empty(inputs.y) ? inputs.x : 0".split("|"),
  ..."[inputs.x.content]|[inputs.x][0].content|inputs[1]|inputs[1.5]|inputs[null]|inputs.length".split("|"),
  ..."values(inputs)|values(inputs).length|values(inputs)[0].content|values(inputs)[0].path|keys(inputs)".split("|"),
  ..."values(inputs.x)|values(inputs.x.content)|values(inputs.x.data)|first(values(inputs)).content|last(inputs.x.data.a)".split(
    "|",
  ),
  ...["content", "path", "data"].map((key) => `pluck(values(inputs), '${key}')`),
  ..."pluck(values(inputs), vars.a)|pluck(inputs.x.data.a, 'b')|join(inputs.x.data.a)|join([inputs.x.content])|join(inputs)".split(
    "|",
  ),
  ..."default(inputs.x, inputs.y).content|default(vars.a, inputs.x.content)|str(inputs.x)|json(inputs)|str(inputs.x).content".split(
    "|",
  ),
  ..."lower(inputs.x)|upper(inputs.x.content)|trim(inputs.x.data.a)|len(inputs.x.content)|num(inputs.x.data.a)".split(
    "|",
  ),
  ..."max(inputs.x.data.a, 1)|nope(inputs.x)|default()|len()|artifactsByKind|artifactsByKind.generic.content".split(
    "|",
  ),
]
  .map((e) => `{{ ${e} }}`)
  .concat(
    ...[
      "inputs",
      "inputs.x",
      "inputs.x.content",
      "inputs.x.data.a",
      "exists(inputs.x)",
      "vars.a",
      "inputs.y",
      "bad(",
    ].flatMap((e) => [
      `{{#if ${e}}}{{ inputs.x.content }}{{/if}}`,
      `{{#if ${e}}}{{else}}{{ inputs.x.content }}{{/if}}`,
      `{{#if inputs.x}}{{#if ${e}}}{{ inputs.x.data }}{{/if}}{{/if}}`,
    ]),
    ...[
      "inputs",
      "values(inputs)",
      "inputs.x",
      "inputs.x.content",
      "inputs.x.data",
      "inputs.x.data.a",
      "[inputs.x]",
      "vars.a",
      "bad(",
    ].flatMap((e) =>
      ["i", "i[1].content", "i[0]", "i[vars.a]", "i.content", "i.path", "n", "inputs.x.content"].map(
        (body) => `{{#each ${e} as i, n}}{{#if i}}{{ ${body} }}{{/if}}{{/each}}`,
      ),
    ),
    "{{#each inputs as i}}{{#each i as j}}{{ j }}{{/each}}{{/each}}{{ i }}",
    "{{#each vars.a as inputs}}{{ inputs.x.content }}{{/each}}",
    "{{#each values(inputs) as i}}{{#if vars.a}}{{ i }}{{/if}}{{/each}}",
    "{{#each values(inputs) as i}}" + "{{#each [i, i] as i}}".repeat(12) + "{{ i }}" + "{{/each}}".repeat(13),
    `{{#each [${Array.from({ length: 101 }, (_, i) => `inputs.a${i}`)}] as i}}{{ i }}{{/each}}`,
    "{{#if inputs.x}}".repeat(201) + "{{ inputs.x }}" + "{{/if}}".repeat(201),
    "{{#if inputs.x}}".repeat(200) + "{{ inputs.x }}" + "{{/if}}".repeat(200),
  );

const asked = ({ type: _, ...turn }) => ({ kind: "agent", ...turn });

/** What a prompt says of files made by other steps (#2770). Last, as the files above. */
const SHOWN = [
  "Read it",
  ...[
    "inputs.x",
    "inputs['x y']",
    "inputs[vars.x]",
    "inputs",
    "artifacts.x",
    "artifacts['typed']",
    "artifactsByKind.plan",
  ],
  ...[
    "artifactsByKind.gone",
    "artifactsByKind['']",
    "a + b(inputs.x ? [-inputs.y] : !artifacts.z)[inputs.w]",
    "inputs.a.b",
  ],
  ...["x.inputs.y", "inputs[", "'inputs.x'", "1" + " + 1".repeat(3000) + " + inputs.x"],
]
  .map((e) => (e === "Read it" ? e : `{{ ${e} }}`))
  .concat(
    "{{#if inputs.x}}a{{else}}{{ artifacts.x }}{{/if}}",
    "{{#each inputs.x as i}}{{ inputs.y }}{{/each}}",
    "{{#if inputs.x}}",
    "{{!-- {{ inputs.x }} --}}",
    "{{> inputs.x }}",
    ...["a.md", "./a.md", "-a.md", "a.md.", "a.md.b", "a.md-", "a.md/", "éa.mdé", "/a.md", "a.mda.md", "aa.md a.md"],
    ...[
      ".orrery/é.md",
      "/.orrery/é.md",
      "..orrery/é.md",
      ".orrery/é.md.é",
      "\u{1f600}.orrery/é.md\u{1f600}",
      "word .orrery",
    ],
  )
  .map((prompt) => ({ prompt }))
  .concat(SIGHTS.map((prompt) => ({ prompt, some: true })))
  .flatMap(({ prompt, some }) =>
    [
      undefined,
      [{ name: "x" }, { name: "x", as: "y", required: false }],
      [{ kind: "plan" }, { kind: "gone", required: false }],
      [
        { name: "", fromNode: "make" },
        { name: "x y", as: "", required: false },
      ],
    ]
      .slice(...(some ? [1, 3] : [0]))
      .map((inputs) => ({ ...agent, prompt, ...(inputs ? { inputs } : {}) })),
  )
  .map((use, i) =>
    line({
      make: {
        ...agent,
        produces: [
          { kind: "plan", name: "x", path: " ./a.md " },
          { kind: "generic", name: "x y", path: ".orrery/é.md" },
          { kind: "plan", path: "word" },
          { kind: "plan", name: "z", path: "a.md" },
        ],
      },
      typed: { ...agent, output: { schema: { type: "object" } } },
      use,
      // Sometimes a file of its own there, a decision instead of a step, or a published workflow beside it.
      ...(i % 5 === 1 ? { use: { ...use, produces: [{ kind: "x", path: "a.md" }] } } : {}),
      ...(i % 5 === 2 ? { use: { type: "decision", options: ["a", "b"], source: asked(use) } } : {}),
      ...(i % 5 === 3 ? { child: { type: "subworkflow", workflow: "twice" } } : {}),
    }),
  );

/** What the check is asked about. */
function* graphs(random) {
  const pick = (list) => list[Math.floor(random() * list.length)];
  for (const edits of CHANGES) yield { file: EVERY, edits };
  for (const graph of LINES) yield { edits: Object.entries(graph).map(([key, value]) => [[key], value]) };
  for (const graph of [
    {},
    { start: "s", nodes: { s: null }, edges: {} },
    { start: "", nodes: { s: { type: "start" } } },
    { start: 5, id: 1 },
  ])
    yield { edits: ["start", "nodes", "edges"].map((key) => (key in graph ? [[key], graph[key]] : [[key]])) };

  const inputs = [
    { title: "Go", other: 1 },
    { title: "Going", count: 3, tags: ["a"], repo: { url: "u" } },
    { count: "three", repo: { more: 1 }, tags: [] },
    { 2: "over", 0: "first", count: 1.5, vars: "x" },
  ];
  for (const given of inputs) {
    yield { file: EVERY, inputs: given };
    yield { file: EVERY, inputs: given, edits: [[["inputSchema", "unknown"], "reject"]] };
    yield { file: EVERY, inputs: given, edits: [[["inputSchema"]]] };
  }

  // Either side of each limit.
  const build = steps({ build: agent });
  const bytes = 65_536 - JSON.stringify(args({ edits: build, long: { at, text: "", times: 1 } })).length;
  for (const [text, times] of [
    ["x", bytes],
    ["x", bytes + 1],
    ["é", Math.floor(bytes / 2) + 1],
    ["\n", bytes / 2 + 1],
    ["\u{1f600}", 20_000],
    ["\ud83d", 10_000],
    ["\ud83d", 11_000],
  ])
    yield { edits: build, long: { at, text, times: Math.floor(times) } };
  const set = steps({ build: { type: "set", vars: {} } });
  for (const levels of [58, 59, 60, 61, 500])
    yield { edits: set, deep: { at: nodes("build", "vars", "deep"), levels } };

  // Every place in the graph: gone, of another kind, and with a field more.
  const values = [
    null,
    true,
    0,
    -1,
    1.5,
    "",
    "x",
    "=1 +",
    "child",
    "plan",
    [],
    ["x"],
    [5],
    {},
    { a: 1 },
    { type: "end" },
    agent,
  ];
  for (const path of paths(every)) {
    const below = path.reduce((node, key) => node[key], every);
    yield { file: EVERY, edits: [[path]] };
    for (let i = 0; i < 2; i++) yield { file: EVERY, edits: [[path, pick(values)]] };
    if (typeof below === "object" && below !== null && !Array.isArray(below))
      yield { file: EVERY, edits: [[[...path, pick([...FIELDS, "type", "graph"])], pick(values)]] };
  }
  const all = paths(every);
  for (let i = 0; i < 200; i++) {
    const change = () => [pick(all), random() < 0.5 ? pick(values) : pick(all).reduce((node, key) => node[key], every)];
    yield { file: EVERY, edits: Array.from({ length: 2 + Math.floor(random() * 4) }, change) };
  }
  for (const graph of [...FILES, ...SHOWN])
    yield { edits: Object.entries(graph).map(([key, value]) => [[key], value]) };
}

const check = (input) => answer(checkOneOffWorkflow(args(input), context));

export default {
  check: {
    run: check,
    *cases({ random }) {
      for (const input of graphs(random)) if (!breaks(check, input)) yield { input };
    },
  },
  parts: {
    run: ({ published: id, ...input }) => {
      if (id) return oneOffParts(published[id], `workflow(${id})`);
      const result = checkOneOffWorkflow(args(input), context);
      return result.ok ? oneOffParts(result.graph) : result.validation.errors;
    },
    *cases() {
      yield { input: { file: EVERY } };
      yield { input: { file: EVERY, edits: [[nodes("gate", "autoOption")]] } };
      for (const id of Object.keys(published)) yield { input: { published: id } };
    },
  },
  // The workflow a parallel names for each item: a quoted text, or an expression.
  chosen: {
    run: (workflow) => {
      const each = { type: "parallel", forEach: { items: "[1]", workflow } };
      return oneOffParts(WorkflowDefinitionSchema.parse({ id: "a", name: "a", start: "each", nodes: { each } }), "at");
    },
    cases: [
      ...[
        " ",
        "'a'",
        ' "a b" ',
        "'a\"",
        "'a",
        "a'",
        "''",
        "'a' 'b'",
        "'a\\'b'",
        "'a' + 'b'",
        "\u00a0'a'\n",
        "'",
        "'é\n'",
      ],
      ...["\u180e'a'", "\ufeff'a'", "`a`", "'\u{1f600}'", "a"],
    ].map((input) => ({ name: JSON.stringify(input), input })),
  },
  reach: {
    run: (id) => {
      const { reached, problems } = oneOffReach(published[id], context.workflow);
      return {
        reached: reached.map(({ definition, parts, extras }) => ({
          id: definition.id,
          parts: parts.map((part) => part.path),
          extras,
        })),
        problems,
      };
    },
    *cases() {
      for (const id of Object.keys(published)) yield { input: id };
    },
  },
};
