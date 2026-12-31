// An ACP agent that asks one permission in each prompt, reports activity until it is answered, and ends
// the turn on an answer to that very ask or on `session/cancel`.
import { createInterface } from "node:readline";

const rl = createInterface({ input: process.stdin });
const send = (message) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\n");
const reply = (id, result) => send({ id, result });
let sequence = 0,
  prompt,
  heartbeat;
const requests = new Map();
rl.on("line", (line) => {
  const message = JSON.parse(line);
  if (message.method === "initialize")
    reply(message.id, {
      protocolVersion: message.params.protocolVersion,
      agentCapabilities: { loadSession: false },
      agentInfo: { name: "permission-lifetime-fixture", version: "1" },
    });
  else if (message.method === "session/new") reply(message.id, { sessionId: "fixture-session" });
  else if (message.method === "session/prompt") {
    prompt = message.id;
    const requestId = "permission-" + ++sequence;
    requests.set(requestId, message.id);
    send({
      id: requestId,
      method: "session/request_permission",
      params: {
        sessionId: "fixture-session",
        toolCall: { toolCallId: "same-provider-tool-id", title: "Synthetic fixture only", kind: "execute" },
        options: [
          { optionId: "once", name: "Allow once", kind: "allow_once" },
          { optionId: "deny", name: "Deny", kind: "reject_once" },
        ],
      },
    });
    heartbeat = setInterval(
      () =>
        send({
          method: "session/update",
          params: {
            sessionId: "fixture-session",
            update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "synthetic activity" } },
          },
        }),
      25,
    );
  } else if (message.method === "session/cancel") {
    clearInterval(heartbeat);
    if (prompt !== undefined) reply(prompt, { stopReason: "cancelled" });
    prompt = undefined;
  } else if (message.id !== undefined && requests.has(message.id) && message.result !== undefined) {
    const originalPrompt = requests.get(message.id);
    requests.delete(message.id);
    if (prompt === originalPrompt && message.result.outcome?.outcome === "selected") {
      clearInterval(heartbeat);
      reply(prompt, { stopReason: "end_turn" });
      prompt = undefined;
    }
  }
});
