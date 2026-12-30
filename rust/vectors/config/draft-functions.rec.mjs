// The functions a workflow draft is made of: edits of its YAML, what validation says of it, which
// workflows refer to which, and where a new one goes.
import { readFileSync } from "node:fs";
import { parse, stringify } from "../../../packages/core/node_modules/yaml/dist/index.js";
import { parseWorkflow } from "@orrery/core";
import { DraftIssueSchema, DraftOperationSchema } from "@orrery/protocol";
import {
  applyOperations,
  blankWorkflow,
  copyWorkflow,
  coveredBy,
  createTarget,
  locate,
  nextWorkflowVersion,
  rewriteRefs,
  templateCreateTarget,
  validateDraft,
  workflowRefs,
  workflowText,
} from "../../../packages/daemon/src/workflow-drafts.js";
import { validationContext } from "./workspace.mjs";

const repo = new URL("../../../", import.meta.url);
const read = (path) => readFileSync(new URL(path, repo), "utf8");
const RULES = JSON.parse(read("packages/app/renderer/test/fixtures/validation-rules.json"));

const TINY = `# A tiny workflow.
id: w
name: Tiny
version: "1"
start: start
nodes:
  start: { type: start }

  # The one step.
  work:
    type: set
    vars: { done: true }

  done: { type: end }
edges:
  - { from: start, to: work }
  - { from: work, to: done }
`;
const NESTED = `id: w
name: Nested
version: "1.9"
description: |
  Two lines
  of text.
start: s
nodes:
  s: { type: start }
  # Again and again.
  again:
    type: loop
    mode: while
    condition: "vars.n < 3" # three times
    body:
      graph:
        start: in
        nodes:
          in: { type: start }
          step: { type: set, vars: { n: "=vars.n + 1" } }
          fan:
            type: parallel
            branches:
              a:
                graph:
                  start: a
                  nodes: { a: { type: start }, z: { type: end } }
                  edges: [ { from: a, to: z } ]
              b: { workflow: other }
          out: { type: end }
        edges:
          - from: in
            to: step
          # The way out.
          - from: step
            to: fan
            when: vars.n > 0
            label: "yes"
          - from: fan
            to: out
  each:
    type: parallel
    forEach:
      items: =vars.items
      body:
        graph: { start: i, nodes: { i: { type: start }, o: { type: end } }, edges: [{ from: i, to: o }] }
  e: { type: end }

edges:
  - { from: s, to: again }
  - { from: again, to: each }

  - { from: each, to: e }
`;
const ANCHORS = `%YAML 1.2
---
id: w
name: 'Anchors'
version: 3
capabilities: &scope
  mcpServers: &servers
    enable: [github] # the tracker
  skills: { disable: [review] }
vars: &vars { a: 1, b: { c: [1, 2] } }
start: s
nodes:
  s: &start { type: start }
  one: &step
    type: agent
    agent: { id: claude }
    prompt: >-
      Do the
      work.
    vars: *vars
    capabilities: *scope
  two: *step
  three:
    <<: *step
    name: Three
  "a b": { type: set, vars: {} }
  e: { type: end }
edges:
- {from: s, to: one}
- {from: one, to: two}
- from: two
  to: three
- &edge { from: three, to: "a b" }
- { from: a b, to: e }
`;
const FLOW = `{"id":"w","name":"Flow","version":"v2","start":"s","nodes":{"s":{"type":"start"},"e":{"type":"end"}},"edges":[{"from":"s","to":"e"}]}\n`;
const BARE = `id: w\nname: Bare\nversion: '1'\nstart: s\nnodes:\n  s:\n    type: start\n  e:\n    type: end\nedges: []\n`;
const TEXTS = {
  tiny: TINY,
  nested: NESTED,
  anchors: ANCHORS,
  flow: FLOW,
  bare: BARE,
  windows: TINY.replaceAll("\n", "\r\n"),
  unending: TINY.trimEnd(),
  sdlc: read("workflows/ai-sdlc.yaml").replace("id: ai-sdlc", "id: w"),
  program: read("workflows/program.yaml").replace("id: program", "id: w"),
};
const GRAPHS = {
  nested: [
    undefined,
    undefined,
    [{ node: "again" }],
    [{ node: "again" }, { node: "fan", branch: "a" }],
    [{ node: "each", forEach: true }],
    [{ node: "again" }, { node: "fan", branch: "b" }],
    [{ node: "e" }],
    [{ node: "nobody" }],
  ],
};

