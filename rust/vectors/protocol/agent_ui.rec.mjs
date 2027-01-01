// Agent-designed views (#1965): the catalog body, the text rules, and what the validator says about the
// shared fixtures (packages/protocol/fixtures/agent-ui-v1), about hostile inputs, and about valid specs
// with a few things in them changed.
import { readFileSync } from "node:fs";
import {
  UI_DATA_SOURCES,
  uiCatalog,
  uiInertText,
  uiNodes,
  uiSpecSources,
  uiTextProblem,
  validateUiSpec,
} from "@orrery/protocol";
import {
  HOSTILE_TEXTS,
  bannedKeyInputs,
  exoticInputs,
  extremeNumberInputs,
  hostileTextInputs,
  injectedProposals,
  prototypeKeyInputs,
} from "../../../packages/testing/src/agent-ui/index.js";

const ROOT = new URL("../../../packages/protocol/fixtures/agent-ui-v1/", import.meta.url);
const read = (file) => JSON.parse(readFileSync(new URL(file, ROOT), "utf8"));
const manifest = read("manifest.json");
const LIMITS = { specBytes: 65536, nodes: 200 };

const said = (result) => (result.ok ? { warnings: result.warnings } : { issues: result.issues });

/** `spec` with each edit made: `[path, value]` sets a value, `[path]` removes one. */
function edited(spec, edits) {
  for (const [path, ...value] of edits) {
    const last = path.at(-1);
    const parent = path.slice(0, -1).reduce((node, key) => node[key], spec);
    if (value.length) parent[last] = value[0];
    else if (Array.isArray(parent)) parent.splice(last, 1);
    else delete parent[last];
  }
  return spec;
}

const JUNK = [
  null,
  true,
  0,
  -1,
  1.5,
  5,
  101,
  1e300,
  9007199254740992,
  "",
  " a",
  "Run",
  "ALL CAPS HERE",
  "Three Big Words",
  "a\u0301b",
  "\u200b",
  "🚀 go",
  "$count",
  "status",
  "machine",
  "runs.list",
  "plan.schedule",
  "workflow.edges",
  "inputs.list",
  "future.rows",
  "sparkline",
  "table",
  "timeline",
  "x".repeat(81),
  "é".repeat(700),
  [],
  [null, 3],
  ["failed", "failed"],
  {},
  { field: "count" },
  { data: "active", field: "$count" },
  { length: 0 },
  { length: "many" },
  { id: "n", kind: "note", text: "Hi." },
  { id: "g", kind: "grid", columns: 2, children: [{ id: "h", kind: "note", text: "one\ntwo" }] },
];
const KEYS = [
  "id",
  "kind",
  "children",
  "data",
  "limit",
  "params",
  "as",
  "style",
  "on Click",
  "constructor",
  "of",
  "noun",
  "steps",
];

function places(value) {
  const found = [];
  const walk = (node, path) => {
    if (node === null || typeof node !== "object") return;
    for (const key of Array.isArray(node) ? node.keys() : Object.keys(node)) {
      found.push([...path, key]);
      walk(node[key], [...path, key]);
    }
  };
  walk(value, []);
  return found;
}

function edit(spec, random) {
  const pick = (of) => of[Math.floor(random() * of.length)];
  const path = pick(places(spec));
  const roll = random();
  if (roll < 0.25) return [path];
  if (roll < 0.35 && typeof path.at(-1) === "string") return [[...path.slice(0, -1), pick(KEYS)], pick(JUNK)];
  // Values of the spec itself in another place: a field, a binding or a node where another belongs.
  if (roll < 0.6) return [path, pick(places(spec)).reduce((node, key) => node[key], spec)];
  return [path, pick(JUNK)];
}

const fixtures = ["valid", "invalid", "limits", "newer", "hostile"].flatMap((group) =>
  manifest[group].map(({ file }) => file),
);
const valid = manifest.valid.map(({ file }) => file);
/** What JSON can carry of the builders' inputs; the rest are values a caller in JavaScript makes. */
const inputs = () =>
  [
    ...exoticInputs(LIMITS),
    ...extremeNumberInputs(),
    ...bannedKeyInputs().filter((_, index) => index % 9 === 0),
    ...prototypeKeyInputs().filter((_, index) => index % 3 === 0),
    ...hostileTextInputs().filter((_, index) => index % 4 === 0),
    ...injectedProposals().map(({ label, spec }) => ({ label, input: spec })),
  ].flatMap(({ label, input }) => {
    let text;
    try {
      text = JSON.stringify(input);
    } catch {
      return [];
    }
    return text === undefined || text.length > 20_000 ? [] : [{ label, input: JSON.parse(text) }];
  });

