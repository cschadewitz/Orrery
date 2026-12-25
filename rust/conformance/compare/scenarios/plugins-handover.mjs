/**
 * Runs of a workspace with plugins, across the switch from one daemon to the other. A plugin that only adds
 * agents is the same plugin after a restart when its files are, so both daemons must know it by the same
 * mark; one that brings steps is of its process alone, and its runs are refused rather than gone on with.
 * Every second daemon is the one under comparison.
 */
import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";

export const about = "runs with plugins that go from one daemon to the other, or are refused by it";
export const env = everyFeature;

const AGENTS = `
import { helped } from "./helped.mjs";
export default {
  name: "agents",
  register(api) {
    const scripted = api.agents.listAgents().find(({ id }) => id === "scripted");
    api.agents.addAgent({ ...scripted, id: "theirs", name: helped, roles: [] });
    api.agents.mapRole("author", "theirs");
  },
};
`;
const STEPS = `
export default {
  name: "steps",
  register(api) {
    const completed = (data) => ({ kind: "completed", result: { artifactIds: [], data } });
    const step = (type, execute) => api.executors.register({ type, execute });
    const asked = new Set();
    step("custom:pauses", async ({ run }) => {
      if (asked.has(run.id)) return completed({});
      asked.add(run.id);
      return { kind: "paused", reason: "Not now." };
    });
    step("custom:hangs", () => new Promise(() => {}));
    step("custom:notes", async (ctx) => {
      const { id } = await ctx.recordArtifact({ kind: "finding", name: "found" }, "Found.\\n");
      return { kind: "completed", result: { artifactIds: [id], data: { by: "a plugin" } } };
    });
  },
};
`;

const workflow = (id, nodes) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  const edges = ids.slice(1).map((to, i) => ({ from: ids[i], to }));
  const all = { start: { type: "start" }, ...nodes, end: { type: "end", outcome: "success" } };
  return { id, name: id, version: "1", start: "start", nodes: all, edges };
};
const ask = { type: "gate", question: "Go on?" };
const write = {
  type: "agent",
  agent: { role: "author" },
  prompt: "Write a note.",
  produces: [{ kind: "note", name: "note", path: ".orrery/handed/{{ run.id }}.md" }],
};
const OF_AGENTS = [workflow("asks", { ask, write })];
const OF_STEPS = [
  workflow("asks-between", { notes: { type: "custom:notes" }, ask, again: { type: "custom:notes" } }),
  workflow("pauses", { it: { type: "custom:pauses" } }),
  workflow("hangs", { it: { type: "custom:hangs" } }),
];

/** The configuration with these plugins, and the workflows that need them. */
function configure(workspace, plugins) {
  const file = join(workspace, "orrery.config.yaml");
  const list = (paths) => paths.map((path) => JSON.stringify(join(workspace, path))).join(", ");
  const text = readFileSync(file, "utf8")
    .replace(/^plugins: .*\n/m, `plugins: [${list(plugins.map((name) => `${name}.mjs`))}]\n`)
    .replaceAll(/^ {2}- .*[\\/]handed-.*\n/gm, "");
  const files = plugins.map((name) => `  - ${join(workspace, `handed-${name}-*.yaml`)}\n`);
  writeFileSync(file, text.replace(/^workflows:\n/m, `workflows:\n${files.join("")}`));
}

export function prepare(workspace) {
  writeFileSync(join(workspace, "agents.mjs"), AGENTS);
  writeFileSync(join(workspace, "helped.mjs"), `export const helped = "Helped along";\n`);
  writeFileSync(join(workspace, "steps.mjs"), STEPS);
  for (const [kind, workflows] of Object.entries({ agents: OF_AGENTS, steps: OF_STEPS }))
    for (const definition of workflows)
      writeFileSync(join(workspace, `handed-${kind}-${definition.id}.yaml`), JSON.stringify(definition));
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8").replace(
      /^humanInput:\n {2}mode: auto\n {2}option: approve\n/m,
      "humanInput:\n  mode: pause\n",
    ),
  );
}