const BODIES = [
  { type: "set", vars: { checked: true } },
  { type: "end" },
  { type: "end", outcome: "failure", name: "Bad: end # not a comment" },
  { type: "start" },
  { type: "agent", agent: { role: "planner" }, prompt: "First line\nSecond line\n", maxAttempts: 2 },
  { type: "agent", agent: { id: "claude" }, template: "sdlc/plan", vars: { long: `${"word ".repeat(30)}end` } },
  { type: "gate", question: "Ship it?", options: ["yes", "no"] },
  { type: "custom:deploy", target: { env: "prod", when: null, ratio: 0.5, list: [[1, 2], []], empty: {} } },
  { type: "parallel", branches: { a: { workflow: "other" }, "b c": { workflow: "w" } } },
];
const SETS = [
  { name: "Do the work" },
  { name: "yes" },
  { name: "" },
  { vars: { done: false } },
  { vars: { done: true, more: { deep: [1, "two", { three: 3 }] } } },
  { agent: { id: "codex" }, prompt: "=vars.x" },
  { capabilities: { skills: { replace: ["lint", "format"] } } },
  { capabilities: { mcpServers: { enable: ["github"] }, skills: { disable: ["review"] } } },
  { capabilities: null },
  { type: "end" },
  { maxAttempts: 1e21, ratio: -0.25 },
  { note: "a: b", quoted: '"', tab: "\t", unicode: "é 😀 \u2028" },
];
const WORKFLOW_SETS = [
  { name: "Renamed" },
  { name: "null" },
  { description: "One line" },
  { description: "Two\nlines\n" },
  { description: null },
  { capabilities: { skills: { disable: ["review", "deploy"] } } },
  { capabilities: { mcpServers: { enable: ["github"] }, skills: { disable: ["review"] } } },
  { capabilities: {} },
  { capabilities: null },
  { vars: { a: 1, b: { c: [1, 2, 3] } } },
  { vars: { channel: "stable", rounds: 2 } },
  { vars: null },
  { inputs: { title: "The release name" } },
  { inputs: {} },
  { inputSchema: { unknown: "warn", fields: { title: { type: "string", required: true } } } },
  { inputSchema: null },
  { name: "Both", description: "And this", vars: { x: null } },
];

/** What a graph of the text holds: its node ids and how many edges. */
function contents(text, path) {
  let graph;
  try {
    graph = parse(text, { merge: true });
  } catch {
    return { ids: [], edges: 0 };
  }
  for (const { node, branch, forEach } of path ?? []) {
    const at = graph?.nodes?.[node];
    graph = (branch !== undefined ? at?.branches?.[branch] : forEach ? at?.forEach?.body : at?.body)?.graph;
  }
  return { ids: Object.keys(graph?.nodes ?? {}), edges: graph?.edges?.length ?? 0 };
}

