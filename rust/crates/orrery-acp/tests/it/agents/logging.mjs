// An ACP agent that writes each method it is sent to METHOD_LOG before answering it.
import fs from "node:fs";
import { createInterface } from "node:readline";

const rl = createInterface({ input: process.stdin });
const reply = (id, result) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id, result }) + "\n");
rl.on("line", (line) => {
  const m = JSON.parse(line);
  fs.appendFileSync(process.env.METHOD_LOG, m.method + "\n");
  if (m.method === "initialize")
    reply(m.id, {
      protocolVersion: m.params.protocolVersion,
      agentCapabilities: { loadSession: true },
      agentInfo: { name: "log", version: "0" },
    });
  else if (m.method === "session/new") reply(m.id, { sessionId: "s1" });
  // A load that fails, slowly.
  else if (m.method === "session/load")
    setTimeout(
      () =>
        process.stdout.write(
          JSON.stringify({ jsonrpc: "2.0", id: m.id, error: { code: -32603, message: "gone" } }) + "\n",
        ),
      50,
    );
});
setInterval(() => {}, 1000);
