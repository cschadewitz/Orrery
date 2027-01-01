/** Another daemon's agents, and a person's coordinator, among the agents of a run: by whom, as whom, and for whom not. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf } from "./wire-auth.mjs";
import { agentOf, answerOf } from "./wire-coordinator.mjs";
import { heardOf, prepare as withAgent } from "./wire-coordinator-watches.mjs";

export const about =
  "peer bridges between daemons, the coordinator as a peer, and who may read or end what peers write";
export const env = everyFeature;

const SCRIPTED = fileURLToPath(new URL("../../../../packages/testing/dist/scripted-agent/main.js", import.meta.url));

const received = [
  { tool: "inbox_wait", arguments: { timeout_ms: 60_000 }, stopOnError: true },
  { tool: "inbox_read", stopOnError: true },
  { tool: "inbox_ack", arguments: { message_ids: "{received}", receipt: "{receipt}" }, stopOnError: true },
];
/** An agent that is asked by `label`, answers with each of `answers`, and goes on only when it is told so. */
const works = (label, ...answers) => ({
  turnCalls: [
    [
      ...received,
      { tool: "peers_list", untilPeer: label, stopOnError: true },
      ...answers.map((body) => ({ tool: "peer_send", arguments: { to: [`{peer:${label}}`], body } })),
      ...received,
    ],
  ],
  // Long enough for the bridge to be closed after it read the last word, and before it ends.
  kinds: { note: [{ delayMs: 5000, body: "worked" }] },
});
const AGENTS = {
  bridged: works("lead", "The parser one.\nNo other.", "It fails since Monday."),
  joined: works("Coordinator", "The parser one.\nNo other."),
};

const workflow = (id) => ({
  id: `wire-${id}`,
  name: id,
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    work: {
      type: "agent",
      agent: { id },
      prompt: "Work with your peer.",
      produces: [{ kind: "note", name: "note", path: `.orrery/peers/${id}.md` }],
      collaboration: { group: "builders", can: ["discover", "send", "receive"], inboxTurns: 0, steer: true },
    },
    done: { type: "end" },
  },
  edges: [
    { from: "start", to: "work" },
    { from: "work", to: "done" },
  ],
});

export function prepare(workspace, home) {
  withAgent(workspace, home);
  const agents = Object.entries(AGENTS).map(([id, playbook]) => ({
    id,
    command: process.execPath,
    args: [SCRIPTED, "--log", join(home, `${id}.jsonl`)],
    env: { ORRERY_PLAYBOOK_JSON: JSON.stringify({ mcpOverAcp: true, mcpTrace: "full", ...playbook }) },
    permissions: { default: "allow" },
  }));
  const files = Object.keys(AGENTS).map((id) => {
    const file = join(workspace, `wire-${id}.yaml`);
    writeFileSync(file, JSON.stringify(workflow(id), undefined, 2));
    return `  - ${file}\n`;
  });
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8")
    .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
    .replace(/^agents:\n/m, `agents:\n${agents.map((agent) => `  - ${JSON.stringify(agent)}\n`).join("")}`);
  const groups = { builders: { maxParticipants: 4 }, reviewers: {} };
  writeFileSync(config, `${text}\ncollaboration: ${JSON.stringify({ groups })}\n`);
}

const NOBODY = "ppt_0000000000000000000000000Z";
const LEAD = "ppt_0000000000000000000000000A";

// A run that was only just admitted is `blocked`.
const AT_WORK = ["blocked", "queued", "running"];

