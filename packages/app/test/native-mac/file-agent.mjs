/**
 * A stand-in ACP agent for the packaged Mac acceptance: on each turn it writes the files in `argv`
 * by asking its client (`fs/write_text_file`), never with its own file access, so what lands on disk
 * went through Orrery's own file executor (#1838). `scripted-agent` writes its files itself. The
 * deliverables the prompt asks for are written the same way, after the files in `argv`.
 *
 *   node file-agent.mjs <path under the session's folder>...
 *
 * A write the client refuses ends the process, so the run fails rather than reporting success.
 */
import { basename, join } from "node:path";
import { createInterface } from "node:readline";

const files = process.argv.slice(2);
const waiting = new Map();
let cwd = "";
let lastId = 0;

const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);

function request(method, params) {
  const id = ++lastId;
  return new Promise((resolve, reject) => {
    waiting.set(id, { resolve, reject });
    send({ id, method, params });
  });
}

async function turn(sessionId, prompt) {
  const text = prompt.map((block) => block.text ?? "").join("\n");
  // The deliverables as the prompt lists them for a reader: - **kind** at `path`
  const deliverables = [...text.matchAll(/^- \*\*[^*]+\*\* at `([^`]+)`/gm)].map((match) => match[1]);
  for (const path of [...files.map((file) => join(cwd, file)), ...deliverables])
    await request("fs/write_text_file", {
      sessionId,
      path,
      content: `written by the file agent to ${basename(path)}\n`,
    });
  return { stopReason: "end_turn" };
}

async function answer({ method, params }) {
  if (method === "initialize")
    return {
      protocolVersion: params.protocolVersion,
      agentCapabilities: { loadSession: false },
      agentInfo: { name: "orrery-mac-file-agent", version: "0" },
    };
  if (method === "session/new") {
    cwd = params.cwd;
    return { sessionId: "mac-file-session" };
  }
  if (method === "session/prompt") return turn(params.sessionId, params.prompt);
  throw new Error(`unsupported method ${method}`);
}

createInterface({ input: process.stdin }).on("line", (line) => {
  const message = JSON.parse(line);
  if (message.method === undefined) {
    const call = waiting.get(message.id);
    waiting.delete(message.id);
    if (message.error) call?.reject(new Error(`${message.error.code} ${message.error.message}`));
    else call?.resolve(message.result);
    return;
  }
  if (message.id === undefined) return;
  answer(message).then(
    (result) => send({ id: message.id, result }),
    (error) => {
      process.stderr.write(`file agent: ${error.message}\n`);
      process.exit(1);
    },
  );
});
