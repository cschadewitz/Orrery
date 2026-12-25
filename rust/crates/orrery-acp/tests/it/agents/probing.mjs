// An ACP agent that performs the operations in OPS one after another in each turn, `fs/*` requests and
// permission asks, and writes what came back for each to RESULT_LOG. With EAGER it also performs them all
// at once as soon as it has answered `session/new`, into EAGER.
import fs from "node:fs";
import { createInterface } from "node:readline";

const rl = createInterface({ input: process.stdin });
const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
const ops = JSON.parse(process.env.OPS);
let nextId = 1000;
const waiting = new Map();
const request = (method, params) =>
  new Promise((resolve) => {
    const id = ++nextId;
    waiting.set(id, resolve);
    send({ jsonrpc: "2.0", id, method, params: { sessionId: "s1", ...params } });
  });
const perform = (op, at) => {
  if (op.write !== undefined) return request("fs/write_text_file", { path: op.write, content: op.content });
  if (op.read !== undefined) return request("fs/read_text_file", { path: op.read });
  const locations = (op.paths || []).map((path) => ({ path }));
  return request("session/request_permission", {
    toolCall: { toolCallId: "t" + (at + 1), title: op.title, kind: op.ask, locations },
    options: [
      { optionId: "allow", name: "Allow", kind: "allow_once" },
      { optionId: "reject", name: "Reject", kind: "reject_once" },
    ],
  });
};
rl.on("line", async (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize") {
    const agentInfo = { name: "prober", version: "0" };
    const result = { protocolVersion: m.params.protocolVersion, agentCapabilities: { loadSession: false }, agentInfo };
    send({ jsonrpc: "2.0", id: m.id, result });
  } else if (m.method === "session/new") {
    send({ jsonrpc: "2.0", id: m.id, result: { sessionId: "s1" } });
    if (process.env.EAGER) fs.writeFileSync(process.env.EAGER, JSON.stringify(await Promise.all(ops.map(perform))));
  } else if (m.method === "session/prompt") {
    const results = [];
    for (const [at, op] of ops.entries()) results.push(await perform(op, at));
    fs.writeFileSync(process.env.RESULT_LOG, JSON.stringify(results));
    send({ jsonrpc: "2.0", id: m.id, result: { stopReason: "end_turn" } });
  } else if (m.id !== undefined && waiting.has(m.id)) {
    const resolve = waiting.get(m.id);
    waiting.delete(m.id);
    resolve(m.error ? { error: m.error.data } : { result: m.result });
  }
});
setInterval(() => {}, 1000);
