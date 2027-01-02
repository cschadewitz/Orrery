/**
 * An ACP agent for the two-daemon file tests (#2543): on each prompt it does what the JSON file named
 * by its one argument says at that moment.
 *
 * `deliver`: base64 bodies by deliverable kind, each written where the prompt asks for that kind.
 * `files`: base64 bodies by path, written below the session's folder. `images`: base64 PNGs, each sent
 * in a message update of its own. `until`: a path; the turn ends once a file is there.
 */
import { existsSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { createInterface } from "node:readline";
import { setTimeout as delay } from "node:timers/promises";

const say = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);
const folders = new Map();
const cancelled = new Set();

async function prompt({ sessionId, prompt }) {
  const script = JSON.parse(readFileSync(process.argv[2], "utf8"));
  const update = (content) =>
    say({ method: "session/update", params: { sessionId, update: { sessionUpdate: "agent_message_chunk", content } } });
  const text = prompt.map((block) => block.text ?? "").join("\n");
  const asked = new Map([...text.matchAll(/^- \*\*(\S+)\*\* at `([^`]+)`/gm)].map(([, kind, path]) => [kind, path]));
  const deliver = Object.entries(script.deliver ?? {}).map(([kind, body]) => [asked.get(kind), body]);
  for (const [path, body] of [...deliver, ...Object.entries(script.files ?? {})]) {
    const target = resolve(folders.get(sessionId), path);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, Buffer.from(body, "base64"));
  }
  for (const data of script.images ?? []) update({ type: "image", mimeType: "image/png", data });
  update({ type: "text", text: "The files are written.\n" });
  while (script.until && !existsSync(script.until) && !cancelled.has(sessionId)) await delay(50);
  return { stopReason: cancelled.has(sessionId) ? "cancelled" : "end_turn" };
}

createInterface({ input: process.stdin }).on("line", (line) => {
  const { id, method, params } = JSON.parse(line);
  const answer = (result) => say({ id, result });
  if (method === "initialize") answer({ protocolVersion: 1, agentCapabilities: {}, authMethods: [] });
  else if (method === "session/new") {
    const sessionId = `files-${folders.size + 1}`;
    folders.set(sessionId, params.cwd);
    answer({ sessionId });
  } else if (method === "session/prompt")
    prompt(params).then(answer, (error) => say({ id, error: { code: -32000, message: String(error) } }));
  else if (method === "session/cancel") cancelled.add(params.sessionId);
  else if (id !== undefined && method) say({ id, error: { code: -32601, message: method } });
});
