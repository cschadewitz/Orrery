/** The real agents over ACP for the scenarios named after them, each in a profile of its own, and their model. */
import { execFile } from "node:child_process";
import { createServer } from "node:http";
import { mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { text } from "node:stream/consumers";
import { promisify } from "node:util";

/** The programs, named as they are for the TypeScript suites. */
export const NEEDS = {
  opencode: ["ORRERY_OPENCODE_BIN"],
  copilot: ["ORRERY_COPILOT_CLI"],
  cline: ["ORRERY_CLINE_BIN"],
  gemini: ["ORRERY_GEMINI_CLI"],
  pi: ["ORRERY_PI_ACP", "ORRERY_PI"],
};
const programs = (id) => NEEDS[id].map((variable) => process.env[variable]);

const REVIEWED = new URL("../../../docs/preparation/opencode-acp-710/opencode.isolated.json", import.meta.url);
const LATE_MS = 500;

/**
 * Pi's adapter reads a file when it hears that Pi starts to write it, and tells of a diff only if the file has changed
 * by the end. Pi does not wait for that, so it may have written the file before. With this it starts a little later.
 */
const PI_WAITS = `import { setTimeout } from "node:timers/promises";
export default (pi) => pi.on("tool_call", async ({ toolName }) => {
  if (toolName === "write" || toolName === "edit") await setTimeout(${LATE_MS});
});
`;
const MODEL = "stand-in";
const KEY = "stand-in-key";

/** The text of a message, without the time that Copilot CLI puts before a prompt. */
const said = ({ content }) =>
  (typeof content === "string" ? content : (content ?? []).map((part) => part.text ?? "").join("")).replace(
    /^<current_datetime>.*<\/current_datetime>\s*/,
    "",
  );

const events = (response, chunks) => {
  response.writeHead(200, { "content-type": "text/event-stream" });
  response.end(
    chunks.map((chunk) => `data: ${typeof chunk === "string" ? chunk : JSON.stringify(chunk)}\n\n`).join(""),
  );
};
const json = (response, status, value) => {
  response.writeHead(status, { "content-type": "application/json" });
  response.end(JSON.stringify(value));
};

/** How a model is asked and answers: `read` gives `{ messages: [{ role, text }], tools: [name] }`, whatever the words. */
const OPENAI = {
  read: ({ messages, tools = [] }) => ({
    messages: messages.map((one) => ({ role: one.role, text: said(one) })),
    tools: tools.map((tool) => tool.function.name),
  }),
  refuse: (response, status, message) => json(response, status, { error: { message, type: "invalid_request_error" } }),
  answer(response, { stream }, count, { tool, args, text: content }) {
    const call = { index: 0, id: `call_${count}`, type: "function" };
    const message = tool
      ? {
          role: "assistant",
          content: null,
          tool_calls: [{ ...call, function: { name: tool, arguments: JSON.stringify(args) } }],
        }
      : { role: "assistant", content };
    const finish = tool ? "tool_calls" : "stop";
    const shared = { id: `answer-${count}`, created: 1, model: MODEL };
    const usage = { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 };
    if (!stream) {
      const choices = [{ index: 0, message, finish_reason: finish }];
      return json(response, 200, { ...shared, object: "chat.completion", choices, usage });
    }
    const chunk = (choices, more) => ({ ...shared, object: "chat.completion.chunk", choices, ...more });
    return events(response, [
      chunk([{ index: 0, delta: message, finish_reason: null }]),
      chunk([{ index: 0, delta: {}, finish_reason: finish }]),
      chunk([], { usage }),
      "[DONE]",
    ]);
  },
};
const GOOGLE = {
  read({ contents, tools = [] }) {
    const roleOf = (role, part) => (role === "model" ? "assistant" : part.functionResponse ? "tool" : "user");
    const words = (part) => part.text ?? JSON.stringify(part.functionResponse?.response ?? "");
    return {
      messages: contents.flatMap(({ role, parts }) =>
        // What a model said and called at once is one message.
        (role === "model" ? parts.slice(0, 1) : parts).map((part) => ({ role: roleOf(role, part), text: words(part) })),
      ),
      tools: tools.flatMap(({ functionDeclarations = [] }) => functionDeclarations.map(({ name }) => name)),
    };
  },
  refuse: (response, code, message) => json(response, code, { error: { code, message, status: "INVALID_ARGUMENT" } }),
  answer(response, _, __, { tool, args, text: content }) {
    const parts = [tool ? { functionCall: { name: tool, args } } : { text: content }];
    const usageMetadata = { promptTokenCount: 10, candidatesTokenCount: 5, totalTokenCount: 15 };
    const chunk = {
      candidates: [{ content: { role: "model", parts }, finishReason: "STOP", index: 0 }],
      usageMetadata,
    };
    return response.req.url.includes(":stream") ? events(response, [chunk]) : json(response, 200, chunk);
  },
};

/**
 * Prompts that have the model do `steps`, one for each answer: `{ tool, args }`, `{ status }`, or `{ hang: true }`.
 * With `late` it takes so many milliseconds over what the tool gave.
 */
export const script = (...steps) => `SCRIPT:${JSON.stringify(steps)}`;

let last;

/** A model that does what the last prompt's script says, and then says that it is done. It speaks as OpenAI's and Google's do. */
export async function startModel() {
  last?.close();
  last?.closeAllConnections();
  const turns = [];
  let besides = [];
  const waiting = { hang: undefined };

  const answer = async (request, response) => {
    if (request.method !== "POST") return json(response, 200, { object: "list", data: [{ id: MODEL }] });
    const body = JSON.parse(await text(request));
    if (request.url.includes(":countTokens")) return json(response, 200, { totalTokens: 10 });
    const words = request.url.includes("GenerateContent") || request.url.includes(":generateContent") ? GOOGLE : OPENAI;
    const { messages, tools } = words.read(body);
    const [ours, theirs] = ["user", "assistant"].map((role) => messages.filter((one) => one.role === role));
    const at = messages.findLastIndex((one) => one.role === "user" && one.text.includes("SCRIPT:"));
    const since = messages.slice(at + 1);
    const steps = at < 0 ? [] : JSON.parse(/SCRIPT:(\[.*\])/.exec(messages[at].text)[1]);
    const answered = since.filter(({ role }) => role === "assistant").length;
    const step = steps[answered] ?? {};
    // A title for the session is asked for beside the turn, and without tools.
    const beside = tools.length === 0;
    const results = since.filter(({ role }) => role === "tool").map((one) => one.text);
    const asked = (at < 0 || beside ? ours.at(-1) : messages[at])?.text;
    (beside ? besides : turns).push({ asked, results, tools });
    if (beside) return words.answer(response, body, theirs.length, { text: "A title" });
    if (step.hang) return waiting.hang?.();
    // A model takes its time. One that answers at once ends a turn before a daemon has noted what it decided in it.
    await new Promise((resolve) => setTimeout(resolve, steps[answered - 1]?.late ?? LATE_MS));
    if (step.status) return words.refuse(response, step.status, "The model refuses.");
    return words.answer(response, body, theirs.length, step.tool ? step : { text: "I am done." });
  };
  const server = createServer((request, response) => {
    // An agent that is stopped hangs up in the middle of what it asks.
    answer(request, response).catch(() => response.destroy());
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  last = server.unref();
  return {
    url: `http://127.0.0.1:${server.address().port}`,
    /** What it was asked since the last time. How often a title was asked for is a matter of speed. */
    sent() {
      const beside = [...new Set(besides.map((one) => JSON.stringify(one)))].sort().map((one) => JSON.parse(one));
      besides = [];
      return { turns: turns.splice(0), beside };
    },
    /** Done once the model is asked for what it never answers. */
    hangs: () => new Promise((resolve) => (waiting.hang = resolve)),
  };
}

const directories = (...paths) => paths.forEach((path) => mkdirSync(path, { recursive: true }));

/** How each of them is started, as docs/agents says, with the stand-in as its only model. */
const PROFILES = {
  opencode(at, url) {
    const xdg = Object.fromEntries(
      ["config", "data", "state", "cache"].map((name) => [`XDG_${name.toUpperCase()}_HOME`, join(at, name)]),
    );
    directories(...Object.values(xdg));
    const reviewed = JSON.parse(readFileSync(REVIEWED, "utf8"));
    const provider = {
      npm: "@ai-sdk/openai-compatible",
      name: "Stand-in",
      options: { baseURL: `${url}/v1`, apiKey: KEY },
      models: { [MODEL]: { name: "Stand-in", tool_call: true, limit: { context: 100_000, output: 4_096 } } },
    };
    const model = `standin/${MODEL}`;
    const own = { enabled_providers: ["standin"], model, small_model: model, provider: { standin: provider } };
    const config = join(at, "opencode.json");
    writeFileSync(config, JSON.stringify({ ...reviewed, ...own }));
    return {
      command: programs("opencode")[0],
      args: ["acp", "--hostname", "127.0.0.1", "--port", "0", "--pure", "--log-level", "WARN"],
      env: {
        ...xdg,
        HOME: at,
        OPENCODE_CONFIG: config,
        OPENCODE_CONFIG_DIR: "",
        OPENCODE_CONFIG_CONTENT: "",
        OPENCODE_DISABLE_PROJECT_CONFIG: "1",
        OPENCODE_DISABLE_AUTOUPDATE: "1",
        OPENCODE_DISABLE_MODELS_FETCH: "1",
        OPENCODE_PURE: "1",
        OPENCODE_PERMISSION: JSON.stringify(reviewed.permission),
        ANTHROPIC_API_KEY: "",
        OPENAI_API_KEY: "",
        OPENCODE_API_KEY: "",
      },
    };
  },
  copilot: (at, url) => ({
    command: programs("copilot")[0],
    args: ["--acp", "--stdio", "--no-auto-update", "--disable-builtin-mcps", "--no-ask-user"],
    env: {
      HOME: at,
      COPILOT_HOME: join(at, "copilot"),
      COPILOT_AUTO_UPDATE: "false",
      COPILOT_ALLOW_ALL: "false",
      COPILOT_OFFLINE: "true",
      COPILOT_PROVIDER_BASE_URL: `${url}/v1`,
      COPILOT_MODEL: MODEL,
      COPILOT_DISABLE_LOGIN_SHELL_ENV: "1",
    },
  }),
  async cline(at, url) {
    const config = join(at, "cline");
    directories(config);
    const env = { PATH: process.env.PATH, HOME: at, CLINE_NO_AUTO_UPDATE: "1" };
    const signIn = ["auth", "-p", "openai-compatible", "-k", KEY, "-b", `${url}/v1`, "-m", MODEL, "--config", config];
    await promisify(execFile)(programs("cline")[0], signIn, { env });
    return {
      command: programs("cline")[0],
      args: ["--acp", "--config", config],
      env: {
        HOME: at,
        CLINE_SESSION_BACKEND_MODE: "local",
        CLINE_NO_AUTO_UPDATE: "1",
        CLINE_PROVIDER: "openai-compatible",
        CLINE_MODEL: MODEL,
        CLINE_API_KEY: { secret: "model-key" },
      },
    };
  },
  gemini: (at, url) => ({
    command: process.execPath,
    args: [...programs("gemini"), "--acp"],
    env: {
      HOME: at,
      GEMINI_CLI_HOME: at,
      GOOGLE_GEMINI_BASE_URL: url,
      GEMINI_API_KEY: KEY,
      // One model, so that Gemini's router does not ask the stand-in first.
      GEMINI_MODEL: "gemini-2.5-pro",
    },
  }),
  pi(at, url) {
    const [adapter, pi] = programs("pi");
    const provider = { baseUrl: `${url}/v1`, api: "openai-completions", apiKey: KEY, models: [{ id: MODEL }] };
    writeFileSync(join(at, "models.json"), JSON.stringify({ providers: { standin: provider } }));
    writeFileSync(join(at, "settings.json"), JSON.stringify({ defaultProvider: "standin", defaultModel: MODEL }));
    mkdirSync(join(at, "extensions"));
    writeFileSync(join(at, "extensions", "waits.js"), PI_WAITS);
    const env = { HOME: at, PI_CODING_AGENT_DIR: at, PI_ACP_PI_COMMAND: pi };
    return { command: process.execPath, args: [adapter], env };
  },
};

/** What a guard refuses to start, of the agents that have one: a launch in which the agent could go without asking. */
export const LAX = {
  opencode: ({ args, ...rest }) => ({ ...rest, args: args.filter((arg) => arg !== "--pure") }),
  copilot: ({ args, ...rest }) => ({ ...rest, args: [...args, "--allow-all-tools"] }),
  cline: ({ env, ...rest }) => ({ ...rest, env: { ...env, CLINE_SESSION_BACKEND_MODE: "hub" } }),
};

/** An agent with a session for each step, one whose steps share theirs, and one that the guard refuses, if there is one. */
export async function agentsOf(id, model, home) {
  const at = join(home, id);
  directories(at);
  writeFileSync(join(home, "model-key"), `${KEY}\n`, { mode: 0o600 });
  const agent = {
    id,
    name: `The real ${id}`,
    type: "acp",
    ...(await PROFILES[id](at, model.url)),
    permissions: {
      default: "ask",
      rules: [
        { match: { kind: "think", titlePattern: "^task$" }, decision: "deny" },
        { match: { titlePattern: "echo no" }, decision: "deny" },
        { match: { titlePattern: "echo yes" }, decision: "allow" },
      ],
    },
    cancelGraceMs: 2_000,
  };
  const pooled = { ...agent, id: `${id}-pooled`, name: `The real ${id}, pooled`, sessionMode: "per-run" };
  const lax = LAX[id] && { ...LAX[id](agent), id: `${id}-lax`, name: `The real ${id}, not held` };
  return [agent, pooled, ...(lax ? [lax] : [])];
}

/** Where the key for the model is, for the workspace's configuration. */
export const secrets = (home) => ({ "model-key": { host: "local", provider: "file", path: join(home, "model-key") } });

/** What the model is told to call to run a command, and to read, write and fetch. */
export const TOOLS = {
  // OpenCode goes on while Orrery asks a person about the file that it has changed.
  opencode: {
    run: (command) => ({ tool: "bash", args: { command, description: "scripted" } }),
    read: (filePath) => ({ tool: "read", args: { filePath } }),
    write: (filePath, content) => ({ tool: "write", args: { filePath, content }, late: 2_500 }),
    edit: (filePath, oldString, newString) => ({
      tool: "edit",
      args: { filePath, oldString, newString },
      late: 2_500,
    }),
    fetch: (url) => ({ tool: "webfetch", args: { url, format: "text" } }),
    helper: (prompt) => ({ tool: "task", args: { description: "scripted", prompt, subagent_type: "general" } }),
  },
  copilot: {
    run: (command) => ({ tool: "bash", args: { command, description: "scripted" } }),
    read: (path) => ({ tool: "view", args: { path } }),
    write: (path, content) => ({ tool: "create", args: { path, file_text: content } }),
    edit: (path, old_str, new_str) => ({ tool: "edit", args: { path, old_str, new_str } }),
    fetch: (url) => ({ tool: "web_fetch", args: { url } }),
    helper: (prompt) => ({
      tool: "task",
      args: { name: "helper", description: "scripted", prompt, agent_type: "task" },
    }),
  },
  cline: {
    run: (command) => ({ tool: "run_commands", args: { commands: [command] } }),
    read: (path) => ({ tool: "read_files", args: { files: [{ path }] } }),
    write: (path, content) => ({
      tool: "apply_patch",
      args: { input: `*** Begin Patch\n*** Add File: ${path}\n+${content}\n*** End Patch` },
    }),
    edit: (path, old, now) => ({
      tool: "apply_patch",
      args: { input: `*** Begin Patch\n*** Update File: ${path}\n@@\n-${old}\n+${now}\n*** End Patch` },
    }),
    fetch: (url) => ({ tool: "fetch_web_content", args: { requests: [{ url, prompt: "What is there?" }] } }),
    helper: (task) => ({ tool: "spawn_agent", args: { systemPrompt: "You are a helper.", task } }),
  },
  gemini: {
    run: (command) => ({ tool: "run_shell_command", args: { command } }),
    read: (file_path) => ({ tool: "read_file", args: { file_path } }),
    write: (file_path, content) => ({ tool: "write_file", args: { file_path, content } }),
    edit: (file_path, old_string, new_string) => ({
      tool: "replace",
      args: { instruction: "scripted", file_path, old_string, new_string },
    }),
    fetch: (url) => ({ tool: "web_fetch", args: { prompt: `What is at ${url}?` } }),
    helper: (prompt) => ({ tool: "invoke_agent", args: { agent_name: "generalist", prompt } }),
  },
  // Pi has neither of the last two: it is told so.
  pi: {
    run: (command) => ({ tool: "bash", args: { command } }),
    read: (path) => ({ tool: "read", args: { path } }),
    write: (path, content) => ({ tool: "write", args: { path, content } }),
    edit: (path, oldText, newText) => ({ tool: "edit", args: { path, edits: [{ oldText, newText }] } }),
    fetch: (url) => ({ tool: "fetch", args: { url } }),
    helper: (prompt) => ({ tool: "agent", args: { prompt } }),
  },
};

/** What an agent has of others or while it works: OpenCode downloads packages, and Copilot CLI unpacks itself. */
const PASSING = /(^|\/)(\.npm|\.cache|cache|node_modules|locks)(\/|$)|\.(lock|hold)$|-(shm|wal)$/;

/** The agent's own files, taken out once its daemons have stopped: only what kinds of them there are is compared. */
export function letGo(id, { home, record }) {
  const at = join(home, id);
  const kinds = readdirSync(at, { recursive: true })
    .filter((name) => !PASSING.test(name))
    .map((name) => name.replace(/[0-9A-Za-z_-]*\d[0-9A-Za-z_-]{7,}|\d+/g, "*"));
  record(`the files of ${id}`, [...new Set(kinds)].sort());
  rmSync(at, { recursive: true });
}
