/**
 * What growth.mjs has a daemon do again and again. A round ends where it began: what it opened is closed, what
 * it started has ended, and nothing but the store has a reason to be larger than before. `units` says what a
 * round has how many of, so that a growth can be told for each of them.
 *
 * A round gets `client` (see client.mjs) and its own number. `prepare` changes the workspace that all loads begin
 * with, before the daemon starts.
 */
import { cpSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { UI_EXAMPLE_SPEC } from "../../../packages/protocol/dist/agent-ui-example.js";
import { prepare as withTriggers } from "../compare/scenarios/triggers.mjs";
import { configure, hookProgram, repositoryAt, trustHook, writeWorkspace } from "../runs-takeover/workspace.mjs";
import { pause, together, wait } from "./client.mjs";

const HELLO = { protocol: { major: 2, minor: 0 }, client: "soak/1.0.0" };
const SCRIPTED = fileURLToPath(new URL("../../../packages/testing/dist/scripted-agent/main.js", import.meta.url));

// ---------------------------------------------------------------- workflows without an agent

const end = { type: "end", outcome: "success" };
const line = (nodes) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  const edges = ids.slice(1).map((to, i) => ({ from: ids[i], to }));
  return { start: "start", nodes: { start: { type: "start" }, ...nodes, end }, edges };
};
const note = { graph: line({ note: { type: "set", vars: { word: "=item" } } }) };
const COMPOSED = [
  {
    id: "composed",
    ...line({
      first: { type: "set", vars: { topic: "nothing much" } },
      loop: { type: "loop", mode: "forEach", items: "['a', 'b']", itemVar: "item", body: note },
      child: { type: "subworkflow", workflow: "composed-child", vars: { topic: "=vars.topic" } },
      all: { type: "parallel", concurrency: 2, forEach: { items: "['a', 'b', 'c']", key: "item", body: note } },
    }),
  },
  { id: "composed-child", ...line({ only: { type: "set", vars: { seen: "=vars.topic" } } }) },
];

/** The workspace of runs-takeover.mjs, with those beside its own workflows. */
export function prepare(workspace) {
  writeWorkspace(workspace);
  for (const one of COMPOSED)
    writeFileSync(
      join(workspace, "workflows", `${one.id}.yaml`),
      JSON.stringify({ name: one.id, version: "1", ...one }, undefined, 2),
    );
}

// ------------------------------------------------------------------------------------- runs

const settled = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);
/** Admit a run, which answers at once; `play` answers when it rests. */
const start = async ({ ask }, workflowId, more = {}) =>
  (await ask("runs.admit", { workflowId, vars: { topic: "a soak" }, ...more })).runId;
const play = async ({ ask }, workflowId) => (await ask("runs.start", { workflowId })).runId;
const ends = ({ ask }, runId) => wait(`the end of ${runId}`, async () => settled(await ask("runs.get", { runId })));
/** A load that goes wrong would show no growth: `runId` must end as it is meant to. */
async function endsAs(client, runId, status) {
  await ends(client, runId);
  const { run } = await client.ask("runs.get", { runId });
  if (run.status !== status) throw new Error(`${runId} ${run.status}, not ${status}: ${JSON.stringify(run.error)}`);
}
const question = ({ ask }, runId) =>
  wait(`a question of ${runId}`, async () => (await ask("inputs.list", { runId })).inputs[0]);
const has = ({ ask }, runId, type, count = 1) =>
  wait(`${type} of ${runId}`, async () => {
    const { events } = await ask("runs.events", { runId, limit: 500 });
    return events.filter((event) => event.type === type).length >= count;
  });

/** Everything a person's client reads of a run that it opens. */
async function read({ call }, runId) {
  for (const method of ["runs.get", "runs.events", "artifacts.list", "inputs.list", "runs.recovery"])
    await call(method, { runId });
}

