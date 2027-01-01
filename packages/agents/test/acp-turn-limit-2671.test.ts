/**
 * A turn at its time limit over ACP (#2671), with an agent that answers `end_turn` even when Orrery
 * has just cancelled it.
 */
import { afterEach, expect, it } from "vitest";
import { AgentSpecSchema } from "@orrery/core";
import { LocalHost, openAcpSession, type AgentSession } from "@orrery/agents";

const agentSource = `
const rl = require("node:readline").createInterface({ input: process.stdin });
const reply = (id, result) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id, result }) + "\\n");
let prompt;
rl.on("line", (line) => {
  const message = JSON.parse(line);
  if (message.method === "initialize") reply(message.id, {
    protocolVersion: message.params.protocolVersion, agentCapabilities: { loadSession: false },
    agentInfo: { name: "turn-limit-fixture", version: "1" }
  });
  else if (message.method === "session/new") reply(message.id, { sessionId: "fixture-session" });
  else if (message.method === "session/prompt") {
    if (message.params.prompt[0].text === "quick") reply(message.id, { stopReason: "end_turn" });
    else prompt = message.id;
  }
  else if (message.method === "session/cancel") reply(prompt, { stopReason: "end_turn" });
});
`;

let session: AgentSession | undefined;
afterEach(() => session?.close());

it("counts a turn that answers after its time limit as cut off, whatever it answers", async () => {
  session = await openAcpSession({
    host: new LocalHost({ id: "local", type: "local" }),
    agent: AgentSpecSchema.parse({
      id: "turn-limit-fixture",
      command: process.execPath,
      args: ["-e", agentSource],
      cancelGraceMs: 5_000,
    }),
    cwd: process.cwd(),
  });
  const late = await session.prompt("slow", { timeoutMs: 100 });
  expect(late).toMatchObject({ stopReason: "cancelled", timedOut: true });

  // An answer within the limit, and one to a cancel for another reason, stay the agent's own.
  const quick = await session.prompt("quick", { timeoutMs: 10_000 });
  expect(quick.stopReason).toBe("end_turn");
  expect(quick.timedOut).toBeUndefined();
  const turn = session.prompt("slow", { timeoutMs: 10_000 });
  await session.cancel();
  const stopped = await turn;
  expect(stopped.stopReason).toBe("end_turn");
  expect(stopped.timedOut).toBeUndefined();
});