function operation(random, name, text) {
  const pick = (list) => list[Math.floor(random() * list.length)];
  const graph = pick(GRAPHS[name] ?? [undefined]);
  const { ids, edges } = contents(text, graph);
  const at = graph ? { graph } : {};
  const id = () => (random() < 0.06 || ids.length === 0 ? "nobody" : pick(ids));
  const fresh = () => (random() < 0.1 ? id() : pick(["fresh", "check", "x-1", "step_two", "yes", "12", "null"]));
  const index = () => (random() < 0.06 ? edges + 1 : Math.floor(random() * Math.max(edges, 1)));
  const flag = (p, value) => (random() < p ? value : {});
  const op = pick([
    () => ({ op: "addNode", ...at, id: fresh(), node: pick(BODIES) }),
    () => ({ op: "insertNode", ...at, id: fresh(), node: pick(BODIES), edge: index() }),
    () => ({ op: "updateNode", ...at, id: id(), set: pick(SETS) }),
    () => ({
      op: "updateNode",
      ...at,
      id: id(),
      unset: pick([["name"], ["vars", "prompt"], ["capabilities"], ["type"]]),
    }),
    () => ({ op: "updateNode", ...at, id: id(), set: pick(SETS), unset: pick([["name"], ["vars"], ["nothing"]]) }),
    () => ({ op: "renameNode", ...at, id: id(), to: fresh() }),
    () => ({ op: "changeType", ...at, id: id(), type: pick(["agent", "set", "end", "start", "gate", "custom:x"]) }),
    () => ({ op: "removeNode", ...at, id: id(), ...flag(0.5, { detach: random() < 0.8 }) }),
    () => ({ op: "moveNode", ...at, id: id(), ...flag(0.7, { before: id() }) }),
    () => ({
      op: "addEdge",
      ...at,
      from: id(),
      to: id(),
      ...flag(0.4, { when: pick(["choice == 'yes'", "vars.n > 1", "", "a: b"]) }),
      ...flag(0.4, { label: pick(["Yes", "no", "# hash"]) }),
    }),
    () => ({
      op: "updateEdge",
      ...at,
      index: index(),
      ...flag(0.4, { from: id() }),
      ...flag(0.4, { to: id() }),
      ...flag(0.5, { when: pick([null, "true", "vars.n > 1"]) }),
      ...flag(0.4, { label: pick([null, "Later", "yes"]) }),
    }),
    () => ({ op: "removeEdge", ...at, index: index() }),
    () => ({ op: "setStart", ...at, id: id() }),
    () => ({ op: "setWorkflow", ...pick(WORKFLOW_SETS) }),
    () => ({ op: "setWorkflow", ...pick(WORKFLOW_SETS) }),
    () => ({ op: "place", ...at, id: id(), x: pick([0, 1.5, -2.5, 310.4, 100_000]), y: pick([96, -0.4, 0.5]) }),
    () => ({ op: "unpin", ...at, id: id() }),
    () => ({ op: "tidy", ...at }),
  ])();
  // Some ids in the texts are not ones that a client may name.
  const checked = DraftOperationSchema.safeParse(op);
  return checked.success ? checked.data : operation(random, name, text);
}

/** What an edit leaves, as the draft's file keeps it. */
const edit = ({ text, layout, ops }) => JSON.parse(JSON.stringify(applyOperations(text, layout, ops, "w")));

function* edits({ random }) {
  for (const [name, start] of Object.entries(TEXTS))
    // The long ones a few times each: every case holds the whole text.
    for (let run = 0; run < (start.length > 3000 ? 2 : 14); run++) {
      let state = { text: start, layout: { graphs: {} } };
      for (let step = 0; step < 6; step++) {
        const ops = [];
        // A batch's later steps are made from the text before it, so some of them miss.
        for (let n = random() < 0.7 ? 1 : 3; n > 0; n--) ops.push(operation(random, name, state.text));
        const input = { ...state, ops };
        yield { input };
        try {
          state = edit(input);
        } catch {
          // The draft stays as it was.
        }
      }
    }
  for (const text of [
    "",
    "[]",
    "id: [",
    "id: w",
    "nodes: 3\nid: w\n",
    "id: w\nnodes: {}\nedges: {}\n",
    "a: 1\n---\nid: w\n",
  ])
    for (const op of [
      { op: "setWorkflow", name: "X" },
      { op: "setWorkflow", vars: { a: 1 } },
      { op: "addNode", id: "x", node: { type: "end" } },
      { op: "addEdge", from: "x", to: "x" },
      { op: "tidy" },
    ])
      yield { input: { text, layout: { graphs: {} }, ops: [op] } };
}