const RANGES = [
  [0x20, 0x7e],
  [0, 0x20],
  [0xa0, 0x36f],
  [0x600, 0x6ff],
  [0x1100, 0x11ff],
  [0x2000, 0x206f],
  [0x2600, 0x27bf],
  [0xd800, 0xdfff],
  [0xe000, 0xe010],
  [0xfe00, 0xfe0f],
  [0xfeff, 0xffff],
  [0x1f300, 0x1f6ff],
  [0xe0000, 0xe01ef],
];

export default {
  catalog: { run: () => uiCatalog(), cases: [{ input: null }] },
  /** The fields the wire body leaves out, which the daemon's resolvers read. */
  fields: {
    run: (id) =>
      Object.entries(UI_DATA_SOURCES[id].shapes).map(([shape, { fields, subject, keyPaths }]) => ({
        shape,
        fields: Object.entries(fields).map(([name, { from, nameFrom, derive }]) => [
          name,
          from ?? null,
          nameFrom ?? null,
          derive ?? null,
        ]),
        subject: subject ? [subject.idKind, subject.from, subject.workflowFrom ?? null] : null,
        keyPaths: keyPaths ?? null,
      })),
    cases: Object.keys(UI_DATA_SOURCES).map((input) => ({ input })),
  },
  text: {
    run: (text) => [
      uiTextProblem(text) ?? null,
      uiTextProblem(text, { multiline: true }) ?? null,
      uiInertText(text),
      uiInertText(text, 12),
    ],
    *cases({ random }) {
      for (const [name, input] of Object.entries(HOSTILE_TEXTS)) yield { name, input };
      for (const input of ["", " ", "two\nlines", "l\n".repeat(8), "x".repeat(300), "😀".repeat(101), "e\u0301"])
        yield { input };
      for (let i = 0; i < 300; i++) {
        let input = "";
        for (let chars = Math.floor(random() * 24); chars > 0; chars--) {
          const [from, to] = random() < 0.6 ? RANGES[0] : RANGES[Math.floor(random() * RANGES.length)];
          const point = from + Math.floor(random() * (to - from + 1));
          input += point >= 0xd800 && point <= 0xdfff ? String.fromCharCode(point) : String.fromCodePoint(point);
        }
        yield { input };
      }
    },
  },
  /** Each fixture, read by a writer and by a reader that keeps placeholders, with the spec as read. */
  fixtures: {
    run: ({ file, newerMinor }) => {
      const result = validateUiSpec(read(file), { newerMinor });
      if (!result.ok) return said(result);
      return {
        ...said(result),
        spec: result.spec,
        nodes: [...uiNodes(result.spec)].map(({ node, path, depth }) => `${node.id} ${path} ${depth}`),
        sources: uiSpecSources(result.spec),
      };
    },
    cases: fixtures.flatMap((file) =>
      ["refuse", "placeholder"].map((newerMinor) => ({ name: `${file}, ${newerMinor}`, input: { file, newerMinor } })),
    ),
  },
  inputs: {
    run: (input) => ({
      writer: said(validateUiSpec(input)),
      reader: said(validateUiSpec(input, { newerMinor: "placeholder" })),
    }),
    *cases() {
      for (const { label, input } of inputs()) yield { name: label, input };
    },
  },
  edits: {
    run: ({ file, edits, newerMinor }) => said(validateUiSpec(edited(read(file), edits), { newerMinor })),
    *cases({ random }) {
      for (let i = 0; i < 900; i++) {
        const file = valid[i % valid.length];
        const spec = read(file);
        const edits = [];
        for (let times = random() < 0.7 ? 1 : 3; times > 0; times--) {
          const next = JSON.parse(JSON.stringify(edit(spec, random)));
          edited(spec, [structuredClone(next)]);
          edits.push(next);
        }
        if (random() < 0.2 && typeof spec.spec?.major === "number") edits.push([["spec", "minor"], 2]);
        yield { input: { file, edits, newerMinor: random() < 0.5 ? "refuse" : "placeholder" } };
      }
    },
  },
  /** Asked while the test runs, with specs the test changes. */
  live: {
    run: (input) => ({
      writer: said(validateUiSpec(input)),
      reader: said(validateUiSpec(input, { newerMinor: "placeholder" })),
    }),
  },
};
