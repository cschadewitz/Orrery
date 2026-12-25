// An ACP agent that completes the handshake and then wedges: `session/prompt` is never answered. By
// default `session/cancel` is ignored; with COOPERATIVE it ends the pending turn with `cancelled`, and
// with IGNORE_TERM the process also shrugs off SIGTERM.
import { createInterface } from "node:readline";

const rl = createInterface({ input: process.stdin });
const reply = (id, result) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id, result }) + "\n");
let pendingPrompt;
rl.on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize")
    reply(m.id, {
      protocolVersion: m.params.protocolVersion,
      agentCapabilities: { loadSession: false },
      agentInfo: { name: "wedged", version: "0" },
    });
  else if (m.method === "session/new") reply(m.id, { sessionId: "s1" });
  else if (m.method === "session/prompt") pendingPrompt = m.id;
  else if (m.method === "session/cancel" && process.env.COOPERATIVE && pendingPrompt !== undefined)
    reply(pendingPrompt, { stopReason: "cancelled" });
});
if (process.env.IGNORE_TERM) process.on("SIGTERM", () => {});
setInterval(() => {}, 1000);
