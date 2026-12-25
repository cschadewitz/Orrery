// Every rule that validation has for a workflow draft, against a real registry of agents, hosts, secrets and
// capabilities: the table of packages/daemon/test/workflow-draft-validation-rules.test.ts, whose rows are in the
// renderer's fixture, through the draft service; and steps of every kind that select capabilities in every way.
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import { parse, stringify } from "../../../packages/core/node_modules/yaml/dist/index.js";
import { parseWorkflow } from "@orrery/core";
import { DraftIssueSchema } from "@orrery/protocol";
import { validateDraft } from "../../../packages/daemon/src/workflow-drafts.js";
import { play, validationContext } from "./workspace.mjs";

const fixture = new URL("../../../packages/app/renderer/test/fixtures/validation-rules.json", import.meta.url);
/** `{ rule, document, issue }`: a draft with one thing wrong, and the one finding that it gives. */
const RULES = JSON.parse(readFileSync(fixture, "utf8"));

const SKILLS = { "review.md": "Review carefully.\n" };
const CONTEXT = {
  templates: ["sdlc/review"],
  workflows: ["fix-it"],
  score: true,
  registry: {
    hosts: [
      { id: "local", type: "local" },
      { id: "build-box", type: "ssh", host: "build.example" },
    ],
    secrets: {
      "github-token": { host: "local", provider: "env", name: "GITHUB_TOKEN" },
      "deploy-key": { host: "build-box", provider: "env", name: "DEPLOY_KEY" },
    },
    capabilities: {
      mcpServers: {
        github: { command: "gh-mcp", env: { GITHUB_TOKEN: { secret: "github-token" } } },
        deploy: { command: "deploy-mcp", env: { DEPLOY_KEY: { secret: "deploy-key" } } },
        forbidden: { command: "forbidden-mcp" },
      },
      skills: {
        review: { path: "review.md" },
        pinned: { path: "review.md", digest: `sha256:${"0".repeat(64)}` },
        lost: { path: "lost.md" },
      },
    },
    agents: [
      {
        id: "worker",
        command: "worker",
        roles: ["reviewer"],
        capabilities: {
          mcpServers: { available: ["github", "deploy"] },
          skills: { available: ["review", "pinned"] },
        },
      },
      // One on the other machine, with something on from the start.
      {
        id: "builder",
        command: "builder",
        host: "build-box",
        capabilities: { mcpServers: { enable: ["github"] }, skills: { available: ["lost"] } },
      },
    ],
  },
};

/** The draft with nothing wrong: what the note's row is about is allowed, and is all that it adds. */
const CLEAN = structuredClone(RULES.find(({ rule }) => rule === "a gate that approves itself").document);
delete CLEAN.nodes.ask.autoApproveWhen;
/** A step that uses a catalog server and a skill its agent may use is clean too. */
const USING = structuredClone(CLEAN);
USING.nodes.plan.capabilities = { mcpServers: { enable: ["github"] }, skills: { enable: ["review"] } };

const ID = "ai-sdlc";
const at = (expectedRevision, more) => ({ workflowId: ID, expectedRevision, ...more });
const only = ["issues", "publishBlocked"];

/** Whether the daemon finds the workflow in a file at all: one that its schema refuses is nobody's. */
const isWorkflow = (text) => {
  try {
    return parseWorkflow(text) !== undefined;
  } catch {
    return false;
  }
};

/** The draft of a file with this in it: opened, changed so that it can be published, reviewed and published. */
function drafted(document) {
  const files = { "orrery.config.yaml": "workflows: ['workflows/*.yaml']\ntemplates: []\n", ...SKILLS };
  const text = stringify(document);
  const found = isWorkflow(text);
  files[`workflows/${ID}.yaml`] = found ? text : stringify(CLEAN);
  const ops = [{ op: "setWorkflow", description: "Changed" }];
  // What no file can have, an edit still can.
  if (!found)
    for (const [id, node] of Object.entries(document.nodes))
      if (JSON.stringify(node) !== JSON.stringify(CLEAN.nodes[id]))
        ops.push({ op: "updateNode", id, set: { ...node } });
  for (const op of ops) if (op.set) delete op.set.type;
  return {
    files,
    host: { context: CONTEXT },
    steps: [
      { call: "open", params: { workflowId: ID }, only },
      { call: "apply", params: at(0, { ops }), only },
      { call: "review", params: at(1), only: ["nextVersion"] },
      { call: "publish", params: at(1, { reviewToken: "<review.reviewToken>" }), only: ["outcome", "version"] },
    ],
  };
}

