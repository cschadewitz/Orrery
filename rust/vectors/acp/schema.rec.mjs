// What the ACP SDK makes of the requests and notifications Orrery takes from an agent: the value it
// hands on, or what it says is wrong. Most cases are a valid message with a few things in it changed.
import * as schemas from "../../../packages/agents/node_modules/@agentclientprotocol/sdk/dist/v1/schema/zod.gen.js";

const meta = { _meta: { "x/y": [1, null, { deep: true }] } };
const annotations = { audience: ["user", "assistant"], lastModified: "2026-01-01", priority: 0.5, ...meta };
const blocks = [
  { type: "text", text: "héllo", annotations, ...meta },
  { type: "image", data: "aGk=", mimeType: "image/png", uri: "file:///a.png" },
  { type: "audio", data: "aGk=", mimeType: "audio/wav", annotations: null },
  {
    type: "resource_link",
    name: "a",
    uri: "file:///a",
    size: 12,
    title: "A",
    description: null,
    mimeType: "text/plain",
  },
  { type: "resource", resource: { uri: "file:///a", text: "x", mimeType: "text/plain" }, ...meta },
  { type: "resource", resource: { uri: "file:///a", blob: "aGk=" } },
];
const toolCall = {
  toolCallId: "call-1",
  title: "Run",
  name: "Bash",
  kind: "execute",
  status: "pending",
  content: [
    { type: "content", content: blocks[0] },
    { type: "diff", path: "/a", oldText: null, newText: "b", ...meta },
    { type: "terminal", terminalId: "t1" },
    { type: "session", sessionId: "s2", ...meta },
  ],
  locations: [
    { path: "/a", line: 3 },
    { path: "/b", line: null, ...meta },
  ],
  rawInput: { command: "ls", 7: "seven", n: 1.5 },
  rawOutput: null,
  ...meta,
};
const configOptions = [
  {
    id: "model",
    name: "Model",
    description: "Which",
    category: "model",
    type: "select",
    currentValue: "a",
    options: [
      { value: "a", name: "A", description: "first" },
      { value: "b", name: "B", ...meta },
    ],
  },
  {
    type: "select",
    id: "mode",
    name: "Mode",
    currentValue: "x",
    options: [{ group: "g", name: "G", options: [{ value: "x", name: "X" }] }],
  },
  { id: "fast", name: "Fast", type: "boolean", currentValue: true, category: "own", ...meta },
  { id: "speed", name: "Speed", type: "boolean", currentValue: false, category: "speed" },
];
const updates = [
  { sessionUpdate: "user_message_chunk", content: blocks[1], messageId: "m1" },
  { sessionUpdate: "agent_message_chunk", content: blocks[0], ...meta },
  { sessionUpdate: "agent_message_chunk", content: blocks[4] },
  { sessionUpdate: "agent_thought_chunk", content: blocks[3], messageId: null },
  { sessionUpdate: "agent_thought_chunk", content: blocks[2] },
  { sessionUpdate: "tool_call", ...toolCall },
  { sessionUpdate: "tool_call_update", ...toolCall, status: "completed" },
  {
    sessionUpdate: "plan",
    entries: [
      { content: "a", priority: "high", status: "pending" },
      { content: "b", priority: "low", status: "completed", ...meta },
    ],
  },
  {
    sessionUpdate: "available_commands_update",
    availableCommands: [
      { name: "a", description: "A", input: { hint: "h" } },
      { name: "b", description: "B", input: null },
    ],
  },
  { sessionUpdate: "current_mode_update", currentModeId: "plan" },
  { sessionUpdate: "config_option_update", configOptions },
  { sessionUpdate: "session_info_update", title: "T", updatedAt: null },
  { sessionUpdate: "usage_update", used: 10, size: 20, cost: { amount: 0.1, currency: "USD" } },
  { sessionUpdate: "notice", severity: "warning", title: "Careful", description: "now" },
  { sessionUpdate: "compaction_update", compactionId: "c", status: "completed", summary: [blocks[0]], error: null },
  { sessionUpdate: "compaction_summary_chunk", compactionId: "c", content: blocks[5] },
];
const unadvertised = [
  { sessionUpdate: "plan_update", plan: { type: "markdown", planId: "p", content: "plan", path: "/a.md" } },
  {
    sessionUpdate: "plan_update",
    plan: { type: "items", planId: "p", entries: [{ content: "a", priority: "high", status: "pending" }] },
  },
  { sessionUpdate: "plan_removed", planId: "p", ...meta },
  {
    sessionUpdate: "subagent_update",
    sessionId: "child",
    title: "Child",
    capabilities: { cancel: {} },
    state: { state: "idle", stopReason: "end_turn" },
    cwd: "/a",
    additionalDirectories: ["/b"],
  },
  { sessionUpdate: "session_message", messageId: "m", senderSessionId: "s", content: [blocks[0]] },
  { sessionUpdate: "session_message_chunk", messageId: "m", content: blocks[0] },
];
const UNADVERTISED = new Set(unadvertised.map((update) => update.sessionUpdate));
const form = {
  type: "object",
  title: "Q",
  description: "Why",
  properties: {
    text: { type: "string", title: "T", minLength: 1, maxLength: 5, pattern: "a", format: "email", default: "a" },
    one: {
      type: "string",
      oneOf: [
        { const: "a", title: "A" },
        { const: "b", title: "B", description: "bee" },
      ],
    },
    old: { type: "string", enum: ["a", "b"] },
    number: { type: "number", minimum: 0.5, maximum: 3, default: 1 },
    10: { type: "integer", minimum: 1, maximum: 9007199254740992, default: 2 },
    yes: { type: "boolean", default: false, ...meta },
    many: { type: "array", items: { type: "string", enum: ["a"] }, minItems: 0, maxItems: 2, default: ["a"] },
    some: { type: "array", items: { anyOf: [{ const: "a", title: "A" }] } },
    own: { type: "colour", palette: ["red"], title: 4 },
    ownItems: { type: "array", items: { type: "date", from: "2026" } },
  },
  required: ["text"],
  ...meta,
};
const bases = {
  permission: [
    {
      sessionId: "s",
      toolCall,
      options: [
        { optionId: "a", name: "Allow", kind: "allow_once" },
        { optionId: "r", name: "Reject", kind: "reject_always", ...meta },
      ],
      ...meta,
    },
  ],
  read: [{ sessionId: "s", path: "/a", line: 1, limit: null, ...meta }],
  write: [{ sessionId: "s", path: "/a", content: "x", ...meta }],
  notification: [...updates, ...unadvertised].map((update) => ({ sessionId: "s", update, ...meta })),
  elicitation: [
    { mode: "form", sessionId: "s", toolCallId: "t", message: "Which?", requestedSchema: form, ...meta },
    { mode: "form", requestId: 4, message: "Which?", requestedSchema: { properties: {} } },
    { mode: "url", sessionId: "s", elicitationId: "e", url: " https://example.com/a\n b ", message: "Go" },
    { mode: "own", requestId: null, message: "Own", extra: { a: 1 }, sessionId: 5 },
  ],
};

