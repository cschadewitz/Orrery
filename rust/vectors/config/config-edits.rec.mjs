// The functions under the configuration model that touch no file: structured edits of a YAML text, a
// field's path, references inside a candidate, each agent's capabilities, and what may be shown.
//
// To look for differences, record many more cases for a while and do not commit them:
//
//   MORE_CASES=50 node --import tsx rust/tools/vectors.mjs record config/config-edits
import { readFileSync } from "node:fs";
import { isMap, isScalar, isSeq, parseDocument } from "../../../packages/daemon/node_modules/yaml/dist/index.js";
import { OrreryConfigSchema, parseWorkflowDocument } from "@orrery/core";
import { effectiveCapabilities } from "../../../packages/daemon/src/config-capabilities.js";
import { lowerConfigEdits } from "../../../packages/daemon/src/config-collection-edits.js";
import { configFieldVisibility } from "../../../packages/daemon/src/config-form-visibility.js";
import { splitPath } from "../../../packages/daemon/src/config-model.js";
import { configReferenceErrors } from "../../../packages/daemon/src/config-references.js";
import { edited, paths } from "../core/edits.mjs";
import { chooser, yamlText } from "./config-edits.mjs";

const root = new URL("../../../", import.meta.url);
const read = (path) => readFileSync(new URL(path, root), "utf8");
const times = (count) => count * Number(process.env.MORE_CASES ?? 1);

// --- structured edits

const SOURCE = `# header unchanged
hosts:
  - id: a # end a
    type: local
    extension: 'untouched a'
  # before b
  - id: b # end b
    type: local
  # before c
  - id: c
    type: local

# unrelated
roles: { builder: a }
`;

const set = (path, value) => ({ kind: "set", path, value });
const remove = (path) => ({ kind: "remove", path });
const insert = (path, index, value) => ({ kind: "insert", path, index, value });
const move = (path, from, to) => ({ kind: "move", path, from, to });

const nested = (depth, make) => (depth === 0 ? "deep" : make(nested(depth - 1, make)));

