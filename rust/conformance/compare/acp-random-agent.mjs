/**
 * An ACP agent that says what the seed in its first argument makes up: every message of the protocol, valid or
 * with something in it changed, taken away or of another type, requests with odd ids, and junk between them.
 * Every message it gets is kept in the file its second argument names. With a third argument it says that it is
 * `cline`, `copilot` or `opencode`, and has the settings that Orrery guards on it (rust/vectors/acp/guarded.rec.mjs).
 */
import { appendFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";

const [, , seed, log, product] = process.argv;
const MESSAGES = 60;

/** Numbers in [0, 1), the same for the same seed (mulberry32). */
let state = Math.imul(Number(seed), 0x9e3779b1);
function random() {
  state = (state + 0x6d2b79f5) | 0;
  let t = Math.imul(state ^ (state >>> 15), 1 | state);
  t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
  return ((t ^ (t >>> 14)) >>> 0) / 2 ** 32;
}
for (let i = 0; i < 20; i++) random();
const chance = (part) => random() < part;
const below = (n) => Math.floor(random() * n);
const pick = (list) => list[below(list.length)];
const some = (most, make) => Array.from({ length: below(most + 1) }, make);
/** The fields of `all`, each there or not. */
const maybe = (all, part = 0.5) => Object.fromEntries(Object.entries(all).filter(() => chance(part)));

/** A number as JSON text that `JSON.stringify` would not write. */
const raw = (text) => `@raw ${text}@`;
const jsonOf = (value) => JSON.stringify(value).replace(/"@raw ([^@"]*)@"/g, "$1");

// None beyond what a number can hold: `1e400` is Infinity in JavaScript, which is told from null in few places.
const NUMBERS = [0, 1, -1, 3, 0.5, 1e21, 2 ** 31, 2 ** 53, -7.25, 1e-7].concat(
  ["1.0", "-0", "12345678901234567890", "1E2", "0.1e1", "-0.0"].map(raw),
);
const WORDS = [
  "",
  " ",
  "a",
  "done",
  "null",
  "ok\n",
  "wörld",
  "👋🏽",
  "\u0000",
  "\ud800",
  "\udc00x",
  "\u2028",
  "\r\n",
  "<b>",
].concat([
  "__proto__",
  "constructor",
  "end_turn",
  "text",
  "x".repeat(300),
  "é".repeat(4_100),
  "\t tab",
  '"',
  "\\",
  "\ufeff",
]);
const text = () => some(4, () => pick(WORDS)).join(pick(["", " "]));
const KEYS = ["a", "b", "2", "1", "type", "text", "__proto__", "id", "_meta", "path", "", "ключ"];
function anything(depth = 2) {
  const kind = below(depth > 0 ? 8 : 5);
  if (kind === 0) return null;
  if (kind === 1) return chance(0.5);
  if (kind === 2) return pick(NUMBERS);
  if (kind < 5) return text();
  if (kind === 5) return some(3, () => anything(depth - 1));
  // `fromEntries` defines a key of any name, `__proto__` too.
  return Object.fromEntries(some(3, () => [pick(KEYS), anything(depth - 1)]));
}

/** `value` with one thing in it changed, somewhere. */
function changed(value) {
  if (value === null || typeof value !== "object" || chance(0.15)) return anything();
  if (Array.isArray(value)) {
    if (value.length === 0 || chance(0.3)) return chance(0.5) ? [...value, anything()] : [];
    const at = below(value.length);
    return value.map((item, i) => (i === at ? changed(item) : item));
  }
  const names = Object.keys(value);
  const name = pick(names.length > 0 ? names : ["a"]);
  const how = below(6);
  if (how === 0) return Object.fromEntries(Object.entries(value).filter(([key]) => key !== name));
  if (how === 1) return { ...value, [name]: null };
  if (how === 2) return { ...value, [pick(KEYS)]: anything() };
  return { ...value, [name]: changed(value[name]) };
}
/** `value` as it is, or with a thing or two in it changed. */
const perhaps = (value, part = 0.4) => (chance(part) ? changed(chance(0.3) ? changed(value) : value) : value);

