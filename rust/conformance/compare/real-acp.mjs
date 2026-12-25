/** The real OpenCode, Copilot CLI and Cline for the scenarios named after them, each in a profile of its own, and their model. */
import { execFile } from "node:child_process";
import { createServer } from "node:http";
import { mkdirSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { text } from "node:stream/consumers";
import { promisify } from "node:util";

/** The programs, named as they are for the TypeScript suites. */
export const NEEDS = { opencode: "ORRERY_OPENCODE_BIN", copilot: "ORRERY_COPILOT_CLI", cline: "ORRERY_CLINE_BIN" };
const program = (id) => process.env[NEEDS[id]];

const REVIEWED = new URL("../../../docs/preparation/opencode-acp-710/opencode.isolated.json", import.meta.url);
const LATE_MS = 500;
const MODEL = "stand-in";
const KEY = "stand-in-key";

/** The text of a message, without the time that Copilot CLI puts before a prompt. */
const said = ({ content }) =>
  (typeof content === "string" ? content : (content ?? []).map((part) => part.text ?? "").join("")).replace(
    /^<current_datetime>.*<\/current_datetime>\s*/,
    "",
  );

/** Prompts that have the model do `steps`, one for each answer: `{ tool, args }`, `{ status }`, or `{ hang: true }`. */
export const script = (...steps) => `SCRIPT:${JSON.stringify(steps)}`;

let last;

/** An OpenAI-compatible model that does what the last prompt's script says, and then says that it is done. */
export async function startModel() {
  last?.close();
  last?.closeAllConnections();
  const turns = [];
  let besides = [];
  const waiting = { hang: undefined };

  const answer = async (request, response) => {
    if (request.method !== "POST") return response.end(JSON.stringify({ object: "list", data: [{ id: MODEL }] }));
    const { messages, tools = [], stream } = JSON.parse(await text(request));
    const at = messages.findLastIndex((one) => one.role === "user" && said(one).includes("SCRIPT:"));
    const since = messages.slice(at + 1);
    const steps = at < 0 ? [] : JSON.parse(/SCRIPT:(\[.*\])/.exec(said(messages[at]))[1]);
    const results = since.filter(({ role }) => role === "tool").map(said);
    const step = steps[since.filter(({ role }) => role === "assistant").length] ?? {};
    // A title for the session is asked for beside the turn, and without tools.
    const beside = tools.length === 0;
    const noted = {
      asked: messages
        .filter(({ role }) => role === "user")
        .map(said)
        .at(beside ? -1 : at),
      results,
      tools: tools.map((tool) => tool.function.name),
    };
    (beside ? besides : turns).push(noted);
    if (!beside && step.hang) return waiting.hang?.();
    // A model takes its time. One that answers at once ends a turn before a daemon has noted what it decided in it.
    if (!beside) await new Promise((resolve) => setTimeout(resolve, LATE_MS));
    if (!beside && step.status) {
      response.writeHead(step.status, { "content-type": "application/json" });
      return response.end(JSON.stringify({ error: { message: "The model refuses.", type: "invalid_request_error" } }));
    }
    const count = messages.filter(({ role }) => role === "assistant").length;
    const call = !beside &&
      step.tool && {
        index: 0,
        id: `call_${count}`,
        type: "function",
        function: { name: step.tool, arguments: JSON.stringify(step.args) },
      };
    const message = call
      ? { role: "assistant", content: null, tool_calls: [call] }
      : { role: "assistant", content: beside ? "A title" : "I am done." };
    const finish = call ? "tool_calls" : "stop";
    const shared = { id: `answer-${count}`, created: 1, model: MODEL };
    const usage = { prompt_tokens: 10, completion_tokens: 5, total_tokens: 15 };
    if (!stream) {
      response.writeHead(200, { "content-type": "application/json" });
      const choices = [{ index: 0, message, finish_reason: finish }];
      return response.end(JSON.stringify({ ...shared, object: "chat.completion", choices, usage }));
    }
    response.writeHead(200, { "content-type": "text/event-stream" });
    const chunk = (choices, more) =>
      response.write(`data: ${JSON.stringify({ ...shared, object: "chat.completion.chunk", choices, ...more })}\n\n`);
    chunk([{ index: 0, delta: message, finish_reason: null }]);
    chunk([{ index: 0, delta: {}, finish_reason: finish }]);
    chunk([], { usage });
    return response.end("data: [DONE]\n\n");
  };
  const server = createServer((request, response) => {
    // An agent that is stopped hangs up in the middle of what it asks.
    answer(request, response).catch(() => response.destroy());
  });
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  last = server.unref();
  return {
    url: `http://127.0.0.1:${server.address().port}/v1`,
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
      options: { baseURL: url, apiKey: KEY },
      models: { [MODEL]: { name: "Stand-in", tool_call: true, limit: { context: 100_000, output: 4_096 } } },
    };
    const model = `standin/${MODEL}`;
    const own = { enabled_providers: ["standin"], model, small_model: model, provider: { standin: provider } };
    const config = join(at, "opencode.json");
    writeFileSync(config, JSON.stringify({ ...reviewed, ...own }));
    return {
      command: program("opencode"),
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
    command: program("copilot"),
    args: ["--acp", "--stdio", "--no-auto-update", "--disable-builtin-mcps", "--no-ask-user"],
    env: {
      HOME: at,
      COPILOT_HOME: join(at, "copilot"),
      COPILOT_AUTO_UPDATE: "false",
      COPILOT_ALLOW_ALL: "false",
      COPILOT_OFFLINE: "true",
      COPILOT_PROVIDER_BASE_URL: url,
      COPILOT_MODEL: MODEL,
      COPILOT_DISABLE_LOGIN_SHELL_ENV: "1",
    },
  }),
  async cline(at, url) {
    const config = join(at, "cline");
    directories(config);
    const env = { PATH: process.env.PATH, HOME: at, CLINE_NO_AUTO_UPDATE: "1" };
    const signIn = ["auth", "-p", "openai-compatible", "-k", KEY, "-b", url, "-m", MODEL, "--config", config];
    await promisify(execFile)(program("cline"), signIn, { env });
    return {
      command: program("cline"),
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
};

/** What each guard refuses to start: a launch in which the agent could go without asking. */
const LAX = {
  opencode: ({ args, ...rest }) => ({ ...rest, args: args.filter((arg) => arg !== "--pure") }),
  copilot: ({ args, ...rest }) => ({ ...rest, args: [...args, "--allow-all-tools"] }),
  cline: ({ env, ...rest }) => ({ ...rest, env: { ...env, CLINE_SESSION_BACKEND_MODE: "hub" } }),
};

/** Three agents: one with a session for each step, one whose steps share theirs, and one that its guard refuses. */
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
  return [agent, pooled, { ...LAX[id](agent), id: `${id}-lax`, name: `The real ${id}, not held` }];
}

/** Where the key for the model is, for the workspace's configuration. */
export const secrets = (home) => ({ "model-key": { host: "local", provider: "file", path: join(home, "model-key") } });

/** What the model is told to call to run a command, and to read, write and fetch. */
export const TOOLS = {
  opencode: {
    run: (command) => ({ tool: "bash", args: { command, description: "scripted" } }),
    read: (filePath) => ({ tool: "read", args: { filePath } }),
    write: (filePath, content) => ({ tool: "write", args: { filePath, content } }),
    fetch: (url) => ({ tool: "webfetch", args: { url, format: "text" } }),
    helper: (prompt) => ({ tool: "task", args: { description: "scripted", prompt, subagent_type: "general" } }),
  },
  copilot: {
    run: (command) => ({ tool: "bash", args: { command, description: "scripted" } }),
    read: (path) => ({ tool: "view", args: { path } }),
    write: (path, content) => ({ tool: "create", args: { path, file_text: content } }),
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
    fetch: (url) => ({ tool: "fetch_web_content", args: { requests: [{ url, prompt: "What is there?" }] } }),
    helper: (task) => ({ tool: "spawn_agent", args: { systemPrompt: "You are a helper.", task } }),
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