/** One text and its edits a line; most of what the TypeScript refuses, and why it is worth asking. */
const EDITS = [
  // An empty document has nothing to keep, so it is made from the edit alone.
  ["", [set(["roles"], { builder: "a" }), insert(["hosts"], 0, { id: "a" })]],
  [
    "",
    [
      insert(["hosts"], 0, { id: "local", type: "local" }),
      insert(["agents"], 0, { id: "builder", command: "example" }),
      set(["roles"], { builder: "builder" }),
    ],
  ],
  ["", [insert(["hosts"], 1, "a")]],
  ["", [remove(["hosts"])]],
  ["", [move(["hosts"], 0, 0)]],
  ["", []],
  ["", [set(["a", "b", "c"], 1)]],
  ["", [set(["a", 0, "c"], 1)]],
  ["", [set(["a", 2], 1)]],
  ["", [set([0], 1)]],
  ["", [set([3, "x"], 1)]],
  ["", [set(["a"], null)]],
  ["", [set(["a"], "")]],
  ["", [set(["a"], "true"), set(["b"], "1.0"), set(["c"], "a: b # c"), set(["d"], "two\nlines\n")]],
  ["# only a comment", [set(["a"], 1)]],
  ["# only a comment\n", [set(["a"], [])]],
  ["\n\n", [insert(["a"], 0, {})]],
  ["---\n", [set(["a"], 1)]],
  ["--- # start\n...\n", [set(["a"], 1)]],
  ["null", [set(["a"], 1)]],
  ["~\n", [set(["a"], 1)]],
  ["\ufeff", [set(["a"], 1)]],
  ["\ufeff# mark\n", [set(["a"], 1)]],
  // A root that is no mapping.
  ["- a\n- b\n", [remove([0])]],
  ["- a\n- b\n", [set([1], "c")]],
  ["- a\n- b\n", [set([2], "c")]],
  ["- a\n- b", [remove([1])]],
  ["- a\n", [remove([0])]],
  ["text\n", [set(["a"], 1)]],
  ["5", [remove(["a"])]],
  ["{}", [set(["a"], 1), set(["b"], { c: [1, "x"] })]],
  ["{}\n", [remove(["a"])]],
  ["[]\n", [insert(["a"], 0, 1)]],
  // The ends of texts.
  ["workflows:\n  - a\n  - b", [move(["workflows"], 1, 0)]],
  ["workflows:\n  - a\n  - b # kept", [insert(["workflows"], 2, "c")]],
  ["workflows:\n  - a\n  - b # kept", [move(["workflows"], 1, 0)]],
  ["workflows:\n  - a\n  - b", [insert(["workflows"], 2, "c")]],
  ["workflows:\n  - a\n  - b\n\n\n", [insert(["workflows"], 2, "c")]],
  ["workflows:\r\n  - a\r\n  - b", [move(["workflows"], 1, 0)]],
  ["workflows:\r\n  - a\r\n  - b", [remove(["workflows", 1])]],
  ["workflows:\r\n  - a\r\n", [insert(["workflows"], 0, "b")]],
  ["a: 1\r\nb: 2\r\n", [remove(["a"])]],
  ["a: 1\r\nb: 2\r\n", [set(["c"], "x")]],
  ["a: 1\r\nb: # note\r\n  c: 2\r\n", [remove(["b", "c"])]],
  ["roles:\n  builder: a", [remove(["roles", "builder"])]],
  ["roles:\n  builder: a\n", [remove(["roles", "builder"])]],
  ["roles:\n  builder: a\n# after\nx: 1\n", [remove(["roles", "builder"])]],
  ["roles: # head\n  # lead\n  builder: a\n# after\nx: 1", [remove(["roles", "builder"])]],
  ["roles: # head\n  # lead\n  builder: a\n# after\nx: 1\n", [remove(["roles", "builder"])]],
  ["a: 1", [set(["b"], 2), set(["c"], 3)]],
  ["a: 1 # note", [set(["b"], 2)]],
  ["a: 1\n\n# last\n", [set(["b"], 2)]],
  ["a: 1\n...\n# after\n", [set(["b"], 2)]],
  ["a: 1\n---\nb: 2\n", [set(["a"], 2)]],
  // Empty lists that take their first item.
  ["hosts: [] # collection\nroles: {}\n", [insert(["hosts"], 0, { id: "a" }), insert(["hosts"], 1, { id: "b" })]],
  ["hosts: []", [insert(["hosts"], 0, "a")]],
  ["hosts: [ ]\nx: 1\n", [insert(["hosts"], 0, "a")]],
  ["hosts: [ # why\n  ]\n", [insert(["hosts"], 0, "a")]],
  ["hosts:\n  []\n", [insert(["hosts"], 0, "a")]],
  ["hosts: &h []\n", [insert(["hosts"], 0, "a")]],
  ["hosts: !!seq []\n", [insert(["hosts"], 0, "a")]],
  ["hosts: { a: [] }\n", [insert(["hosts", "a"], 0, "a")]],
  ["hosts:\n  - a: []\n    b: 1\n", [insert(["hosts", 0, "a"], 0, "a")]],
  ["hosts:\n  - []\n", [insert(["hosts", 0], 0, "a")]],
  ["hosts: []\n", [insert(["hosts"], 1, "a")]],
  ["hosts:\n", [insert(["hosts"], 0, "a")]],
  ["hosts: null # none\n", [insert(["hosts"], 0, "a")]],
  ["a: 1\n", [insert(["hosts"], 0, "a"), insert(["hosts"], 0, "b")]],
  ["a: 1\n", [insert(["hosts"], 1, "a")]],
  ["a: 1\n", [insert(["a"], 0, "a")]],
  ["a: 1\n", [insert(["b", "c"], 0, "a")]],
  // Mappings in their other forms.
  ["roles: {x: a}\n", [set(["roles", "y"], "b")]],
  ["roles: {x: a,}\n", [set(["roles", "y"], "b")]],
  ["roles: {x: a , }\n", [set(["roles", "y"], "b")]],
  ["roles: {x: a, # note\n  }\n", [set(["roles", "y"], "b")]],
  ["roles: {x: a # note\n  }\n", [set(["roles", "y"], "b")]],
  ["roles: { }\n", [set(["roles", "a.b"], "b"), set(["roles", "0"], { d: [1, null, "é\u2028"] })]],
  ["roles: {x: a}\n", [remove(["roles", "x"])]],
  ["roles: {x: a}\n", [set(["roles"], "b")]],
  ["roles: {x: a}\n", [set(["roles", "x"], ["b"])]],
  ["roles: {? x : a}\n", [set(["roles", "x"], "b")]],
  ["? a\n: 1\n? b\n", [set(["b"], 1)]],
  ["? a\n: 1\n? b\n", [remove(["b"])]],
  ["? a\n: 1\n? b\n", [remove(["a"])]],
  ["? [a, b]\n: 1\nc: 2\n", [set(["c"], 1)]],
  ["<<: { a: 1 }\nb: 2\n", [set(["b"], 1)]],
  ["base: &b { a: 1 }\nuse:\n  <<: *b\n  c: 2\n", [set(["use", "c"], 1)]],
  ["base: &b { a: 1 }\nuse:\n  <<: *b\n  c: 2\n", [set(["base", "a"], 2)]],
  ["x: &a {value: 1}\ny: *a\n", [set(["y", "value"], 2)]],
  ["x: &a 1\ny: *a\n", [set(["y"], 2)]],
  ["x: &a 1\ny: *a\n", [remove(["y"])]],
  ["x: &a 1\ny: *a\n", [remove(["x"])]],
  ["x: &a 1\ny: *a\n", [set(["x"], 2)]],
  ["1: a\ntrue: b\n", [set(["1"], "c"), set(["true"], "d")]],
  ["1: a\ntrue: b\n", [remove(["1"])]],
  ["'1': a\n\"tr\\u0075e\": b\n", [set(["1"], "c"), set(["true"], "d")]],
  ["a: 1\na: 2\n", [set(["a"], 1)]],
  ["!!map\na: 1\n", [set(["b"], 1)]],
  ["a: !!str 1 # note\n", [set(["a"], 2)]],
  ["a: |\n  one\n  two\nb: 1\n", [set(["a"], "three")]],
  ["a: >-\n  one\n  two\n", [set(["a"], "three\nfour")]],
  ["a: |\n  one\n  two\nb: 1\n", [remove(["a"])]],
  ['a: "one\n  two"\nb: 1\n', [set(["a"], "x"), set(["b"], "y")]],
  ["a:\nb: 1\n", [set(["a"], "x")]],
  ["a: # note\nb: 1\n", [set(["a"], "x")]],
  ["a:\n  # note\nb: 1\n", [set(["a"], "x")]],
  ["a:", [set(["a"], "x")]],
  ["a: ''\n", [set(["a"], 1e21), set(["a"], 5e-324), set(["a"], false)]],
  ...[null, false, 0, ""].map((value) => ["a: old # note\n", [set(["a"], value)]]),
  // Lists whose items share a line with something else.
  ["hosts:\n  - id: a\n    type: local\n  - id: b\n", [remove(["hosts", 0, "id"])]],
  ["hosts:\n  - id: a\n    type: local\n  - id: b\n", [remove(["hosts", 0, "type"])]],
  ["hosts:\n  - id: a\n    type: local\n  - id: b\n", [remove(["hosts", 1, "id"])]],
  ["hosts:\n  - id: a\n  - id: b\n", [set(["hosts", 0, "type"], "local"), set(["hosts", 1, "type"], "ssh")]],
  ["a:\n  - - x\n    - y\n  - - z\n", [move(["a", 0], 0, 1)]],
  ["a:\n  - - x\n    - y\n  - - z\n", [move(["a"], 0, 1)]],
  ["a:\n- x\n- y\nb: 1\n", [insert(["a"], 1, { c: ["d"] }), move(["a"], 2, 0)]],
  ["a:\n- x\n- y\nb: 1\n", [remove(["a", 0]), remove(["a", 0])]],
  ["a:\n  -\n  - y\n", [set(["a", 0], "x")]],
  ["a:\n  -\n  - y\n", [insert(["a"], 0, null), remove(["a", 1])]],
  ["a: [x, y]\n", [move(["a"], 0, 1)]],
  ["a: [x, y]\n", [set(["a", 1], "z")]],
  ["a: [x, y]\n", [remove(["a", 1])]],
  ["a:\n  # lead\n  - x\n  # between\n\n  - y\n  # tail\nb: 1\n", [move(["a"], 1, 0)]],
  ["a:\n  # lead\n  - x\n  # between\n\n  - y\n  # tail\nb: 1\n", [remove(["a", 1])]],
  ["a: # head\n  - x # one\n# out\n  - y\n", [move(["a"], 0, 1)]],
  ["a:\n  - x\n  - y\n", [move(["a"], 0, 2)]],
  ["a:\n  - x\n  - y\n", [move(["a"], 2, 0)]],
  ["a:\n  - x\n  - y\n", [move(["a"], 1, 1)]],
  ["a:\n  - x\n  - y\n", [insert(["a"], 3, "z")]],
  ["a:\n  - x\n  - y\n", [remove(["a", 2])]],
  ["a:\n  - x\n  - y\n", [remove(["a", "0"])]],
  ["a:\n  - x\n  - y\n", [remove(["a", 0, "b"])]],
  ["a: { b: 1 }\n", [remove(["a", 0])]],
  ["a:\n  b: 1\n", [set(["a", 0], 1)]],
  [SOURCE, [move(["hosts"], 1, 0)]],
  [SOURCE, [insert(["hosts"], 1, { id: "new", type: "local" }), remove(["hosts", 2])]],
  [SOURCE, [set(["hosts", 1, "extension"], { deep: ["a", { b: null }] })]],
  [SOURCE, [remove(["nothing", "here"])]],
  [SOURCE, [remove(["nothing"])]],
  [SOURCE, [set(["hosts", 0, "id"], "x"), move(["hosts"], 0, 9)]],
  [SOURCE, [move(["hosts"], 99, 0)]],
  // Letters that are longer in one language's count than in the other's.
  ["é字🎉: 1 # é\nb:\n  - 🎉 # 字\n  - é\n", [move(["b"], 0, 1), set(["é字🎉"], "🎉"), set(["x\u0085y"], "\u0007")]],
  ["a: 🎉 \u2028 x # c\nb: 2\n", [set(["a"], "é"), remove(["b"])]],
  ["a:\u00a0b\n", [set(["c"], 1)]],
  ["roles: {x: a,\u00a0}\n", [set(["roles", "y"], "b")]],
  // Values and paths that are refused before the text is looked at.
  ["a: 1\n", [set(["b"], { ["__proto__"]: 1 })]],
  ["a: 1\n", [set(["b"], { deep: [{ constructor: 1 }] })]],
  ["a: 1\n", [insert(["b"], 0, { prototype: 1 })]],
  [
    "a: 1\n",
    [
      set(
        ["b"],
        nested(64, (below) => [below]),
      ),
    ],
  ],
  [
    "a: 1\n",
    [
      set(
        ["b"],
        nested(65, (below) => [below]),
      ),
    ],
  ],
  [
    "a: 1\n",
    [
      set(
        ["b"],
        nested(66, (below) => ({ below })),
      ),
    ],
  ],
  ["a: 1\n", [set(["__proto__"], 1)]],
  ["a: 1\n", [set(["a", "constructor"], 1)]],
  ["a: 1\n", [set([""], 1)]],
  ["a: 1\n", [set([], 1)]],
  ["a: 1\n", [remove([-1])]],
  ["a:\n  - x\n", [insert(["a"], -1, 1)]],
  ["a:\n  - x\n", [move(["a"], -1, 0)]],
  ["a: 1\n", [set(Array(64).fill("a"), 1)]],
  ["a: 1\n", [set(Array(65).fill("a"), 1)]],
  ["", [set(Array(64).fill("a"), 1)]],
  ["", [set(["a"], { ["__proto__"]: 1 })]],
  // A text that does not parse, before the edit or because of it.
  ["a: [\n", [set(["b"], 1)]],
  ["a: [\n", []],
  ["\ta: 1\n", [set(["a"], 1)]],
  ["a: b: c\n", [set(["a"], 1)]],
  ["a: *nobody\n", [set(["b"], 1)]],
  ["a: 1\n", []],
];