const SERVERS = ["github", "deploy", "forbidden", "ghost"];
const SKILLED = ["review", "pinned", "lost", "ghost"];

/** A small workflow whose steps select this and that, in graphs of every kind. */
function selecting(random) {
  const pick = (list) => list[Math.floor(random() * list.length)];
  const some = (ids) => Array.from({ length: Math.floor(random() * 3) }, () => pick(ids));
  const selection = (ids) =>
    random() < 0.3
      ? { replace: some(ids) }
      : { ...(random() < 0.7 ? { enable: some(ids) } : {}), ...(random() < 0.3 ? { disable: some(ids) } : {}) };
  const scope = () => ({
    ...(random() < 0.7 ? { mcpServers: selection(SERVERS) } : {}),
    ...(random() < 0.5 ? { skills: selection(SKILLED) } : {}),
  });
  const scoped = (p) => (random() < p ? { capabilities: scope() } : {});
  const agent = () => pick(["worker", { id: "worker" }, { role: "reviewer" }, "builder", { id: "builder" }, "ghost"]);
  const step = () => ({ type: "agent", agent: agent(), prompt: "p", ...scoped(0.8) });
  const inner = () => ({
    graph: {
      start: "s",
      nodes: { s: { type: "start" }, step: step(), e: { type: "end" } },
      edges: [
        { from: "s", to: "step" },
        { from: "step", to: "e" },
      ],
    },
  });
  const nodes = [
    step,
    () => ({
      type: "decision",
      source: { kind: "agent", agent: agent(), prompt: "p" },
      options: ["yes"],
      ...scoped(0.3),
    }),
    () => ({ type: "loop", mode: "while", condition: "true", body: inner() }),
    () => ({ type: "parallel", branches: { a: inner(), "b.c": inner() } }),
    () => ({ type: "parallel", forEach: { items: "vars.items", body: inner() } }),
    () => ({ type: "custom:score", rubric: pick(["strict", "loose", "", null, 0]), ...scoped(0.3) }),
    () => ({ type: "gate", question: "?", ...scoped(0.3) }),
  ];
  const ids = ["one", "two"].slice(0, random() < 0.5 ? 1 : 2);
  const all = ["s", ...ids, "e"];
  return {
    id: ID,
    name: "Selecting",
    start: "s",
    ...scoped(0.4),
    nodes: {
      s: { type: "start" },
      ...Object.fromEntries(ids.map((id) => [id, pick(nodes)()])),
      e: { type: "end" },
    },
    edges: all.slice(1).map((to, index) => ({ from: all[index], to })),
  };
}

const context = (() => {
  const dir = mkdtempSync(join(tmpdir(), "orrery-draft-rules-"));
  process.on("exit", () => rmSync(dir, { recursive: true, force: true }));
  for (const [path, text] of Object.entries(SKILLS)) writeFileSync(join(dir, path), text);
  const made = validationContext(CONTEXT, dir);
  return { made, named: (text) => text.replaceAll(dir, "<dir>") };
})();
const findings = (document) => {
  const found = validateDraft(stringify(document), ID, context.made).map((issue) => DraftIssueSchema.parse(issue));
  return JSON.parse(context.named(JSON.stringify(found)));
};

// The rows are as the TypeScript's test left them, and are told of here without that test having been run.
for (const { rule, document, issue } of [
  ...RULES,
  { rule: "clean", document: CLEAN },
  { rule: "using", document: USING },
])
  if (!isDeepStrictEqual(findings(document), issue ? [issue] : []))
    throw new Error(`the fixture has another finding for "${rule}"`);

export default {
  given: { run: () => ({ context: CONTEXT, skills: SKILLS }), cases: [{ name: "given", input: null }] },
  drafts: {
    run: play,
    cases: [
      { name: "every node family, and nothing wrong", input: drafted(CLEAN) },
      { name: "a step with a server and a skill that its agent may use", input: drafted(USING) },
      ...RULES.map(({ rule, document }) => ({ name: rule, input: drafted(document) })),
    ],
  },
  selections: {
    run: findings,
    *cases({ random }) {
      for (let count = 0; count < 160; count++) yield { input: selecting(random) };
    },
  },
};
