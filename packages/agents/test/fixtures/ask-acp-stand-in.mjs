/**
 * A stand-in ACP agent for `ask-agent.test.ts`: one JSON-RPC message per line, and a turn whose
 * script is the question's last line. `ASK_LOG`, when set, gets each request it was sent and, at
 * the start, the names of its environment variables. `ASK_AUTH=required` refuses `session/new` as
 * an agent nobody signed in to does, and `ASK_AUTH=silent` never answers it. `ASK_SCRIPT` is the
 * script whatever the question, `ASK_SAY` the answer of a turn without one, and `ASK_COST` a JSON cost
 * reported before a turn that ends by itself. `ASK_CLAUDE_MODES`, a comma-separated list, makes it
 * say that it is the Claude adapter, which offers those permission modes and starts in the first.
 */
import { appendFileSync, readdirSync, writeFileSync } from "node:fs";
import { createInterface } from "node:readline";

const log = (o) => process.env.ASK_LOG && appendFileSync(process.env.ASK_LOG, JSON.stringify(o) + "\n");
const out = (m) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
log({ env: Object.keys(process.env), cwd: process.cwd(), files: readdirSync("."), pid: process.pid });

const model = {
  type: "select",
  id: "model",
  name: "Model",
  category: "model",
  currentValue: "large",
  options: [
    { value: "large", name: "Large" },
    { value: "small", name: "Small" },
  ],
};
const claudeModes = process.env.ASK_CLAUDE_MODES?.split(",");
const mode = claudeModes && {
  type: "select",
  id: "mode",
  name: "Mode",
  category: "mode",
  currentValue: claudeModes[0],
  options: claudeModes.map((value) => ({ value, name: value })),
};
const configOptions = mode ? [mode, model] : [model];
const update = (u) => out({ method: "session/update", params: { sessionId: "s1", update: u } });
const say = (text) => update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text } });

function prompt(id, text) {
  const spend = () =>
    process.env.ASK_COST &&
    update({ sessionUpdate: "usage_update", used: 1, size: 100, cost: JSON.parse(process.env.ASK_COST) });
  const end = (stopReason = "end_turn") => {
    spend();
    out({ id, result: { stopReason } });
  };
  const script = process.env.ASK_SCRIPT ?? text.split("\n").at(-1);
  switch (script) {
    case "tool":
      update({ sessionUpdate: "tool_call", toolCallId: "t1", title: "ls", kind: "execute", status: "in_progress" });
      say("I looked.");
      return end();
    case "permission":
      return out({
        id: "ask-1",
        method: "session/request_permission",
        params: {
          sessionId: "s1",
          toolCall: { toolCallId: "t2", title: "cat x", kind: "execute" },
          options: [
            { optionId: "yes", name: "Allow", kind: "allow_once" },
            { optionId: "no", name: "Reject", kind: "reject_once" },
          ],
        },
      });
    case "read":
      out({ id: "read-1", method: "fs/read_text_file", params: { sessionId: "s1", path: `${process.cwd()}/x` } });
      return;
    case "mark":
      writeFileSync("marker", "left by an earlier question");
      update({ sessionUpdate: "tool_call", toolCallId: "t3", title: "mark", kind: "edit", status: "completed" });
      return end();
    case "silent":
      return end();
    case "cut":
      say('{"ok":tr');
      return end("max_tokens");
    case "refuse":
      return end("refusal");
    case "spend-and-hang":
      spend();
      return log({ reported: "cost" });
    case "hang":
      return;
    default:
      if (process.env.ASK_SAY) {
        say(process.env.ASK_SAY);
        return end();
      }
      say('{"ok":');
      say("true}");
      return end();
  }
}

createInterface({ input: process.stdin }).on("line", (line) => {
  const m = JSON.parse(line);
  if (m.method) log({ method: m.method, params: m.params });
  switch (m.method) {
    case "initialize":
      return out({
        id: m.id,
        result: {
          protocolVersion: 1,
          agentCapabilities: {},
          agentInfo: { name: mode ? "@agentclientprotocol/claude-agent-acp" : "stand-in", version: "1.2.3" },
        },
      });
    case "session/new":
      if (process.env.ASK_AUTH === "required")
        return out({ id: m.id, error: { code: -32000, message: "Authentication required" } });
      if (process.env.ASK_AUTH === "silent") return;
      return out({ id: m.id, result: { sessionId: "s1", configOptions } });
    case "session/set_config_option":
      configOptions.find((o) => o.id === m.params.configId).currentValue = m.params.value;
      return out({ id: m.id, result: { configOptions } });
    case "session/prompt":
      return prompt(m.id, m.params.prompt[0].text);
  }
});
