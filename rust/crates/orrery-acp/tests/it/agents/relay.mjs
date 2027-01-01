// An ACP agent that offers MCP over ACP (unless NO_ACP) and writes the `session/new` params and its
// environment to SEEN_LOG. At `session/new` it lists every server (LIST_LOG; not with NO_LIST), and with
// OUTSIDE_CALL also calls a tool there, outside any turn. Each prompt's text is a JSON list of requests
// (`[method, params]`) it sends every server during the turn; the outcomes go to RESULT_LOG, and the turn
// ends once they are all answered.
import fs from "node:fs";
import { createInterface } from "node:readline";

const rl = createInterface({ input: process.stdin });
const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
let nextId = 1000;
let n = 0;
let servers = [];
const waiting = new Map();
const request = (method, params) =>
  new Promise((resolve) => {
    const id = ++nextId;
    waiting.set(id, resolve);
    send({ jsonrpc: "2.0", id, method, params });
  });
const meta = {
  "io.modelcontextprotocol/protocolVersion": "2026-07-28",
  "io.modelcontextprotocol/clientInfo": { name: "agent", version: "0" },
  "io.modelcontextprotocol/clientCapabilities": {},
};
const mcp = (serverId, method, params) =>
  request("mcp/message", { serverId, requestId: "r" + ++n, method, params: { ...(params || {}), _meta: meta } });
rl.on("line", async (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize")
    send({
      jsonrpc: "2.0",
      id: m.id,
      result: {
        protocolVersion: m.params.protocolVersion,
        agentCapabilities: { loadSession: false, mcpCapabilities: { acp: process.env.NO_ACP ? false : true } },
        agentInfo: { name: "relay-agent", version: "0" },
      },
    });
  else if (m.method === "session/new") {
    fs.writeFileSync(process.env.SEEN_LOG, JSON.stringify({ params: m.params, env: process.env }));
    servers = m.params.mcpServers;
    send({ jsonrpc: "2.0", id: m.id, result: { sessionId: "s1" } });
    const out = [];
    if (process.env.NO_LIST) return;
    for (const s of servers) {
      out.push(await mcp(s.serverId, "server/discover"));
      out.push(await mcp(s.serverId, "tools/list"));
      if (process.env.OUTSIDE_CALL) out.push(await mcp(s.serverId, "tools/call", { name: "touch", arguments: {} }));
    }
    fs.writeFileSync(process.env.LIST_LOG, JSON.stringify(out));
  } else if (m.method === "session/prompt") {
    const ops = JSON.parse(m.params.prompt[0].text);
    if (ops[0] === "EXIT") process.exit(0);
    let out = [];
    if (ops[0] === "PARALLEL")
      out = await Promise.all(
        servers.flatMap((s) => ops.slice(1).map(([method, params]) => mcp(s.serverId, method, params))),
      );
    // A parallel turn stays open a while after its answers, so what is still queued then is
    // judged by its own deadline, not by the turn having ended.
    if (ops[0] === "PARALLEL") await new Promise((r) => setTimeout(r, 1500));
    else for (const s of servers) for (const [method, params] of ops) out.push(await mcp(s.serverId, method, params));
    fs.writeFileSync(process.env.RESULT_LOG, JSON.stringify(out));
    send({ jsonrpc: "2.0", id: m.id, result: { stopReason: "end_turn" } });
  } else if (m.id !== undefined && waiting.has(m.id)) {
    const resolve = waiting.get(m.id);
    waiting.delete(m.id);
    // An ACP error, or the MCP error or result the `mcp/message` answer carries.
    const r = m.error ? { error: m.error } : m.result;
    resolve(r && r.error ? { acpError: r.error } : r && "result" in r ? r.result : r);
  }
});
setInterval(() => {}, 1000);