const sessionId = `session-of-${seed}`;
let cwd = "/";
const FILES = ["one.txt", "two.txt", "folder/three.txt", "none.txt", "."];
const path = () => (chance(0.9) ? join(cwd, pick(FILES)) : pick(["one.txt", "", "/nowhere/at/all", "../up.txt"]));
const meta = () => maybe({ _meta: chance(0.8) ? { vendor: anything(1) } : null }, 0.1);
const annotations = () =>
  maybe({ annotations: maybe({ audience: ["user"], priority: random(), lastModified: "now" }) }, 0.1);

const content = () => ({
  ...pick([
    () => ({ type: "text", text: text() }),
    () => ({ type: "text", text: text() }),
    () => ({ type: "text", text: text() }),
    () => ({ type: "image", data: "aGk=", mimeType: "image/png", ...maybe({ uri: "file:///a.png" }) }),
    () => ({ type: "audio", data: "aGk=", mimeType: "audio/wav" }),
    () => ({
      type: "resource_link",
      name: text(),
      uri: "file:///a",
      ...maybe({ title: text(), description: text(), size: pick(NUMBERS), mimeType: "text/plain" }),
    }),
    () => ({
      type: "resource",
      resource: { uri: "file:///a", ...(chance(0.5) ? { text: text() } : { blob: "aGk=" }) },
    }),
  ])(),
  ...annotations(),
  ...meta(),
});
const toolContent = () =>
  pick([
    () => ({ type: "content", content: content() }),
    () => ({ type: "diff", path: path(), newText: text(), ...maybe({ oldText: chance(0.5) ? text() : null }) }),
    () => ({ type: "terminal", terminalId: "term" }),
  ])();
const KINDS = ["read", "edit", "delete", "move", "search", "execute", "think", "fetch", "switch_mode", "other"];
const toolFields = () =>
  maybe({
    title: text(),
    kind: pick(KINDS),
    status: pick(["pending", "in_progress", "completed", "failed"]),
    content: some(2, toolContent),
    locations: some(2, () => ({ path: path(), ...maybe({ line: pick([0, 1, 7, null]) }) })),
    rawInput: anything(3),
    rawOutput: anything(3),
  });
/** What Cline calls its tools in what it asks, and one that Orrery refuses by itself. */
const CLINE_ASKS = [
  'run_commands: {"commands":["ls"]}',
  'read_files: {"files":[{"path":"one.txt"}]}',
  'editor: {"path":"folder/three.txt"}',
  "apply_patch",
  "spawn_agent",
  "ask_question: ",
];
const toolCallId = () => pick(["t1", "t2", "t3", "t4", ""]);
const choice = () => ({ value: pick(["small", "large", "x"]), name: text(), ...maybe({ description: text() }) });
const option = () => ({
  id: pick(["model", "effort", "speed"]),
  name: text(),
  ...maybe({ category: pick(["model", "mode", "thought_level", "other"]), description: text() }),
  ...(chance(0.2)
    ? { type: "boolean", currentValue: chance(0.5) }
    : {
        type: "select",
        currentValue: pick(["small", "large", "x"]),
        options: chance(0.7)
          ? some(3, choice)
          : some(2, () => ({ group: text(), name: text(), options: some(2, choice) })),
      }),
});
/** The setting by which an agent of a product would stop asking, seldom on. */
const GUARDED = {
  cline: () => ({
    id: "auto_approve",
    name: text(),
    ...(chance(0.7)
      ? { type: "boolean", currentValue: chance(0.15) }
      : { type: "select", currentValue: pick(["false", "false", "false", "true", ""]), options: some(2, choice) }),
  }),
  copilot: () =>
    chance(0.5)
      ? { id: "allow_all", name: text(), type: "boolean", currentValue: chance(0.15) }
      : {
          id: pick(["mode", "allow_all"]),
          name: text(),
          type: "select",
          currentValue: pick(["off", "agent", "plan", "off", "https://a.example/#autopilot", "on"]),
          options: some(2, choice),
        },
  opencode: () => ({
    id: "mode",
    name: text(),
    ...(chance(0.95)
      ? { type: "select", currentValue: chance(0.85) ? "build" : pick(["plan", "", "Build"]), options: some(2, choice) }
      : { type: "boolean", currentValue: true }),
  }),
};
/** All its settings. */
const settings = () => {
  const settings = some(3, option);
  if (product && chance(0.7)) settings.splice(below(settings.length + 1), 0, GUARDED[product]());
  return settings;
};
const modes = () => ({
  currentModeId: pick(["ask", "code"]),
  availableModes: some(2, () => ({ id: pick(["ask", "code"]), name: text(), ...maybe({ description: text() }) })),
});

