/** The workflow of the loads: one step, done by an agent that streams. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";

const AGENT = fileURLToPath(new URL("./agent.mjs", import.meta.url));

/** Give the workspace a workflow of one step, done by the agent that streams (agent.mjs) until `stop`. */
export function addAgent({ workspace }, stop) {
  const [config, workflow] = [join(workspace, "orrery.config.yaml"), join(workspace, "load.yaml")];
  const nodes = {
    start: { type: "start" },
    write: { type: "agent", agent: { id: "load" }, prompt: "Write." },
    done: { type: "end", outcome: "success" },
  };
  const edges = [
    { from: "start", to: "write" },
    { from: "write", to: "done" },
  ];
  writeFileSync(workflow, JSON.stringify({ id: "load", name: "Load", version: "1", start: "start", nodes, edges }));
  const command = { command: process.execPath, args: [AGENT, String(stop)] };
  const agent = { id: "load", name: "Load", type: "acp", ...command, hostId: "local" };
  const text = readFileSync(config, "utf8")
    .replace(/^workflows:\n/m, `workflows:\n  - ${workflow}\n`)
    .replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify(agent)}\n`);
  writeFileSync(config, text);
}
