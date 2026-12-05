#!/usr/bin/env node
/**
 * The memory benchmark's stand-in agent (#1388): a small ACP agent with a real agent's shape and
 * none of its cost. On every prompt it asks a model what to do over an Anthropic-style Messages
 * endpoint, carries out the file tool calls the model returns, and sends the results back until
 * the model ends the turn. Pointed at the benchmark's model gateway with the stand-in model
 * behind it, a whole benchmark run is deterministic and needs no account, key or network, which
 * is how the harness itself is tested on pull requests.
 *
 *   node agent.js              speak ACP on stdio
 *   node agent.js --version    print the agent's version
 *
 * Environment (set by the harness from agents/stand-in.json):
 *   ORRERY_BENCH_MODEL_URL    the gateway base URL for this agent
 *   ORRERY_BENCH_MODEL_TOKEN  this agent's own gateway token
 *   ORRERY_BENCH_MODEL        the model id to ask for
 *
 * The ACP SDK is a dependency of `@orrery/testing`, not of the repository root, and `tools/` has no
 * manifest of its own, so it is resolved from that package.
 */
import { mkdir, readFile, writeFile } from "node:fs/promises";
import { createRequire } from "node:module";
import { dirname, isAbsolute, relative, resolve, sep } from "node:path";
import { Readable, Writable } from "node:stream";
import { fileURLToPath, pathToFileURL } from "node:url";

export const STAND_IN_AGENT_VERSION = "1";
/** A turn that needs more model calls than this is a broken script, not a long task. */
const MAX_MODEL_CALLS_PER_TURN = 8;

export const TOOLS = [
  {
    name: "write_file",
    description: "Write a text file in the workspace, replacing it if it exists.",
    input_schema: {
      type: "object",
      properties: { path: { type: "string" }, content: { type: "string" } },
      required: ["path", "content"],
    },
  },
  {
    name: "read_file",
    description: "Read a text file in the workspace.",
    input_schema: { type: "object", properties: { path: { type: "string" } }, required: ["path"] },
  },
];

/** `path` inside `cwd`, or a refusal: the agent never touches anything outside its workspace. */
export function workspacePath(cwd, path) {
  const target = isAbsolute(path) ? resolve(path) : resolve(cwd, path);
  const rel = relative(cwd, target);
  // By path component, not by string prefix: `..notes` is a file name, `../notes` is an escape.
  if (rel === "" || rel.split(sep)[0] === ".." || isAbsolute(rel)) throw new Error(`${path} is outside the workspace`);
  return target;
}

async function runTool(cwd, call) {
  if (call.name === "write_file") {
    const target = workspacePath(cwd, String(call.input?.path ?? ""));
    await mkdir(dirname(target), { recursive: true });
    await writeFile(target, String(call.input?.content ?? ""), "utf8");
    return `wrote ${relative(cwd, target)}`;
  }
  if (call.name === "read_file") return await readFile(workspacePath(cwd, String(call.input?.path ?? "")), "utf8");
  throw new Error(`unknown tool ${call.name}`);
}

async function askModel(messages) {
  const base = process.env.ORRERY_BENCH_MODEL_URL;
  if (!base) throw new Error("ORRERY_BENCH_MODEL_URL is not set");
  const response = await fetch(`${base}/v1/messages`, {
    method: "POST",
    redirect: "error",
    headers: { "content-type": "application/json", "x-api-key": process.env.ORRERY_BENCH_MODEL_TOKEN ?? "" },
    body: JSON.stringify({ model: process.env.ORRERY_BENCH_MODEL ?? "", max_tokens: 4096, tools: TOOLS, messages }),
  });
  const body = await response.json().catch(() => undefined);
  if (!response.ok || body?.type !== "message")
    throw new Error(`the model answered ${response.status}: ${body?.error?.message ?? "no message"}`);
  return body;
}

async function main() {
  if (process.argv.includes("--version")) {
    process.stdout.write(`${STAND_IN_AGENT_VERSION}\n`);
    return;
  }
  const here = dirname(fileURLToPath(import.meta.url));
  const testing = createRequire(resolve(here, "../../../../packages/testing/package.json"));
  const acp = await import(pathToFileURL(testing.resolve("@agentclientprotocol/sdk")).href);
  const sessions = new Map();

  const app = acp
    .agent({ name: "orrery-memory-bench-stand-in" })
    .onRequest(acp.methods.agent.initialize, () => ({
      protocolVersion: acp.PROTOCOL_VERSION,
      agentCapabilities: { loadSession: false },
      agentInfo: { name: "orrery-memory-bench-stand-in", version: STAND_IN_AGENT_VERSION },
    }))
    .onRequest(acp.methods.agent.authenticate, () => ({}))
    .onRequest(acp.methods.agent.session.new, (ctx) => {
      const sessionId = `stand-in-${sessions.size + 1}`;
      sessions.set(sessionId, { cwd: ctx.params.cwd, cancelled: false });
      return { sessionId };
    })
    .onNotification(acp.methods.agent.session.cancel, (ctx) => {
      const session = sessions.get(ctx.params.sessionId);
      if (session) session.cancelled = true;
    })
    .onRequest(acp.methods.agent.session.prompt, async (ctx) => {
      const { sessionId, prompt } = ctx.params;
      const session = sessions.get(sessionId);
      if (!session) throw acp.RequestError.invalidParams({ sessionId, reason: "unknown session" });
      session.cancelled = false;
      const update = (value) => ctx.client.notify(acp.methods.client.session.update, { sessionId, update: value });
      const text = prompt.map((block) => (block.type === "text" ? block.text : `[${block.type}]`)).join("\n");
      const messages = [{ role: "user", content: text }];
      for (let calls = 0; calls < MAX_MODEL_CALLS_PER_TURN; calls++) {
        if (session.cancelled) return { stopReason: "cancelled" };
        const answer = await askModel(messages);
        messages.push({ role: "assistant", content: answer.content });
        const results = [];
        for (const block of answer.content) {
          if (block.type === "text" && block.text)
            await update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text: `${block.text}\n` } });
          if (block.type !== "tool_use") continue;
          await update({
            sessionUpdate: "tool_call",
            toolCallId: block.id,
            title: `${block.name} ${block.input?.path ?? ""}`.trim(),
            kind: block.name === "write_file" ? "edit" : "read",
            status: "in_progress",
          });
          let content;
          let failed = false;
          try {
            content = await runTool(session.cwd, block);
          } catch (error) {
            failed = true;
            content = `error: ${error.message}`;
          }
          await update({
            sessionUpdate: "tool_call_update",
            toolCallId: block.id,
            status: failed ? "failed" : "completed",
          });
          results.push({ type: "tool_result", tool_use_id: block.id, content, ...(failed ? { is_error: true } : {}) });
        }
        if (answer.stop_reason !== "tool_use") return { stopReason: "end_turn" };
        messages.push({ role: "user", content: results });
      }
      throw new Error(`the model did not end the turn within ${MAX_MODEL_CALLS_PER_TURN} calls`);
    });

  const stream = acp.ndJsonStream(Writable.toWeb(process.stdout), Readable.toWeb(process.stdin));
  await app.connect(stream).closed;
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href)
  main().catch((error) => {
    process.stderr.write(`stand-in agent failed: ${error instanceof Error ? error.stack : String(error)}\n`);
    process.exit(1);
  });
