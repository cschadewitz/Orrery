// The methods of the configuration, the templates and the workflow drafts, by each kind of caller, over a
// workspace whose saved file is put in force by `config.apply`: who may read it, write it and grant with
// it, whose a draft is, and what a credential that ends in the middle of a call still gets.
//
// `config/templates` has every refusal of the templates' service, and `config/authoring` its work over the
// engine's real generations. Here are who gets as far as the service, and what is left of its work.
import { createHash } from "node:crypto";
import { PROTOCOL_VERSION } from "@orrery/protocol";
import { Numbers } from "../config/numbers.mjs";
import { open } from "./daemon.mjs";
import { shorten } from "./reads.rec.mjs";

const TINY = `# A tiny workflow.
id: tiny
name: Tiny
version: "1"
start: start
nodes:
  start: { type: start }
  done: { type: end }
edges:
  - { from: start, to: done }
`;
const OTHER = TINY.replaceAll("tiny", "other").replaceAll("Tiny", "Other");
const CONFIG = `version: 1
hosts:
  - { id: local, type: local }
agents:
  - { id: claude, type: acp, host: local, command: claude-agent }
workflows: ['workflows/*.yaml']
templates: []
`;
const JUDGED = CONFIG.replace(
  "command: claude-agent }",
  "command: claude-agent, permissions: { default: ask, rules: [{ match: { kind: read }, judge: { criterion: Only docs. } }] } }",
);
export const FILES = {
  "orrery.config.yaml": CONFIG,
  "workflows/tiny.yaml": TINY,
  "workflows/other.yaml": OTHER,
};

const all = { workflows: "*", runs: "all" };
const may = (principal, ...permissions) => ({ principal, permissions, scope: all });
export const WRITERS = {
  writer: may("wendy", "config.read", "config.write"),
  "another writer": may("walter", "config.read", "config.write", "agents.read"),
  "writes unread": may("ulric", "config.write"),
  granter: may("gwen", "config.read", "config.write", "permissions.grant"),
  "grants alone": may("greta", "permissions.grant"),
  starter: may("stella", "config.read", "config.write", "runs.start"),
};

const digest = "0".repeat(64);
/** What an earlier answer gave: the method, and the way to it. */
const from = (method, ...path) => ({ from: [method, ...path] });
const revision = from("config.get", "config", "revision");
const generation = from("config.get", "generation", "activeGeneration");
const draft = (name, params) => [`workflowDrafts.${name}`, params];
const tiny = (expectedRevision, more) => ({ workflowId: "tiny", expectedRevision, ...more });
const rename = (name) => ({ ops: [{ op: "setWorkflow", name }] });
const RULE = {
  agentId: "claude",
  match: { kind: "read", scope: "workspace" },
  criterion: "Reading source, but never .env files.",
};
const target = { workspaceId: "workspace-1", instanceId: "another" };
const known = { target, expectedCatalogRevision: digest, expectedConfigGeneration: "g" };
const source = { key: "spec", expectedSourceRevision: digest };
const candidate = { ...known, ...source, draftSequence: 1, text: "Hello." };