/** Every place in a text that an edit can name, with what is there. */
function places(text) {
  const found = [{ path: [], node: undefined }];
  const walk = (node, path) => {
    if (path.length) found.push({ path, node });
    if (isMap(node))
      for (const pair of node.items) if (isScalar(pair.key)) walk(pair.value, [...path, String(pair.key.value)]);
    if (isSeq(node)) node.items.forEach((item, index) => walk(item, [...path, index]));
  };
  const document = parseDocument(text, { logLevel: "error" });
  walk(document.contents, []);
  return found;
}

function edit({ pick, chance, int, value, key }, text) {
  const known = places(text);
  const lists = known.filter(({ node }) => isSeq(node));
  const some = () => {
    const path = [...pick(known).path];
    if (chance(0.25) || path.length === 0) path.push(chance(0.85) ? key() : int(3));
    if (chance(0.04)) path.push(chance(0.5) ? key() : int(3));
    return path;
  };
  const list = () => (lists.length && chance(0.9) ? pick(lists) : { path: some(), node: undefined });
  // One past the end now and then.
  const at = (node, more) => int((node?.items.length ?? 1) + more + (chance(0.05) ? 1 : 0));
  return pick([
    () => set(some(), chance(0.7) ? value(9) : value()),
    () => remove(some()),
    () => {
      const { path, node } = list();
      return node && node.items.length && chance(0.7) ? remove([...path, at(node, 0)]) : remove(path);
    },
    () => {
      const { path, node } = list();
      return insert(path, at(node, 1), value());
    },
    () => {
      const { path, node } = list();
      return move(path, at(node, 0), at(node, 0));
    },
  ])();
}