const READS = [
  ["hello", HELLO],
  ["runs.list", { limit: 20 }],
  ["agents.list", {}],
  ["workflows.list", {}],
  ["workflows.get", { id: "composed" }],
  ["config.get", {}],
  ["plans.list", {}],
  ["inputs.list", {}],
  ["triggers.list", {}],
  ["ui.views.list", {}],
  ["memory.list", {}],
];
const WATCHES = [
  {},
  { methods: ["run.changed", "step.changed", "event.appended"] },
  { methods: ["triggers.changed", "peers.changed", "ui.changed", "hooks.changed", "memory.changed"] },
];

/** A socket as a client has it open: greeted, subscribed to everything there is, and asked something. */
async function watching(client) {
  const socket = await client.socket();
  await socket.ask("hello", HELLO);
  for (const params of WATCHES) await socket.ask("subscribe", params);
  await socket.ask("runs.list", { limit: 5 });
  return socket;
}

/** One hook that the owner has trusted, for the start and the end of every run. */
function withHook(workspace, home, text) {
  const command = { program: hookProgram(home, text), interpreter: "/bin/sh" };
  configure(workspace, (config) => {
    config.version = 3;
    config.hooks = { list: [{ id: "observer", event: ["run.started", "run.finished"], command }] };
  });
  trustHook(workspace, home, "daemon/observer");
}

const STAND_IN = fileURLToPath(
  new URL("../../../packages/agents/test/fixtures/claude-sdk-stand-in.mjs", import.meta.url),
);

/** A coordinator whose agent is the stand-in for Claude, and asks for one thing in each turn. */
function withCoordinator(workspace, home) {
  const [claude, script] = [join(home, "claude"), join(home, "script")];
  const reads = { server: "orrery-coordinator", name: "list_runs", arguments: { limit: 2 } };
  writeFileSync(script, `mcpcall ${JSON.stringify(reads)}`);
  const signedIn = { loggedIn: true, authMethod: "oauth_token", apiProvider: "firstParty" };
  const program = `#!/bin/sh
if [ "$1" = "--version" ]; then echo "2.1.357 (Claude Code)"; exit 0; fi
if [ "$1" = "auth" ]; then echo '${JSON.stringify(signedIn)}'; exit 0; fi
STAND_IN_INIT_SDK=1 STAND_IN_SCRIPT_FILE='${script}' exec '${process.execPath}' '${STAND_IN}' "$@"
`;
  writeFileSync(claude, program, { mode: 0o755 });
  configure(workspace, (config) => {
    config.agents.push({ id: "standin", type: "acp", driver: "claude-agent-sdk", command: claude });
    config.coordinator = { agent: "standin" };
  });
}

/** What a browser sends with every request of the dashboard's page. */
const page = ({ host, port }) => ({
  origin: `http://${host}:${port}`,
  "x-orrery-dashboard": "1",
  "content-type": "application/json",
  "sec-fetch-site": "same-origin",
});

/** Hold a stream of the dashboard open until `over`. The connection then breaks, as when a tab is closed. */
const streaming = ({ send }, headers, over) =>
  send({
    ...{ method: "GET", path: "/dashboard/api/events", headers },
    leave(sent) {
      sent.once("response", ({ statusCode }) => {
        if (statusCode !== 200) sent.destroy(new Error(`the stream was refused: ${statusCode}`));
        void over.then(() => sent.destroy());
      });
      sent.end();
    },
  });