const TEMPLATES = [
  ["templates.get", { "not a param": true }],
  ["templates.history", { target, key: "spec" }],
  ["templates.validate", candidate],
  ["templates.preview", { ...known, id: "spec", fixtures: { values: {}, artifacts: {} } }],
  [
    "templates.preview",
    { ...known, target: { ...target, instanceId: "instance-1" }, id: "spec", candidate, fixtures: {} },
  ],
  ["templates.variant", { ...known, ...source, pack: "claude" }],
  ["templates.create", { ...known, id: "review", name: "Review" }],
  ["templates.save", { candidate, candidateRevision: digest }],
  // No method since #1810: a workflow's file is written through its draft alone.
  ["templates.assign", { ...known, ...source, templateId: "spec", version: "1" }],
  ["templates.delete", { ...known, ...source }],
  ["templates.rename", { ...known, ...source, newId: "review", validateOnly: true }],
  ["templates.rename", { ...known, ...source, newId: "review" }],
  ["templates.publish", { ...known, expectedConfigRevision: digest }],
];
const READING = [
  ["hello", { client: "app", protocol: PROTOCOL_VERSION }],
  ["config.get", { flatSchema: false }],
  draft("get", { workflowId: "tiny" }),
  draft("listNew", {}),
];
const DRAFTS = [
  draft("create", { workflowId: "fresh", name: "Fresh" }),
  draft("create", { workflowId: "tiny", name: "Tiny" }),
  draft("listNew", {}),
  draft("open", { workflowId: "tiny" }),
  draft("open", { workflowId: "nothing" }),
  draft("apply", tiny(0, rename("Renamed"))),
  draft("apply", tiny(0, rename("Late"))),
  draft("undo", tiny(1)),
  draft("redo", tiny(2)),
  draft("get", { workflowId: "tiny" }),
  draft("review", tiny(3)),
  draft("publish", tiny(3, { reviewToken: "none of it" })),
  draft("publish", tiny(3, { reviewToken: from("workflowDrafts.review", "reviewToken") })),
  draft("get", { workflowId: "tiny" }),
  draft("open", { workflowId: "other" }),
  draft("dryRun", { workflowId: "other", expectedRevision: 7 }),
  draft("dryRun", { workflowId: "tiny", expectedRevision: 0 }),
  draft("discard", { workflowId: "other", expectedRevision: 0 }),
  draft("deleteWorkflow", { workflowId: "other", validateOnly: true }),
  draft("deleteWorkflow", { workflowId: "other", expectedSourceRevision: digest }),
  draft("renameWorkflow", { workflowId: "other", newId: "further", validateOnly: true }),
  draft("renameWorkflow", {
    workflowId: "other",
    newId: "further",
    reviewToken: from("workflowDrafts.renameWorkflow", "reviewToken"),
  }),
];
const set = (document, text, expectedRevision) => ["config.set", { document, text, expectedRevision }];
const WRITING = [
  ["config.get", { flatSchema: false }],
  // Who may not apply learns nothing of what is wrong with the params.
  ["config.apply", { secret: "canary" }],
  ["config.apply", { expectedRevision: digest, expectedGeneration: "g" }],
  ["config.apply", { expectedRevision: revision, expectedGeneration: generation, validateOnly: true }],
  set("config", `${CONFIG}storeDir: .store\n`, revision),
  set("config", CONFIG, revision),
  ["config.get", { flatSchema: false }],
  ["config.apply", { expectedRevision: revision, expectedGeneration: generation }],
  set("config", "version: none\n", revision),
  set("config", JUDGED, revision),
  set("permissions", '{ "version": 1, "agents": {} }\n', ""),
  ["permissions.saveJudgedRule", RULE],
  ["permissions.saveJudgedRule", { ...RULE, durationMs: 60_000 }],
  ["permissions.saveJudgedRule", { ...RULE, agentId: "nobody" }],
  ["config.get", { flatSchema: false }],
];

/** The daemon's own workspace, and its catalog as `templates.get` last gave it. */
const here = {
  target: { ...target, instanceId: "instance-1" },
  expectedCatalogRevision: from("templates.get", "catalogRevision"),
  expectedConfigGeneration: from("templates.get", "generation"),
};
const made = {
  ...here,
  key: from("templates.create", "key"),
  expectedSourceRevision: createHash("sha256").digest("hex"),
  draftSequence: 1,
  text: "---\nid: fresh\nname: Fresh\n---\nCheck {{ workItem.title }}. 👋\n",
};
const kept = {
  ...here,
  key: made.key,
  expectedSourceRevision: createHash("sha256").update(made.text).digest("hex"),
};
const saveFresh = [
  "templates.save",
  { candidate: made, candidateRevision: from("templates.validate", "candidateRevision") },
];
const publish = { ...here, expectedConfigRevision: from("templates.get", "configRevision") };
/** A workspace that has a template already, whose digests are numbered. */
const desk = { files: { "templates/desk.md": "---\nid: desk\nname: Desk\n---\nTidy.\n" }, numbered: true };
const withTemplates = [
  ["config.get", { flatSchema: false }],
  set("config", CONFIG.replace("templates: []", "templates: ['templates/*.md']"), revision),
  ["config.get", { flatSchema: false }],
  ["config.apply", { expectedRevision: revision, expectedGeneration: generation }],
  ["templates.get", {}],
];
const AUTHORING = [
  ...withTemplates,
  ["templates.create", { ...here, id: "../escape", name: "Escape" }],
  ["templates.create", { ...here, id: "fresh", name: "Fresh" }],
  ["templates.validate", made],
  ["templates.preview", { ...here, candidate: made, id: "fresh", fixtures: { values: {}, artifacts: {} } }],
  saveFresh,
  ["templates.get", {}],
  ["templates.history", { target: here.target, key: made.key }],
  ["templates.variant", { ...kept, pack: "strict" }],
  ["templates.rename", { ...kept, newId: "renamed", validateOnly: true }],
  ["templates.rename", { ...kept, newId: "renamed", reviewToken: from("templates.rename", "reviewToken") }],
  ["templates.get", {}],
  ["templates.publish", { ...publish, validateOnly: true }],
  ["templates.publish", publish],
  ["templates.publish", publish],
];