/** A list that an empty document begins with. These come last: a case is known by its number. */
const FIRST_ENTRIES = [
  [set(["a", 4_000_000_000], 1)],
  [set(["a", 0, "b", 1], 1)],
  [set(["a", 0, 0, "b"], 1)],
  [set(["a", 0], 1), set(["a", 1], 2)],
];

function* edits({ random }) {
  for (const [text, list] of EDITS) yield { input: { text, edits: list } };
  const choose = chooser(random);
  for (let count = times(700); count > 0; count--) {
    let text = yamlText(choose);
    for (let step = 1 + choose.int(2); step > 0; step--) {
      const list = [];
      for (let n = choose.chance(0.75) ? 1 : 3; n > 0; n--) list.push(edit(choose, text));
      yield { input: { text, edits: list } };
      try {
        text = lowerConfigEdits(text, list);
      } catch {
        // Refused: the next edits are of the text as it was.
      }
    }
  }
  for (const list of FIRST_ENTRIES) yield { input: { text: "", edits: list } };
}

// --- the path of a field

const PATHS = [
  ...["hosts[1].type", "hosts.1.type", "hosts[]", "hosts[].id", "hosts[ 1 ]", "hosts[-1]", "hosts[1.5]", "hosts[01].x"],
  ...[
    "a",
    ".",
    "",
    "..",
    "a..b",
    ".a.",
    "[0]",
    "[[1]]",
    "[1][2]",
    "[1]2",
    "a[1]b[2]c",
    "[",
    "]",
    "[]",
    "[a]",
    "[1",
    "1]",
  ],
  ...[
    "0",
    "00",
    "1e3",
    "+1",
    "٣",
    "[٣]",
    "9007199254740993",
    "a.99999999999999999999999",
    "a[4294967295]",
    `a.${"9".repeat(400)}`,
  ],
  ...["é.字[0].🎉", " ", " a . b ", "a\n.b", "roles.a b", "roles.a-b", "a.b[0", "a[0]]", "a[[0]"],
];

