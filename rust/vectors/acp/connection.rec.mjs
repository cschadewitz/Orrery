// The ACP SDK's client on a connection where the agent's side is written out line by line: every
// line the client writes back, in its own bytes, what its handlers heard, and how its own requests
// ended. A case is a list of steps; the client is left alone until it has nothing more to do
// between one step and the next.
import * as acp from "../../../packages/agents/node_modules/@agentclientprotocol/sdk/dist/v1/stable/acp.js";
import { quietly } from "./quiet.mjs";

const settle = async () => {
  for (let i = 0; i < 10; i++) await new Promise((resolve) => setImmediate(resolve));
};

/** The handler `fs/read_text_file` runs, by the path it is asked for. */
const reads = {
  "/ok": async () => ({ content: "x" }),
  "/nothing": async () => undefined,
  "/request-error": async () => {
    throw acp.RequestError.resourceNotFound("/request-error");
  },
  "/data": async () => {
    throw new acp.RequestError(-32002, "own", { b: [1, null], a: 1.5 });
  },
  "/json": async () => {
    throw new Error('{"b":1,"a":[1.0,"é"]}');
  },
  "/text": async () => {
    throw new Error("plain words");
  },
  "/empty": async () => {
    throw new Error("");
  },
  "/abort": async (signal) => {
    await new Promise((resolve) => signal.addEventListener("abort", resolve));
    throw new DOMException("This operation was aborted", "AbortError");
  },
  "/abort-other": async (signal) => {
    await new Promise((resolve) => signal.addEventListener("abort", resolve));
    throw new Error("stopped");
  },
  "/abort-late": async (signal) => {
    await new Promise((resolve) => signal.addEventListener("abort", resolve));
    return { content: "late" };
  },
  "/not-withdrawn": async () => {
    throw new DOMException("This operation was aborted", "AbortError");
  },
};

async function play(steps) {
  const written = [];
  const heard = [];
  const answers = [];
  let text = "";
  const decoder = new TextDecoder();
  const output = new WritableStream({
    write(chunk) {
      text += decoder.decode(chunk, { stream: true });
      const lines = text.split("\n");
      text = lines.pop();
      written.push(...lines);
    },
  });
  let agent;
  const input = new ReadableStream({ start: (controller) => void (agent = controller) });
  const connection = acp
    .client({ name: "test" })
    .onNotification(
      acp.methods.client.session.update,
      (ctx) => void heard.push(["update", ctx.params.update.content.text]),
    )
    .onRequest(acp.methods.client.fs.readTextFile, async (ctx) => {
      heard.push(["read", ctx.params.path]);
      return reads[ctx.params.path](ctx.signal);
    })
    .onRequest(acp.methods.client.fs.writeTextFile, async (ctx) => {
      heard.push(["write", ctx.params.path, ctx.params.content]);
      return {};
    })
    .connect(acp.ndJsonStream(output, input));
  void connection.closed.then(() => heard.push(["closed"]));
  const encoder = new TextEncoder();
  const write = (bytes) => {
    try {
      agent.enqueue(encoder.encode(bytes));
    } catch {
      // The client stops reading once it is closed.
    }
  };
  for (const step of steps) {
    if (step.line !== undefined) write(`${step.line}\n`);
    if (step.bytes !== undefined) write(step.bytes);
    if (step.end) agent.close();
    if (step.close) connection.close(step.close === true ? undefined : new Error(step.close));
    if (step.request) {
      const at = answers.push(null) - 1;
      connection.agent.request(step.request, step.params).then(
        (value) => (answers[at] = { result: value }),
        (error) =>
          (answers[at] = {
            error: { name: error.name, code: error.code, message: error.message, data: error.data },
          }),
      );
    }
    if (step.notify) connection.agent.notify(step.notify, step.params).catch((error) => heard.push([error.message]));
    await settle();
  }
  return { written, heard, answers };
}

const say = (message) => ({ line: JSON.stringify(message) });
const call = (id, method, params) => say({ jsonrpc: "2.0", id, method, params });
const read = (id, path) => call(id, "fs/read_text_file", { sessionId: "s", path });
const update = (text) =>
  say({
    jsonrpc: "2.0",
    method: "session/update",
    params: { sessionId: "s", update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text } } },
  });
const cancel = (requestId) => say({ jsonrpc: "2.0", method: "$/cancel_request", params: { requestId } });
const ask = { request: "session/new", params: { cwd: "/w", mcpServers: [] } };
const answer = (id, rest) => say({ jsonrpc: "2.0", id, ...rest });