const by = (as, ...calls) => calls.map((call) => ({ call, as }));
const ended = (name, letter, count) => [
  { issue: "writer" },
  {
    during: Array.from({ length: count }, (_, index) => ({
      at: ["generations", letter],
      ...(index === count - 1 ? { end: "writer" } : {}),
    })),
  },
];
/** A call by a credential that ends when the generation is asked of by that letter for the nth time. */
const endedAt = (letter, count, ...call) => [...ended("writer", letter, count), { call, as: "writer", loose: true }];
/** The same call by one that ends at the first time, the second, … */
const endedDuring = (name, params, letters = { s: 4 }) =>
  Object.entries(letters).flatMap(([letter, times]) =>
    Array.from({ length: times }, (_, index) => endedAt(letter, index + 1, name, params)).flat(),
  );

const CALLERS = [
  "owner",
  "operator",
  "viewer",
  "scoped",
  "alice",
  "config-only",
  "agents-only",
  ...Object.keys(WRITERS),
];
const SCRIPTS = {
  ...Object.fromEntries(
    CALLERS.map((caller) => [
      `everything as ${caller}`,
      { caller, steps: [...READING, ...TEMPLATES, ...DRAFTS, ...WRITING].map((call) => ({ call })) },
    ]),
  ),
  ...Object.fromEntries(
    ["owner", "writer", "viewer"].map((caller) => [
      `read only, as ${caller}`,
      {
        caller,
        readOnly: true,
        steps: [
          ...READING,
          ...TEMPLATES,
          draft("open", { workflowId: "tiny" }),
          draft("dryRun", { workflowId: "tiny", expectedRevision: 0 }),
          ["config.set", {}],
          ["config.apply", {}],
          ["permissions.saveJudgedRule", RULE],
        ].map((call) => ({ call })),
      },
    ]),
  ),
  "everything without authentication": {
    caller: "owner",
    loopback: true,
    steps: [...READING, ...TEMPLATES, ...DRAFTS, ...WRITING].map((call) => ({ call })),
  },
  ...Object.fromEntries(
    ["owner", "writer", "writes unread", "config-only", "viewer"].map((caller) => [
      `a template from its first word to its publication, as ${caller}`,
      { caller, ...desk, steps: AUTHORING.map((call) => ({ call })) },
    ]),
  ),
  "a credential ends in the middle of a change of a template": {
    caller: "another writer",
    ...desk,
    steps: [
      ...withTemplates.map((call) => ({ call })),
      ...endedDuring("templates.create", { ...here, id: "fresh", name: "Fresh" }),
      { call: ["templates.create", { ...here, id: "fresh", name: "Fresh" }] },
      { call: ["templates.validate", made] },
      ...endedDuring(...saveFresh, { s: 3 }),
      // What such a publish did is in the catalog that is read after it.
      ...["s1", "s2", "s3", "a1", "p1", "s4", "s5"].flatMap(([letter, count]) => [
        { call: ["templates.get", {}] },
        ...endedAt(letter, Number(count), "templates.publish", publish),
      ]),
      { call: ["templates.get", {}] },
    ],
  },
  "one draft and two writers": {
    caller: "writer",
    steps: [
      { issue: "another writer" },
      { issue: "config-only" },
      ...by(undefined, draft("open", { workflowId: "tiny" }), draft("apply", tiny(0, rename("Mine")))),
      ...by(undefined, draft("create", { workflowId: "fresh", name: "Fresh" })),
      ...["another writer", "config-only", "nobody"].flatMap((as) =>
        by(
          as,
          draft("get", { workflowId: "tiny" }),
          draft("get", { workflowId: "fresh" }),
          draft("listNew", {}),
          draft("open", { workflowId: "tiny" }),
          draft("apply", tiny(1, rename("Not mine"))),
          draft("undo", tiny(1)),
          draft("review", tiny(1)),
          draft("discard", tiny(1)),
          draft("create", { workflowId: "fresh", name: "Another" }),
        ),
      ),
      ...by(undefined, draft("get", { workflowId: "tiny" }), draft("discard", tiny(1))),
      ...by("another writer", draft("open", { workflowId: "tiny" }), draft("get", { workflowId: "tiny" })),
      ...by(undefined, draft("get", { workflowId: "tiny" }), draft("open", { workflowId: "tiny" })),
    ],
  },
  "a credential ends in the middle of a call": {
    caller: "another writer",
    steps: [
      { call: ["config.get", { flatSchema: false }] },
      ...endedDuring("config.get", { flatSchema: false }, { e: 2, s: 1 }),
      ...endedDuring(
        "config.apply",
        { expectedRevision: revision, expectedGeneration: generation },
        { a: 1, p: 1, s: 1 },
      ),
      ...endedDuring(...draft("get", { workflowId: "tiny" })),
      ...endedDuring(...draft("listNew", {})),
      ...endedDuring(...draft("open", { workflowId: "tiny" })),
      ...endedDuring(...draft("create", { workflowId: "fresh", name: "Fresh" })),
      ...endedDuring(...draft("deleteWorkflow", { workflowId: "other", validateOnly: true })),
      ...endedDuring(...draft("renameWorkflow", { workflowId: "other", newId: "further", validateOnly: true })),
      { call: draft("listNew", {}) },
      { call: draft("get", { workflowId: "tiny" }) },
    ],
  },
  "a credential ends in the middle of a change of its draft": {
    caller: "another writer",
    steps: [
      { issue: "writer" },
      ...by("writer", draft("open", { workflowId: "tiny" }), draft("apply", tiny(0, rename("Renamed")))),
      ...by("writer", draft("review", tiny(1))),
      ...endedDuring(...draft("apply", tiny(1, rename("Again")))),
      ...endedDuring(...draft("undo", tiny(1))),
      ...endedDuring(...draft("review", tiny(1))),
      ...endedDuring(...draft("publish", tiny(1, { reviewToken: from("workflowDrafts.review", "reviewToken") })), {
        s: 6,
        a: 1,
        p: 1,
      }),
      ...endedDuring(...draft("discard", tiny(1))),
      { issue: "writer" },
      ...by("writer", draft("get", { workflowId: "tiny" })),
    ],
  },
};

