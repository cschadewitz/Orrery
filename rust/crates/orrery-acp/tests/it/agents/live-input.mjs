// An ACP agent that asks one permission in each prompt, always for the same tool call, and ends the turn on
// the answer, which it sends back as text, or on `session/cancel`. LOAD offers `session/load`, which
// FAIL_LOAD makes fail; DIE has it exit shortly after it asked.
import { createInterface } from "node:readline";

const rl = createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
let prompt;
let session;
let generation = 0;
rl.on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize") {
    const agentCapabilities = { loadSession: process.env.LOAD === "1" };
    send({ id: m.id, result: { protocolVersion: m.params.protocolVersion, agentCapabilities } });
  } else if (m.method === "session/new") {
    session = "fresh";
    send({ id: m.id, result: { sessionId: session } });
  } else if (m.method === "session/load") {
    if (process.env.FAIL_LOAD) send({ id: m.id, error: { code: -32602, message: "unavailable" } });
    else {
      session = m.params.sessionId;
      send({ id: m.id, result: {} });
    }
  } else if (m.method === "session/prompt") {
    prompt = m.id;
    generation++;
    send({
      id: "ask-" + generation,
      method: "session/request_permission",
      params: {
        sessionId: session,
        toolCall: { toolCallId: "same-tool", title: "Execute?", kind: "execute" },
        options: [
          { optionId: "yes", name: "Allow", kind: "allow_once" },
          { optionId: "no", name: "Deny", kind: "reject_once" },
        ],
      },
    });
    if (process.env.DIE) setTimeout(() => process.exit(1), 100);
  } else if (m.method === "session/cancel") {
    if (prompt !== undefined) send({ id: prompt, result: { stopReason: "cancelled" } });
    prompt = undefined;
  } else if (typeof m.id === "string" && m.id.startsWith("ask-") && m.result && prompt !== undefined) {
    const content = { type: "text", text: JSON.stringify(m.result) };
    send({
      method: "session/update",
      params: { sessionId: session, update: { sessionUpdate: "agent_message_chunk", content } },
    });
    send({ id: prompt, result: { stopReason: "end_turn" } });
    prompt = undefined;
  }
});
