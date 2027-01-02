/**
 * Agents that work side by side and write to each other (the `peer-collaboration` flag): who takes
 * part, a question, its answer and their receipts, and what the person who watches may read and do.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";

export const about = "agents that write to each other, and the person reading along";
export const env = everyFeature;

const SCRIPTED = fileURLToPath(new URL("../../../../packages/testing/dist/scripted-agent/main.js", import.meta.url));

const step = (id, can = ["discover", "send", "receive"]) => ({
  type: "agent",
  name: id,
  agent: { id },
  prompt: "Work with your peer.",
  produces: [{ kind: "note", name: "note", path: `.orrery/peers/${id}.md` }],
  collaboration: { group: "builders", can, inboxTurns: 0 },
});
/** Two steps side by side, with what each may do. */
const workflow = (id, may) => ({
  id,
  name: "Peers",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    both: {
      type: "parallel",
      // One at a time, and a branch that waits for a person gives way: the first asks to begin, then the
      // second starts and listens, and only then does the person let the first go on.
      concurrency: 1,
      branches: {
        first: {
          graph: {
            start: "start",
            nodes: {
              start: { type: "start" },
              ready: { type: "gate", question: "Begin?", options: [{ id: "yes", label: "Yes" }] },
              asks: step("asks", may.asks),
              done: { type: "end" },
            },
            edges: [
              { from: "start", to: "ready" },
              { from: "ready", to: "asks", when: "choice == 'yes'" },
              { from: "asks", to: "done" },
            ],
          },
        },
        second: {
          graph: {
            start: "start",
            nodes: { start: { type: "start" }, answers: step("answers", may.answers), done: { type: "end" } },
            edges: [
              { from: "start", to: "answers" },
              { from: "answers", to: "done" },
            ],
          },
        },
      },
    },
    done: { type: "end", outcome: "success" },
  },
  edges: [
    { from: "start", to: "both" },
    { from: "both", to: "done" },
  ],
});

export const read = [
  { tool: "inbox_wait", arguments: { timeout_ms: 60_000 }, stopOnError: true },
  { tool: "inbox_read", stopOnError: true },
  { tool: "inbox_ack", arguments: { message_ids: "{received}", receipt: "{receipt}" }, stopOnError: true },
];
export const send = (label, body, more = {}) => ({
  tool: "peer_send",
  arguments: { to: [`{peer:${label}}`], body, ...more },
  stopOnError: true,
});
const PLAYBOOKS = {
  answers: {
    turnCalls: [[...read, { tool: "peers_list" }, send("asks", "Port 8080.\nNo other.")]],
    // Long enough for the person to take back the message that comes too late.
    kinds: { note: [{ delayMs: 6000, body: "answered" }] },
  },
  asks: {
    turnCalls: [
      [
        // Sent before the other's turn began, the question would go with its prompt instead.
        { tool: "peers_list", untilPeer: "answers", untilPresence: "listening", stopOnError: true },
        send("answers", "Which port?", { kind: "question", priority: "high" }),
        ...read,
        { tool: "peer_send", arguments: { to: ["ppt_00000000000000000000000000"], body: "Nobody." } },
        { tool: "peer_send", arguments: { to: [], body: "" } },
        send("answers", "Thank you."),
      ],
    ],
    // Time for the notes of its calls to reach the run's log before the step ends.
    kinds: { note: [{ delayMs: 500, body: "asked" }] },
  },
};

