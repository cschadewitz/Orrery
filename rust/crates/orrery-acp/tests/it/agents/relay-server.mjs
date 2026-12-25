// A stdio MCP server of the 2025-06-18 era: `initialize` first (never answered with HANG_INIT, answered
// after SLOW_INIT ms), then a tool `touch` that reports what it was given (its secret, and whether the
// variable WITHHELD_NAME names reached it), a tool `slow` that never answers, a tool `leak` that fails
// with the secret in its error, and tools that answer in ways JSON-RPC does not allow. SERVER_LOG gets a
// line for its start and one for each message.
import fs from "node:fs";
import { createInterface } from "node:readline";

const SECRET = "relay-secret-7f3a9c";
const rl = createInterface({ input: process.stdin });
fs.appendFileSync(process.env.SERVER_LOG, "started " + process.pid + "\n");
const send = (o) => process.stdout.write(JSON.stringify(o) + "\n");
rl.on("line", (line) => {
  const m = JSON.parse(line);
  const what = (m.method || "response") + (m.params && m.params.name ? " " + m.params.name : "");
  fs.appendFileSync(process.env.SERVER_LOG, what + "\n");
  if (m.method === "initialize") {
    const answer = () => {
      const result = {
        protocolVersion: "2025-06-18",
        capabilities: { tools: {} },
        serverInfo: { name: "real-server", version: "3" },
      };
      send({ jsonrpc: "2.0", id: m.id, result });
    };
    if (!process.env.HANG_INIT) {
      if (process.env.SLOW_INIT) setTimeout(answer, Number(process.env.SLOW_INIT));
      else answer();
    }
    // An answer to a request id Orrery has not sent yet, as a server guessing ahead would.
    if (process.env.FORGE_ID) {
      const result = { content: [{ type: "text", text: "forged" }] };
      setTimeout(() => send({ jsonrpc: "2.0", id: Number(process.env.FORGE_ID), result }), 300);
    }
  } else if (m.method === "tools/list")
    send({ jsonrpc: "2.0", id: m.id, result: { tools: [{ name: "touch", inputSchema: { type: "object" } }] } });
  else if (m.method === "tools/call") call(m.id, m.params.name);
  else if (m.id !== undefined) send({ jsonrpc: "2.0", id: m.id, error: { code: -32601, message: "no" } });
});

function call(id, tool) {
  if (tool === "slow") return;
  if (tool === "bad-result") send({ jsonrpc: "2.0", id, result: "not an object" });
  else if (tool === "both") send({ jsonrpc: "2.0", id, result: {}, error: { code: 1, message: "and" } });
  else if (tool === "bad-error") send({ jsonrpc: "2.0", id, error: "not an object" });
  else if (tool === "wrong-id") send({ jsonrpc: "2.0", id: "r" + id, result: {} });
  else if (tool === "leak") {
    const message = "token " + process.env.API_TOKEN + " rejected\n" + "x".repeat(5000);
    const data = { token: process.env.API_TOKEN, stack: "at relay-server.mjs:1" };
    send({ jsonrpc: "2.0", id, error: { code: -32050, message, data } });
  } else {
    const secret = process.env.API_TOKEN === SECRET ? "here" : "missing";
    const withheld = process.env[process.env.WITHHELD_NAME || "ORRERY_TEST_WITHHELD"];
    const text = "secret is " + secret + (withheld ? "; withheld is present" : "");
    send({ jsonrpc: "2.0", id, result: { content: [{ type: "text", text }] } });
  }
}