/** The document with one thing in it changed. */
function broken(random, document) {
  const pick = (list) => list[Math.floor(random() * list.length)];
  const places = [];
  const walk = (value) => {
    if (value === null || typeof value !== "object") return;
    for (const key of Object.keys(value)) {
      places.push([value, key]);
      walk(value[key]);
    }
  };
  const copy = structuredClone(document);
  walk(copy);
  const [holder, key] = pick(places);
  const value = pick([
    "gone",
    "",
    0,
    -1,
    1.5,
    true,
    null,
    [],
    {},
    [1],
    { type: "end" },
    "choice ==",
    "custom:Bad",
    "x".repeat(20),
  ]);
  if (random() < 0.3) {
    if (Array.isArray(holder)) holder.splice(Number(key), 1);
    else delete holder[key];
  } else if (random() < 0.2 && !Array.isArray(holder)) {
    holder[pick(["extra", "prompt", "name", "vars", "maxAttempts", "graph"])] = value;
  } else holder[key] = value;
  return copy;
}

const validate = ({ text, context }) =>
  validateDraft(text, "ai-sdlc", validationContext(context)).map((found) => DraftIssueSchema.parse(found));
const answers = (input) => {
  try {
    return validate(input);
  } catch {
    return undefined;
  }
};

const CONTEXT = { templates: ["sdlc/review"], workflows: ["fix-it"], agents: ["reviewer"] };
function* drafts({ random }) {
  const documents = RULES.map(({ document }) => document);
  for (const document of documents) yield { input: { text: stringify(document), context: CONTEXT } };
  for (let i = 0; i < 150; i++) {
    let document = documents[Math.floor(random() * documents.length)];
    for (let n = random() < 0.6 ? 1 : 2; n > 0; n--) document = broken(random, document);
    const input = { text: stringify(document), context: CONTEXT };
    // Some of them make the TypeScript throw a TypeError, such as a body whose graph is null: it looks
    // for a graph's leftover fields before the schema has said that there is no graph.
    if (answers(input)) yield { input };
  }
  for (const text of [
    "",
    "id: [",
    "- 1\n",
    "3",
    "id: ai-sdlc",
    "id: other\nname: X\n",
    `${TINY}extra: 1\n`,
    TINY.replace("  done: { type: end }", "  done: { type: end }\n  done: { type: end }"),
    ANCHORS,
    NESTED,
    ...["constructor", "toString", "__proto__", "hasOwnProperty", "valueOf", "agnet", "custom:", "custom:ok"].map(
      (type) => TINY.replace("type: end", `type: "${type}"`),
    ),
  ])
    for (const context of [{}, CONTEXT, { ...CONTEXT, agents: true, templates: true, workflows: true }])
      yield { input: { text, context } };
}

const workflow = (id, extra = "") => `id: ${id}
name: ${id}
version: "1"
start: start
nodes:
  start: { type: start }
${extra}  done: { type: end }
edges:
  - { from: start, to: done }
`;
const each = (expression) => `  each:
    type: parallel
    forEach: { items: "=vars.list", workflow: ${expression} }
`;
const REFERRING = [
  `  child: { type: subworkflow, workflow: old }
  repeat: { type: loop, mode: while, condition: "false", body: { workflow: old } }
`,
  `  fan:
    type: parallel
    branches:
      a: { workflow: old }
      b:
        graph:
          start: inner
          nodes:
            inner: { type: start }
            nested: { type: subworkflow, workflow: old } # nested
            out: { type: end }
          edges:
            - { from: inner, to: nested }
            - { from: nested, to: out }
  each:
    type: parallel
    forEach: { items: "=vars.list", workflow: "=vars.which" }
`,
  ...[
    `"'old'"`,
    `"'keep'"`,
    `'"o\\x6cd"'`,
    `'"old"'`,
    `" 'old' "`,
    `"='old'"`,
    `old`,
    `"=item.workflow"`,
    `"'o' + 'ld'"`,
    `"\`old\`"`,
    `"'it''s'"`,
  ].map(each),
  `  each:
    type: parallel
    branches: { a: { workflow: old }, c: { workflow: fresh } }
    forEach: { items: "=vars.list", workflow: "=item.workflow" }
`,
  `  each:
    type: parallel
    forEach:
      items: "=vars.list"
      body:
        graph:
          start: s
          nodes: { s: { type: start }, sub: { type: subworkflow, workflow: old }, e: { type: end } }
          edges: [{ from: s, to: sub }, { from: sub, to: e }]
`,
  `  a: { type: subworkflow, workflow: &target old }
  b: { type: subworkflow, workflow: *target }
`,
  `  a: &node { type: subworkflow, workflow: old }
  b: *node
`,
  `  a: { type: subworkflow, workflow: "old" }
  b: { type: subworkflow, workflow: 'old' }
  c:
    type: subworkflow
    workflow: >-
      old
`,
  "",
];