/** Names that lead to what every JavaScript object has, and names that only look like one. */
const INHERITED = [
  ...["__proto__", "a.__proto__", "constructor", "a.prototype[1]"],
  ...["a[__proto__].b", "a.length", "__proto__x", "a.Constructor"],
];

function* fieldPaths({ random }) {
  for (const input of PATHS) yield { input };
  const { pick, int } = chooser(random);
  for (let count = times(200); count > 0; count--)
    yield {
      input: Array.from({ length: 1 + int(7) }, () =>
        pick(["a", "b1", "0", "12", ".", ".", "[", "]", "[3]", "[]", "é"]),
      ).join(""),
    };
  for (const input of INHERITED) yield { input };
}

// --- configurations

const EVERY = "rust/vectors/core/config-every.yaml";
const documents = [EVERY, "examples/orrery.config.yaml"].map((file) => parseWorkflowDocument(read(file), file));

const IDS = [
  "claude",
  "codex",
  "local",
  "box",
  "a",
  "b",
  "A",
  "a.b",
  "0",
  "10",
  "2",
  "",
  "constructor",
  "toString",
  "é",
];

/** A configuration whose names are few, so that they meet and miss each other. */
function bindings({ pick, chance, many, int }) {
  const ids = [pick(IDS), pick(IDS), pick(IDS)].map((id) => id || "a");
  const id = () => pick(ids);
  return {
    hosts: many(3, () => ({ id: id(), type: "local" })),
    agents: many(4, () => ({
      id: id(),
      command: "example",
      ...(chance(0.7) ? { hostId: id() } : {}),
      ...(chance(0.3) ? { defaultModel: "missing", models: chance(0.5) ? [] : [{ id: "m" }] } : {}),
    })),
    roles: Object.fromEntries(many(4, () => [pick(["builder", "reviewer", "a.b", "3", "1", "planner"]), id()])),
    ...(chance(0.4) ? { workspace: { provider: "local", ...(int(2) ? { hostId: id() } : {}) } } : {}),
  };
}

