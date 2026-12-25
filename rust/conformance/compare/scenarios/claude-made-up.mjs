/**
 * What Claude makes up, on the Agent SDK route: tool calls with any name and any input, asks, results and
 * notices, under nine sets of rules. Both daemons have to decide and note the same. Claude may search the project's
 * memory, mark and propose, so what is remembered afterwards is compared as well.
 */
import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { checkout, configure, runs, step, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { needsPosix } from "../systems.mjs";

export const about = "a Claude Code that says what a seed makes up: odd tool calls, results and notices";
export const env = everyFeature;

const CLAUDE = fileURLToPath(new URL("../claude-made-up.mjs", import.meta.url));

/** How many runs each agent gets, about ten seconds each, and with which seed the first one starts. */
const RUNS = Number(process.env.MADE_UP_RUNS ?? 2);
const FIRST = Number(process.env.MADE_UP_SEED ?? 1);
/** The agents to play, all of them unless this names some. */
const only = (id) => process.env.MADE_UP_AGENTS?.split(",").includes(id) ?? true;

const rule = (decision, match) => ({ match, decision });
const AGENTS = {
  open: {
    permissions: {
      default: "allow",
      rules: [
        rule("deny", { kind: "execute", titlePattern: "(?:rm|sudo) " }),
        rule("deny", { kind: "fetch", titlePattern: "evil|user" }),
        rule("deny", { kind: "edit", scope: "outside-workspace" }),
        rule("deny", { path: "README.md", kind: "read" }),
      ],
    },
  },
  strict: {
    permissions: {
      default: "deny",
      rules: [
        rule("allow", { kind: "execute", titlePattern: "^`?echo (hi|yes)`?$" }),
        rule("allow", { kind: "read", scope: "workspace" }),
        rule("allow", { kind: "edit", scope: "workspace" }),
        rule("allow", { kind: "fetch" }),
        rule("allow", { kind: "other" }),
        rule("allow", { kind: "think" }),
      ],
    },
  },
  prefixed: {
    permissions: {
      default: "allow",
      rules: [
        rule("deny", { pathPrefix: "/etc" }),
        rule("deny", { pathPrefix: "sub" }),
        rule("allow", { kind: "search" }),
        rule("deny", { titlePattern: "[\\u0080-\\uffff]" }),
      ],
    },
    diagnostics: { toolOutputs: "keep" },
    claudeCode: { fileCheckpoints: "on" },
  },
  reading: {
    permissions: { default: "allow" },
    claudeCode: { read: "orrery", settingSources: ["project"] },
    diagnostics: { toolOutputs: "digest" },
  },
  serving: {
    permissions: {
      default: "allow",
      rules: [
        rule("deny", { titlePattern: "^notes: (?:gone|empties)" }),
        rule("ask", { titlePattern: "^notes: shows" }),
      ],
    },
  },
  "serving-strictly": {
    permissions: { default: "deny", rules: [rule("allow", { kind: "other", titlePattern: "^notes: look_up$" })] },
  },
  remembering: {
    permissions: {
      default: "deny",
      rules: [
        rule("ask", { titlePattern: "^orrery-memory: memory_search$" }),
        rule("deny", { titlePattern: "^orrery-memory: memory_propose$" }),
        rule("allow", { kind: "read" }),
      ],
    },
  },
  leading: {
    permissions: {
      default: "allow",
      rules: [rule("deny", { titlePattern: "sudo" }), rule("ask", { kind: "fetch" })],
    },
  },
  asking: {
    permissions: {
      default: "ask",
      rules: [
        rule("deny", { command: "git push *" }),
        rule("deny", { command: "rm" }),
        rule("allow", { kind: "read" }),
        rule("allow", { kind: "think" }),
      ],
    },
  },
};

/** What `leading` may hand work to. A role's own rules hold as well for what it does. */
const ROLES = {
  helper: { default: "allow", rules: [rule("deny", { kind: "fetch" }), rule("deny", { kind: "edit" })] },
  reader: { default: "ask", rules: [rule("allow", { kind: "read" }), rule("deny", { kind: "execute" })] },
};

/** An MCP server whose tools answer well, badly and with nonsense. It keeps all that it is sent. */
const NOTES = `
const { appendFileSync } = require("node:fs");
const inputSchema = { type: "object", properties: { about: { type: "string" } } };
const text = (words) => ({ type: "text", text: words });
const tools = {
  look_up: (given) => ({ content: [text("a note about " + JSON.stringify(given))] }),
  fails: () => ({ content: [text("no such note")], isError: true }),
  refuses: () => { throw { code: -32050, message: "not today", data: { again: "tomorrow" } }; },
  shows: () => ({
    content: [
      { type: "image", data: "iVBORw0KGgo=", mimeType: "image/png" },
      { type: "resource_link", uri: "file:///note", name: "note", more: [1, null] },
      { type: "resource", resource: { uri: "note://1", text: "\\u2028" } },
    ],
    structuredContent: { nested: { list: [1.5, 1e21, -0, "é"] } },
    _meta: { "example.com/seen": true },
    unheard: "of",
  }),
  empties: () => ({}),
  babbles: () => ({ content: "no list", isError: "yes" }),
};
const answers = {
  initialize: () => ({ protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "notes", version: "1" } }),
  "tools/list": () => ({
    tools: Object.keys(tools).map((name) => ({ name, description: "Does " + name, inputSchema, annotations: { readOnlyHint: true }, odd: 1 })),
  }),
  "tools/call": ({ name, arguments: given }) => {
    if (!Object.hasOwn(tools, name)) throw { code: -32602, message: "no tool " + name };
    return tools[name](given);
  },
};
let rest = "";
process.stdin.setEncoding("utf8").on("data", (chunk) => {
  const lines = (rest + chunk).split("\\n");
  rest = lines.pop();
  for (const line of lines) {
    appendFileSync(process.argv[2], line + "\\n");
    const { id, method, params } = JSON.parse(line);
    if (id === undefined) continue;
    let body;
    try {
      if (!answers[method]) throw { code: -32601, message: "no " + method };
      body = { result: answers[method](params) };
    } catch (error) {
      body = { error };
    }
    process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id, ...body }) + "\\n");
  }
});
`;

export function prepare(workspace, home) {
  needsPosix("its agent is a script that starts as a program");
  const notes = join(home, "notes.cjs");
  writeFileSync(notes, NOTES);
  const sent = join(home, "notes.jsonl");
  const log = join(home, "made-up.jsonl");
  writeFileSync(log, "");
  // A program of its own, not a shell script: what a process runs must not change while a daemon reads its image.
  const command = join(home, "claude");
  const script = [
    `#!${process.execPath}`,
    'if (process.argv[2] === "--version") { console.log("2.1.357 (Claude Code)"); process.exit(0); }',
    'if (process.argv[2] === "auth") { console.log(\'{"loggedIn":true,"authMethod":"oauth_token"}\'); process.exit(0); }',
    `process.env.MADE_UP_LOG = ${JSON.stringify(log)};`,
    `import(${JSON.stringify(CLAUDE)});`,
  ];
  writeFileSync(command, `${script.join("\n")}\n`, { mode: 0o755 });
  const mcpServers = [{ name: "notes", command: process.execPath, args: [notes, sent] }];
  const agents = Object.entries(AGENTS).map(([id, more]) => ({
    ...{ id, name: `Claude ${id}`, type: "acp", driver: "claude-agent-sdk", command },
    ...(id.startsWith("serving") && { mcpServers }),
    ...more,
  }));
  const works = agents.map(({ id }) => {
    const subagents = Object.keys(ROLES).map((role) => ({ role, description: `A ${role}`, prompt: `Be a ${role}.` }));
    const prompt = "seed {{ vars.seed }}";
    return workflowOf(id, { work: step(id, { prompt, ...(id === "leading" && { subagents }) }) });
  });
  const roles = Object.entries(ROLES).map(([id, permissions]) => ({
    ...{ id, name: id, type: "acp", driver: "claude-agent-sdk", command, roles: [id], permissions },
  }));
  configure(workspace, [...agents, ...roles], works);
  // No agent has these tools unless the workspace's owner says so.
  appendFileSync(join(workspace, "orrery.config.yaml"), "\nmemory:\n  search: true\n  marks: true\n");
  checkout(workspace, home);
}

/** An agent finds those that may be shared, and not the last. */
const REMEMBERED = [
  { kind: "convention", text: "Tabs, never spaces.", visibility: "shareable" },
  {
    kind: "lesson",
    text: "Owls are quiet: żółć \u{1f980}.",
    why: "They were heard once.",
    topic: "owls",
    visibility: "shareable",
  },
  { kind: "rationale", text: "Two\nlines about tabs." },
];

export async function session({ start, home, record }) {
  const daemon = await start();
  for (const note of REMEMBERED) await daemon.must("memory.add", note);
  const { play } = runs({
    daemon: () => daemon,
    record,
    admission: (id, seed) => ({ workflowId: id, vars: { seed: String(seed) } }),
  });
  let seed = FIRST;
  for (const id of Object.keys(AGENTS).filter(only)) for (let left = RUNS; left > 0; left--) await play(id, seed++);
  record(
    "what Claude was told",
    readFileSync(join(home, "made-up.jsonl"), "utf8")
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line)),
  );
  await daemon.call("memory.list", {});
  await daemon.stop();
}