/** An update of each kind, the talk of an agent more often than the rest. */
const UPDATES = {
  agent_message_chunk: () => ({ content: content(), ...maybe({ messageId: text() }, 0.1) }),
  agent_thought_chunk: () => ({ content: content() }),
  user_message_chunk: () => ({ content: content() }),
  tool_call: () => ({ toolCallId: toolCallId(), title: text(), ...toolFields() }),
  tool_call_update: () => ({ toolCallId: toolCallId(), ...toolFields() }),
  plan: () => ({
    entries: some(3, () => ({
      content: text(),
      priority: pick(["high", "medium", "low"]),
      status: pick(["pending", "in_progress", "completed"]),
    })),
  }),
  available_commands_update: () => ({
    availableCommands: some(2, () => ({ name: text(), description: text(), ...maybe({ input: { hint: text() } }) })),
  }),
  current_mode_update: () => ({ currentModeId: pick(["ask", "code"]) }),
  config_option_update: () => ({ configOptions: settings() }),
  session_info_update: () => maybe({ title: text(), updatedAt: "2026-01-01T00:00:00Z" }),
  usage_update: () => ({
    used: pick(NUMBERS),
    size: pick(NUMBERS),
    ...maybe({ cost: chance(0.8) ? { amount: pick(NUMBERS), currency: pick(["USD", "EUR", "usd", ""]) } : null }),
  }),
  vendor_thing: () => ({ anything: anything() }),
};
const TALK = ["agent_message_chunk", "agent_message_chunk", "agent_thought_chunk", "tool_call", "tool_call_update"];
function update() {
  const sessionUpdate = chance(0.5) ? pick(TALK) : pick(Object.keys(UPDATES));
  const params = { sessionId, update: { sessionUpdate, ...UPDATES[sessionUpdate](), ...meta() } };
  return { method: "session/update", params: perhaps(params) };
}

const property = () =>
  pick([
    () => ({
      type: "string",
      ...maybe({ title: text(), minLength: 1, maxLength: 9, format: "email", default: text() }, 0.3),
    }),
    () => ({ type: pick(["integer", "number"]), ...maybe({ minimum: 1, maximum: 5, default: pick(NUMBERS) }, 0.3) }),
    () => ({ type: "boolean", ...maybe({ default: true, description: text() }, 0.3) }),
    () => ({ type: "string", enum: some(3, text) }),
    () => ({ type: "string", oneOf: some(2, () => ({ const: text(), title: text() })) }),
    () => ({ type: "array", items: { type: "string", enum: ["a", "b"] }, ...maybe({ minItems: 1, maxItems: 1 }, 0.3) }),
  ])();