/** Two agents that work side by side and write to each other. */
function withPeers(workspace, home) {
  const step = (id) => ({
    type: "agent",
    agent: { id },
    prompt: "Work with your peer.",
    produces: [{ kind: "note", name: "note", path: `.orrery/peers/{{ run.id }}/${id}.md` }],
    collaboration: { group: "builders", can: ["discover", "send", "receive"], inboxTurns: 0 },
  });
  const branches = {
    asks: { graph: line({ asks: step("asks") }) },
    answers: { graph: line({ answers: step("answers") }) },
  };
  const peers = {
    id: "peers",
    name: "peers",
    version: "1",
    ...line({ both: { type: "parallel", concurrency: 2, branches } }),
  };
  writeFileSync(join(workspace, "workflows/peers.yaml"), JSON.stringify(peers, undefined, 2));
  const read = [
    { tool: "inbox_wait", arguments: { timeout_ms: 20_000 }, stopOnError: true },
    { tool: "inbox_read", stopOnError: true },
    { tool: "inbox_ack", arguments: { message_ids: "{received}", receipt: "{receipt}" }, stopOnError: true },
  ];
  const send = (label, body) => ({
    tool: "peer_send",
    arguments: { to: [`{peer:${label}}`], body },
    stopOnError: true,
  });
  const found = (label) => ({ tool: "peers_list", untilPeer: label, stopOnError: true });
  const turns = {
    asks: [found("answers"), send("answers", "Which port?"), ...read],
    answers: [...read, found("asks"), send("asks", "Port 8080.")],
  };
  configure(workspace, (config) => {
    config.collaboration = { groups: { builders: { maxParticipants: 4 } } };
    for (const [id, calls] of Object.entries(turns))
      config.agents.push({
        id,
        command: process.execPath,
        args: [SCRIPTED, "--log", join(home, `${id}.jsonl`)],
        env: {
          ORRERY_PLAYBOOK_JSON: JSON.stringify({
            mcpOverAcp: true,
            turnCalls: [calls],
            kinds: { note: [{ body: "done" }] },
          }),
        },
        permissions: { default: "allow" },
      });
  });
}

/** The plugin of that name in `plugins/`, and workflows of a single line of `nodes`. */
function withPlugin(workspace, name, workflows) {
  const plugin = join(workspace, `${name}.mjs`);
  cpSync(fileURLToPath(new URL(`plugins/${name}.mjs`, import.meta.url)), plugin);
  configure(workspace, (config) => (config.plugins = [plugin]));
  for (const [id, nodes] of Object.entries(workflows))
    writeFileSync(
      join(workspace, "workflows", `${id}.yaml`),
      JSON.stringify({ id, name: id, version: "1", ...line(nodes) }, undefined, 2),
    );
}