async function play({ caller, readOnly, loopback, files, numbered, steps }) {
  const daemon = await open(caller, {
    control: !readOnly,
    workspace: { ...FILES, ...files },
    callers: WRITERS,
    ...(loopback ? { auth: () => ({ mode: "loopback-unauthenticated" }) } : {}),
  });
  let waiting = [];
  const last = {};
  const resolved = (value) => {
    if (Array.isArray(value)) return value.map(resolved);
    if (!value || typeof value !== "object") return value;
    if (Array.isArray(value.from)) {
      const [method, ...path] = value.from;
      // What was never told is asked for in words that fit.
      return path.reduce((found, key) => found?.[key], last[method]) ?? digest;
    }
    return Object.fromEntries(Object.entries(value).map(([key, entry]) => [key, resolved(entry)]));
  };
  try {
    const told = [];
    for (const { call, as, loose, during, issue, ...what } of steps) {
      if (during) waiting = daemon.arrange([...during]);
      else if (issue) await daemon.issue(issue);
      else if (call) {
        const [method, params] = call;
        const answer = await daemon.call(method, resolved(params), as);
        if (answer.result) last[method] = answer.result;
        const step = shorten(method, answer);
        if (waiting.length) {
          if (!loose) throw new Error(`never came to ${JSON.stringify(waiting)}`);
          step.never = waiting.length;
          waiting = daemon.arrange([]);
        }
        told.push(step);
      } else daemon.happen(what);
    }
    const left = JSON.parse(JSON.stringify({ told, files: daemon.files() }));
    if (!numbered) return left;
    const numbers = new Numbers();
    numbers.add(left);
    return JSON.parse(numbers.named(JSON.stringify(left)));
  } finally {
    await daemon.close();
  }
}

export default {
  given: { run: () => ({ files: FILES, callers: WRITERS }), cases: [{ name: "given", input: null }] },
  scripts: { run: play, cases: Object.entries(SCRIPTS).map(([name, input]) => ({ name, input })) },
};
