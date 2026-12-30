/**
 * Approved one-off workflows (#2444) in a store that the TypeScript program left: a daemon shows them, goes on
 * with one from its gate, tries a failed one again, and starts none of them in any other way.
 */
import { execFileSync } from "node:child_process";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";
import { homeEnv } from "../workspace.mjs";
import { stage } from "./runs-nodes.mjs";
import { credentialsOf, HELLO } from "./wire-auth.mjs";

export const about = "one-off workflows in a store: shown, gone on with, tried again, and started no other way";
export const env = everyFeature;

const line = (steps) => {
  const ids = ["start", ...Object.keys(steps), "end"];
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...steps, end: { type: "end" } },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
};
const inputSchema = { fields: { area: { type: "string", required: true } } };
const work = {
  type: "agent",
  agent: { role: "builder" },
  prompt: "Tidy {{ vars.area }}",
  produces: [{ kind: "note", path: ".orrery/one-off/note.md" }],
};
const falls = {
  ...work,
  produces: [{ kind: "late", path: ".orrery/one-off/late.md" }],
  completion: { maxFollowUps: 0 },
};
const PLAYBOOK = {
  kinds: {
    note: [{ data: { title: "Tidy" }, body: "Occurrence {n}." }],
    // It fails once, then it is written.
    late: [{ skip: true }, { data: { title: "Late" }, body: "Occurrence {n}." }],
  },
};
const steps = {
  both: {
    type: "parallel",
    concurrency: 1,
    branches: { a: { graph: line({ work }) }, b: { workflow: "one-off-child" } },
  },
  ask: { type: "gate", question: "Go on?", options: ["yes", "no"] },
  after: work,
};
const inputs = { area: "app" };
const TASKS = {
  gated: { graph: { ...line(steps), inputSchema }, inputs, until: "paused" },
  quick: { graph: { ...line({ x: { type: "set", vars: { y: 1 } } }), inputSchema }, inputs, until: "completed" },
  failing: { graph: { ...line({ x: { type: "set", vars: { y: 1 } }, falls }), inputSchema }, inputs, until: "failed" },
};
const named = (id, step) => ({ id, name: id, version: "1", ...line({ x: step }) });
/** A person's own workflow, by an id like those of one-off workflows. */
const LOOKALIKE = `orrery-one-off-${"0".repeat(32)}`;
const PROGRAM = fileURLToPath(new URL("../one-off-runs.mjs", import.meta.url));

export function prepare(workspace, home) {
  const workflows = [
    named("one-off-inner", { type: "set", vars: { inner: 1 } }),
    named("one-off-child", { type: "subworkflow", workflow: "one-off-inner" }),
    named(LOOKALIKE, { type: "set", vars: { mine: 1 } }),
  ];
  stage(workspace, { workflows, playbook: PLAYBOOK });
  writeFileSync(join(home, "one-off-tasks.json"), JSON.stringify(TASKS));
}

/** Start `TASKS` in the workspace with the TypeScript program. Resolves with the run and the workflow of each. */
function startAll({ workspace, home }) {
  const said = execFileSync(process.execPath, [PROGRAM, workspace, join(home, "one-off-tasks.json")], {
    env: { PATH: process.env.PATH, LANG: "C.UTF-8", ...homeEnv(home), ...everyFeature },
    stdio: ["ignore", "pipe", "inherit"],
    encoding: "utf8",
  });
  return JSON.parse(said.trim().split("\n").at(-1)).runs;
}

export async function session(session) {
  const runs = startAll(session);
  const daemon = await session.start();
  try {
    await ask(daemon, runs);
  } finally {
    await daemon.stop();
  }
}