/** What an agent may ask of Orrery, and some things it may not. */
const REQUESTS = {
  "session/request_permission": () => ({
    sessionId,
    toolCall: {
      toolCallId: toolCallId(),
      ...toolFields(),
      ...(product === "cline" && chance(0.8) ? { title: pick(CLINE_ASKS) } : {}),
    },
    options: some(4, () => ({
      optionId: pick(["yes", "always", "no", "never"]),
      name: text(),
      kind: pick(["allow_once", "allow_always", "reject_once", "reject_always"]),
    })),
  }),
  "fs/read_text_file": () => ({
    sessionId,
    path: path(),
    ...maybe({ line: pick([0, 1, 2, 9]), limit: pick([0, 1, 9]) }),
  }),
  "fs/write_text_file": () => ({ sessionId, path: path(), content: text() }),
  "terminal/create": () => ({ sessionId, command: "ls" }),
  "elicitation/create": () => ({
    sessionId,
    mode: pick(["form", "form", "form", "url"]),
    message: text(),
    requestedSchema: {
      type: "object",
      properties: Object.fromEntries(some(3, () => [pick(["name", "size", "a b"]), property()])),
      ...maybe({ required: ["name"], title: text() }, 0.3),
    },
  }),
  "vendor/question": () => anything(),
};
/** A line that is no message, or nearly one. */
const JUNK = [
  () =>
    pick(["", "  ", "5", "null", '"text"', "[]", "{}", "Debugger listening on ws://127.0.0.1", "\ufeff{}", "\u0000"]),
  () => jsonOf(anything(3)),
  () => jsonOf({ jsonrpc: "2.0", ...update() }).slice(0, 5 + below(90)),
  () => jsonOf([{ jsonrpc: "2.0", ...update() }]),
  () => jsonOf(update()),
  () => jsonOf({ jsonrpc: "1.0", ...update() }),
  () => jsonOf({ jsonrpc: "2.0", ...update() }).repeat(2),
  () => jsonOf({ jsonrpc: "2.0", id: pick(["nobody-asked", 99, null]), result: anything() }),
  () => jsonOf({ jsonrpc: "2.0", id: 98, error: anything() }),
  () =>
    jsonOf({
      jsonrpc: "2.0",
      method: pick(["vendor/notice", "session/prompt", "", "session/cancel"]),
      params: anything(),
    }),
  () => ` ${jsonOf({ jsonrpc: "2.0", ...update() })} \r`,
];

const pause = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const write = (line) => new Promise((resolve) => process.stdout.write(`${line}\n`, resolve));
/** Long enough that what was said before is dealt with: updates, requests and junk are taken side by side. */
const settle = () => pause(25);

const isObject = (value) => typeof value === "object" && value !== null;
const isText = (value) => typeof value === "string" && !value.startsWith("@raw ");
/**
 * What a question of Cline's must have right for both languages to do the same with it (rust/DIFFERENCES.md).
 * Without a call, or with a title that is no text, its guard in TypeScript ends the session, and Rust refuses the
 * question. The guard also answers with the name of an option by itself, and Rust cancels where that is no text.
 */
function mend(params, right) {
  if (!isObject(params)) return;
  params.toolCall ??= right.toolCall;
  if (isObject(params.toolCall) && !isText(params.toolCall.title ?? "")) params.toolCall.title = "editor";
  for (const option of Array.isArray(params.options) ? params.options : [])
    if (isObject(option) && !isText(option.optionId)) option.optionId = "no";
}

const waiting = new Map();
/** The id of the answer to a request, as text: `1.0` is 1 in it, and an id that is none, null. */
function answeredUnder(id) {
  const read = JSON.parse(jsonOf(id));
  return typeof read === "object" ? "null" : JSON.stringify(read);
}
let asked = 0;
async function ask() {
  const method = pick(Object.keys(REQUESTS));
  const id = chance(0.9) ? ++asked : pick(["text", "", 7.5, -1, null, raw("1.0"), { a: 1 }]);
  const right = REQUESTS[method]();
  const message = { jsonrpc: "2.0", id, method, params: perhaps(right) };
  if (product === "cline" && method === "session/request_permission") mend(message.params, right);
  await settle();
  const answered = new Promise((resolve) => waiting.set(answeredUnder(id), resolve));
  await write(jsonOf(message));
  // A form that can be shown waits for a person: it is taken back. The other answers come by themselves, one from a
  // slow disk later than what is asked next would be answered.
  const patience = method === "elicitation/create" ? 250 : 10_000;
  if ((await Promise.race([answered, pause(patience)])) !== "answered") {
    await write(jsonOf({ jsonrpc: "2.0", method: "$/cancel_request", params: { requestId: id } }));
    await Promise.race([answered, pause(10_000)]);
  }
  await settle();
}