const cases = {
  "answers requests": [read(1, "/ok"), read("one", "/ok"), read(null, "/ok"), read(2.5, "/nothing")],
  "answers a write with an empty object": [call(1, "fs/write_text_file", { sessionId: "s", path: "/a", content: "é" })],
  "tells a handler's error": [
    read(1, "/request-error"),
    read(2, "/data"),
    read(3, "/json"),
    read(4, "/text"),
    read(5, "/empty"),
    read(6, "/not-withdrawn"),
  ],
  "says what is wrong with the params": [
    call(1, "fs/read_text_file", { sessionId: 1 }),
    call(2, "fs/read_text_file"),
    call(3, "fs/write_text_file", { sessionId: "s", path: "/a" }),
  ],
  "refuses a method it does not have": [
    call(1, "terminal/create", {}),
    call(2, "elicitation/create", { mode: "form" }),
    call(3, "", {}),
    call(4, "session/update", {}),
  ],
  "passes over a notification it does not know or cannot read": [
    say({ jsonrpc: "2.0", method: "other", params: {} }),
    say({ jsonrpc: "2.0", method: "session/update", params: { sessionId: "s" } }),
    say({ jsonrpc: "2.0", method: "fs/read_text_file", params: { sessionId: "s", path: "/ok" } }),
    update("still here"),
  ],
  "withdraws a request": [read(1, "/abort"), cancel(2), cancel("1"), cancel(1), cancel(1)],
  "withdraws a request whose handler fails otherwise or answers": [
    read(1, "/abort-other"),
    read("b", "/abort-late"),
    cancel("b"),
    cancel(1),
  ],
  "passes over a withdrawal without an id": [
    read(1, "/abort"),
    say({ jsonrpc: "2.0", method: "$/cancel_request" }),
    say({ jsonrpc: "2.0", method: "$/cancel_request", params: { requestId: {} } }),
    say({ jsonrpc: "2.0", method: "$/cancel_request", params: [1] }),
  ],
  "takes the newer request of an id used twice": [read(1, "/abort-late"), read(1, "/abort"), cancel(1), cancel(1)],
  "refuses what is not a message": [
    { line: "{" },
    { line: "" },
    { line: "   " },
    { line: "[]" },
    { line: '[{"jsonrpc":"2.0","id":1,"method":"x"}]' },
    { line: "1" },
    { line: '"text"' },
    { line: "null" },
    say({}),
    say({ jsonrpc: "1.0", id: 1, method: "fs/read_text_file" }),
    say({ id: 1, method: "fs/read_text_file" }),
    say({ jsonrpc: "2.0", id: true, method: "fs/read_text_file" }),
    say({ jsonrpc: "2.0", id: { a: 1 }, method: "fs/read_text_file" }),
    say({ jsonrpc: "2.0", id: 1, method: 5 }),
    say({ jsonrpc: "2.0", other: 1 }),
    say({ jsonrpc: "2.0", method: null }),
    read(1, "/ok"),
  ],
  "never answers what looks like a response": [
    answer(7, { result: 1 }),
    say({ id: 7 }),
    say({ result: 1 }),
    say({ error: 1 }),
    say({ jsonrpc: "2.0", id: true, result: {} }),
    read(1, "/ok"),
  ],
  "takes the answers to its own requests in any order": [
    ask,
    ask,
    ask,
    answer(1, { result: { sessionId: "b" } }),
    answer(0, { result: null }),
    answer(1, { result: { sessionId: "again" } }),
    answer(2, { error: { code: -32000, message: "no", data: { why: 1 } } }),
  ],
  "refuses a malformed answer": [
    ask,
    ask,
    ask,
    ask,
    ask,
    ask,
    ask,
    say({ id: 0, result: 1 }),
    answer(1, {}),
    answer(2, { result: 1, error: { code: 1, message: "x" } }),
    answer(3, { error: { code: 1.5, message: "x" } }),
    answer(4, { error: { code: 1 } }),
    answer(5, { error: null }),
    { line: '{"jsonrpc":"2.0","id":6.0,"error":{"code":-1.0,"message":""}}' },
  ],
  "does not take an answer with the id as text": [ask, answer("0", { result: 1 }), answer(-0, { result: 2 })],
  "writes its notifications": [{ notify: "session/cancel", params: { sessionId: "s" } }, ask],
  "fails its requests when the agent ends the stream": [ask, read(1, "/abort"), ask, { end: true }, ask],
  "hears what came just before the end": [
    ask,
    { bytes: `${update("last").line}\n${answer(0, { result: 1 }).line}\n${update("after").line}` },
    { end: true },
  ],
  "fails its requests with the reason it was closed for": [
    ask,
    { close: "enough" },
    ask,
    { notify: "session/cancel", params: {} },
    update("too late"),
    { close: "again" },
  ],
  "closes without a reason": [ask, { close: true }],
  "splits lines anywhere": [
    { bytes: '{"jsonrpc":"2.0","id":1,"meth' },
    { bytes: 'od":"fs/read_text_file","params":{"sessionId":"s","path":"/ok"}}\r\n\n  ' },
    { bytes: `${read(2, "/ok").line}  \r\n${read(3, "/ok").line}` },
    { bytes: "\n" },
  ],
};

export default {
  play: {
    run: (steps) => quietly(() => play(steps)),
    cases: Object.entries(cases).map(([name, input]) => ({ name, input })),
  },
};