const PATTERNS = [
  ["workflows/*.yaml"],
  ["first-run/workflow.yaml", "flows/**/*.{yaml,yml}"],
  ["*.yaml"],
  ["**/*.yaml"],
  ["first-run/workflow.yaml"],
  ["../elsewhere/*.yaml", "flows/*.json"],
  ["${ORRERY_RELEASE}/workflows/*.yaml"],
  ["${ORCA_RELEASE}/workflows/*.yaml", "workflows/*.yaml"],
  ["workflows/new.yaml"],
  ["./workflows/*.yaml"],
  ["./workflows/../flows/*.yaml"],
  ["/c/flows/*.yaml"],
  ["/c/*.yaml"],
  ["/c"],
  ["/elsewhere/flows/*.yaml"],
  ["/cc/flows/*.yaml"],
  ["workflows/new-*.yaml"],
  ["workflows/[mn]ew.yaml", "workflows/?ew.yaml"],
  ["templates/**/*.md"],
  ["templates/*/*.md"],
  ["templates/*.md"],
  ["work flows/é/*.yaml"],
  ["workflows//*.yaml"],
  ["workflows/{a,b}/*.yaml"],
  ["!workflows/*.yaml"],
  [""],
  [],
];
const PATHS = [
  "workflows/new.yaml",
  "flows/new.yaml",
  "new.yaml",
  "flows/a/b.yml",
  "templates/a/b.md",
  "work flows/é/x.yaml",
];

/** A definition as a run records it: loaded, with every default filled in. */
const RECORDED = `id: orrery-one-off-${"0".repeat(32)}
name: Tidy up
version: "1"
vars: { area: app, version: "3", empty: {}, "10": ten, "9": nine }
inputSchema: { fields: { area: { type: string, required: true } } }
start: s
nodes:
  s: { type: start }
  each:
    type: parallel
    concurrency: 2
    forEach:
      items: vars.files
      body:
        graph:
          start: s
          nodes:
            s: { type: start }
            fix:
              type: agent
              agent: claude
              prompt: "Fix {{ vars.item }}\\n\\n- keep: 'quotes'\\n  and indents\\n"
              completion: { mode: artifact-present }
              produces: [{ kind: notes, path: notes.md }]
            e: { type: end }
          edges: [{ from: s, to: fix }, { from: fix, to: e }]
  until:
    type: loop
    mode: until
    condition: "vars.done"
    body: { graph: { start: a, nodes: { a: { type: start }, b: { type: end } }, edges: [{ from: a, to: b }] } }
  "2": { type: set, vars: { long: "${"word ".repeat(30)}end", ratio: 1e21, half: 0.5 } }
  "1": { type: "custom:deploy", target: { env: prod, when: null, list: [[1, 2], []], empty: {} } }
  e: { type: end, outcome: failure }
edges:
  - { from: s, to: each, when: "choice == 'yes'", label: "yes" }
  - { from: each, to: until }
  - { from: until, to: "2" }
  - { from: "2", to: "1" }
  - { from: "1", to: e }
`;