/** Orrery took back the turn of an agent that may no longer go on. */
let cancelled = false;
async function turn() {
  writeFileSync(join(cwd, "one.txt"), "one\ntwo\r\nthree\n");
  for (let i = 0; i < MESSAGES; i++) {
    const kind = random();
    if (kind < 0.8) {
      const said = jsonOf({ jsonrpc: "2.0", ...update() });
      await write(said);
      // What it says from here on would be heard or not, as fast as Orrery is.
      if (product && said.includes("config_option_update")) await settle();
      if (cancelled) return { result: { stopReason: "cancelled" } };
    } else if (kind < 0.9) await ask();
    else {
      await settle();
      await write(pick(JUNK)());
      await settle();
    }
  }
  // What was decided is noted beside the turn: a turn that ends right after may lose the note.
  await pause(500);
  const usage = {
    inputTokens: pick(NUMBERS),
    outputTokens: 5,
    totalTokens: pick(NUMBERS),
    ...maybe({ thoughtTokens: 1 }),
  };
  const stopReason = pick(["end_turn", "end_turn", "end_turn", "max_tokens", "refusal"]);
  return perhaps({ result: { stopReason, ...maybe({ usage, _meta: anything() }, 0.3) } }, 0.2);
}

async function answer(method, params) {
  if (method === "initialize") {
    const agentCapabilities = {
      ...maybe({ loadSession: true, promptCapabilities: maybe({ image: true, embeddedContext: true }) }),
      ...maybe({ sessionCapabilities: maybe({ list: {}, resume: {}, fork: {} }) }),
    };
    const authMethods = some(2, () => ({ id: "login", name: text(), ...maybe({ description: text() }) }));
    const agentInfo = { name: text(), version: "1", ...maybe({ title: text() }) };
    if (product === "cline" && chance(0.95)) {
      Object.assign(agentInfo, { name: "cline", version: chance(0.95) ? "3.0.75" : "3.0.76" });
      return { result: { protocolVersion: 1, agentCapabilities, agentInfo } };
    }
    const result = { protocolVersion: 1, agentCapabilities, ...maybe({ agentInfo, authMethods }) };
    return { result: perhaps(result, 0.2) };
  }
  if (method === "session/new") {
    ({ cwd } = params);
    return { result: perhaps({ sessionId, ...maybe({ modes: modes(), configOptions: settings() }) }, 0.1) };
  }
  if (method === "session/set_config_option" && product)
    return chance(0.8)
      ? { result: perhaps({ configOptions: settings() }, 0.2) }
      : { error: { code: -32602, message: text() } };
  if (method === "session/prompt") return turn();
  return { error: { code: -32601, message: `"Method not found": ${method}` } };
}

function hear(line) {
  appendFileSync(log, `${line}\n`);
  const message = JSON.parse(line);
  if (message.method === "session/cancel") cancelled = true;
  if (message.method === undefined) waiting.get(JSON.stringify(message.id))?.("answered");
  else if (message.id !== undefined)
    void answer(message.method, message.params).then((outcome) =>
      // The id last: an answer that names no request would leave the turn open for ever.
      write(jsonOf({ jsonrpc: "2.0", ...outcome, id: message.id })),
    );
}

// Not `node:readline`, which ends a line at U+2028 as well.
let rest = "";
for await (const piece of process.stdin.setEncoding("utf8")) {
  const lines = (rest + piece).split("\n");
  rest = lines.pop();
  lines.forEach(hear);
}
