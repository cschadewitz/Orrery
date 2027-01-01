/** Every node that needs no agent, each way a run can end, and what `runs.start` takes and refuses. */
import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { join } from "node:path";
import { letGo, rests } from "../stores.mjs";

const yaml = createRequire(new URL("../../../../packages/cli/package.json", import.meta.url))("yaml");

export const about = "steps without an agent, conditions, outcomes, retries, and starting a run";

/**
 * What the demo workspace's agent does from its next start on. It begins without a greeting: that text would be noted
 * only once the agent does something else, and then nothing keeps the order of what it does and what it asks.
 */
export const play = (workspace, playbook) =>
  writeFileSync(join(workspace, "demo-playbook.yaml"), yaml.stringify({ greeting: "", ...playbook }));

/** Change the configuration that the next daemon starts with. */
export function configure(workspace, edit) {
  const path = join(workspace, "orrery.config.yaml");
  const config = yaml.parse(readFileSync(path, "utf8"));
  edit(config);
  writeFileSync(path, yaml.stringify(config));
}

/** Write a workflow's file, which its place in the configuration names. */
export function publish(workspace, workflow) {
  const file = join(workspace, `${workflow.id}.yaml`);
  writeFileSync(file, `${JSON.stringify(workflow, undefined, 2)}\n`);
  return file;
}

/**
 * Give the demo workspace these workflows and, unless it keeps the demo's, this playbook for its agent.
 * Gates wait for a person, and `edit` may change the rest of the configuration.
 */
export function stage(workspace, { workflows, playbook, edit }) {
  if (playbook) play(workspace, playbook);
  configure(workspace, (config) => {
    config.humanInput = { mode: "pause" };
    for (const workflow of [...workflows].reverse()) config.workflows.unshift(publish(workspace, workflow));
    edit?.(config);
  });
}

/**
 * One more agent like the demo's, for a step that names it. It keeps no count of its turns, so each takes the first
 * entry of the playbook, and it neither waits for other agents nor leaves a lock when it is killed at work.
 */
export function hire(config, id, more) {
  const [scripted] = config.agents;
  const args = [...scripted.args];
  args.splice(args.indexOf("--state"), 2);
  config.agents.push({ ...scripted, id, name: id, roles: [], args, ...more });
}

/** Nodes that follow each other as listed, up to each end. `edges` are more ways between them, tried first. */
export function graph(steps, edges = []) {
  const nodes = { start: { type: "start" }, ...steps };
  const names = Object.keys(nodes);
  const next = names.slice(1).map((to, i) => ({ from: names[i], to }));
  return { start: "start", nodes, edges: [...edges, ...next.filter(({ from }) => nodes[from].type !== "end")] };
}

export const line = (id, steps, { edges, ...more } = {}) => ({
  id,
  name: `The ${id} workflow`,
  version: "1",
  ...more,
  ...graph(steps, edges),
});

/** A workflow that runs the one of `cases` that `vars.case` names, then the steps of `after`. */
export function choose(id, cases, after, more) {
  const names = Object.keys(cases);
  const { nodes, edges } = graph(after);
  const [{ to: first }, ...rest] = edges;
  return {
    id,
    name: `The ${id} workflow`,
    version: "1",
    ...more,
    start: "start",
    nodes: {
      start: nodes.start,
      which: { type: "decision", source: { kind: "expression", expr: "vars.case" }, options: names },
      ...cases,
      ...nodes,
    },
    edges: [
      { from: "start", to: "which" },
      ...names.map((name) => ({ from: "which", to: name, when: `choice == '${name}'` })),
      ...names.map((from) => ({ from, to: first })),
      ...rest,
    ],
  };
}

export const hello = ({ call }) => call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });

/**
 * Wait until the events of a run are as `done` wants them. Only a run whose events never are is recorded here: an
 * answer given while events are being added may count one more than it shows.
 */
