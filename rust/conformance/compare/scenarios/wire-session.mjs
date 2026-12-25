/** The token an agent's own tool server gets: what it opens, what it opens nowhere else, and when it ends. */
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { StdioMcpClient } from "../../../../packages/testing/dist/scripted-agent/stdio-mcp.js";
import { everyFeature } from "../features.mjs";
import { needsPosix } from "../systems.mjs";
import { HELLO, auditOf, credentialsOf, send } from "./wire-auth.mjs";

export const about = "session tokens: peer tools through a stdio server, refused anywhere else, gone with the session";
export const env = everyFeature;

const SCRIPTED = fileURLToPath(new URL("../../../../packages/testing/dist/scripted-agent/main.js", import.meta.url));
const PROXY = "127.0.0.2";
const CALL = "peers.tool.call";
const LIST = "session.tools.list";

const step = (id, can) => ({
  type: "agent",
  name: id,
  agent: { id },
  prompt: "Work with your peer.",
  produces: [{ kind: "note", name: "note", path: `.orrery/peers/${id}.md` }],
  collaboration: { group: "builders", can, inboxTurns: 0 },
});
const branch = (node, ready) => ({
  graph: {
    start: "start",
    nodes: { start: { type: "start" }, ...(ready && { ready }), work: node, done: { type: "end" } },
    edges: [
      ...(ready ? [{ from: "start", to: "ready" }] : []),
      { from: ready ? "ready" : "start", to: "work" },
      { from: "work", to: "done" },
    ],
  },
});
const WORKFLOW = {
  id: "wire-side",
  name: "Side by side",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    both: {
      type: "parallel",
      // One at a time, and a branch that waits for a person gives way: so bob comes after alice each time.
      concurrency: 1,
      branches: {
        bob: branch(step("bob", ["receive"]), { type: "gate", question: "Begin?", options: ["yes"] }),
        alice: branch(step("alice", ["discover", "send", "receive"])),
      },
    },
    done: { type: "end", outcome: "success" },
  },
  edges: [
    { from: "start", to: "both" },
    { from: "both", to: "done" },
  ],
};

/** Runs an agent and keeps what it is given. When the daemon ends this, the agent and its tool server end too. */
const KEPT =
  'exec 3<&0; tee -a "$0" <&3 | "$@" 3<&- & agent=$!; trap "kill $agent" TERM INT HUP; wait $agent; exec 3<&-';

