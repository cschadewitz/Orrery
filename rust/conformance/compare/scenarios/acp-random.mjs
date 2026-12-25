/**
 * Agents over ACP that say what a seed makes up (`acp-random-agent.mjs`), one after the other. `ACP_SEEDS`,
 * as `100-250`, plays others than the first ones.
 */
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { asking, prepareAgents } from "../acp-agents.mjs";
import { runLog } from "../run-log.mjs";

export const about = "agents over ACP that say made-up things, valid and broken";

const AGENT = fileURLToPath(new URL("../acp-random-agent.mjs", import.meta.url));
const [from, to] = (process.env.ACP_SEEDS ?? "1-30").split("-").map(Number);
const SEEDS = Array.from({ length: to - from + 1 }, (_, i) => from + i);

/**
 * What an agent may do. A person is asked nothing here: a turn may end before a question of its own is answered,
 * and which of the last notes about that still reach the log is a matter of speed in both daemons.
 */
const permissions = (seed) => ({
  default: seed % 2 === 0 ? "allow" : "deny",
  rules: [
    { match: { kind: "delete" }, decision: "deny" },
    { match: { kind: "read", scope: "workspace" }, decision: "allow" },
    { match: { titlePattern: "ok|^a" }, decision: seed % 3 === 0 ? "allow" : "deny" },
    { match: { pathPrefix: "folder" }, decision: "allow" },
    { match: { scope: "outside-workspace" }, decision: "deny" },
  ],
});

export function prepare(workspace) {
  const agents = SEEDS.map((seed) => {
    const id = `random-${seed}`;
    return { id, args: [AGENT, String(seed), join(workspace, "acp", `${id}.jsonl`)], permissions: permissions(seed) };
  });
  prepareAgents(workspace, agents);
}

/** Wait for a run's end by its log. Asking for the run all the time would meet lines that are half written. */
async function ended(workspace, runId) {
  const end = Date.now() + 60_000;
  while (!/"type":"run\.(completed|failed|cancelled)"/.test(runLog(workspace, runId)))
    if (Date.now() > end) throw new Error(`no end in the log of ${runId}`);
    else await new Promise((resolve) => setTimeout(resolve, 100));
}

export async function run(daemon) {
  const { begin, story } = asking(() => daemon);
  for (const seed of SEEDS) {
    const runId = await begin(`random-${seed}`);
    await ended(daemon.workspace, runId);
    await story(runId, { log: false });
  }
}