const parsed = (value) => OrreryConfigSchema.safeParse(value);

function* references({ random }) {
  const local = { id: "local", type: "local" };
  const builder = { id: "builder", command: "example" };
  for (const value of [
    {},
    {
      hosts: [local],
      agents: [{ ...builder, hostId: "removed", defaultModel: "missing", models: [] }],
      roles: { reviewer: "removed-agent" },
    },
    { agents: [{ ...builder, defaultModel: "session-model" }] },
    { agents: [{ ...builder, defaultModel: "session-model", models: [] }] },
    {
      agents: [
        { ...builder, defaultModel: "session-model", models: [{ id: "configured-only", name: "Configured model" }] },
      ],
    },
    { hosts: [local], agents: [builder], roles: { builder: "builder" } },
    { hosts: [local, local, local], agents: [builder, builder, builder] },
    { hosts: [], agents: [builder] },
    { hosts: [], roles: { 2: "x", 1: "x", b: "x", a: "x" } },
    { hosts: [{ id: "other", type: "local" }], workspace: { provider: "local", hostId: "local" } },
  ])
    yield { input: value };
  const choose = chooser(random);
  for (let count = times(150); count > 0;) {
    const value = bindings(choose);
    if (!parsed(value).success) continue;
    count--;
    yield { input: value };
  }
  for (const input of documents) yield { input };
}

// --- capabilities

const SELECTIONS = ["enable", "disable", "available", "replace"];