const TURNS = [
  { by: "node", end: "SIGKILL", plugins: ["agents"] },
  { by: undefined, end: "SIGTERM", plugins: ["agents"] },
  { by: "node", end: "SIGTERM", plugins: ["agents"] },
  // What a plugin imports is part of it.
  { by: undefined, end: "SIGTERM", plugins: ["agents"], change: "helped.mjs" },
  { by: "node", end: "SIGTERM", plugins: ["agents"], change: "agents.mjs" },
  { by: undefined, end: "SIGKILL", plugins: ["agents", "steps"] },
  { by: "node", end: "SIGTERM", plugins: ["agents", "steps"] },
  { by: undefined, end: "SIGTERM", plugins: ["agents", "steps"] },
  { by: "node", end: "SIGTERM", plugins: [] },
];

const over = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);
export const rests = (answer) => over(answer) || ["waiting", "paused", "stale"].includes(answer.run.status);

/** Ask until the run is so and has noted nothing more for a while, and record that. */
export async function comesTo({ call }, runId, done) {
  const end = Date.now() + 20_000;
  for (let [seen, since] = [undefined, Date.now()]; ; await new Promise((resolve) => setTimeout(resolve, 50))) {
    const { result } = await call("runs.get", { runId }, { quiet: true });
    if (result.lastSeq !== seen) [seen, since] = [result.lastSeq, Date.now()];
    if (done(result) && Date.now() - since > 300) break;
    if (Date.now() > end) throw new Error(`${runId} is ${result.run.status}`);
  }
  await call("runs.get", { runId });
}

/** Go on with a run that the daemon before left, or see that it is refused, and end it then. */
export async function takeUp(daemon, runId, optionId = "approve") {
  const { call, must } = daemon;
  await call("runs.get", { runId, operations: true });
  await call("runs.recovery", { runId });
  const { inputs } = await must("inputs.list", { runId });
  for (const { id: requestId } of inputs) await call("inputs.answer", { requestId, optionId });
  const { error } = await call("runs.resume", { runId });
  if (error?.code === "EFFECT_REVIEW_REQUIRED") {
    const { stepRunId } = error.details;
    await call("runs.reviewEffect", { runId, stepRunId, decision: "run-again", note: "It did nothing." });
    await call("runs.resume", { runId });
  }
  await comesTo(daemon, runId, rests);
  await call("runs.cancel", { runId, reason: "Enough." });
  await comesTo(daemon, runId, over);
  await call("runs.events", { runId });
  await call("artifacts.list", { runId });
}

export async function session({ workspace, start }) {
  let left = [];
  for (const [at, { by, end, plugins, change }] of TURNS.entries()) {
    configure(workspace, plugins);
    if (change) appendFileSync(join(workspace, change), "// Changed.\n");
    const daemon = await start({ by });
    const { call, must } = daemon;
    await call("agents.list", {});
    for (const runId of left) await takeUp(daemon, runId);
    left = [];
    for (const { id: workflowId } of [
      ...(plugins.includes("agents") ? OF_AGENTS : []),
      ...(plugins.includes("steps") ? OF_STEPS : []),
    ]) {
      const { runId } = await must("runs.admit", { workflowId, idempotencyKey: `${workflowId}-${at}` });
      const hangs = ({ steps }) => steps.some(({ nodeType }) => nodeType === "custom:hangs");
      await comesTo(daemon, runId, workflowId === "hangs" ? hangs : rests);
      left.push(runId);
    }
    // The process that a run belongs to goes on with it.
    if (plugins.includes("steps")) {
      const { runId } = await must("runs.admit", { workflowId: "pauses", idempotencyKey: `goes-on-${at}` });
      await comesTo(daemon, runId, rests);
      await call("runs.resume", { runId });
      await call("runs.events", { runId });
    }
    await daemon.stop(end);
  }
}
