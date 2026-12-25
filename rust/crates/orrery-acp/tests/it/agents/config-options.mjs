// An ACP agent that advertises what CONFIG and MODES say in `session/new`, and on every prompt sends an
// unsolicited `config_option_update` carrying UPDATE before ending the turn.
import fs from "node:fs";
import { createInterface } from "node:readline";

const rl = createInterface({ input: process.stdin });
const send = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
rl.on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method === "initialize") {
    fs.writeFileSync(process.env.INIT_LOG, JSON.stringify(m.params));
    send({
      id: m.id,
      result: {
        protocolVersion: m.params.protocolVersion,
        agentCapabilities: {},
        agentInfo: { name: "cfg", version: "0" },
      },
    });
  } else if (m.method === "session/new") {
    const result = { sessionId: "s1" };
    if (process.env.CONFIG) result.configOptions = JSON.parse(process.env.CONFIG);
    if (process.env.MODES) result.modes = JSON.parse(process.env.MODES);
    send({ id: m.id, result });
  } else if (m.method === "session/prompt") {
    send({
      method: "session/update",
      params: {
        sessionId: "s1",
        update: { sessionUpdate: "config_option_update", configOptions: JSON.parse(process.env.UPDATE) },
      },
    });
    send({ id: m.id, result: { stopReason: "end_turn" } });
  }
});