/** Definitions that load: the ones above, the repository's own, and drafts with things changed in them. */
function* recorded({ random }) {
  const loads = (text) => {
    try {
      return parseWorkflow(text) !== undefined;
    } catch {
      return false;
    }
  };
  const texts = [RECORDED, ...Object.values(TEXTS), ...REFERRING.map((extra) => workflow("caller", extra))];
  for (const text of texts.filter(loads)) {
    yield { input: { text, id: "tidy", name: "Tidy: #1" } };
    yield { input: { text, id: "12", name: "yes" } };
  }
  for (let made = 0; made < 60;) {
    const name = random() < 0.5 ? "tiny" : "nested";
    let text = random() < 0.2 ? RECORDED : TEXTS[name];
    for (let n = Math.floor(random() * 6); n > 0; n--) {
      const op = operation(random, name, text);
      try {
        ({ text } = applyOperations(text, { graphs: {} }, [op], "w"));
      } catch {
        // A refused edit leaves the text as it was.
      }
    }
    if (!loads(text)) continue;
    made++;
    yield { input: { text, id: "tidy", name: "Tidy" } };
  }
}

export default {
  apply: { run: edit, cases: edits },
  validate: { run: validate, cases: drafts },
  refs: {
    run: (text) => {
      const edits = [];
      return { ...workflowRefs(parseWorkflow(text, "caller.yaml"), "old", edits), edits };
    },
    cases: REFERRING.map((extra) => ({ input: workflow("caller", extra) })),
  },
  rewrite: {
    run: (text) => rewriteRefs(text, "old", "fresh", "caller.yaml"),
    cases: REFERRING.map((extra) => ({ input: workflow("caller", extra) })),
  },
  covered: {
    run: ({ patterns, path }) => coveredBy(patterns, path, "/c"),
    cases: PATTERNS.flatMap((patterns) => PATHS.map((path) => ({ input: { patterns, path } }))),
  },
  target: {
    run: (patterns) => ({ workflow: createTarget(patterns, "/c"), template: templateCreateTarget(patterns, "/c") }),
    cases: PATTERNS.map((input) => ({ input })),
  },
  version: {
    run: nextWorkflowVersion,
    cases: ["1", "1.9", "v3", "beta", "", "9", "099", "1.2.3-rc.9", "12345678901234567890", "1 ", "2é", "x1y"].map(
      (input) => ({
        input,
      }),
    ),
  },
  blank: {
    run: ({ id, name, agent }) => blankWorkflow(id, name, agent),
    cases: [
      "Review loop",
      "yes",
      "a: b # c",
      "é 😀",
      "",
      "'quoted\"",
      "1",
      " padded ",
      "two\nlines",
      "x".repeat(120),
    ].flatMap((name) => [{ input: { id: "review-loop", name } }, { input: { id: "12", name, agent: "claude" } }]),
  },
  copy: {
    run: ({ text, id, name }) => copyWorkflow(text, id, name),
    cases: [...Object.values(TEXTS), "", "id: [", "[]", "3", "name: only\n"].flatMap((text) => [
      { input: { text, id: "copy", name: "A copy" } },
      { input: { text, id: "12", name: "yes: no" } },
    ]),
  },
  saved: {
    run: ({ text, id, name }) => workflowText(parseWorkflow(text), id, name),
    cases: recorded,
  },
  locate: {
    run: locate,
    cases: [
      [],
      ["name"],
      ["nodes"],
      ["nodes", "a"],
      ["nodes", "a", "prompt"],
      ["edges", 3],
      ["edges", 3, "when"],
      ["edges", "3"],
      ["nodes", "a", "body", "graph", "nodes", "b", "vars", 0],
      ["nodes", "a", "body", "graph", "edges", 1],
      ["nodes", "a", "branches", "x", "graph", "nodes", "b"],
      ["nodes", "a", "branches", "x", "workflow"],
      ["nodes", "a", "forEach", "body", "graph", "start"],
      ["nodes", "a", "forEach", "body", "graph", "nodes", "b", "body", "graph", "edges", 0, "from"],
      ["nodes", "a", "graph", "nodes", "b"],
    ].map((input) => ({ input })),
  },
};
