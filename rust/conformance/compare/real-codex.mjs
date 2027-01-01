/** The real Codex in a scenario: through its app-server and through the Codex ACP adapter, and its model. */
import { execFileSync } from "node:child_process";
import { mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { Readable } from "node:stream";
import { modelStandIn, patch, script, shell } from "../../../packages/cli/test/codex-model-stand-in.ts";
import { configure } from "./agents.mjs";

export { patch, script, shell };

/** The programs, named as they are for the TypeScript suites. */
const { ORRERY_CODEX_BIN: codex, ORRERY_CODEX_ADAPTER: adapter } = process.env;
export const needs = ["ORRERY_CODEX_BIN", "ORRERY_CODEX_ADAPTER"];
export const ROUTES = ["app", "acp"];

/** A command that the model asks to run outside Codex's sandbox, which Codex asks Orrery about. */
export const escalated = (cmd) => ({
  tool: "exec_command",
  args: { cmd, sandbox_permissions: "require_escalated", justification: "for the comparison" },
});

/** A command that the model no longer waits for after half a second, and that goes on. */
export const leaving = (cmd) => ({ tool: "exec_command", args: { cmd, yield_time_ms: 500 } });

/** What Codex asks a person itself. */
export const QUESTION = {
  tool: "request_user_input",
  args: {
    questions: [
      {
        id: "database",
        header: "Database",
        question: "Which database?",
        options: [
          { label: "Postgres (Recommended)", description: "Relational" },
          { label: "SQLite", description: "Embedded" },
        ],
      },
    ],
  },
};

const LATE_MS = 300;

/** What Codex measured or drew by lot in what its tools came back with. */
const unmeasured = (text) =>
  text
    .replace(/Chunk ID: [0-9a-f]{6}\b/g, "Chunk ID: *")
    .replace(/Wall time: [\d.]+ seconds/g, "Wall time: *")
    .replace(/(session ID|<command_sessions>running) \d+/g, "$1 *");

/** What the model was sent, with the text of the tools that are not Codex's own. */
function sent(body) {
  const { tools = [], client_metadata: about = {}, ...rest } = JSON.parse(unmeasured(body));
  const named = ({ type, name = type }) => name;
  const given = ({ type, name }) => type === "namespace" && /^orrery|^mcp__/.test(name);
  // Codex looks at the checkout while the turn runs: what it knows of it by now is a matter of speed.
  const { turn_started_at_unix_ms: _, workspaces: __, ...turn } = JSON.parse(about["x-codex-turn-metadata"] ?? "{}");
  return {
    ...rest,
    about: { ...about, "x-codex-turn-metadata": turn },
    tools: [...tools.filter((tool) => !given(tool)).map(named), ...tools.filter(given)],
  };
}

/** One list for each conversation: a subagent's requests come beside those of the step that started it. */
function byConversation(bodies) {
  const conversations = new Map();
  for (const body of bodies.map(sent)) {
    const key = body.prompt_cache_key;
    conversations.set(key, [...(conversations.get(key) ?? []), body]);
  }
  return [...conversations.values()];
}

/** Where a script writes its step's deliverable: the model reads the path in the prompt. */
export const DELIVERABLE = "$DELIVERABLE";

/** A prompt that is only its script, also where Orrery wrote something around it. */
function onlyScript(text) {
  const [, steps] = /^SCRIPT: ([A-Za-z0-9+/=]+)$/m.exec(text) ?? [];
  if (!steps) return text;
  const path = /[^\s`"']+\/\.orrery-attempts\/[^\s`"']+/.exec(text)?.[0] ?? DELIVERABLE;
  return script(...JSON.parse(Buffer.from(steps, "base64").toString("utf8").replaceAll(DELIVERABLE, path)));
}
function unwrapped(body) {
  for (const item of body.input ?? [])
    if (item.role === "user" && Array.isArray(item.content))
      for (const part of item.content) if (part.text) part.text = onlyScript(part.text);
  return body;
}

let last;

/** The stand-in model of the TypeScript suites, a new one for each play: it numbers its answers from one. */
export async function startModel() {
  last?.close();
  const model = await modelStandIn();
  last = model.server.unref();
  const [answer] = model.server.listeners("request");
  const bodies = [];
  const held = [];
  model.server.removeAllListeners("request").on("request", async (request, response) => {
    const chunks = await request.toArray().catch(() => []);
    const text = Buffer.concat(chunks).toString("utf8");
    let given = text;
    if (request.url.includes("/responses") && text) {
      bodies.push(text);
      given = JSON.stringify(unwrapped(JSON.parse(text)));
      // A model takes its time. One that answers at once ends a turn before a daemon has noted what it decided in it.
      await new Promise((resolve) => setTimeout(resolve, LATE_MS));
      const hold = held.shift();
      if (hold) await hold();
    }
    answer(Object.assign(Readable.from([Buffer.from(given)]), { url: request.url }), response);
  });
  return {
    model,
    url: model.url,
    sent: () => byConversation(bodies.splice(0)),
    /** Holds back the answer after the next `more`. Done once it is asked for, with what gives it. */
    holds: (more = 0) =>
      new Promise((asked) => {
        held.push(...Array(more).fill(undefined), () => new Promise((give) => asked(give)));
      }),
  };
}

/** An MCP server with two tools: one says what it was given, the other asks its client for a form. */
const NOTES = `
const lines = require("node:readline").createInterface({ input: process.stdin });
const say = (message) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...message }) + "\\n");
const text = (id, text) => say({ id, result: { content: [{ type: "text", text }] } });
const object = (properties) => ({ type: "object", properties, required: Object.keys(properties) });
const tools = [
  { name: "look_up", description: "Looks up a note", inputSchema: object({ about: { type: "string" } }) },
  { name: "form", description: "Asks for a colour", inputSchema: object({}) },
];
const colour = { mode: "form", message: "Pick a colour", requestedSchema: object({ colour: { type: "string", enum: ["red", "blue"] } }) };
const serverInfo = { name: "notes", version: "1" };
let form;
lines.on("line", (line) => {
  const { id, method, params, result } = JSON.parse(line);
  if (method === "initialize") say({ id, result: { protocolVersion: params.protocolVersion, capabilities: { tools: {} }, serverInfo } });
  else if (method === "tools/list") say({ id, result: { tools } });
  else if (method === "tools/call" && params.name === "form") say({ id: "form-" + (form = id), method: "elicitation/create", params: colour });
  else if (method === "tools/call") text(id, "a note about " + params.arguments.about);
  else if (id === "form-" + form && !method) text(form, "the form said " + JSON.stringify(result ?? null));
  else if (id !== undefined && method) say({ id, error: { code: -32601, message: "no" } });
});
`;

/**
 * The adapter, which says how many tokens Codex used only once a tool is through. When a person cancels a command, Codex
 * ends it and counts at the same time, and the adapter passes on what comes first: the count, one time in four.
 *
 * And without the last line of the stack that it reports a killed Codex with: Node has it or not, one time in thirty.
 */
const ADAPTER = `
const report = process.stderr.write.bind(process.stderr);
process.stderr.write = (chunk, ...rest) =>
  report(typeof chunk === "string" ? chunk.replace(/\\n +at process\\.processTicksAndRejections .*/g, "") : chunk, ...rest);
const write = process.stdout.write.bind(process.stdout);
const running = new Set();
const counted = [];
process.stdout.write = (chunk, ...rest) => {
  const { params, result } = JSON.parse(Buffer.from(chunk).toString());
  const { sessionUpdate, toolCallId, status } = params?.update ?? {};
  if (result?.stopReason) running.clear();
  if (sessionUpdate === "usage_update" && running.size > 0) {
    counted.push(chunk);
    rest.at(-1)?.();
    return true;
  }
  if (running.size === 0) for (const one of counted.splice(0)) write(one);
  if (sessionUpdate === "tool_call") running.add(toolCallId);
  if (status === "completed" || status === "failed") running.delete(toolCallId);
  return write(chunk, ...rest);
};
await import(${JSON.stringify(adapter)});
`;

/** Without its plugins: Codex fetches thousands of files of them from the network, for each of its homes. */
const FEATURES = ["[features]", "plugins = false"];

/** Codex's own configuration: its model, and a sandbox that leaves the temporary directory, where a play is, alone. */
const configToml = (model, { settings = [], features = [], tables = [] } = {}) =>
  [
    `model = "gpt-5.5"`,
    `model_provider = "standin"`,
    ...settings,
    ...FEATURES,
    ...features,
    ...tables,
    `[model_providers.standin]`,
    `name = "standin"`,
    `base_url = "${model.url}"`,
    `wire_api = "responses"`,
    `env_key = "ORRERY_COMPARE_KEY"`,
    `[sandbox_workspace_write]`,
    `exclude_slash_tmp = true`,
    `exclude_tmpdir_env_var = true`,
  ].join("\n") + "\n";

/** The agents that Orrery or Codex refuses, by what is wrong with them. */
export const REFUSED = ["app-policy", "app-servers", "app-hooks", "app-login", "app-script", "app-other", "acp-gated"];

/**
 * The agents: for each route one with a session for each step and one whose steps share theirs, one with subagents,
 * one with Orrery's hook in Codex, and those that are refused.
 */
function agentsOf(model, home) {
  const notes = join(home, "notes.cjs");
  writeFileSync(notes, NOTES);
  const temporary = join(home, "codex", "temporary");
  mkdirSync(temporary, { recursive: true });
  const envOf = (id, toml = configToml(model)) => {
    const dir = join(home, "codex", id);
    mkdirSync(dir, { recursive: true });
    writeFileSync(join(dir, "config.toml"), toml);
    // A Codex whose home is in the temporary directory complains, and says so in its last words or does not.
    const own = { CODEX_HOME: dir, TMPDIR: temporary, ORRERY_COMPARE_KEY: "sk-orrery-compare" };
    return { ...own, NO_PROXY: "127.0.0.1", no_proxy: "127.0.0.1" };
  };
  const shared = {
    type: "acp",
    mcpServers: [{ name: "notes", command: process.execPath, args: [notes] }],
    permissions: {
      default: "ask",
      rules: [
        { match: { kind: "execute", titlePattern: "echo no" }, decision: "deny" },
        { match: { kind: "execute", titlePattern: "echo yes" }, decision: "allow" },
      ],
    },
    cancelGraceMs: 2_000,
  };
  const app = (id, toml, more = {}) => {
    const agent = { id, name: `Codex ${id}`, ...shared, driver: "codex-app-server", command: codex, ...more };
    return { ...agent, env: envOf(id, toml) };
  };
  const acp = (id, more, env = {}) => {
    const agent = { id, name: `Codex ${id}`, ...shared, command: process.execPath, args: [adapter], ...more };
    return { ...agent, env: { ...envOf(id), INITIAL_AGENT_MODE: "workspace-write", ...env } };
  };
  const inOrder = [join(home, "codex-acp.mjs")];
  writeFileSync(inOrder[0], ADAPTER);
  const pooled = { sessionMode: "per-run" };
  const other = join(home, "codex-other");
  writeFileSync(other, "#!/bin/sh\nexit 7\n", { mode: 0o755 });
  const hook = `[[hooks.PreToolUse]]\nmatcher = "*"\n[[hooks.PreToolUse.hooks]]\ntype = "command"\ncommand = "true"\n`;
  return [
    app("app"),
    app("app-pooled", undefined, pooled),
    app(
      "app-delegating",
      configToml(model, { features: ["multi_agent_v2 = true"], tables: ["[agents]", "enabled = true"] }),
    ),
    acp("acp", { args: inOrder }, { CODEX_PATH: codex }),
    acp("acp-pooled", { args: inOrder, ...pooled }, { CODEX_PATH: codex }),
    // Nothing but the hook decides here: Codex has no sandbox, and asks for nothing.
    acp("acp-hooked", { nativeToolHook: "experimental" }, { INITIAL_AGENT_MODE: "agent-full-access" }),
    app("app-policy", configToml(model, { settings: [`approval_policy = "never"`] })),
    app("app-servers", configToml(model, { tables: ["[mcp_servers.own]", `command = "true"`] })),
    app("app-hooks", configToml(model) + hook),
    app("app-login", [`model = "gpt-5.5"`, ...FEATURES, ""].join("\n")),
    app("app-script", undefined, { command: join(codex, "../../../../../codex/bin/codex.js") }),
    app("app-other", undefined, { command: other }),
    acp("acp-gated", { codexExecGate: "experimental" }),
  ];
}

/**
 * A workspace with these agents, and with `workflows` of the one commit of a checkout beside it, where they work:
 * Codex refuses to work where it could write Orrery's own files.
 */
export function setUp({ model, workspace, home, workflows }) {
  const code = join(home, "code");
  mkdirSync(code);
  const at = { GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" };
  const env = { PATH: process.env.PATH, HOME: home, ...at };
  const git = (...args) => execFileSync("git", args, { cwd: code, stdio: ["ignore", "pipe", "ignore"], env });
  git("init", "-q", "-b", "main");
  writeFileSync(join(code, "notes.txt"), "a line of notes\n");
  git("add", ".");
  git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "init");
  configure(workspace, agentsOf(model, home), workflows(git("rev-parse", "HEAD").toString().trim()));
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(config, readFileSync(config, "utf8").replace(/^( {2}repo: ).*$/m, `$1${code}`));
}

/** The ports that other programs of this machine have open, which a daemon warns of. */
const PORTS = /\d+ potential host communication endpoints? .+?(?=A command Codex runs)/;
/** How far it looked for them: a session that ends first ends the look too. */
const LOOKED = /(?<=may write under ).+?(?= \(\d+ levels)/;
const UNFINISHED = / The check was incomplete: .+$/;

/** What of a play with the real Codex is a matter of chance, taken out once its daemons have stopped. */
export function letGo({ home, record, transcript }) {
  for (const { value } of transcript)
    for (const said of value?.stderr ?? [])
      if (PORTS.test(said.line)) {
        said.line = said.line
          .replace(PORTS, "* potential host communication endpoints: *. ")
          .replace(LOOKED, "*")
          .replace(UNFINISHED, "");
        for (const field of ["ipcEndpoints", "ipcIncomplete"]) delete said.fields[field];
      }
  // Codex's own files hold times and counts of its own: only which sessions it kept is compared.
  const own = join(home, "codex");
  const sessions = readdirSync(own, { recursive: true }).filter((name) => name.endsWith(".jsonl"));
  record("Codex's sessions", sessions.map((name) => name.replace(/[0-9a-f-]{8,}|\d+/g, "*")).sort());
  rmSync(own, { recursive: true });
}
