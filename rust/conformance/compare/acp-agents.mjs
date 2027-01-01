/** Agents over ACP for the scenarios `acp-*`: one agent and one workflow for each thing that an agent may do. */
import { chmodSync, existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

/** The program that they all run. */
export const AGENT = fileURLToPath(new URL("acp-agent.mjs", import.meta.url));

/** An agent step that `id` does. */
export const step = (id, more = {}) => ({ type: "agent", agent: { id }, prompt: `Be the agent that ${id}.`, ...more });
/** Steps in a line, so that events have one possible order. */
export const line = (nodes) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  const edges = ids.slice(1).map((to, i) => ({ from: ids[i], to }));
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...nodes, end: { type: "end", outcome: "success" } },
    edges,
  };
};

/**
 * Configure `agents`, each the name of what `acp-agent.mjs` does or an agent's whole settings, with a workflow
 * `acp-<id>` for each, and `workflows` beside them. `does` in an agent's settings is what it does if not its name.
 * `more` is added to the configuration.
 */
export function prepareAgents(workspace, agents, workflows = [], more = {}) {
  const logs = join(workspace, "acp");
  mkdirSync(logs);
  const plain = join(workspace, "not-a-program");
  writeFileSync(plain, "just text\n");
  chmodSync(plain, 0o644);
  const specs = agents.map((given) => {
    const { id, does = id, ...more } = typeof given === "string" ? { id: given } : given;
    const command = { command: process.execPath, args: [AGENT, does, join(logs, `${id}.jsonl`)] };
    return { id, ...command, cancelGraceMs: 2_000, ...more };
  });
  const files = [
    ...specs.map(({ id }) => ({ id: `acp-${id}`, name: id, version: "1", ...line({ works: step(id) }) })),
    ...workflows,
  ].map((definition) => {
    const file = join(workspace, `${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  const config = join(workspace, "orrery.config.yaml");
  const added = Object.entries(more).map(([key, value]) => `${key}: ${JSON.stringify(value)}\n`);
  const text = Object.keys(more).reduce(
    (given, key) => given.replace(new RegExp(`^${key}:.*\\n(?: .*\\n)*`, "m"), ""),
    readFileSync(config, "utf8"),
  );
  writeFileSync(
    config,
    `${text}${added.join("")}`
      .replace(/^agents:\n/m, `agents:\n${specs.map((spec) => `  - ${JSON.stringify(spec)}\n`).join("")}`)
      .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n"),
  );
}

const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

/** What a scenario does with those workflows, asking `daemon()`, the one that serves now. */
export const asking = (daemon) => ({
  /** Admit a run of `acp-<id>`, `again` if there is one already. One that may be refused is not a `must`. */
  async begin(id, { again = false, must = true } = {}) {
    const params = { workflowId: `acp-${id}`, idempotencyKey: `acp-${id}${again ? "-again" : ""}` };
    if (must) return (await daemon().must("runs.admit", params)).runId;
    return (await daemon().call("runs.admit", params)).result?.runId;
  },
  /** Wait for a run's end, and record it with its log, unless the order in that is not fixed. */
  async story(runId, { log = true } = {}) {
    await daemon().until("runs.get", { runId }, settled);
    if (log) await daemon().call("runs.events", { runId });
  },
  /** Wait until the agent `id` of a run has its prompt and said its first words, and resolve with its step. */
  async talking(runId, id) {
    const log = join(daemon().workspace, "acp", `${id}.jsonl`);
    const end = Date.now() + 30_000;
    while (!(existsSync(log) && readFileSync(log, "utf8").includes('"session/prompt"')) && Date.now() < end)
      await new Promise((resolve) => setTimeout(resolve, 50));
    await new Promise((resolve) => setTimeout(resolve, 400));
    const { steps } = await daemon().must("runs.get", { runId });
    return steps.find(({ nodeId }) => nodeId === "works").id;
  },
  /** Wait for a question of a run. */
  async question(runId) {
    const { result } = await daemon().until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return result.inputs[0];
  },
});