export async function session({ start, home }) {
  let daemon = await start();
  const { record } = daemon;
  const { issue } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const people = {};
  const all = { workflows: "*", runs: "all" };
  for (const [name, principal, options] of [
    ["carol", "carol", { preset: "owner" }],
    ["parent", "parent", { preset: "owner" }],
    ["other", "other", { permissions: ["runs.read", "runs.control", "runs.start"], scope: all }],
    ["reader", "reader", { permissions: ["runs.read"], scope: all }],
    ["stranger", "stranger", { preset: "operator" }],
  ])
    people[name] = await issue(principal, options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const must = (name, method, params = {}) => daemon.must(method, params, { as: people[name].token });
  for (const name of Object.keys(people)) {
    const { result } = await as(name, "hello", HELLO, { quiet: true });
    record(
      `what ${name} may ask of peers`,
      result.methods.filter((method) => method.startsWith("peers.")),
    );
  }
  const sockets = {};
  for (const name of ["parent", "other", "stranger"]) {
    const headers = { authorization: `Bearer ${people[name].token}` };
    sockets[name] = await daemon.socket(`${name} opens a socket`, { headers });
    await sockets[name].request("told", "subscribe", { methods: ["peers.changed"] });
    sockets[name].drain(`${name} wants to know of peers`);
  }
  const listening = async (name, runId) => {
    const waits = ({ participants }) => participants.some(({ presence }) => presence === "listening");
    const { result } = await daemon.until("peers.participants.list", { runId }, waits, 60_000);
    return result.participants[0];
  };

  // A run that another daemon asked for, and one that nobody bridges.
  const { identity } = (await as("parent", "hello", HELLO, { quiet: true })).result;
  const collaboration = { group: "builders", workspaceId: "ws-home", scopeId: "psc_home" };
  const admit = (idempotencyKey, more = {}) => ({ workflowId: "wire-bridged", vars: {}, idempotencyKey, ...more });
  await as(
    "parent",
    "runs.admit",
    admit("own", { collaboration: { ...collaboration, workspaceId: identity.workspaceId } }),
  );
  await as("parent", "runs.admit", admit("wrong", { collaboration: { group: "No group" } }));
  const { runId } = await must("parent", "runs.admit", admit("bridged", { collaboration }));
  const plain = (await must("parent", "runs.admit", admit("plain"))).runId;
  const worker = await listening("parent", runId);
  const scoped = { runId, group: "builders" };
  const send = (body, idempotencyKey, more = {}) => ({
    input: { to: [worker.participantId], body, idempotencyKey, ...more },
  });

  // Guidance for an agent that works, by who may control its run.
  const { stepRunId } = await listening("parent", plain);
  for (const name of ["parent", "other", "reader", "stranger", "carol"])
    await as(name, "peers.steer", { runId: plain, stepRunId, text: `Mind the tests, says ${name}.` });
  for (const wrong of [{ stepRunId: "none" }, { runId: "run_none" }, { text: "" }, { x: 1 }])
    await as("parent", "peers.steer", { runId: plain, stepRunId, text: "Say less.", ...wrong });
  for (const length of [16_384, 16_385]) {
    const text = "x".repeat(length);
    const { result, error } = await as("parent", "peers.steer", { runId: plain, stepRunId, text }, { quiet: true });
    record(`guidance of ${length} letters`, error ?? result);
  }
  await audit("guidance");

  // Who may bridge, and which run. One whose owner may not use peers has none to bridge.
  const unasked = (await must("stranger", "runs.admit", admit("strangers", { collaboration }))).runId;
  await daemon.until("runs.get", { runId: unasked }, ({ run }) => !AT_WORK.includes(run.status), 60_000);
  await as("stranger", "peers.bridge.mirror", {
    ...scoped,
    runId: unasked,
    of: { participantId: LEAD, label: "lead", can: ["send"] },
    fromWorkspaceId: "ws-home",
  });
  for (const name of ["parent", "other", "reader", "stranger", "carol"])
    await as(name, "peers.bridge.participants", scoped);
  for (const wrong of [
    { group: "reviewers" },
    { group: "nobody" },
    { group: "" },
    { runId: plain },
    { runId: "run_none" },
  ])
    await as("parent", "peers.bridge.participants", { ...scoped, ...wrong });

  // The other daemon's lead is mirrored here once, from the workspace that asked for the run.
  const of = { participantId: LEAD, label: "lead", role: "lead", can: ["discover", "send", "receive"] };
  await as("parent", "peers.bridge.mirror", { ...scoped, of, fromWorkspaceId: "ws-elsewhere" });
  await as("parent", "peers.bridge.mirror", {
    ...scoped,
    of: { ...of, can: ["everything"] },
    fromWorkspaceId: "ws-home",
  });
  await as("reader", "peers.bridge.mirror", { ...scoped, of, fromWorkspaceId: "ws-home" });
  const { caller } = await must("parent", "peers.bridge.mirror", { ...scoped, of, fromWorkspaceId: "ws-home" });
  await as("parent", "peers.bridge.mirror", { ...scoped, of, fromWorkspaceId: "ws-home" });
  await as("other", "peers.bridge.mirror", { ...scoped, of, fromWorkspaceId: "ws-home" });
  await as("other", "peers.bridge.participants", scoped);
  await as("parent", "peers.bridge.participants", scoped);
  await as("parent", "peers.participants.list", { runId });

  // Only its own bridge acts as it; to all others there is no such participant.
  const few = { maxMessages: 4, maxBytes: 4096 };
  const claimId = "pcl_0000000000000000000000000Z";
  const itself = { ...caller, participantId: worker.participantId, generation: 1 };
  for (const [name, mirror] of [
    ["other", caller],
    ["parent", { ...caller, participantId: NOBODY }],
    ["parent", itself],
    ["parent", { ...caller, generation: 9 }],
  ])
    for (const [method, params] of [
      ["claim", { as: mirror, ...few }],
      ["confirm", { as: mirror, claimId }],
      ["release", { as: mirror, claimId, mayHaveReached: false }],
      ["send", { as: mirror, ...send("Not from me.", "bridge:pmsg_spoof") }],
      ["closeMirror", { mirror }],
    ])
      // Closing asks no generation: a later one closes the mirror too, which is asked at its end.
      if (method !== "closeMirror" || mirror.generation !== 9)
        await as(name, `peers.bridge.${method}`, { ...scoped, ...params });

  // A question goes over, its answer waits for the bridge, which may give it back and take it again.
  const to = { ...scoped, as: caller };
  await as("parent", "peers.bridge.claim", { ...to, ...few });
  for (const wrong of [{ to: [] }, { to: [NOBODY] }, { body: "x".repeat(70_000) }, { idempotencyKey: "" }])
    await as(
      "parent",
      "peers.bridge.send",
      { ...to, ...send("Which test fails?", "bridge:one", wrong) },
      { quiet: true },
    ).then(({ error, result }) => record(`a send with ${Object.keys(wrong)[0]} wrong`, error ?? result));
  const asked = await as("parent", "peers.bridge.send", { ...to, ...send("Which test fails?", "bridge:pmsg_one") });
  // The agent answers with two, and what comes beside them is written down in an order of its own.
  await daemon.until("peers.messages.list", { runId }, ({ messages }) => messages.length === 3, 60_000);
  await as("parent", "peers.bridge.send", { ...to, ...send("Which test fails?", "bridge:pmsg_one") });
  await as("parent", "peers.bridge.send", { ...to, ...send("Another.", "bridge:pmsg_one") });
  await as("other", "peers.bridge.claim", { ...to, ...few });
  // What is given back is there again only after a moment.
  const claim = async (step) => {
    const one = { ...to, ...few, maxMessages: 1 };
    for (const end = Date.now() + 30_000; ; await new Promise((next) => setTimeout(next, 100))) {
      const { result, error } = await as("parent", "peers.bridge.claim", one, { quiet: true });
      if (!result?.claimId && Date.now() < end) continue;
      record(step, error ?? result);
      return { ...to, claimId: result?.claimId ?? claimId };
    }
  };
  const settle = (method, params) => as("parent", `peers.bridge.${method}`, params);
  const first = await claim("the first answer is taken");
  const second = await claim("the second one is taken");
  await as("parent", "peers.bridge.claim", { ...to, ...few });
  await settle("release", { ...first, mayHaveReached: false });
  await settle("confirm", first);
  const again = await claim("the first one, which was not sent, is taken again");
  await settle("confirm", again);
  await settle("confirm", again);
  await settle("release", { ...again, mayHaveReached: false });
  await settle("release", { ...second, mayHaveReached: true });
  await settle("confirm", second);
  await settle("confirm", await claim("the second one, which may have arrived, is taken again"));
  await as("parent", "peers.bridge.claim", { ...to, ...few });
  await as("parent", "peers.bridge.counterparts", scoped);
  await as("other", "peers.bridge.counterparts", scoped);

  // What is read and ended by whom.
  const { messages } = await must("parent", "peers.messages.list", { runId });
  for (const name of ["reader", "other", "stranger", "carol"])
    for (const [method, params] of [
      ["peers.participants.list", { runId }],
      ["peers.messages.list", { runId }],
      ["peers.messages.get", { runId, messageId: messages[0].messageId }],
      ["peers.messages.cancel", { runId, messageId: messages[0].messageId }],
      ["peers.steer", { runId, stepRunId: worker.stepRunId ?? "none", text: "" }],
    ])
      await as(name, method, params);
  await as("parent", "peers.messages.get", { runId: plain, messageId: messages[0].messageId });
  await audit("a bridge");

  // The bridge tells it to go on, and is closed once it was read.
  const goOn = await must("parent", "peers.bridge.send", {
    ...to,
    ...send("Go on.", "bridge:pmsg_two", { inReplyTo: asked.result.messageId }),
  });
  await daemon.until("peers.messages.get", { runId, messageId: goOn.messageId }, ({ message }) =>
    message.deliveries.every(({ state }) => state === "acknowledged"),
  );
  await as("parent", "peers.bridge.closeMirror", { ...scoped, mirror: { ...caller, generation: 9 } });
  await as("parent", "peers.bridge.closeMirror", { ...scoped, mirror: caller });
  await as("parent", "peers.bridge.send", { ...to, ...send("Still there?", "bridge:pmsg_three") });
  await daemon.until("runs.get", { runId }, ({ run }) => run.status === "succeeded", 60_000);
  await as("parent", "peers.bridge.participants", scoped);
  await must("parent", "runs.cancel", { runId: plain });

  // The coordinator joins as the person it works for, asks each time it writes, and reads as itself.
  const heard = heardOf(home);
  const joined = (await must("carol", "runs.admit", admit("joined", { workflowId: "wire-joined" }))).runId;
  const peer = (await listening("carol", joined)).participantId;
  const { thread } = await must("carol", "coordinator.threads.open", { title: "Peers" });
  const { use, decide } = agentOf(daemon, home, { threadId: thread.id, as: people.carol.token });
  await use("read_peer_inbox", { runId: joined });
  await use("send_peer_message", { runId: joined, to: [peer], body: "Too soon." });
  await decide("approve");
  await use("join_peer_collaboration", { runId: joined, groups: ["reviewers"] });
  await decide("approve");
  await use("join_peer_collaboration", { runId: "run_none", groups: ["builders"] });
  await decide("approve");
  await use("join_peer_collaboration", { runId: joined, groups: ["builders"] });
  await decide("deny");
  await use("join_peer_collaboration", { runId: joined, groups: ["builders"] });
  await decide("approve");
  await as("carol", "peers.participants.list", { runId: joined });
  await use("send_peer_message", { runId: joined, to: [peer], body: "Which test fails?", kind: "question" });
  await decide("approve");
  await daemon.until("peers.messages.list", { runId: joined }, ({ messages: list }) => list.length === 2, 60_000);
  const inbox = answerOf(await use("read_peer_inbox", { runId: joined }));
  await use("read_peer_inbox", { runId: joined, maxMessages: 1 });
  const messageIds = (inbox.messages ?? []).map(({ messageId }) => messageId);
  await use("ack_peer_messages", { runId: joined, messageIds: [...messageIds, "pmsg_0000000000000000000000000Z"] });
  await use("read_peer_inbox", { runId: joined });
  for (const [method, params] of [
    ["join", { groups: ["builders"] }],
    ["send", { to: [peer], body: "By hand." }],
    ["inbox", {}],
    ["ack", { messageIds: ["pmsg_0000000000000000000000000Z"] }],
  ])
    for (const name of ["carol", "parent"]) await as(name, `peers.${method}`, { runId: joined, ...params });
  await use("send_peer_message", { runId: joined, to: [peer], body: "Go on." });
  await decide("approve");
  await daemon.until("runs.get", { runId: joined }, ({ run }) => run.status === "succeeded", 60_000);
  await use("send_peer_message", { runId: joined, to: [peer], body: "Still there?" });
  await decide("approve");
  heard(daemon, "among peers");
  await as("carol", "peers.participants.list", { runId: joined });
  await as("carol", "peers.messages.list", { runId: joined });
  for (const [name, socket] of Object.entries(sockets)) {
    await socket.request("done", "hello", HELLO);
    const of = socket.messages.splice(0).filter(({ method }) => method === "peers.changed");
    // Presence alone is told as such. How often depends on the moment, so only that it was told is noted.
    const told = Object.entries({ bridged: runId, plain, joined }).map(([one, id]) => {
      const about = of.filter(({ params }) => params.runId === id || params.rootRunId === id);
      return [one, [...new Set(about.map(({ params }) => params.reason ?? "the mailbox"))].sort()];
    });
    record(`what ${name} was told of each run`, Object.fromEntries(told));
    socket.close();
  }
  await audit("a coordinator among peers");
  await daemon.stop();

  daemon = await start({ args: ["--read-only"] });
  const { result } = await as("carol", "hello", HELLO, { quiet: true });
  daemon.record(
    "what of peers a reader offers",
    result.methods.filter((method) => method.startsWith("peers.")),
  );
  await as("carol", "peers.messages.list", { runId });
  await as("carol", "peers.bridge.participants", scoped);
  await daemon.stop();
}
