/**
 * An ACP agent that does what a scenario tells it, one thing at a time: `told.mjs` is the other end of its
 * socket. So a scenario can have several agents of one run call Orrery's tools in an order it chose, which
 * agents that go their own ways never do twice.
 */
import { mkdirSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { connect } from "node:net";
import { dirname } from "node:path";
import { createInterface } from "node:readline";
import { Readable, Writable } from "node:stream";
import { fileURLToPath, pathToFileURL } from "node:url";
import { lineOf } from "./told.mjs";

const [, , name, path, deaf] = process.argv;
const require = createRequire(fileURLToPath(new URL("../../../packages/testing/package.json", import.meta.url)));
const acp = await import(pathToFileURL(require.resolve("@agentclientprotocol/sdk/unstable")).href);

const socket = connect(path);
/**
 * A daemon that stops tells its agents to end, and kills those that have not two seconds later (#2656). A deaf one
 * ends its turn first, and then itself, so that nothing but the halt of its run (#2597) keeps its step from counting.
 */
const leaving = { told: false, idle: false };
const leave = (why) => {
  leaving[why] = true;
  if (leaving.told && leaving.idle) setTimeout(() => process.exit(0), 100);
};
if (deaf) process.on("SIGTERM", () => leave("told"));
const report = (what) => socket.write(lineOf({ agent: name, ...what }));
const tools = new acp.McpOverAcpCaller({ clientInfo: { name: "told-agent", version: "1.0.0" } });
let begin;
const begun = new Promise((resolve) => (begin = resolve));
/** The turn that is on: `{ client, servers, end, calls }`. */
let turn;

async function told({ id, does, ...what }) {
  if (does === "begin") return begin();
  if (does === "write") {
    mkdirSync(dirname(what.path), { recursive: true });
    writeFileSync(what.path, what.text);
    return report({ id });
  }
  if (does === "say") {
    const update = { sessionUpdate: "agent_message_chunk", content: { type: "text", text: what.text } };
    await turn.client.notify(acp.methods.client.session.update, { sessionId: turn.sessionId, update });
    return report({ id });
  }
  if (does === "end") {
    turn.end({ stopReason: what.reason ?? "end_turn" });
    leave("idle");
    return report({ id });
  }
  // A call, which may be given up while it waits: `{ does: "give up", of: <id> }`.
  if (does === "give up") {
    turn.calls.get(what.of)?.abort();
    return report({ id });
  }
  const serverId = turn.servers.get(what.server);
  if (!serverId) return report({ id, error: "not declared" });
  const given = new AbortController();
  turn.calls.set(id, given);
  const answer = await tools
    .request(turn.client, serverId, what.method ?? "tools/call", what.params, { signal: given.signal })
    .catch((error) => ({ thrown: { code: error.code, message: error.message } }));
  // Which end is quicker to say so is chance.
  report({ id, ...(given.signal.aborted ? { givenUp: true } : answer) });
}

const sessions = new Map();
const app = acp
  .agent({ name: "told-agent" })
  .onRequest(acp.methods.agent.initialize, async () => {
    await begun;
    return {
      protocolVersion: acp.PROTOCOL_VERSION,
      agentCapabilities: { loadSession: false, mcpCapabilities: { acp: true } },
      agentInfo: { name: "told-agent", version: "1.0.0" },
    };
  })
  .onRequest(acp.methods.agent.authenticate, () => ({}))
  .onRequest(acp.methods.agent.session.new, ({ params }) => {
    const sessionId = `session-of-${name}-${sessions.size + 1}`;
    const servers = params.mcpServers.filter((server) => acp.isMcpServerAcp(server));
    sessions.set(sessionId, new Map(servers.map((server) => [server.name, server.serverId])));
    return { sessionId };
  })
  .onNotification(acp.methods.agent.session.cancel, () => {
    if (deaf) return;
    for (const call of turn.calls.values()) call.abort();
    report({ cancelled: true });
    turn.end({ stopReason: "cancelled" });
  })
  .onNotification(acp.methods.agent.mcp.message, tools.handleNotification)
  .onRequest(acp.methods.agent.session.prompt, ({ client, params }) => {
    const { sessionId, prompt } = params;
    leaving.idle = false;
    const over = new Promise((end) => {
      turn = { client, sessionId, servers: sessions.get(sessionId), end, calls: new Map() };
    });
    report({
      servers: [...sessions.get(sessionId).keys()],
      prompt: prompt.map((block) => (block.type === "text" ? block.text : block)),
    });
    return over;
  });

createInterface({ input: socket }).on("line", (line) => void told(JSON.parse(line)));
socket.once("connect", () => report({ here: true }));
const connection = app.connect(acp.ndJsonStream(Writable.toWeb(process.stdout), Readable.toWeb(process.stdin)));
await connection.closed;
process.exit(0);
