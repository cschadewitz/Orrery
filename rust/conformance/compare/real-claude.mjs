/** The real Claude Code in a scenario: on the Agent SDK route, through the Claude ACP adapter, and its model. */
import { mkdirSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { pathToFileURL } from "node:url";
import { modelStandIn } from "../../../packages/cli/test/claude-model-stand-in.ts";

/** The programs, named as they are for the TypeScript suites. */
const { ORRERY_CLAUDE_SDK_CLAUDE: claude, ORRERY_CLAUDE_ADAPTER: adapter } = process.env;
export const needs = ["ORRERY_CLAUDE_SDK_CLAUDE", "ORRERY_CLAUDE_ADAPTER"];

const programs = (home) => ({
  sdk: { driver: "claude-agent-sdk", command: claude },
  acp: { command: process.execPath, args: [join(home, "claude-agent-acp.mjs")] },
});
export const ROUTES = ["sdk", "acp"];

/**
 * The adapter, whose answer to a prompt waits a little. It names the session around the end of a turn, and whether
 * a name that comes after that is still noted depends on how soon the step ends: a matter of speed, in both daemons.
 */
const ADAPTER = `
const write = process.stdout.write.bind(process.stdout);
process.stdout.write = (chunk, ...rest) => {
  if (!Buffer.from(chunk).includes('"stopReason"')) return write(chunk, ...rest);
  setTimeout(write, 200, chunk);
  rest.at(-1)?.();
  return true;
};
await import(${JSON.stringify(adapter && pathToFileURL(adapter))});
`;

const LATE_MS = 500;

/** What the model was sent, with the text of the tools that are not Claude Code's own. */
const sent = ({ tools = [], ...rest }) => {
  const own = tools.filter(({ name }) => !name.startsWith("mcp__"));
  return { ...rest, tools: [...own.map(({ name }) => name), ...tools.filter((tool) => !own.includes(tool))] };
};

let last;

/** The stand-in model of the TypeScript suites, a new one for each play: it numbers its answers from one. */
export async function startModel() {
  last?.close();
  const { server, url, requests } = await modelStandIn();
  last = server.unref();
  // A model takes its time. One that answers at once ends a turn before a daemon has noted what it decided in it.
  // What Claude Code asks beside a turn is short, a title for example, and is answered before the turn goes on.
  const [answer] = server.listeners("request");
  let left = Infinity;
  let hold;
  let untitled;
  server.removeAllListeners("request").on("request", (request, response) => {
    const give = () => answer(request, response);
    const beside = Number(request.headers["content-length"]) < 20_000;
    if (beside && untitled) untitled.push(give);
    else if (beside || left-- > 0) setTimeout(give, beside ? 0 : LATE_MS);
    else {
      left = Infinity;
      hold(give);
    }
  });
  return {
    url,
    requests,
    sent: () => requests.splice(0).map(sent),
    /** Holds back the answer after the next one. Done once it is asked for, with what gives it. */
    holdsSecond: () => new Promise((resolve) => ([left, hold] = [1, resolve])),
    /** Titles no session during `work`: whether a title that comes as its session closes is noted is chance. */
    async titlesNone(work) {
      untitled = [];
      await work();
      for (const give of untitled.splice(0)) give();
      untitled = undefined;
    },
  };
}

/** The prompts that have the model call a tool. */
export const call = (name, input) => `CALL:${JSON.stringify({ name, input })}`;
export const bash = (command) => call("Bash", { command, description: "m" });

/** An MCP server with one tool, which says what it was given. */
const NOTES = `
const lines = require("node:readline").createInterface({ input: process.stdin });
const inputSchema = { type: "object", properties: { about: { type: "string" } }, required: ["about"] };
const answers = {
  initialize: () => ({ protocolVersion: "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "notes", version: "1" } }),
  "tools/list": () => ({ tools: [{ name: "look_up", description: "Looks up a note", inputSchema }] }),
  "tools/call": ({ arguments: { about } }) => ({ content: [{ type: "text", text: "a note about " + about }] }),
};
lines.on("line", (line) => {
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) return;
  const answer = answers[method];
  const body = answer ? { result: answer(params) } : { error: { code: -32601, message: "no" } };
  process.stdout.write(JSON.stringify({ jsonrpc: "2.0", id, ...body }) + "\\n");
});
`;

/** Two agents for each route: one with a session for each step, and one whose steps share theirs. */
export function agentsOf(model, home) {
  mkdirSync(join(home, "claude-config"));
  const notes = join(home, "notes.cjs");
  writeFileSync(notes, NOTES);
  writeFileSync(join(home, "claude-agent-acp.mjs"), ADAPTER);
  return ROUTES.flatMap((id) => {
    const agent = {
      id,
      name: `Claude ${id}`,
      type: "acp",
      ...programs(home)[id],
      env: {
        ANTHROPIC_BASE_URL: model.url,
        ANTHROPIC_API_KEY: "sk-orrery-compare",
        CLAUDE_CONFIG_DIR: join(home, "claude-config"),
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
      },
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
    return [agent, { ...agent, id: `${id}-pooled`, name: `Claude ${id} pooled`, sessionMode: "per-run" }];
  });
}

/** What of a play with the real Claude Code is a matter of chance, taken out once its daemons have stopped. */
export function letGo({ home, record, transcript }) {
  // A daemon looks at the image of a Claude Code while it works. Whether one of these short sessions is over before
  // that, which it then warns of, is a matter of speed.
  for (const { value } of transcript) delete value?.beside;
  // Claude Code's own files hold times and counts of its own: only what kinds of them there are is compared.
  const own = join(home, "claude-config");
  const logs = join(home, process.platform === "win32" ? "AppData/Local/claude-cli-nodejs" : ".cache");
  const kinds = readdirSync(own, { recursive: true }).map((name) =>
    name.replace(/snapshot-bash-[\w-]+|[0-9A-Z]{26}|[0-9a-f-]{8,}|\d+/g, "*"),
  );
  record("Claude Code's files", [...new Set(kinds)].sort());
  for (const dir of [own, logs]) rmSync(dir, { recursive: true });
}
