/**
 * An ACP agent that asks for exactly what a scenario tells it to, in that order, and writes down every
 * answer: `node asking-agent.mjs <plays.json>`. A prompt that says `play <name>` plays that list.
 *
 * What it can do: `{ ask: toolCall, options? }` asks for permission, `{ read | write: path, … }` has the
 * daemon do the file work, `{ call: method, params }` sends anything else, and `{ wait: file }` waits until the
 * scenario takes away the file that it makes. The answers are in `did/<name>.json`
 * of the directory it works in.
 */
import { existsSync, mkdirSync, readFileSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { createInterface } from "node:readline";

const plays = JSON.parse(readFileSync(process.argv[2], "utf8"));
const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
const sessionId = "s1";

const waiting = new Map();
let asked = 0;
const request = (method, params) =>
  new Promise((resolve) => {
    const id = `ask-${++asked}`;
    waiting.set(id, resolve);
    send({ id, method, params });
  });

const once = [
  { optionId: "allow", name: "Allow", kind: "allow_once" },
  { optionId: "reject", name: "Reject", kind: "reject_once" },
];
const always = [
  { optionId: "always", name: "Always allow", kind: "allow_always" },
  { optionId: "never", name: "Always reject", kind: "reject_always" },
];

async function act({ ask, options, read, write, call, params, wait, ...more }, index) {
  if (wait) {
    writeFileSync(wait, "");
    while (existsSync(wait)) await new Promise((resolve) => setTimeout(resolve, 20));
    return "waited";
  }
  if (ask)
    return request("session/request_permission", {
      sessionId,
      toolCall: { toolCallId: `call-${index}`, ...ask },
      options: options ?? [...once, ...always],
      ...more,
    });
  if (read !== undefined) return request("fs/read_text_file", { sessionId, path: read, ...more });
  if (write !== undefined) return request("fs/write_text_file", { sessionId, path: write, content: "", ...more });
  return request(call, params);
}

let cwd;
/**
 * Wait until the run's log rests. The daemon notes what it decided without making the agent wait, and
 * forgets what it has not written when the run ends: how much that is, is a matter of speed.
 */
async function noted() {
  const runs = join(cwd, ".orrery/runs");
  const logs = () => readdirSync(runs).filter((name) => name.endsWith(".jsonl"));
  const size = () => logs().reduce((sum, name) => sum + statSync(join(runs, name)).size, 0);
  for (let last = -1, rests = 0; rests < 5; await new Promise((resolve) => setTimeout(resolve, 50))) {
    const now = size();
    rests = now === last ? rests + 1 : 0;
    last = now;
  }
}

async function play(id, prompt) {
  const name = /play (\S+)/.exec(prompt)[1];
  const did = [];
  for (const [index, action] of plays[name].entries()) did.push({ action, answer: await act(action, index) });
  await noted();
  mkdirSync(join(cwd, "did"), { recursive: true });
  writeFileSync(join(cwd, "did", `${name}.json`), `${JSON.stringify(did, undefined, 2)}\n`);
  send({ id, result: { stopReason: "end_turn" } });
}

createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method, params, result, error } = JSON.parse(line);
  if (!method) return waiting.get(id)?.(error ? { error } : { result });
  switch (method) {
    case "initialize":
      return send({
        id,
        result: { protocolVersion: 1, agentCapabilities: {}, agentInfo: { name: "asking-agent", version: "1.0.0" } },
      });
    case "session/new":
      cwd = params.cwd;
      return send({ id, result: { sessionId } });
    case "session/prompt":
      return play(id, params.prompt.map(({ text }) => text ?? "").join("\n"));
    default:
      if (id !== undefined) send({ id, error: { code: -32601, message: "no such method" } });
  }
});