export const loads = {
  "connections of their own": {
    about: "HTTP calls, each with a connection of its own",
    units: { calls: 192 },
    rounds: 20,
    round: ({ client }) =>
      together(192, 8, async (i) => {
        const [method, params] = READS[i % READS.length];
        await client.call(method, params);
      }),
  },
  "kept connections": {
    about: "HTTP calls over connections that are kept, and then closed",
    units: { calls: 192, connections: 8 },
    rounds: 20,
    async round({ client }) {
      const { agent, close } = client.kept(8);
      await together(192, 8, async (i) => {
        const [method, params] = READS[i % READS.length];
        await client.call(method, params, { agent });
      });
      close();
    },
  },
  "watching clients": {
    about: "sockets that subscribe to everything, hear of a run, and close",
    units: { sockets: 12, runs: 1 },
    rounds: 12,
    async round({ client }) {
      const sockets = await Promise.all(Array.from({ length: 12 }, () => watching(client)));
      const runId = await play(client, "composed-child");
      await sockets[0].ask("subscribe", { runId, since: 0 });
      const { subscriptionId } = await sockets[1].ask("subscribe", { runId, since: 1 });
      await sockets[1].ask("unsubscribe", { subscriptionId });
      await wait("what is pushed", () => sockets.every(({ seen }) => seen > 0));
      for (const { socket } of sockets) socket.close(1000, "done");
      await Promise.all(sockets.map(({ closed }) => closed));
    },
  },
  "cut sockets": {
    about: "the same sockets, whose connection breaks without a word",
    units: { sockets: 12, runs: 1 },
    rounds: 12,
    async round({ client }) {
      const sockets = await Promise.all(Array.from({ length: 12 }, () => watching(client)));
      const run = play(client, "composed-child");
      // Half of them go while they are written to.
      for (const { socket } of sockets.slice(6)) socket._socket.resetAndDestroy();
      await run;
      for (const { socket } of sockets) socket.terminate();
      await Promise.all(sockets.map(({ closed }) => closed));
    },
  },
  "deaf clients": {
    about: "sockets that ask for much and never read it, then break",
    units: { sockets: 2 },
    rounds: 8,
    async round({ client }) {
      const sockets = await Promise.all(Array.from({ length: 2 }, () => watching(client)));
      for (const { socket } of sockets) {
        socket._socket.pause();
        for (let i = 0; i < 45; i++) socket.send(JSON.stringify(client.message("config.get", {})));
      }
      await play(client, "composed-child");
      await pause(150);
      for (const { socket } of sockets) socket.terminate();
      await Promise.all(sockets.map(({ closed }) => closed));
    },
  },
  "clients that leave": {
    about: "requests given up before the body, in the middle of it, and before the answer",
    units: { requests: 96 },
    rounds: 20,
    round: ({ client }) =>
      together(96, 8, async (i) => {
        const body = JSON.stringify(client.message(...READS[i % READS.length]));
        const headers = { ...client.headers, "content-length": Buffer.byteLength(body) };
        await client.send({
          headers,
          leave(sent) {
            sent.on("socket", (socket) => socket.on("connect", () => setTimeout(() => sent.destroy(), i % 5)));
            if (i % 3 === 0) sent.flushHeaders();
            else if (i % 3 === 1) sent.write(body.slice(0, 20));
            else sent.end(body);
          },
        });
      }),
  },
  refusals: {
    about: "bad tokens, bad JSON, bodies that are too large, unknown methods, paths and protocols",
    units: { requests: 120 },
    rounds: 20,
    async round({ client }) {
      const { headers, message } = client;
      const post = (body, more = {}) => ({ headers: { ...headers, ...more }, body });
      const requests = [
        post(JSON.stringify(message("runs.list", {})), { authorization: "Bearer nobody" }),
        post(JSON.stringify(message("runs.list", {})), { authorization: "" }),
        post("{"),
        post("[]"),
        post(JSON.stringify(message("nothing.here", {}))),
        post(JSON.stringify(message("runs.get", { runId: "none" }))),
        post(JSON.stringify(message("runs.get", { runId: 7 }))),
        post(JSON.stringify(message("runs.list", { filler: "x".repeat(1_100_000) }))),
        { method: "GET", path: "/nothing", headers },
        { method: "GET", path: "/health" },
        { method: "GET", path: "/" },
        { method: "GET", path: "/socket", headers: { connection: "Upgrade", upgrade: "websocket" } },
      ];
      await together(120, 6, (i) => client.send(requests[i % requests.length]));
      const raw = await client.raw();
      raw.on("error", () => {});
      raw.end("not http at all\r\n\r\n");
      await new Promise((over) => raw.once("close", over).resume());
    },
  },
  "agent runs": {
    about: "runs with an agent's turn from start to end, each followed by a client and read by it",
    units: { runs: 2 },
    rounds: 6,
    round: ({ client }) =>
      together(2, 2, async () => {
        const socket = await client.socket();
        const runId = await start(client, "quick");
        await socket.ask("subscribe", { runId, since: 0 });
        await ends(client, runId);
        await read(client, runId);
        socket.socket.close();
        await socket.closed;
      }),
  },
  "cancelled turns": {
    about: "runs that a person cancels in the middle of the agent's turn",
    units: { runs: 2 },
    rounds: 6,
    round: ({ client }) =>
      together(2, 2, async () => {
        const runId = await start(client, "turn");
        await has(client, runId, "agent.turn.started", 2);
        await pause(500); // What the agent says first is stored with its next event, or when the turn ends.
        await client.call("runs.cancel", { runId, reason: "No longer needed." });
        await ends(client, runId);
      }),
  },
  "answered questions": {
    about: "runs that wait for a person, who accepts, refuses or cancels, with and without a retry key",
    units: { runs: 4 },
    rounds: 6,
    round: ({ client, round }) =>
      together(4, 4, async (i) => {
        const key = i % 2 === 0 ? { idempotencyKey: `run ${round} ${i}` } : {};
        const runId = await start(client, "item", key);
        if (i % 2 === 0) await start(client, "item", key);
        const { id: requestId } = await question(client, runId);
        await has(client, runId, "run.paused");
        if (i % 4 === 0) {
          const { continuation } = await client.ask("runs.get", { runId });
          const command = {
            runId,
            expectedBoundary: continuation.expectedBoundary,
            decision: { requestId, optionId: "approve" },
          };
          await client.ask("runs.continue", { command, retry: { idempotencyKey: `answer ${round} ${i}` } });
        } else if (i % 4 === 1) await client.call("runs.cancel", { runId });
        else await client.call("inputs.answer", { requestId, optionId: i % 4 === 2 ? "approve" : "reject" });
        await ends(client, runId);
      }),
  },
  worktrees: {
    about: "runs in git worktrees of their own",
    units: { runs: 2 },
    rounds: 6,
    prepare(workspace) {
      const repo = join(workspace, "repository");
      repositoryAt(repo);
      configure(workspace, (config) => {
        const worktreeRoot = join(workspace, "worktrees");
        config.workspace = { provider: "git-worktree", repo, worktreeRoot, isolateRoots: true };
      });
    },
    round: ({ client }) => together(2, 2, async () => ends(client, await start(client, "quick"))),
  },
  "failed runs": {
    about: "runs whose agent leaves its deliverable out, resumed, and failed again",
    units: { runs: 2 },
    rounds: 6,
    round: ({ client }) =>
      together(2, 2, async () => {
        const runId = await start(client, "failing");
        await ends(client, runId);
        await client.call("runs.resume", { runId });
        await ends(client, runId);
        await read(client, runId);
      }),
  },
  "composed runs": {
    about: "loops, child runs and parallel items without an agent",
    units: { runs: 2 },
    rounds: 6,
    round: ({ client }) => together(2, 2, () => play(client, "composed")),
  },
  hooks: {
    about: "a hook's process at the start and the end of every run",
    units: { runs: 4 },
    rounds: 6,
    prepare: (workspace, home) => withHook(workspace, home, "cat >/dev/null"),
    round: ({ client }) =>
      together(4, 4, async () => {
        const runId = await play(client, "composed-child");
        await wait("the deliveries", async () => {
          const { deliveries } = await client.ask("hooks.deliveries.list", { runId });
          return deliveries.length === 2 && deliveries.every(({ state }) => state === "succeeded");
        });
      }),
  },
  "plugin steps": {
    about: "steps, gates and observers of a plugin, which ask for everything, throw, and are cancelled",
    units: { runs: 4 },
    rounds: 8,
    prepare: (workspace) =>
      withPlugin(workspace, "steps", {
        "plugin-asks": { asks: { type: "custom:asks" }, through: { type: "custom:through", vars: { seen: "yes" } } },
        "plugin-throws": { throws: { type: "custom:throws" } },
        "plugin-waits": { waits: { type: "custom:waits" } },
      }),
    round: ({ client }) =>
      together(4, 4, async (i) => {
        const runId = await start(client, `plugin-${["asks", "asks", "throws", "waits"][i]}`);
        if (i === 3) {
          await has(client, runId, "step.started", 2);
          await client.call("runs.cancel", { runId });
        }
        await endsAs(client, runId, ["succeeded", "succeeded", "failed", "cancelled"][i]);
      }),
  },
  "plugin places": {
    about: "agents on a plugin's machine, in a place of its own, and its answers to questions",
    units: { runs: 4 },
    rounds: 6,
    prepare(workspace) {
      const ask = (question) => ({ type: "gate", question, options: ["approve", "reject"] });
      const write = {
        ...{ type: "agent", agent: { id: "boxed" }, prompt: "Write a note." },
        produces: [{ kind: "note", name: "note", path: ".orrery/boxed/{{ run.id }}.md" }],
      };
      withPlugin(workspace, "places", {
        "plugin-boxed": { write, ask: ask("Yes?") },
        "plugin-never": { ask: ask("Never?") },
      });
    },
    round: ({ client }) =>
      together(4, 4, async (i) => {
        const runId = await start(client, i < 2 ? "plugin-boxed" : "plugin-never");
        if (i >= 2) {
          await question(client, runId);
          await client.call("runs.cancel", { runId });
        }
        await endsAs(client, runId, i < 2 ? "succeeded" : "cancelled");
      }),
  },
  configuration: {
    about: "the configuration changed and applied, with a client that watches",
    units: { applies: 6 },
    rounds: 10,
    async round({ client, round }) {
      const socket = await watching(client);
      for (let i = 0; i < 6; i++) {
        const { config } = await client.ask("config.get", {});
        const patch = [{ path: "planning.planName", value: `Plan ${(round * 6 + i) % 7}` }];
        await client.ask("config.set", { document: "config", expectedRevision: config.revision, patch });
        const next = await client.ask("config.get", {});
        const fence = { expectedRevision: next.config.revision, expectedGeneration: next.generation.activeGeneration };
        await client.ask("config.apply", fence);
      }
      socket.socket.close();
      await socket.closed;
    },
  },
  drafts: {
    about: "workflow drafts opened, changed, undone, reviewed and dropped",
    units: { drafts: 4 },
    rounds: 8,
    async round({ client }) {
      for (const workflowId of ["gates", "nested", "turn", "loop"]) {
        let { revision } = await client.ask("workflowDrafts.open", { workflowId });
        const step = async (method, params = {}) => {
          const answer = await client.ask(`workflowDrafts.${method}`, {
            workflowId,
            expectedRevision: revision,
            ...params,
          });
          revision = answer.revision ?? revision;
        };
        const gate = { type: "gate", question: "More?", options: ["yes", "no"] };
        await step("apply", { ops: [{ op: "addNode", graph: [], id: "extra", node: gate }] });
        await step("apply", { ops: [{ op: "place", graph: [], id: "extra", x: 10, y: 20 }] });
        await step("undo");
        await step("redo");
        await step("review");
        await step("discard");
      }
    },
  },
  memory: {
    about: "notes added, replaced, pinned, read and forgotten",
    units: { notes: 8 },
    rounds: 8,
    async round({ client, round }) {
      for (let i = 0; i < 8; i++) {
        const text = `Note ${round} of ${i}: ${"tabs and spaces ".repeat(8)}`;
        const { entry } = await client.ask("memory.add", { kind: "convention", text });
        const { entry: second } = await client.ask("memory.supersede", {
          id: entry.id,
          kind: "convention",
          text: `${text}!`,
        });
        await client.call("memory.pin", { id: second.id, reason: "It matters." });
        await client.call("memory.get", { id: second.id });
        await client.call("memory.list", {});
        await client.ask("memory.forget", { id: second.id });
      }
      await client.call("memory.digest", {});
    },
  },
  peers: {
    about: "two agents that write to each other through the peer tools",
    units: { runs: 1, messages: 2 },
    rounds: 6,
    prepare: withPeers,
    async round({ client }) {
      const runId = await start(client, "peers");
      await ends(client, runId);
      const { run } = await client.ask("runs.get", { runId });
      if (run.status !== "succeeded") throw new Error(`the peers' run ${run.status}`);
      for (const method of ["peers.participants.list", "peers.messages.list"]) {
        const { messages = [] } = await client.ask(method, { runId });
        for (const { messageId } of messages) await client.ask("peers.messages.get", { runId, messageId });
      }
    },
  },
  triggers: {
    about: "the lists and lanes of enrolled repositories, read page by page, with a client that watches",
    units: { reads: 60 },
    rounds: 16,
    // The demo's store, whose runs these repositories' lanes name. No daemon is given a token to ask anybody with.
    demo: true,
    prepare: withTriggers,
    async round({ client }) {
      const socket = await watching(client);
      await together(4, 2, async () => {
        const { triggers } = await client.ask("triggers.list", { limit: 100 });
        for (const { bindingId } of triggers) await client.ask("triggers.get", { bindingId, laneLimit: 2 });
        await client.call("triggers.get", { bindingId: "fb-nobody" });
        await client.call("triggers.get", { bindingId: "fb-disabled", laneStates: ["held"], laneLimit: 1 });
      });
      socket.socket.close();
      await socket.closed;
    },
  },
  dashboard: {
    about: "browsers that sign in, hold streams of events open, read, close the streams and sign out",
    units: { browsers: 3, streams: 9, runs: 1 },
    rounds: 10,
    args: ["--dashboard"],
    round: ({ client }) => {
      const run = play(client, "composed-child");
      return together(3, 3, async () => {
        const headers = page(client);
        const ask = (method, path, body) =>
          client.send({ method, path: `/dashboard/api${path}`, headers, body: JSON.stringify(body) });
        const credential = client.headers.authorization.slice("Bearer ".length);
        let signedOut;
        await client.send({
          ...{ path: "/dashboard/api/session", headers },
          leave(sent) {
            sent.once("response", (answer) => (headers.cookie = answer.headers["set-cookie"]?.[0].split(";")[0]));
            sent.end(JSON.stringify({ credential }));
          },
        });
        const closed = new Promise((close) => (signedOut = close));
        const streams = Array.from({ length: 3 }, () => streaming(client, headers, closed));
        const runId = await run;
        for (const method of ["overview", "runs", "attention", "agents", "fleet", "run"]) {
          const params = method === "run" ? { runId } : {};
          const { status, text } = await ask("POST", "/rpc", {
            kind: "request",
            id: 1,
            method: `dashboard.${method}`,
            params,
          });
          if (status !== 200) throw new Error(`dashboard.${method}: ${status} ${text}`);
        }
        signedOut();
        for (const { hungUp } of await Promise.all(streams)) if (/refused/.test(hungUp)) throw new Error(hungUp);
        await ask("DELETE", "/session");
      });
    },
  },
  coordinator: {
    about: "threads with the coordinator's agent, a turn in each, watched and closed",
    units: { threads: 2 },
    rounds: 10,
    prepare: withCoordinator,
    async round({ client }) {
      const socket = await watching(client);
      await socket.ask("subscribe", { methods: ["coordinator.changed"] });
      await together(2, 2, async (i) => {
        const { thread } = await client.ask("coordinator.threads.open", { title: `Thread ${i}` });
        const threadId = thread.id;
        await client.ask("coordinator.send", { threadId, text: "What runs?" });
        await wait("the end of the turn", async () => {
          const { thread: now } = await client.ask("coordinator.threads.get", { threadId });
          return now.lastSeq > 2 && now.runningTurn === undefined;
        });
        await client.ask("coordinator.threads.close", { threadId, reason: "done" });
      });
      socket.socket.close();
      await socket.closed;
    },
  },
  views: {
    about: "views saved, changed, asked for their data, commented on and deleted",
    units: { views: 6 },
    rounds: 12,
    async round({ client }) {
      const socket = await watching(client);
      await together(6, 2, async () => {
        const { view } = await client.ask("ui.views.save", { spec: UI_EXAMPLE_SPEC });
        const viewId = view.id;
        const spec = { ...UI_EXAMPLE_SPEC, title: "Second" };
        await client.ask("ui.views.save", { viewId, expectedRevision: 1, spec });
        await client.call("ui.data.query", { viewId, revision: 2 });
        await client.ask("ui.feedback.add", { viewId, revision: 2, nodeId: "root", text: "Wider, please." });
        await client.ask("ui.views.delete", { viewId });
      });
      socket.socket.close();
      await socket.closed;
    },
  },
};
