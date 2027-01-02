#!/usr/bin/env node
/**
 * The agent of load.mjs: speaks ACP and streams as one that works does, at a pace of its own. Each beat is a second
 * of text in small pieces and then a tool call that starts and ends. The tool call's title says when it was sent,
 * so whoever sees it knows how old it is. It goes on until there is a file at `stop`, and says which beat is its last.
 *
 *   node agent.mjs <stop>
 *
 * A number for `stop` is how many beats it writes.
 */
import { existsSync } from "node:fs";
import { createInterface } from "node:readline";
import { setTimeout as pause } from "node:timers/promises";

const stop = process.argv[2];
/** Pieces of text in a beat, about what a fast model writes, and how long a beat is. */
const [PIECES, BEAT_MS] = [40, 1_000];
const TEXT = "The next part changes what the page shows when nothing is there. ";

const send = (message) => process.stdout.write(`${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`);

async function prompt(sessionId) {
  const update = (update) => send({ method: "session/update", params: { sessionId, update } });
  // By the clock: an agent does not write more slowly because the daemon reads slowly.
  const began = performance.now();
  const until = (ms) => pause(Math.max(0, began + ms - performance.now()));
  for (let beat = 0, last = false; !last; beat++) {
    for (let piece = 0; piece < PIECES; piece++) {
      const text = TEXT.slice((piece * 5) % 40, ((piece * 5) % 40) + 20);
      update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text } });
      await until(beat * BEAT_MS + ((piece + 1) * BEAT_MS) / PIECES);
    }
    const toolCallId = `beat-${beat}`;
    last = /^\d+$/.test(stop) ? beat + 1 >= Number(stop) : existsSync(stop);
    const title = `${last ? "last beat" : "beat"} ${beat} at ${Date.now()}`;
    update({ sessionUpdate: "tool_call", toolCallId, title, kind: "read", status: "in_progress" });
    update({ sessionUpdate: "tool_call_update", toolCallId, status: "completed" });
  }
  return { stopReason: "end_turn" };
}

const ANSWERS = {
  initialize: () => ({ protocolVersion: 1, agentCapabilities: {}, agentInfo: { name: "load", version: "1.0.0" } }),
  authenticate: () => ({}),
  "session/new": () => ({ sessionId: `load-${process.pid}` }),
  "session/prompt": ({ sessionId }) => prompt(sessionId),
};

for await (const line of createInterface({ input: process.stdin })) {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined || method === undefined) continue;
  const answer = ANSWERS[method];
  if (!answer) send({ id, error: { code: -32601, message: `no ${method}` } });
  else Promise.resolve(answer(params)).then((result) => send({ id, result }));
}