export async function seen({ call, record }, runId, done, timeoutMs = 180_000) {
  const end = Date.now() + timeoutMs;
  for (;;) {
    const answer = await call("runs.events", { runId, protocol: { major: 2, minor: 160 } }, { quiet: true });
    if (answer.result && done(answer.result.events)) return;
    if (Date.now() > end) return record("a run that did not get so far", answer);
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

/** Wait until nothing drives a run any more: it ended, or it waits for a person. */
export async function rest(daemon, runId, timeoutMs) {
  await seen(daemon, runId, rests, timeoutMs);
  const held = await letGo(daemon.workspace, runId);
  if (held.length > 0) daemon.record("a run that rests and is held", held);
}

/**
 * Ask for something new to run. Every few seconds the daemon itself holds the list of admissions, for longer than it
 * lets a call wait when the computer is busy. Such a call is told so, and asked again here, as any client would.
 */
export async function launch({ call, record }, method, params) {
  for (let tries = 1; ; tries++) {
    const answer = await call(method, params, { quiet: true });
    if (answer.error?.code !== "STORE_LOCK_TIMEOUT" || tries === 20) {
      record(`${method} ${JSON.stringify(params)}`, answer);
      return answer;
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

/** Start a run whose agents may take longer than one call may wait, and wait until it rests. */
export async function begin(daemon, workflowId, vars = {}, more = {}) {
  const { result } = await launch(daemon, "runs.admit", { workflowId, vars, ...more });
  if (result?.runId) await rest(daemon, result.runId);
  return result?.runId;
}

/** What a client can read of a run that stopped. */
export async function story({ call }, runId, { artifacts = false } = {}) {
  await call("runs.get", { runId });
  await call("runs.events", { runId, protocol: { major: 2, minor: 160 } });
  if (artifacts) await call("artifacts.list", { runId });
}

/** One way for each case, told apart by `vars.case`; the last one is for a case nobody named. */
const CASES = {
  values: {
    type: "set",
    vars: {
      literal: " = is not first here",
      list: [1, "two", null, { three: 3 }],
      sum: "=vars.n + 0.5",
      words: "=pluck(vars.words, 'text')",
      joined: "=join(pluck(vars.words, 'text'), ', ')",
      count: "=len(vars.words)",
      chosen: "=vars.n > 2 ? 'big' : 'small'",
      has: "=exists(vars.nothing)",
      late: "=default(vars.nothing, 'none')",
      run: "=run.workflowId",
    },
  },
  lost: { type: "set", vars: { value: "=vars.nothing.at.all" } },
  nowhere: { type: "set", vars: { value: 1 } },
};

const WAYS = {
  id: "ways",
  name: "Ways",
  version: "1",
  vars: { n: 2, words: [{ text: "a" }, { text: "b" }], case: "values" },
  start: "start",
  nodes: {
    start: { type: "start", name: "Begin", description: "Nothing happens here." },
    which: {
      type: "decision",
      source: { kind: "expression", expr: "vars.case" },
      options: ["values", "lost", "nowhere", "maybe", "failure", "cancelled", "retried", "auto"],
      defaultOption: "values",
    },
    values: CASES.values,
    lost: CASES.lost,
    nowhere: CASES.nowhere,
    // A boolean is a choice by its word.
    maybe: {
      type: "decision",
      source: { kind: "expression", expr: "vars.n >= 2" },
      options: [
        { id: "true", label: "Yes" },
        { id: "false", label: "No" },
      ],
    },
    // Nothing it can choose, and no default: it is tried again as often as it may be.
    retried: {
      type: "decision",
      source: { kind: "expression", expr: "vars.n" },
      options: ["one", "two"],
      maxAttempts: 3,
    },
    auto: {
      type: "gate",
      question: "Never asked, {{ vars.n }}.",
      options: ["first", "second"],
      autoApproveWhen: "vars.n > 1",
    },
    named: {
      type: "gate",
      question: "Never asked either.",
      options: ["first", "second"],
      autoApproveWhen: "choice == 'first'",
      autoOption: "second",
    },
    // The first edge that holds is taken, and one without a condition only when no other holds.
    after: { type: "set", vars: { seen: "=steps.named.result.choice", last: "=choice" } },
    done: { type: "end", outcome: "success", message: "All of it." },
    quiet: { type: "end" },
    failure: { type: "end", outcome: "failure", message: "It said {{ no }}." },
    cancelled: { type: "end", outcome: "cancelled" },
  },
  edges: [
    { from: "start", to: "which" },
    { from: "which", to: "lost", when: "choice == 'lost'" },
    { from: "which", to: "nowhere", when: "choice == 'nowhere'" },
    { from: "which", to: "maybe", when: "choice == 'maybe'" },
    { from: "which", to: "failure", when: "choice == 'failure'", label: "It fails" },
    { from: "which", to: "cancelled", when: "choice == 'cancelled'" },
    { from: "which", to: "retried", when: "choice == 'retried'" },
    { from: "which", to: "auto", when: "choice == 'auto'" },
    { from: "which", to: "values" },
    { from: "values", to: "done" },
    { from: "lost", to: "done" },
    { from: "nowhere", to: "done", when: "vars.value > 1" },
    { from: "maybe", to: "quiet", when: "choice == 'true'" },
    { from: "maybe", to: "failure" },
    { from: "retried", to: "done" },
    { from: "auto", to: "named" },
    { from: "named", to: "after" },
    { from: "after", to: "done" },
    { from: "after", to: "failure", when: "vars.seen != 'second'" },
    { from: "after", to: "quiet", when: "vars.last == 'second'" },
    { from: "after", to: "cancelled", when: "true" },
  ],
};

const TYPED = line(
  "typed",
  { keep: { type: "set", vars: { kept: "=vars.size * 2" } }, done: { type: "end" } },
  {
    vars: { size: 4 },
    inputSchema: {
      unknown: "reject",
      fields: {
        title: { type: "string", required: true, minLength: 2, maxLength: 8, pattern: "^[a-z]+$" },
        size: { type: "integer", minimum: 1, maximum: 9 },
        share: { type: "number", default: 0.5 },
        loud: { type: "boolean", nullable: true },
        mood: { type: "string", enum: ["calm", "wild"], default: "calm" },
        tags: { type: "array", items: { type: "string" }, minItems: 1, maxItems: 2 },
        owner: {
          type: "object",
          properties: { name: { type: "string", required: true } },
          additionalProperties: false,
        },
      },
    },
  },
);

export function prepare(workspace) {
  stage(workspace, { workflows: [WAYS, TYPED] });
}

export async function run(daemon) {
  const { call } = daemon;
  await hello(daemon);

  // It answers once the run stopped, so what is read next is all of it.
  const start = async (workflowId, vars, more) =>
    (await launch(daemon, "runs.start", { workflowId, vars, ...more })).result?.runId;
  for (const vars of [
    {},
    { case: "none of them", n: 7 },
    { case: "lost" },
    { case: "nowhere" },
    { case: "maybe" },
    { case: "maybe", n: 1 },
    { case: "failure" },
    { case: "cancelled" },
    { case: "retried" },
    { case: "auto" },
  ]) {
    const runId = await start("ways", vars);
    if (runId) await story(daemon, runId);
  }

  // Launch values: what is missing, of the wrong kind, out of its bounds or not declared.
  for (const vars of [
    {},
    { title: "fine" },
    { title: "all", size: 9, share: 1, loud: null, mood: "wild", tags: ["a", "b"], owner: { name: "N" } },
    { title: null },
    { title: "X" },
    { title: "far too long", size: 0, share: "1", loud: "true" },
    { title: "fine", size: 1.5, mood: "sad", tags: [], owner: {} },
    { title: "fine", tags: ["a", 2, "c"], owner: { name: "N", age: 3 }, other: true },
    { title: "fine", size: 10, owner: [] },
  ]) {
    await call("workflows.validateInputs", { workflowId: "typed", vars });
    const runId = await start("typed", vars);
    if (runId) await story(daemon, runId);
  }

  // What a client saw before it starts, and what no longer holds.
  const { result: checked } = await call("workflows.validateInputs", { workflowId: "typed", vars: { title: "seen" } });
  const { version: workflowVersion, revision: expectedWorkflowRevision } = checked ?? {};
  const { result: config } = await call("config.get", {});
  const vars = { title: "seen" };
  await start("typed", vars, { workflowVersion, expectedWorkflowRevision });
  await start("typed", vars, { workflowVersion: "2" });
  await start("typed", vars, { expectedWorkflowRevision: "stale" });
  await start("typed", vars, { expectedConfigGeneration: config?.generation?.activeGeneration });
  await start("typed", vars, { expectedConfigGeneration: "stale" });
  await start("none", vars);
  await start("typed", vars, { requestId: "none" });
  await start("typed", vars, { workItemId: "none" });
  await launch(daemon, "runs.start", { workflowId: "typed", vars: [] });
  await launch(daemon, "runs.start", { vars });

  // The same start under one key, then another under it.
  const once = await start("typed", vars, { idempotencyKey: "once" });
  await start("typed", vars, { idempotencyKey: "once" });
  await start("typed", { title: "other" }, { idempotencyKey: "once" });
  await start("typed", vars, { idempotencyKey: "" });

  // A run that has ended takes nothing more.
  await call("runs.resume", { runId: once });
  await call("runs.cancel", { runId: once, reason: "Too late." });
  await call("runs.get", { runId: "none" });
  for (const method of ["runs.resume", "runs.cancel", "runs.events", "runs.recovery", "artifacts.list"])
    await call(method, { runId: "none" });
}
