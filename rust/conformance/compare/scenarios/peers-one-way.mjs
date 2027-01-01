/**
 * Two agents of which one may only send and the other only read (#2368): the one that sends has the
 * peer tools though nothing is ever delivered to it, and each is refused what the other may do.
 */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { prepareTeam, read, send } from "./peers.mjs";

export const about = "an agent that may only send, and one that may only read";
export const env = everyFeature;

let home;

const PLAYBOOKS = {
  answers: {
    turnCalls: [[...read, { tool: "peer_send", arguments: { to: ["{peer:asks}"], body: "Heard." } }]],
    kinds: { note: [{ delayMs: 500, body: "heard" }] },
  },
  asks: {
    turnCalls: [
      [
        { tool: "peers_list", untilPeer: "answers", untilPresence: "listening", stopOnError: true },
        { tool: "inbox_read" },
        { tool: "inbox_wait", arguments: { timeout_ms: 1000 } },
        send("answers", "The port is 8080."),
      ],
    ],
    // Long enough for the other to read, and for the notes of its calls to reach the run's log.
    kinds: { note: [{ delayMs: 6000, body: "told" }] },
  },
};
const may = { asks: ["discover", "send"], answers: ["discover", "receive"] };

export function prepare(workspace, at) {
  home = at;
  prepareTeam(workspace, home, "peers-one-way", PLAYBOOKS, may);
}

export async function run(daemon) {
  const { call, must, until, record } = daemon;
  const { runId } = await must("runs.admit", { workflowId: "peers-one-way", vars: {}, idempotencyKey: "one-way" });
  const listens = ({ participants }) => participants.some((one) => one.presence === "listening");
  await until("peers.participants.list", { runId }, listens);
  const { result: asked } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  // As in peers.mjs: which of the changes after it come before the last one is told would be chance.
  await new Promise((resolve) => setTimeout(resolve, 750));
  await must("inputs.answer", { requestId: asked.inputs[0].id, optionId: "yes" });

  const read = ({ messages }) => messages[0]?.deliveries[0].state === "acknowledged";
  await until("peers.messages.list", { runId }, read, 20_000);
  const { result: both } = await call("peers.participants.list", { runId });
  for (const { stepRunId } of both.participants) await call("peers.steer", { runId, stepRunId, text: "Say less." });
  // The branch with the gate was paused. Its parent worked on meanwhile, and goes on by itself (#2599).
  await until("runs.get", { runId }, ({ run }) => run.status === "succeeded", 20_000);
  await call("peers.participants.list", { runId });
  await call("peers.messages.list", { runId });
  await call("runs.events", { runId, limit: 200 });
  for (const agent of Object.keys(PLAYBOOKS)) {
    const lines = readFileSync(join(home, `${agent}.jsonl`), "utf8")
      .trim()
      .split("\n");
    record(
      `what ${agent} was given and answered`,
      lines.map((line) => JSON.parse(line)).filter((line) => line.mcpCall),
    );
  }
}