const JUNK = [
  undefined,
  null,
  true,
  0,
  -1,
  1.5,
  4294967296,
  9007199254740994,
  "",
  "text",
  "form",
  "string",
  [],
  [null, 3],
  {},
  { type: "text" },
];

/** `value` with one thing in it, wherever it is, removed, replaced or joined by an unknown field. */
function change(value, random) {
  const copy = structuredClone(value);
  const places = [];
  const walk = (node) => {
    if (node === null || typeof node !== "object") return;
    for (const key of Object.keys(node)) {
      places.push([node, key]);
      walk(node[key]);
    }
  };
  walk(copy);
  if (!places.length) return copy;
  const [node, key] = places[Math.floor(random() * places.length)];
  const what = random();
  if (what < 0.25) delete node[key];
  else if (what < 0.35) node[`${key}2`] = 1;
  else node[key] = structuredClone(JUNK[Math.floor(random() * JUNK.length)]);
  return JSON.parse(JSON.stringify(copy));
}

const group = (schema, of, changes) => ({
  run: (input) => {
    const read = schema.safeParse(input);
    if (!read.success) return { wrong: read.error.format() };
    // Orrery's session drops these (UNADVERTISED_UPDATES in acp-session.ts).
    if (UNADVERTISED.has(read.data.update?.sessionUpdate)) return { unadvertised: read.data.update.sessionUpdate };
    return { read: read.data };
  },
  *cases({ random }) {
    for (const input of of) yield { input };
    for (const input of [null, "text", 3, [], {}]) yield { input };
    for (let i = 0; i < changes; i++) {
      let input = of[i % of.length];
      for (let times = random() < 0.7 ? 1 : 3; times > 0; times--) input = change(input, random);
      yield { input };
    }
  },
});

export default {
  permission: group(schemas.zRequestPermissionRequest, bases.permission, 120),
  read: group(schemas.zReadTextFileRequest, bases.read, 60),
  write: group(schemas.zWriteTextFileRequest, bases.write, 30),
  notification: group(schemas.zSessionNotification, bases.notification, 440),
  elicitation: group(schemas.zCreateElicitationRequest, bases.elicitation, 240),
};