async function ask(daemon, runs) {
  const { call, until, record } = daemon;
  record("the runs", runs);
  await call("hello", HELLO);
  const story = async (runId, more) => {
    await call("runs.get", { runId, operations: true }, more);
    await call("runs.events", { runId, limit: 500 }, more);
    await call("artifacts.list", { runId }, more);
  };
  const ends = (runId) =>
    until("runs.get", { runId }, ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status));

  await call("runs.list", {});
  await call("workflows.list", {});
  for (const { runId, workflowId } of Object.values(runs)) {
    await story(runId);
    await call("runs.list", { workflowId });
    await call("workflows.get", { id: workflowId });
    await call("workflows.get", { id: workflowId, version: "1" });
    await call("workflows.validateInputs", { workflowId, vars: inputs });
  }

  // Started no other way: neither by its id, nor by saying that it is one, nor from a request.
  const { workflowId } = runs.quick;
  const at = { workflowId, workflowVersion: "1", vars: inputs };
  const oneOff = { task: "The one-off task quick", graphRevision: "sha256:0" };
  const origin = {
    workspaceId: "00000000-0000-4000-8000-000000000009",
    runId: `run_${"0".repeat(8)}-0000-4000-8000-${"0".repeat(12)}`,
  };
  await call("runs.start", at);
  await call("runs.start", { workflowId, vars: inputs });
  await call("runs.start", { ...at, oneOff });
  await call("runs.start", { ...at, turnLimit: { max: 3 } });
  await call("runs.admit", { ...at, idempotencyKey: "a" });
  await call("runs.admit", { ...at, origin, idempotencyKey: "b" });
  await call("runs.admit", { ...at, oneOff, idempotencyKey: "c" });
  await call("requests.submit", { title: "One-off", body: "By a request.", workflowId, vars: inputs });
  await call("runs.dryRun", at);

  // A person's workflow by such an id is theirs, the registered version at least.
  for (const [idempotencyKey, more] of Object.entries({
    mine: {},
    first: { workflowVersion: "1" },
    second: { workflowVersion: "2" },
  })) {
    const { result } = await call("runs.admit", { workflowId: LOOKALIKE, ...more, idempotencyKey });
    if (!result?.runId) continue;
    await ends(result.runId);
    await story(result.runId);
  }

  // Someone who is limited to named workflows sees none of it, nor what it ran.
  const { issue } = credentialsOf(daemon, everyFeature);
  const { token } = await issue("limited", {
    permissions: ["runs.read", "runs.start", "workflows.read"],
    scope: { workflows: ["one-off-child", "one-off-inner"], runs: "all" },
  });
  const as = { as: token };
  await call("runs.list", {}, as);
  await call("search", { query: "one-off" }, as);
  for (const one of Object.values(runs)) {
    await story(one.runId, as);
    await call("workflows.get", { id: one.workflowId, version: "1" }, as);
    await call("runs.start", { workflowId: one.workflowId, workflowVersion: "1" }, as);
    await call("runs.admit", { workflowId: one.workflowId, workflowVersion: "1", idempotencyKey: "x" }, as);
  }

  // The answer to its gate lets the first one go on to its end.
  const gated = runs.gated.runId;
  const { result: open } = await call("inputs.list", { runId: gated });
  await call("inputs.answer", { requestId: open.inputs[0].id, optionId: "yes" });
  await ends(gated);
  await story(gated);

  // The failed one is tried again, as itself.
  const failed = runs.failing.runId;
  const { result: state } = await call("runs.get", { runId: failed });
  await call("runs.recovery", { runId: failed });
  await call("runs.recover", { runId: failed, idempotencyKey: "too-early" });
  const step = Object.values(state.steps).find(({ nodeId }) => nodeId === "falls");
  await call("runs.reviewEffect", { runId: failed, stepRunId: step.id, decision: "run-again" });
  const again = await call("runs.recover", { runId: failed, idempotencyKey: "again" });
  if (again.result?.runId) {
    await ends(again.result.runId);
    await story(again.result.runId);
  }
  const { result: all } = await call("runs.list", {});

  // Saved as a workflow (#2446), by someone who may write drafts and read the run.
  const saved = (workflowId, runId) => ({ workflowId, name: `Saved: ${workflowId}`, from: { kind: "run", runId } });
  await call("workflowDrafts.listNew", {});
  await call("workflowDrafts.create", saved("saved", gated), as);
  const { token: blind } = await issue("blind", {
    permissions: ["config.read", "config.write"],
    scope: { workflows: "*", runs: "all" },
  });
  await call("workflowDrafts.create", saved("saved", gated), { as: blind });
  await call("workflowDrafts.create", saved("saved", origin.runId));
  for (const run of all.runs.filter(({ workflowId }) => workflowId.startsWith("one-off-") || workflowId === LOOKALIKE))
    await call("workflowDrafts.create", saved("saved", run.id));
  await call("workflowDrafts.create", saved("one-off-child", gated));
  for (const [name, { runId }] of Object.entries(runs)) {
    const workflowId = `saved-${name}`;
    await call("workflowDrafts.create", saved(workflowId, runId));
    await call("workflowDrafts.create", saved(workflowId, runId));
    const { result: review } = await call("workflowDrafts.review", { workflowId, expectedRevision: 0 });
    const reviewToken = review?.reviewToken ?? "none";
    await call("workflowDrafts.publish", { workflowId, expectedRevision: 0, reviewToken });
    await call("workflows.get", { id: workflowId });
  }
  await call("workflowDrafts.listNew", {});
  const { result: started } = await call("runs.admit", {
    workflowId: "saved-quick",
    vars: inputs,
    idempotencyKey: "s",
  });
  if (started?.runId) {
    await ends(started.runId);
    await story(started.runId);
  }
  await call("runs.list", {});
}
