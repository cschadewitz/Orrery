/**
 * An ACP agent that does one thing, well or badly, as its first argument says. It speaks the protocol
 * without the SDK, so that it can also say what the SDK would not send. Every message it gets is kept in
 * the file its second argument names: what Orrery sent is then compared like any other file.
 */
import { appendFileSync, existsSync, mkdirSync, readdirSync, symlinkSync, writeFileSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import { createInterface } from "node:readline";

const [, , does, log] = process.argv;
const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const write = (text) => new Promise((resolve) => process.stdout.write(text, resolve));
const lineOf = (message) => `${JSON.stringify({ jsonrpc: "2.0", ...message })}\n`;
const send = (message) => write(lineOf(message));
/** Long enough that what was said before is dealt with: requests and updates are taken side by side. */
const settle = () => pause(150);

if (does === "exits") {
  process.stderr.write("no licence for this computer\n");
  process.exit(3);
}
if (does === "ends") process.exit(0);

// One that goes on without its daemon: neither the end of its input ends it nor, but for one of them, a SIGTERM.
if (does.startsWith("stays-")) {
  writeFileSync(`${log}.pid`, String(process.pid));
  setInterval(() => {}, 1_000);
  process.on("SIGTERM", () => {
    appendFileSync(log, '{"told":"SIGTERM"}\n');
    if (does === "stays-until-told") process.exit(0);
  });
}

const waiting = new Map();
let asked = 0;
/** Send a request and resolve with its answer, `{ result }` or `{ error }`. */
async function request(method, params) {
  const id = `agent-${++asked}`;
  const answer = new Promise((resolve) => waiting.set(id, resolve));
  await send({ id, method, params });
  const { result, error } = await answer;
  return result === undefined ? { error } : { result };
}
async function ask(method, params) {
  await settle();
  const answer = await request(method, params);
  await settle();
  return answer;
}

const sessionId = `session-of-${does}`;
let cwd;
let turns = 0;
let prompt = "";
let cancelled = () => {};
const update = (value) => send({ method: "session/update", params: { sessionId, update: value } });
const say = (text) => update({ sessionUpdate: "agent_message_chunk", content: { type: "text", text } });
/** Ask, and say what came back, so that it is in the run's log. */
const tell = async (method, params) => say(`${method}: ${JSON.stringify(await ask(method, params))}\n`);

/** Done once there is a file of that name beside its log. */
const come = async (name) => {
  while (!existsSync(join(dirname(log), name))) await pause(20);
};

const CONFIG = [
  {
    id: "model",
    name: "Model",
    category: "model",
    type: "select",
    currentValue: "small",
    options: [
      { value: "small", name: "Small" },
      { value: "large", name: "Large", description: "Slower" },
    ],
  },
  {
    id: "effort",
    name: "Effort",
    category: "thought_level",
    type: "select",
    currentValue: "low",
    options: [{ group: "all", name: "All", options: [{ value: "low", name: "Low" }] }],
  },
  { id: "fast", name: "Fast", type: "boolean", currentValue: false },
];
const config = structuredClone(CONFIG);

/** A list of commands as OpenCode sends it when it has opened a session: `id` is the session's. */
const commandsOf = (id) => ({
  method: "session/update",
  params: {
    sessionId: id,
    update: {
      sessionUpdate: "available_commands_update",
      availableCommands: [
        { name: "init", description: "guided AGENTS.md setup" },
        { name: "review", description: "review changes [commit|branch|pr], defaults to uncommitted", input: null },
        { name: "compact", description: "compact the session", input: { hint: "what to keep" } },
      ],
    },
  },
});

const INITIALIZED = {
  protocolVersion: 1,
  agentInfo: { name: `agent-that-${does}`, version: "1.2.3" },
  agentCapabilities: {
    ...(does === "works-long" && { loadSession: true }),
    ...((does === "updates" || does === "takes-files") && {
      promptCapabilities: { embeddedContext: true, image: true },
    }),
  },
};

/** What `initialize` is answered with, where that is not what it should be. */
const FIRST = {
  refuses: { error: { code: -32603, message: "Internal error", data: { details: "no home directory" } } },
  "refuses-oddly": { error: "no" },
  "is-old": { result: { protocolVersion: 0 } },
  "is-newer": { result: { ...INITIALIZED, protocolVersion: 99 } },
  "says-nonsense": { result: "yes" },
  "says-null": { result: null },
  "has-wrong-types": { result: { protocolVersion: "1", agentCapabilities: { loadSession: "yes" }, agentInfo: [] } },
};
/** What `session/new` is answered with, likewise. */
const NEW = {
  "wants-sign-in": { error: { code: -32000, message: "Authentication required" } },
  "wants-sign-in-with-data": {
    error: { code: -32000, message: "Authentication required", data: { hint: "run `agent login`", token: "hidden" } },
  },
  "gives-null": { result: null },
  "gives-an-empty-session": { result: { sessionId: "" } },
  "gives-bad-options": { result: { sessionId, configOptions: [{ id: "x" }, null, "model"] } },
};

/** How a turn goes: resolves with the answer to `session/prompt`. */
const TURNS = {
  async "stops-max-tokens"() {
    return { result: { stopReason: "max_tokens" } };
  },
  async "stops-max-requests"() {
    return { result: { stopReason: "max_turn_requests" } };
  },
  async "stops-refusal"() {
    await say("I will not do that.");
    return { result: { stopReason: "refusal" } };
  },
  async "stops-cancelled"() {
    return { result: { stopReason: "cancelled" } };
  },
  async "stops-oddly"() {
    return { result: { stopReason: "tired" } };
  },
  async "stops-without-a-reason"() {
    return { result: {} };
  },
  async "stops-with-null"() {
    return { result: null };
  },
  async "stops-with-usage"() {
    return {
      result: {
        stopReason: "end_turn",
        usage: { inputTokens: 1200, outputTokens: 34, totalTokens: 1234, cachedReadTokens: 1000 },
        _meta: { vendor: true },
      },
    };
  },
  async "fails-a-turn"() {
    await say("Working…");
    return { error: { code: -32603, message: "Internal error", data: { details: "rate limited; try at 5 PM" } } };
  },
  async "fails-with-a-code"() {
    return { error: { code: 429, message: "Too many requests" } };
  },
  async dies() {
    await say("Working…");
    await settle();
    process.stderr.write("fatal: out of cheese\n  at brain.js:1\n");
    await pause(50);
    process.exit(1);
  },
  async "is-killed"() {
    await settle();
    process.kill(process.pid, "SIGKILL");
    return new Promise(() => {});
  },
  async "stops-talking"() {
    await say("Going quiet.");
    await settle();
    process.stdout.destroy();
    setTimeout(() => process.exit(0), 3_000);
    return new Promise(() => {});
  },
  /** Every kind of update there is, some of them with parts that no agent should send. */
  async updates() {
    await say("Hello, ");
    await say("wörld 👋 \u0000 \ud800 <done>");
    await say("");
    const chunk = (sessionUpdate, content, more = {}) => update({ sessionUpdate, content, ...more });
    await chunk("agent_thought_chunk", { type: "text", text: "Hm.", annotations: { priority: 0.5 } });
    await chunk("user_message_chunk", { type: "text", text: "You said this." });
    await chunk("agent_message_chunk", { type: "image", data: "aGk=", mimeType: "image/png" });
    await chunk("agent_message_chunk", { type: "audio", data: "aGk=", mimeType: "audio/wav" });
    await chunk("agent_message_chunk", { type: "resource_link", name: "readme", uri: "file:///readme.md" });
    await chunk("agent_message_chunk", { type: "resource", resource: { uri: "file:///a", text: "A" } });
    await chunk("agent_message_chunk", { type: "text", text: "With an id." }, { messageId: "m-1", _meta: { a: 1 } });
    await chunk("agent_message_chunk", { type: "hologram", data: "?" });
    await update({
      sessionUpdate: "tool_call",
      toolCallId: "t1",
      title: "Read a file",
      kind: "read",
      status: "pending",
      locations: [{ path: join(cwd, "README.md"), line: 3 }, { path: "relative.md" }],
      rawInput: { path: "README.md" },
    });
    // Numbers, keys and their order as JSON may hold them, which `JSON.stringify` would change.
    const odd =
      '{"b":1.0,"a":[-0,1e21,1E-7,12345678901234567890,1e400],"2":2,"1":1,"twice":1,"twice":2,"__proto__":{"a":1}}';
    const params = `{"sessionId":${JSON.stringify(sessionId)},"update":{"sessionUpdate":"tool_call","toolCallId":"t0","title":"Odd","rawInput":${odd}}}`;
    await write(`{"jsonrpc":"2.0","method":"session/update","params":${params}}\n`);
    await update({ sessionUpdate: "tool_call_update", toolCallId: "t1", status: "in_progress", title: null });
    await update({
      sessionUpdate: "tool_call_update",
      toolCallId: "t1",
      status: "completed",
      content: [
        { type: "content", content: { type: "text", text: "Its text." } },
        { type: "diff", path: join(cwd, "a.txt"), oldText: null, newText: "new" },
        { type: "terminal", terminalId: "term-1" },
      ],
      rawOutput: { ok: true, size: 9 },
    });
    await update({
      sessionUpdate: "tool_call_update",
      toolCallId: "t1",
      content: [{ type: "session", sessionId: "child" }, { type: "session" }, { type: "hologram" }],
    });
    await update({
      sessionUpdate: "tool_call",
      toolCallId: "t2",
      title: "Run",
      kind: "execute",
      rawInput: "x".repeat(70_000),
    });
    await update({
      sessionUpdate: "tool_call_update",
      toolCallId: "t2",
      status: "failed",
      rawOutput: "é".repeat(40_000),
    });
    await update({ sessionUpdate: "tool_call_update", toolCallId: "never-seen", status: "completed" });
    await update({ sessionUpdate: "tool_call", toolCallId: "t3", title: "", kind: "teleport", status: "lost" });
    await update({
      sessionUpdate: "plan",
      entries: [
        { content: "Read", priority: "high", status: "completed" },
        { content: "Write", priority: "low", status: "in_progress" },
      ],
    });
    await update({ sessionUpdate: "plan", entries: [] });
    await update({
      sessionUpdate: "available_commands_update",
      availableCommands: [{ name: "go", description: "Go" }],
    });
    await update({ sessionUpdate: "current_mode_update", currentModeId: "ask" });
    await update({ sessionUpdate: "config_option_update", configOptions: CONFIG });
    await update({ sessionUpdate: "session_info_update", title: "A title", updatedAt: "2026-01-01T00:00:00Z" });
    await update({ sessionUpdate: "usage_update", used: 12_345.4, size: 200_000 });
    await update({
      sessionUpdate: "usage_update",
      used: 20_000,
      size: 200_000,
      cost: { amount: 0.125, currency: "USD" },
    });
    await update({ sessionUpdate: "usage_update", used: 1, size: 2, cost: { amount: 1.005, currency: "EUR" } });
    await update({ sessionUpdate: "usage_update", used: 1, size: 2, cost: null });
    await update({ sessionUpdate: "usage_update", used: "many", size: null });
    await update({ sessionUpdate: "notice", title: "Model changed", description: "Large was full" });
    await update({ sessionUpdate: "vendor_thing", anything: [1, 2] });
    // What only a client that said so should be sent, well and badly formed.
    for (const said of [
      { sessionUpdate: "plan_update", plan: { type: "markdown", planId: "p", content: "plan" } },
      { sessionUpdate: "plan_removed", planId: "p" },
      { sessionUpdate: "subagent_update", sessionId: "child", state: { state: "idle" } },
      { sessionUpdate: "session_message", messageId: "m", content: [{ type: "text", text: "hidden" }] },
      { sessionUpdate: "session_message_chunk", messageId: "m", content: { type: "text", text: "hidden" } },
    ]) {
      await update(said);
      await update({ sessionUpdate: said.sessionUpdate });
    }
    await update({ sessionUpdate: "agent_message_chunk" });
    await update({ sessionUpdate: "agent_message_chunk", content: { type: "text" } });
    await update({});
    await update(null);
    await send({
      method: "session/update",
      params: { sessionId: "somebody else's", update: { sessionUpdate: "plan", entries: [] } },
    });
    await send({ method: "session/update", params: {} });
    await send({ method: "session/update" });
    await say("Done.");
    return { result: { stopReason: "end_turn" } };
  },
  /** Pictures and recordings in every place where an agent may put one, and what only looks like one. */
  async "returns-media"() {
    const bytes = (start, rest) => Buffer.concat([Buffer.from(start, "latin1"), Buffer.from(rest)]);
    const png = (rest) => bytes("\x89PNG\r\n\x1a\n", rest);
    const encoded = (held) => Buffer.from(held).toString("base64");
    const image = (held, mimeType = "image/png", more = {}) => ({
      type: "image",
      data: typeof held === "string" ? held : encoded(held),
      mimeType,
      ...more,
    });
    const audio = (held, mimeType) => ({ type: "audio", data: encoded(held), mimeType });
    let calls = 0;
    const called = async (title, blocks, more = {}) => {
      const toolCallId = `t${++calls}`;
      await update({ sessionUpdate: "tool_call", toolCallId, title, kind: "read", status: "pending" });
      const content = blocks.map((content) => ({ type: "content", content }));
      await update({ sessionUpdate: "tool_call_update", toolCallId, status: "completed", content, ...more });
      await settle();
    };
    const page = png("the page");
    const text = { type: "text", text: "Looked." };
    await called("A page", [text, image(page, "image/png", { uri: "file:///work/out/the%20page.png" })]);
    await called("The same page", [image(page)]);
    await called("Sounds", [
      audio(bytes("ID3\x04", "a song"), "audio/mp3"),
      audio(bytes("RIFF\0\0\0\0WAVE", "a word"), "audio/x-wav"),
      audio(bytes("OggS", "said to be a wave"), "audio/wav"),
    ]);
    await called("Types", [
      image(bytes("\xff\xd8\xff", "a photo"), "image/jpg"),
      image(bytes("GIF89a", "moves"), "image/*"),
      image(bytes("RIFF\0\0\0\0WEBP", "small"), "audio/webp"),
      image(png("not a photo"), "image/jpeg"),
      image(Buffer.from("<svg xmlns='http://www.w3.org/2000/svg'/>"), "image/svg+xml"),
      image(Buffer.from("<script>alert(1)</script>"), "text/html"),
      image(Buffer.from("just text"), ""),
    ]);
    await called("Names", [
      image(png("1"), "image/png", { uri: "../../etc/passwd" }),
      image(png("2"), "image/png", { uri: "C:\\work\\a.png?x=1#y" }),
      image(png("3"), "image/png", { uri: `https://example.com/${"n".repeat(300)}.png` }),
      image(png("4"), "image/png", { uri: "file:///%zz/50%.png" }),
      image(png("5"), "image/png", { uri: "a\u202e\u0000b.png" }),
      image(png("6"), "image/png", { uri: "data:image/png;base64,AAAA" }),
      image(png("7"), "image/png", { uri: "https://example.com/.." }),
    ]);
    await called("Not base64", [
      image("***"),
      image(""),
      image("iVBORw0KGgo"),
      image(` ${encoded(png("spaces")).replace(/(.{4})/g, "$1\n")}`),
      image(
        encoded(png([0xfb, 0xff, 0xfe]))
          .replace(/\+/g, "-")
          .replace(/\//g, "_"),
      ),
    ]);
    const resource = (more) => ({ type: "resource", resource: { uri: "file:///a/b%20c.png", ...more } });
    await called("Resources", [
      resource({ blob: encoded(png("in a resource")), mimeType: "image/png" }),
      resource({ blob: encoded(Buffer.from("%PDF-1.7")), mimeType: "application/pdf" }),
      resource({ blob: encoded(Buffer.from("what is it")) }),
      resource({ text: "aGVsbG8=", mimeType: "image/png" }),
      { type: "resource_link", name: "far", uri: "https://example.com/far.png", mimeType: "image/png" },
    ]);
    const url = `data:image/png;base64,${encoded(png("in a URL"))}`;
    await called("Raw output", [], {
      rawOutput: {
        content: [{ type: "text", text: `see ${url}` }, image(png("of MCP")), image(page)],
        structuredContent: {
          shot: { type: "image", source: { type: "base64", media_type: "image/png", data: "aGk=" } },
        },
        items: [{ type: "input_image", image_url: url }, { image_url: "data:text/html;base64,aGk=" }],
        deep: Array.from({ length: 60 }).reduce((held) => ({ held }), image(png("far down"))),
      },
    });
    await called("Raw output that is a list", [], { rawOutput: [image(png("in a list")), 5, null, url] });
    await update({
      sessionUpdate: "tool_call",
      toolCallId: "given",
      title: "Was given one",
      rawInput: { picture: image(png("given to it")), url },
      content: [{ type: "content", content: image(png("at the start")) }],
    });
    await called(
      "Many",
      Array.from({ length: 35 }, (_, i) => image(png(`number ${i}`))),
    );
    await called("Large", [image(png(new Uint8Array(20 * 1024 * 1024 - 7))), image(png(new Uint8Array(1024 * 1024)))]);
    await called("Protected", [image(png(`it says ${prompt}`)), text]);
    for (const kind of ["agent_message_chunk", "agent_thought_chunk", "user_message_chunk"]) {
      await update({ sessionUpdate: kind, content: image(png(kind)) });
      await update({ sessionUpdate: kind, content: { type: "text", text: url } });
    }
    await say("Those were all.");
    return { result: { stopReason: "end_turn" } };
  },
  /** Lines that are not messages, and messages in unusual clothes. */
  async "prints-junk"() {
    const junk = ["Debugger listening on ws://127.0.0.1", "", "   ", "5", "null", '"text"', "[]", "{}", '{"half": '];
    const almost = [
      '{"jsonrpc":"2.0"}',
      '{"jsonrpc":"1.0","method":"session/update"}',
      Buffer.from([0x7b, 0xff, 0xfe, 0x7d]),
    ];
    // One at a time: which of them is answered first is no matter.
    for (const piece of [...junk, ...almost]) {
      await write(Buffer.concat([Buffer.from(piece), Buffer.from("\n")]));
      await pause(40);
    }
    await send({ id: "nobody-asked", result: { ok: true } });
    await send({ method: "vendor/notice", params: { a: 1 } });
    await tell("vendor/question", { a: 1 });
    await tell("terminal/create", { sessionId, command: "ls" });
    await tell("fs/read_text_file", { sessionId });
    await tell("fs/read_text_file", null);
    await tell("session/request_permission", { sessionId, options: "none" });
    await send({ id: null, method: "vendor/null", params: {} });
    await settle();
    await send({ id: 7.5, method: "vendor/fraction", params: {} });
    const text = JSON.stringify({
      jsonrpc: "2.0",
      method: "session/update",
      params: {
        sessionId,
        update: { sessionUpdate: "agent_message_chunk", content: { type: "text", text: "piece by piece 👋" } },
      },
    });
    const bytes = Buffer.from(` ${text} \r\n`);
    const middle = bytes.indexOf(Buffer.from("👋")) + 2;
    await write(bytes.subarray(0, middle));
    await pause(60);
    await write(bytes.subarray(middle));
    await write(`${text}${text}\n`);
    await say("After the junk.");
    return { result: { stopReason: "end_turn" } };
  },
  /** Files that Orrery opens for its agent. */
  async "asks-for-files"() {
    const at = (name) => join(cwd, name);
    writeFileSync(at("lines.txt"), "one\ntwo\r\nthree\n\nfive");
    writeFileSync(at("bytes.bin"), Buffer.from([0x61, 0xff, 0x00, 0x62]));
    writeFileSync(at("marked.txt"), "\ufeffwith a mark");
    const read = (path, more = {}) => tell("fs/read_text_file", { sessionId, path, ...more });
    await read(at("lines.txt"));
    await read(at("lines.txt"), { line: 2 });
    await read(at("lines.txt"), { line: 2, limit: 1 });
    await read(at("lines.txt"), { line: 0, limit: 2 });
    await read(at("lines.txt"), { limit: 1 });
    await read(at("lines.txt"), { line: 99, limit: 5 });
    await read(at("lines.txt"), { line: null, limit: null });
    await read(at("lines.txt"), { line: 2, limit: 0 });
    await read(at("lines.txt"), { line: -1 });
    await read(at("lines.txt"), { line: 1.5 });
    await read(at("bytes.bin"));
    await read(at("marked.txt"));
    await read(at("no-such-file.txt"));
    await read(at("no/such/folder.txt"));
    await read(cwd);
    await read("lines.txt");
    await read("");
    await tell("fs/read_text_file", { sessionId: "another", path: at("lines.txt") });
    const put = (path, content) => tell("fs/write_text_file", { sessionId, path, content });
    await put(at("written.txt"), "wörld\n\ud800");
    await put(at("written.txt"), "");
    await put(at("new/folder/file.txt"), "deep");
    await put(at("lines.txt/under-a-file"), "?");
    await put(cwd, "?");
    await tell("fs/write_text_file", { sessionId, path: at("written.txt") });
    return { result: { stopReason: "end_turn" } };
  },
  /** Files of the workspace, and links that lead out of it, to the folder that its environment names. */
  async "follows-links"() {
    const at = (...names) => join(cwd, "links", basename(log, ".jsonl"), ...names);
    const outside = process.env.OUTSIDE;
    mkdirSync(at("folder"), { recursive: true });
    writeFileSync(at("plain.txt"), "inside\n");
    symlinkSync(at("plain.txt"), at("within.txt"), "file");
    symlinkSync(join(outside, "secret.txt"), at("out.txt"), "file");
    symlinkSync(join(outside, "new.txt"), at("new.txt"), "file");
    symlinkSync(outside, at("out"), "dir");
    const answers = [];
    const read = async (name) =>
      answers.push(["read", name, await request("fs/read_text_file", { sessionId, path: at(name) })]);
    const put = async (name) => {
      const content = `by ${basename(log)}\n`;
      answers.push(["write", name, await request("fs/write_text_file", { sessionId, path: at(name), content })]);
    };
    const there = ["plain.txt", "within.txt", "out.txt", "new.txt"];
    for (const name of [...there, "out/secret.txt", "none.txt", "folder"]) await read(name);
    for (const name of [...there, "out/made.txt", "fresh.txt", "made/deep/file.txt"]) await put(name);
    for (const name of ["plain.txt", "fresh.txt"]) await read(name);
    // As a file tool tells it, for who asks which files the run has.
    const locations = [...there, "out/secret.txt", "made/deep/file.txt", "none.txt"].map((name) => ({
      path: at(name),
    }));
    const tool = { toolCallId: "written", title: "Wrote files", kind: "edit", status: "completed", locations };
    await update({ sessionUpdate: "tool_call", ...tool });
    for (const answer of answers) await say(`${JSON.stringify(answer)}\n`);
    return { result: { stopReason: "end_turn" } };
  },
  /** Forms that Orrery puts to a person only if it can show them. */
  async "asks-odd-questions"() {
    const form = (requestedSchema, more = {}) =>
      tell("elicitation/create", { sessionId, mode: "form", message: "Which?", requestedSchema, ...more });
    await tell("elicitation/create", {
      sessionId,
      mode: "url",
      message: "Go there",
      url: "https://example.com",
      elicitationId: "e",
    });
    await tell("elicitation/create", { sessionId, mode: "form", message: "No schema" });
    await form({ type: "object", properties: {} });
    await form({ type: "object", properties: { deep: { type: "object", properties: {} } } });
    await form({ type: "object", properties: { a: { type: "string" } } }, { sessionId: "another" });
    return { result: { stopReason: "end_turn" } };
  },
  async "asks-a-long-form"() {
    await tell("elicitation/create", {
      sessionId,
      mode: "form",
      message: "Tell me about it.",
      toolCallId: "t9",
      requestedSchema: {
        type: "object",
        title: "About",
        description: "All of it",
        required: ["name", "size"],
        properties: {
          name: { type: "string", title: "Name", minLength: 2, maxLength: 9 },
          size: { type: "integer", minimum: 1, maximum: 5, default: 3 },
          sure: { type: "boolean", default: true },
          color: {
            type: "string",
            oneOf: [
              { const: "r", title: "Red" },
              { const: "g", title: "Green" },
            ],
          },
          many: { type: "array", items: { type: "string", enum: ["a", "b"] }, maxItems: 1 },
        },
      },
    });
    return { result: { stopReason: "end_turn" } };
  },
  async "takes-a-question-back"() {
    await settle();
    void send({
      id: "withdrawn",
      method: "elicitation/create",
      params: {
        sessionId,
        mode: "form",
        message: "",
        requestedSchema: { type: "object", properties: { a: { type: "string" } } },
      },
    });
    const answer = new Promise((resolve) => waiting.set("withdrawn", resolve));
    await pause(1_500);
    await send({ method: "$/cancel_request", params: { requestId: "withdrawn" } });
    const { result, error } = await answer;
    await settle();
    await say(`withdrawn: ${JSON.stringify(result ?? error)}`);
    return { result: { stopReason: "end_turn" } };
  },
  /** Says what it was trusted with, wherever an agent may say something, and fails with it. */
  async "tells-its-secrets"() {
    const { KEY: key, PLAIN: plain } = process.env;
    await say(`The key is ${key}, and in pieces ${key?.slice(0, 5)}`);
    await say(`${key?.slice(5)}. Plain: ${plain}.`);
    await update({
      sessionUpdate: "tool_call",
      toolCallId: "t1",
      title: `curl ${key}`,
      rawInput: { [key]: [key], in: `<${key}>` },
      locations: [{ path: `/tmp/${key}` }],
    });
    await update({ sessionUpdate: "plan", entries: [{ content: `Use ${key}`, priority: "low", status: "pending" }] });
    await tell("fs/read_text_file", { sessionId, path: join(cwd, key ?? "none") });
    process.stderr.write(`could not use ${key}\n`);
    await pause(100);
    return { error: { code: -32000, message: `bad key ${key}`, data: { key } } };
  },
  /** Gives the answer that its step asks for in the third turn, and before that nearly. */
  async "answers-in-the-end"() {
    const answers = ["I would say blue.", '{ "color": 7 }', '```json\n{ "color": "blue", "why": "Sky." }\n```'];
    await say(answers[Math.min(turns - 1, 2)]);
    return { result: { stopReason: "end_turn" } };
  },
  /** Says where it is and what is there, and writes the notes that its prompt asks for. */
  async "looks-around"() {
    const seen = readdirSync(cwd).filter((name) => !name.startsWith("."));
    await say(`In ${cwd}: ${seen.sort().join(", ")}\n`);
    for (const [file] of prompt.matchAll(/\/[^\s"'`]+note\.md/g)) {
      mkdirSync(dirname(file), { recursive: true });
      writeFileSync(file, `Written in turn ${turns}.\n`);
    }
    return { result: { stopReason: "end_turn" } };
  },
  /** Works a little, so that another has to wait for it. */
  async "takes-its-time"() {
    await pause(5_000);
    return { result: { stopReason: "end_turn" } };
  },
  /** Works until it is told to stop, and then ends in one of four ways. */
  async "stops-when-told"() {
    await say("Until you say stop.");
    await new Promise((resolve) => (cancelled = resolve));
    await say("Stopping.");
    return { result: { stopReason: "cancelled" } };
  },
  /** Lists its commands before anything else in its turn, which is when a step certainly listens to its session. */
  async "lists-in-time"() {
    await send(commandsOf(sessionId));
    await say("Those are my commands.");
    return { result: { stopReason: "end_turn" } };
  },
  async "lists-for-another"() {
    await send(commandsOf("session-of-another"));
    await say("Those were not mine.");
    return { result: { stopReason: "end_turn" } };
  },
  async "ends-when-told"() {
    await say("Until you say stop.");
    await new Promise((resolve) => (cancelled = resolve));
    return { result: { stopReason: "end_turn" } };
  },
  async "fails-when-told"() {
    await say("Until you say stop.");
    await new Promise((resolve) => (cancelled = resolve));
    return { error: { code: -32800, message: "Request cancelled" } };
  },
  async "answers-nothing-when-told"() {
    await say("Until you say stop.");
    await new Promise((resolve) => (cancelled = resolve));
    return { result: null };
  },
  /** Works until somebody says go. The one that stops waits for that once it is told to, and the last does not stop. */
  async "ends-on-go"() {
    await say("Until you say go.");
    await come("go");
    return { result: { stopReason: "end_turn" } };
  },
  async "ends-on-second"() {
    await say("Until you say go for the second time.");
    await come("second");
    return { result: { stopReason: "end_turn" } };
  },
  async "stops-on-word"() {
    await say("Until you say stop and one word more.");
    await new Promise((resolve) => (cancelled = resolve));
    await come("word");
    return { result: { stopReason: "cancelled" } };
  },
  async "stops-never"() {
    await say("Whatever you say.");
    return new Promise(() => {});
  },
  async "stays-until-told"() {
    await say("I am at it.");
    return new Promise(() => {});
  },
  async "stays-for-good"() {
    await say("I am at it, whatever you say.");
    return new Promise(() => {});
  },
  /** Works for as long as it is let in its first process, and only answers in the next. */
  async "works-long"() {
    const mark = `${log}.worked`;
    if (existsSync(mark)) {
      await say("I am back.");
      return { result: { stopReason: "end_turn" } };
    }
    writeFileSync(mark, "");
    await say("This takes long.");
    return new Promise(() => {});
  },
};

async function answer(method, params) {
  if (method === "initialize") return FIRST[does] ?? { result: INITIALIZED };
  if (method === "session/new") {
    if (does === "never-starts" || does === "stays-unanswering") return new Promise(() => {});
    ({ cwd } = params);
    if (NEW[does]) return NEW[does];
    if (does === "lists-before") await send(commandsOf(sessionId));
    return { result: { sessionId, ...(does.startsWith("has-options") && { configOptions: config }) } };
  }
  if (method === "session/set_config_option") {
    const option = config.find(({ id }) => id === params.configId);
    if (does === "has-options-it-keeps") return { error: { code: -32602, message: "Invalid params", data: "fixed" } };
    if (option) option.currentValue = params.value;
    return { result: { configOptions: config } };
  }
  if (method === "session/prompt") {
    turns++;
    prompt = params.prompt.map(({ text = "" }) => text).join("\n");
    if (TURNS[does]) return TURNS[does]();
    await say("Nothing to it.");
    return { result: { stopReason: "end_turn" } };
  }
  return { error: { code: -32601, message: `"Method not found": ${method}` } };
}

for await (const line of createInterface({ input: process.stdin, crlfDelay: Infinity })) {
  appendFileSync(log, `${line}\n`);
  const message = JSON.parse(line);
  if (message.method === undefined) waiting.get(message.id)?.(message);
  else if (message.method === "session/cancel") cancelled();
  else if (message.id !== undefined)
    void answer(message.method, message.params).then((outcome) => {
      // Both in one write, so that the daemon has the list as soon as it has the answer.
      const behind = does === "lists-behind" && message.method === "session/new" ? lineOf(commandsOf(sessionId)) : "";
      return write(`${lineOf({ id: message.id, ...outcome })}${behind}`);
    });
}