/** A catalog and what a workspace and its agents choose from it. */
function catalog({ pick, chance, many }) {
  const servers = ["github", "notes", "db"];
  const skills = ["review", "write", "plan"];
  const choice = (names) =>
    Object.fromEntries(many(2, () => [pick(SELECTIONS), [...new Set(many(3, () => pick(names)))]]));
  const both = () => ({
    ...(chance(0.8) ? { mcpServers: choice(servers) } : {}),
    ...(chance(0.8) ? { skills: choice(skills) } : {}),
  });
  const known = (names, make) => Object.fromEntries(names.filter(() => chance(0.85)).map((name) => [name, make(name)]));
  return {
    capabilities: {
      mcpServers: known(servers, (name) => ({
        command: `/opt/${name}`,
        args: ["SYNTHETIC_ARG"],
        env: { A: "SYNTHETIC" },
      })),
      skills: known(skills, (name) => ({
        path: `/srv/skills/${name}`,
        ...(chance(0.3) ? { version: "2" } : {}),
        ...(chance(0.3) ? { digest: `sha256:${"ab".repeat(32)}` } : {}),
      })),
      ...(chance(0.7) ? { workspace: both() } : {}),
    },
    agents: many(3, () => 0).map((_, index) => ({
      id: pick([`agent-${index}`, String(9 - index), `a.${index}`]),
      command: "example",
      ...(chance(0.7) ? { capabilities: both() } : {}),
      ...(chance(0.4) ? { mcpServers: many(2, () => ({ name: pick([...servers, "own"]), command: "own-mcp" })) } : {}),
    })),
  };
}

function* capabilities({ random }) {
  const agent = { id: "builder", command: "example" };
  for (const value of [
    null,
    {},
    [],
    "",
    "text",
    0,
    { agents: "nope" },
    { agents: [agent, agent] },
    { agents: [{ ...agent, id: "__proto__" }, agent] },
    {
      agents: [
        { ...agent, id: "10" },
        { ...agent, id: "b" },
        { ...agent, id: "2" },
      ],
    },
    {
      capabilities: {
        mcpServers: { github: { command: "/usr/bin/github-mcp", env: { TOKEN: "SYNTHETIC_LITERAL" } } },
        workspace: { mcpServers: { enable: ["github"] } },
      },
      agents: [{ ...agent, mcpServers: [{ name: "notes", command: "notes-mcp" }] }],
    },
    {
      capabilities: { skills: { review: { path: "/srv/skills/review.md" } } },
      agents: [{ ...agent, capabilities: { skills: { disable: ["review"] } } }],
    },
    { agents: [{ ...agent, capabilities: { skills: { enable: ["missing"] } } }] },
  ])
    yield { input: value };
  yield { input: undefined };
  const choose = chooser(random);
  let refused = 0;
  for (let count = times(200); count > 0;) {
    const value = catalog(choose);
    // Most catalogs that name nothing unknown; the rest have no set to report.
    if (!parsed(value).success && refused++ % 8) continue;
    count--;
    yield { input: value };
  }
  for (const document of documents) {
    yield { input: document };
    const known = paths(document);
    for (let count = times(20); count > 0; count--) {
      const path = choose.pick(known);
      yield { input: edited(document, [choose.chance(0.4) ? [path] : [path, choose.value(9)]]) };
    }
  }
}

// --- what may be shown

/** Every path that the TypeScript classifies, read from its source: a path it gains is asked for too. */
const CLASSIFIED = [
  ...new Set(
    [...read("packages/daemon/src/config-form-visibility.ts").matchAll(/^ {2}"([^"]*)",?/gm)].map((match) => match[1]),
  ),
];

function* visibility() {
  if (CLASSIFIED.length < 100) throw new Error("the source of the classification reads otherwise now");
  const asked = new Set(CLASSIFIED);
  for (const path of CLASSIFIED)
    for (const more of [".x", "[]", "[].x", "x", "[", ".<key>", "[0]", " "]) asked.add(path + more);
  for (const path of [
    "Hosts",
    "hosts[0].id",
    "hosts.id",
    "agents[0].args",
    "agents[].env.TOKEN",
    "roles.builder",
    ".",
    "é",
  ])
    asked.add(path);
  // Many to a case: there is one word to say of each.
  const list = [...asked];
  for (let at = 0; at < list.length; at += 100) yield { input: list.slice(at, at + 100) };
}

export default {
  lower: { run: ({ text, edits: list }) => lowerConfigEdits(text, list), cases: edits },
  paths: { run: splitPath, cases: fieldPaths },
  references: { run: (value) => configReferenceErrors(OrreryConfigSchema.parse(value)), cases: references },
  capabilities: { run: effectiveCapabilities, cases: capabilities },
  visibility: { run: (list) => list.map(configFieldVisibility), cases: visibility },
};
