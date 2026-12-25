// Claims to be the agent NAME, and writes every method it is sent, with its session and its title, to LOG.
import { appendFileSync } from "node:fs";
import { createInterface } from "node:readline";

const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
createInterface({ input: process.stdin }).on("line", (line) => {
  const m = JSON.parse(line);
  const { sessionId = null, title = null, protocolVersion } = m.params;
  appendFileSync(process.env.LOG, JSON.stringify([m.method, sessionId, title]) + "\n");
  if (m.method === "initialize")
    send({
      id: m.id,
      result: {
        protocolVersion,
        agentCapabilities: { loadSession: true },
        agentInfo: { name: process.env.NAME, version: "0" },
      },
    });
  else if (m.method === "session/new") send({ id: m.id, result: { sessionId: "s1" } });
  else if (m.method === "session/load") send({ id: m.id, result: {} });
  else if (m.method === "session/set_title" && process.env.SILENT) return;
  else if (m.method === "session/set_title")
    send(
      process.env.REFUSE ? { id: m.id, error: { code: -32601, message: "no such method" } } : { id: m.id, result: {} },
    );
  else if (m.method === "session/prompt") send({ id: m.id, result: { stopReason: "end_turn" } });
});
