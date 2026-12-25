/**
 * An ACP agent that asks for exactly what a scenario tells it to, in that order, and writes down every
 * answer: `node asking-agent.mjs <plays.json>`. A prompt that says `play <name>` plays that list.
 *
 * What it can do: `{ ask: toolCall, options? }` asks for permission, `{ read | write: path, … }` has the
 * daemon do the file work, `{ deliver: name, base64 }` writes the file of that name that the prompt asks for,
 * `{ call: method, params }` sends anything else, `{ together: [action, …] }` does several, each without waiting for
 * the one before, and `{ wait: file }` waits until the scenario takes away the file that it makes. The answers are in
 * `did/<name>.json` of the directory it works in.
 */
import { mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { basename, dirname } from "node:path";
import { createInterface } from "node:readline";
import { letGo, together, wroteDown } from "./asking.mjs";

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

async function act(action, index, prompt) {
  const { ask, options, read, write, deliver, base64, call, params, wait, together: several, ...more } = action;
  if (wait) return letGo(wait);
  if (several) return together(several, (one, i) => act(one, `${index}-${i}`, prompt));
  if (deliver) {
    const file = prompt.split(/[\s`]/).find((word) => word !== deliver && basename(word) === deliver);
    mkdirSync(dirname(file), { recursive: true });
    writeFileSync(file, base64, "base64");
    return file;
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
async function play(id, prompt) {
  const name = /play (\S+)/.exec(prompt)[1];
  const did = [];
  for (const [index, action] of plays[name].entries()) did.push({ action, answer: await act(action, index, prompt) });
  await wroteDown(cwd, name, did);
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
