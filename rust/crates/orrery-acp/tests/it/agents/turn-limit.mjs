// An ACP agent that answers `end_turn` even to `session/cancel`. It answers the prompt "quick" at once.
import { createInterface } from "node:readline";

const rl = createInterface({ input: process.stdin });
const reply = (id, result) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id, result }) + "\n");
let prompt;
rl.on("line", (line) => {
  const message = JSON.parse(line);
  if (message.method === "initialize")
    reply(message.id, {
      protocolVersion: message.params.protocolVersion,
      agentCapabilities: { loadSession: false },
      agentInfo: { name: "turn-limit-fixture", version: "1" },
    });
  else if (message.method === "session/new") reply(message.id, { sessionId: "fixture-session" });
  else if (message.method === "session/prompt") {
    if (message.params.prompt[0].text === "quick") reply(message.id, { stopReason: "end_turn" });
    else prompt = message.id;
  } else if (message.method === "session/cancel") reply(prompt, { stopReason: "end_turn" });
});
