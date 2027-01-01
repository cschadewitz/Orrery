/**
 * An ACP agent that writes files, most of which are not text. Its first argument has the files of each turn
 * as JSON, each by its name: `{ "chart.png": { "picture": 3 } }`. They go where the prompt wants a file of that
 * name. The text of each prompt is added to the file its second argument names.
 */
import { appendFileSync, mkdirSync, rmSync, truncateSync, writeFileSync } from "node:fs";
import { basename, dirname } from "node:path";
import { createInterface } from "node:readline";

const [, , plan, log] = process.argv;
const turns = JSON.parse(plan);
const PNG = Buffer.from("89504e470d0a1a0a0000000d49484452", "hex");
const picture = (count) => Buffer.concat([PNG, Buffer.from(Array.from({ length: count }, (_, i) => i % 256))]);

function put(path, { text, latin, picture: count, secret, size, folder }) {
  mkdirSync(dirname(path), { recursive: true });
  rmSync(path, { recursive: true, force: true });
  if (folder) mkdirSync(path);
  else if (text !== undefined) writeFileSync(path, text);
  else if (latin !== undefined) writeFileSync(path, latin, "latin1");
  else if (secret) writeFileSync(path, Buffer.concat([picture(9), Buffer.from(process.env.KEY), picture(9)]));
  else writeFileSync(path, picture(count ?? 0));
  // Nothing is written of a file this large, and nothing of it is ever read.
  if (size !== undefined) truncateSync(path, size);
}

const answers = {
  initialize: () => ({ protocolVersion: 1, agentInfo: { name: "painter", version: "1" }, agentCapabilities: {} }),
  "session/new": () => ({ sessionId: "painting" }),
  "session/prompt": ({ prompt }) => {
    const text = prompt.map(({ text = "" }) => text).join("\n");
    appendFileSync(log, `${text}\n----\n`);
    const files = turns.shift() ?? {};
    for (const [, path] of text.matchAll(/^- \*\*.*\*\* at `([^`]*)`/gm)) {
      const what = files[basename(path)];
      if (what) put(path, what);
    }
    return { stopReason: "end_turn" };
  },
};
for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined || !answers[method]) continue;
  process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", id, result: answers[method](params) })}\n`);
}