export function prepareTeam(workspace, home, id, playbooks, may = {}) {
  writeFileSync(join(workspace, "peers.yaml"), JSON.stringify(workflow(id, may), undefined, 2));
  const agents = Object.entries(playbooks).map(([agent, playbook]) => ({
    id: agent,
    command: process.execPath,
    args: [SCRIPTED, "--log", join(home, `${agent}.jsonl`)],
    env: { ORRERY_PLAYBOOK_JSON: JSON.stringify({ mcpOverAcp: true, mcpTrace: "full", ...playbook }) },
    permissions: { default: "allow" },
  }));
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8")
    .replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, "peers.yaml")}\n`)
    .replace(/^agents:\n/m, `agents:\n${agents.map((agent) => `  - ${JSON.stringify(agent)}\n`).join("")}`)
    .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n");
  writeFileSync(
    config,
    `${text}\ncollaboration: ${JSON.stringify({ groups: { builders: { maxParticipants: 4 } } })}\n`,
  );
}

export const prepare = (workspace, home) => prepareTeam(workspace, home, "peers", PLAYBOOKS);

export async function run(daemon) {
  const { call, must, until } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await call("workflows.get", { id: "peers" });
  const socket = await daemon.socket("a socket", {});
  await socket.request(1, "subscribe", { methods: ["peers.changed"] });

  // `runs.start` would answer only once both agents had started, which waits for the gate.
  const { runId } = await must("runs.admit", { workflowId: "peers", vars: {}, idempotencyKey: "peers" });
  const presence = (label, value) => (list) =>
    list.participants.some((one) => one.label === label && one.presence === value);
  const first = await until("peers.participants.list", { runId }, presence("answers", "listening"));
  const { result: asked } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  // Within half a second of the last one, a change of presence is told at the end of that time: which of
  // the changes after it come before that would be chance.
  await new Promise((resolve) => setTimeout(resolve, 750));
  socket.drain("what the socket saw until both are there");
  await must("inputs.answer", { requestId: asked.inputs[0].id, optionId: "yes" });

  // The question and its answer are received; the thanks wait for someone who no longer reads.
  const three = ({ messages }) => messages.length === 3;
  const { result: sent } = await until("peers.messages.list", { runId }, three, 20_000);
  const { result: waiting } = await call("peers.messages.list", { runId, state: "pending" });
  const late = waiting.messages[0].messageId;
  await must("peers.messages.cancel", { runId, messageId: late });
  await call("peers.messages.cancel", { runId, messageId: late });
  const [{ messageId }] = sent.messages;
  await call("peers.messages.cancel", { runId, messageId });
  for (const message of sent.messages) await must("peers.messages.get", { runId, messageId: message.messageId });
  const { participantId, stepRunId } = first.result.participants[0];
  for (const more of [{ participantId }, { limit: 1 }, { state: "acknowledged" }, { state: "read" }, { cursor: "x" }])
    await call("peers.messages.list", { runId, ...more });
  await call("peers.steer", { runId, stepRunId, text: "Say less." });
  await call("peers.steer", { runId, stepRunId: "none", text: "Say less." });
  await call("peers.steer", { runId, stepRunId, text: "" });
  // The branch with the gate was paused. Its parent worked on meanwhile, and goes on by itself (#2599).
  await until("runs.get", { runId }, ({ run }) => run.status === "succeeded", 20_000);

  await call("peers.steer", { runId, stepRunId, text: "Too late." });
  await call("peers.participants.list", { runId });
  await call("peers.messages.list", { runId });
  await call("peers.messages.get", { runId, messageId: "none" });
  await call("peers.messages.get", { runId: "none", messageId });
  await call("peers.participants.list", { runId: "none" });
  const page = await must("peers.messages.list", { runId, limit: 2 });
  await call("peers.messages.list", { runId, limit: 2, cursor: page.nextCursor });
  await call("peers.join", { runId, groups: ["builders"] });
  await call("peers.send", { runId, to: [participantId], body: "Hello." });
  await call("peers.inbox", { runId });
  await call("peers.ack", { runId, messageIds: [messageId] });
  await call("runs.events", { runId, limit: 200 });
  // Now the first changes its presence with each call, and how many of these are told apart is a matter of speed.
  const seen = socket.messages.splice(0);
  const ofPresence = ({ params }) => params?.reason === "presence";
  daemon.record(
    "what the socket saw",
    seen.filter((message) => !ofPresence(message)),
  );
  daemon.record("whether it was told of presence", seen.some(ofPresence));
  socket.close();
}
