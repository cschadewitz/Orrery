/** Vars whose expressions come to `undefined`: they hide an earlier value, which JSON cannot say. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

export const about = "step vars that come to undefined, in set steps, agent prompts and child runs";

const line = (nodes) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  const edges = ids.slice(1).map((to, i) => ({ from: ids[i], to }));
  return {
    start: "start",
    nodes: { start: { type: "start" }, ...nodes, end: { type: "end", outcome: "success" } },
    edges,
  };
};
const workflow = (id, graph, more = {}) => ({ id, name: `Vars ${id}`, version: "1", ...graph, ...more });
const saw = "=vars.topic == null ? 'nothing' : vars.topic";
const none = { topic: "=vars.absent" };

const WORKFLOWS = [
  workflow(
    "undefined",
    line({
      before: { type: "set", vars: { seen: "=vars.gone" } },
      clear: { type: "set", vars: { gone: "=vars.absent", kept: "=vars.gone" } },
      after: { type: "set", vars: { seen: "=vars.gone == null ? 'nothing' : vars.gone" } },
      told: {
        type: "agent",
        agent: { role: "builder" },
        vars: none,
        prompt: "Topic [{% if vars.topic %}{{ vars.topic }}{% else %}nothing{% endif %}].",
        produces: [{ kind: "told-note", name: "told-note", path: ".orrery/vars/{{ run.id }}/told-note.md" }],
      },
      child: { type: "subworkflow", workflow: "own-topic", vars: none },
      declared: { type: "subworkflow", workflow: "declared-topic", vars: none },
      inherits: { type: "subworkflow", workflow: "own-topic" },
    }),
    { vars: { gone: "still here", topic: "the run's" } },
  ),
  workflow("own-topic", line({ note: { type: "set", vars: { saw } } }), { vars: { topic: "the child's" } }),
  workflow("declared-topic", line({ note: { type: "set", vars: { saw } } }), {
    inputSchema: { fields: { topic: { type: "string", default: "the declared" } } },
  }),
];

export function prepare(workspace) {
  const files = WORKFLOWS.map((definition) => {
    const file = join(workspace, `vars-${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(config, readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n${files.join("")}`));
}

const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

export async function session({ start }) {
  const daemon = await start();
  const admitted = await daemon.call("runs.admit", { workflowId: "undefined", idempotencyKey: "undefined-vars" });
  const runId = admitted.result?.runId;
  const { result } = await daemon.until("runs.get", { runId }, settled);
  await daemon.call("runs.events", { runId });
  for (const child of (result?.steps ?? []).flatMap(({ childRunIds }) => childRunIds ?? [])) {
    await daemon.call("runs.get", { runId: child });
    await daemon.call("runs.events", { runId: child });
  }
  await daemon.stop();
}
