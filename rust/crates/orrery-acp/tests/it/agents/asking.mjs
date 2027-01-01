// An ACP agent that, in each prompt, asks the form in ASK of session ASK_SESSION (its own unless set),
// and reports what `initialize` offered and the answer it got in one message.
import { createInterface } from "node:readline";

const rl = createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
let caps;
let promptId;
rl.on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize") {
    caps = m.params.clientCapabilities;
    send({
      id: m.id,
      result: {
        protocolVersion: m.params.protocolVersion,
        agentCapabilities: {},
        agentInfo: { name: "asker", version: "0" },
      },
    });
  } else if (m.method === "session/new") send({ id: m.id, result: { sessionId: "s1" } });
  else if (m.method === "session/prompt") {
    promptId = m.id;
    send({
      id: 900,
      method: "elicitation/create",
      params: { sessionId: process.env.ASK_SESSION || "s1", toolCallId: "tc-1", ...JSON.parse(process.env.ASK) },
    });
  } else if (m.id === 900) {
    const text = JSON.stringify({ caps, result: m.result, error: m.error && m.error.code });
    send({
      method: "session/update",
      params: { sessionId: "s1", update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } },
    });
    setTimeout(() => send({ id: promptId, result: { stopReason: "end_turn" } }), 20);
  }
});
setInterval(() => {}, 1000);