/** Agents that take no part by themselves: their turn stays open, and what they are given is kept. */
export function prepare(workspace, home) {
  needsPosix("its agents are started through a shell");
  writeFileSync(join(workspace, "wire-side.yaml"), JSON.stringify(WORKFLOW));
  const playbook = { stdioMcp: true, kinds: { note: [{ delayMs: 600_000, body: "never" }] } };
  const agents = ["alice", "bob"].map((id) => ({
    id,
    command: "/bin/sh",
    args: ["-c", KEPT, join(home, `${id}.jsonl`), process.execPath, SCRIPTED],
    env: { ORRERY_PLAYBOOK_JSON: JSON.stringify(playbook) },
    permissions: { default: "allow" },
  }));
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8")
    .replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, "wire-side.yaml")}\n`)
    .replace(/^agents:\n/m, `agents:\n${agents.map((agent) => `  - ${JSON.stringify(agent)}\n`).join("")}`)
    .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n");
  writeFileSync(config, `${text}\ncollaboration: ${JSON.stringify({ groups: { builders: {} } })}\n`);
}

/** A run whose two agents have their turns open, and the peer tools as each may use them. */
export async function seated(daemon, home, as) {
  const { record } = daemon;
  const at = (localAddress = "127.0.0.1") => ({ host: "127.0.0.1", port: daemon.url.port, localAddress });
  /** What an agent was told to start beside itself, once its turn is open. */
  const servers = async (id) => {
    const file = join(home, `${id}.jsonl`);
    for (const end = Date.now() + 60_000; Date.now() < end; await new Promise((next) => setTimeout(next, 50))) {
      const lines = existsSync(file) ? readFileSync(file, "utf8").split("\n").slice(0, -1) : [];
      const said = lines.map((line) => JSON.parse(line));
      if (said.some(({ method }) => method === "session/prompt"))
        return said.findLast(({ method }) => method === "session/new").params.mcpServers;
    }
    throw new Error(`${id} was given nothing to do`);
  };
  const tokenOf = (list) => list[0].env.find(({ name }) => name === "ORRERY_SESSION_TOKEN").value;
  // A start is answered once the whole run waits for a person, which this one never does.
  const { runId } = await daemon.must(
    "runs.admit",
    { workflowId: "wire-side", vars: {}, idempotencyKey: "seated" },
    as,
  );
  const given = { alice: await servers("alice") };
  const asked = await daemon.until("inputs.list", {}, ({ inputs }) =>
    inputs.some(({ question }) => question === "Begin?"),
  );
  const gate = asked.result.inputs.find(({ question }) => question === "Begin?");
  // This too is answered only when bob is done.
  const answer = { requestId: gate.id, runId: gate.runId, optionId: "yes" };
  const answered = daemon.call("inputs.answer", answer, { ...as, quiet: true }).catch(() => {});
  given.bob = await servers("bob");
  for (const [id, list] of Object.entries(given))
    record(
      `what ${id} is told to start`,
      list.map(({ name, args, env: variables }) => ({ name, args: args.slice(-3), env: variables })),
    );
  const { result } = await daemon.call("peers.participants.list", { runId }, as);
  const idOf = (label) => result.participants.find((one) => one.label === label).participantId;

  /** A request to the one place that takes such a token. */
  const ask = async (step, token, { method = LIST, params, body, headers = {}, connect = at(), by, path } = {}) => {
    const answer = await send(connect, {
      method: by ?? "POST",
      path: path ?? "/session-rpc",
      headers: { "content-type": "application/json", ...(token && bearer(token)), ...headers },
      body: body ?? request(method, params),
    }).answer;
    if (step) record(step, answer);
    return answer;
  };
  let callId = 0;
  const tool = (step, token, name, args = {}) =>
    ask(step, token, { method: CALL, params: { tool: name, callId: `call-${++callId}`, arguments: args } });
  return { runId, answered, given, alice: tokenOf(given.alice), bob: tokenOf(given.bob), idOf, at, ask, tool };
}

/**
 * Both leave, and the run is over. One after the other, and each only when the daemon has done with what the one
 * before left it: ended together, what is written down first is a matter of the moment. The run rests once alice is
 * gone, waits for bob as if a person had to begin that part, and is cancelled by itself.
 */
export async function leave(daemon, { runId, answered }, as) {
  const ask = async (method, params) => (await daemon.call(method, params, { ...as, quiet: true })).result;
  const until = async (done) => {
    for (const end = Date.now() + 60_000; Date.now() < end; await new Promise((next) => setTimeout(next, 50)))
      if (await done()) return;
    throw new Error("the run of alice and bob does not end");
  };
  const seat = async (label) =>
    (await ask("peers.participants.list", { runId })).participants.find((one) => one.label === label);
  const go = async (label) => {
    await ask("runs.cancel", { runId: (await seat(label)).runId });
    await until(async () => (await seat(label)).state === "closed");
  };
  await go("alice");
  await until(async () => (await ask("runs.get", { runId })).run.status === "waiting");
  await go("bob");
  await answered;
  await ask("runs.cancel", { runId });
  await daemon.until("runs.get", { runId }, ({ run: { status } }) => status === "cancelled" || status === "failed");
}

const bearer = (token) => ({ authorization: `Bearer ${token}` });
const request = (method, params = {}) => JSON.stringify({ kind: "request", id: "one", method, params });

export async function session({ start, attempt, workspace, home, cli }) {
  let daemon = await start();
  const { record } = daemon;
  const audit = auditOf(daemon);
  const { issue } = credentialsOf(daemon, env);
  const owner = await issue("owner", { preset: "owner" });
  const as = { as: owner.token };
  const seats = await seated(daemon, home, as);
  const { given, alice, bob, idOf, at, ask, tool } = seats;

  // Its tools are those its step may use, and it speaks as nobody else.
  await ask("alice's tools", alice);
  await ask("bob's tools", bob);
  await tool("alice sees who is there", alice, "peers_list");
  await tool("bob may not", bob, "peers_list");
  await tool("nor write", bob, "peer_send", { to: [idOf("alice")], body: "Hello." });
  await tool("alice writes", alice, "peer_send", { to: [idOf("bob")], body: "Which port?\nThe second." });
  await tool("alice writes as bob", alice, "peer_send", { to: [idOf("alice")], body: "Hello.", from: idOf("bob") });
  await tool("alice reads bob's", alice, "inbox_read", { participant: idOf("bob") });
  await tool("alice reads her own", alice, "inbox_read");
  await tool("bob waits", bob, "inbox_wait", { timeout_ms: 20_000 });
  const read = await tool("bob reads", bob, "inbox_read");
  const letter = JSON.parse(read.body.result.text);
  const receipt = {
    message_ids: letter.messages.map((one) => one.message_id ?? one.messageId),
    receipt: letter.receipt,
  };
  await tool("bob has read it", bob, "inbox_ack", receipt);
  await tool("and says so again", bob, "inbox_ack", receipt);
  await tool("a tool there is not", alice, "shell");
  await tool("alice waits for nothing", alice, "inbox_wait", { timeout_ms: 100 });
  await audit("tools called");

  // Whatever is not a call of its own is refused as one unknown token is.
  await ask("no token", undefined);
  await ask("the owner's credential", owner.token);
  const [prefix, aliceId, aliceSecret] = alice.split(".");
  const [, bobId, bobSecret] = bob.split(".");
  await ask("one's id and another's secret", [prefix, aliceId, bobSecret].join("."));
  await ask("and the other way round", [prefix, bobId, aliceSecret].join("."));
  await ask("an unknown token", [prefix, "stk_AAAAAAAAAAAA", "A".repeat(43)].join("."));
  for (const method of ["hello", "runs.list", "peers.participants.list", "peers.send", "nothing"])
    await ask(`the method ${method}`, alice, { method });
  await ask("a query", alice, { path: "/session-rpc?x=1" });
  await ask("a page's", alice, { headers: { origin: daemon.url.origin } });
  for (const header of ["x-forwarded-for", "forwarded", "x-real-ip", "tailscale-user-login"])
    await ask(`relayed, by ${header}`, alice, { headers: { [header]: "for=203.0.113.9" } });
  await ask("from another address of this machine", alice, { connect: at("127.0.0.3") });
  await ask("by another scheme", undefined, { headers: { authorization: `Basic ${alice}` } });
  await ask("in the subprotocol", undefined, { headers: { "sec-websocket-protocol": `orrery.bearer.${alice}` } });
  for (const by of ["GET", "PUT", "OPTIONS"]) await ask(`by ${by}`, alice, { by });
  await ask("no JSON", alice, { body: "{" });
  await ask("not a request", alice, { body: "{}" });
  await ask("too much", alice, { body: request(LIST, { more: "x".repeat(70_000) }) });
  await ask("the list with parameters", alice, { params: { more: 1 } });
  await ask("a call without its id", alice, { method: CALL, params: { tool: "inbox_read", arguments: {} } });
  await ask("as plain text", alice, { headers: { "content-type": "text/plain" } });
  await audit("refused");

  // And it is nothing anywhere else.
  for (const method of ["hello", "runs.list", LIST, CALL])
    await daemon.call(method, method === "hello" ? HELLO : {}, { as: alice });
  const leaked = async (step, options) => {
    const socket = await daemon.socket(step, options);
    socket?.close();
  };
  await leaked("a socket by bearer", { headers: bearer(alice) });
  await leaked("a socket by subprotocol", { protocols: ["orrery.v1", `orrery.bearer.${alice}`] });
  await ask("still good where it belongs", alice);
  await audit("elsewhere");

  // The server the agent would start, started by hand.
  const { command, args, env: variables } = given.alice[0];
  const named = Object.fromEntries(variables.map(({ name, value }) => [name, value]));
  const server = new StdioMcpClient({ command, args, env: named });
  record("its tools over stdio", await server.start());
  record("a call over stdio", await server.callTool("inbox_read", {}));
  record("a refused one", await server.callTool("inbox_read", { participant: idOf("bob") }));
  for (const [step, more, ...line] of [
    ["with no token", { ORRERY_DAEMON_URL: named.ORRERY_DAEMON_URL }],
    ["with no daemon", { ORRERY_SESSION_TOKEN: "orsess1.stk_x.y" }],
    ["for a daemon elsewhere", { ...named, ORRERY_DAEMON_URL: "http://10.0.0.2:6722" }],
    ["for a daemon over https", { ...named, ORRERY_DAEMON_URL: "https://daemon.example:6722" }],
    ["with the flag off", { ...named, ORRERY_EXPERIMENTAL: "", ORRERY_INCUBATING: "" }],
    ["with another variable", named, "--token-env", "ORRERY_SESSION_TOKEN"],
    ["for tools there are not", named, "--toolset", "nothing"],
  ])
    record(`the server ${step}`, await cli(["mcp", "--toolset", "peers", ...line], { ...env, ...more }));

  // The run's end is the token's.
  await leave(daemon, seats, as);
  for (const [name, token] of Object.entries({ alice, bob })) {
    for (const end = Date.now() + 10_000; Date.now() < end; await new Promise((next) => setTimeout(next, 50)))
      if ((await ask(undefined, token)).status === 401) break;
    await ask(`${name}'s tools once the run ended`, token);
    await tool(`${name} reads once the run ended`, token, "inbox_read");
  }
  record("over stdio once the run ended", await server.callTool("inbox_read", {}));
  server.close();
  await audit("ended");
  await daemon.stop();

  // Behind a proxy, what comes from the proxy's address may be from anywhere, and what does not went around it.
  daemon = await start({ args: ["--trusted-proxy", PROXY] });
  const to = (localAddress) => ({ host: "127.0.0.1", port: daemon.url.port, localAddress });
  const proxied = auditOf(daemon);
  for (const address of [PROXY, "127.0.0.1"])
    await ask(`with a proxy, from ${address}`, alice, { connect: to(address) });
  await proxied("behind a proxy");
  await daemon.stop();

  // With peers off such a workflow is refused, and without one there is no such place.
  const off = { env: { ...env, ORRERY_EXPERIMENTAL: "", ORRERY_INCUBATING: "" } };
  await attempt("a workflow of peers where they are off", ["--port", "0", "--cwd", workspace], off);
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8").replace(/^collaboration: .*\n/m, "");
  writeFileSync(config, text.replace(/^ {2}- .*wire-side\.yaml\n/m, ""));
  daemon = await start(off);
  await ask("where peers are off", alice, { connect: to("127.0.0.1") });
  await daemon.stop();
}
