/**
 * The real Claude Code in whole programs, on the Agent SDK route and through the Claude ACP adapter: turns, tools,
 * permissions, questions, MCP, sessions that steps share, live controls, cancels and a restart.
 *
 * `ORRERY_CLAUDE_SDK_CLAUDE` and `ORRERY_CLAUDE_ADAPTER` name them, as they do for the TypeScript suites. The model is
 * the stand-in of those suites, so no account is needed, and everything it is sent is compared: the prompts, the tools
 * that Claude has and what each of its calls came back with.
 */
import { mkdirSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { modelStandIn } from "../../../../packages/cli/test/claude-model-stand-in.ts";
import { configure, runs, step, wait, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";

export const about = "the real Claude Code on both routes, from its turns to a restart";
export const env = everyFeature;
export const needs = ["ORRERY_CLAUDE_SDK_CLAUDE", "ORRERY_CLAUDE_ADAPTER"];

const ROUTES = {
  sdk: { driver: "claude-agent-sdk", command: process.env.ORRERY_CLAUDE_SDK_CLAUDE },
  acp: { command: process.execPath, args: [process.env.ORRERY_CLAUDE_ADAPTER] },
};

/** The model of the play that is on, which numbers its messages and tool calls from one. */
let model;

const LATE_MS = 500;

const PERMISSIONS = {
  default: "ask",
  rules: [
    { match: { kind: "execute", titlePattern: "echo no" }, decision: "deny" },
    { match: { kind: "execute", titlePattern: "echo yes" }, decision: "allow" },
  ],
};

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

const say = (agent, more) => step(agent, { prompt: "{{ vars.say }}", ...more });
const call = (name, input) => `CALL:${JSON.stringify({ name, input })}`;
const bash = (command) => call("Bash", { command, description: "m" });

/** What one route's workflows are: one turn, one that must deliver, two in one session, and two with a person between. */
const workflowsOf = (route) => {
  const path = ".orrery/claude/{{ run.id }}.json";
  const schema = { type: "object", properties: { ok: { type: "boolean" } }, required: ["ok"] };
  const verdict = { kind: "verdict-note", name: "verdict", path, format: "json", schema };
  // The stand-in model does not read where it shall write, so its command finds the step's own directory.
  const command = [
    "id={{ run.id }}",
    "step=$(grep -oE 'step_[0-9A-Z]{26}' .orrery/runs/$id.jsonl | tail -1)",
    "dir=.orrery/claude/.orrery-attempts/$id/$step",
    `mkdir -p $dir && echo '{"ok":true}' > $dir/$id.json`,
  ].join("; ");
  const typed = step(route, { prompt: call("StructuredOutput", { ok: true }), output: { schema, name: "typed" } });
  return [
    ...(route === "sdk" ? [workflowOf("sdk-typed", { work: typed })] : []),
    workflowOf(`${route}-turn`, { work: say(route) }),
    workflowOf(`${route}-deliver`, { work: step(route, { prompt: bash(command), produces: [verdict] }) }),
    workflowOf(`${route}-shared`, {
      one: step(`${route}-pooled`, { prompt: "The first." }),
      two: step(`${route}-pooled`, { prompt: bash("echo yes") }),
    }),
    workflowOf(`${route}-between`, {
      one: step(`${route}-pooled`, { prompt: "Before." }),
      gate: { type: "decision", source: { kind: "human", question: "Go on?" }, options: ["on"] },
      two: step(`${route}-pooled`, { prompt: "After." }),
    }),
  ];
};

export async function prepare(workspace, home) {
  model?.server.close();
  model = await modelStandIn();
  model.server.unref();
  // A model takes its time. One that answers at once ends a turn before a daemon has noted what it decided in it.
  // What Claude Code asks beside a turn is short, a title for example, and is answered before the turn goes on.
  const [answer] = model.server.listeners("request");
  model.server.removeAllListeners("request").on("request", (request, response) => {
    const beside = Number(request.headers["content-length"]) < 20_000;
    setTimeout(answer, beside ? 0 : LATE_MS, request, response);
  });
  for (const dir of ["claude-config", "outside"]) mkdirSync(join(home, dir));
  writeFileSync(join(home, "outside", "secret.txt"), "not for Claude\n");
  writeFileSync(join(workspace, "notes.txt"), "a line of notes\n");
  const notes = join(home, "notes.cjs");
  writeFileSync(notes, NOTES);
  const agents = Object.entries(ROUTES).flatMap(([id, route]) => {
    const agent = {
      id,
      name: `Claude ${id}`,
      type: "acp",
      ...route,
      env: {
        ANTHROPIC_BASE_URL: model.url,
        ANTHROPIC_API_KEY: "sk-orrery-compare",
        CLAUDE_CONFIG_DIR: join(home, "claude-config"),
        CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC: "1",
      },
      mcpServers: [{ name: "notes", command: process.execPath, args: [notes] }],
      permissions: PERMISSIONS,
      cancelGraceMs: 2_000,
    };
    return [agent, { ...agent, id: `${id}-pooled`, name: `Claude ${id} pooled`, sessionMode: "per-run" }];
  });
  configure(workspace, agents, Object.keys(ROUTES).flatMap(workflowsOf));
}

/** What the model was sent, with the text of the tools that are not Claude Code's own. */
const sent = ({ tools = [], ...rest }) => {
  const own = tools.filter(({ name }) => !name.startsWith("mcp__"));
  return { ...rest, tools: [...own.map(({ name }) => name), ...tools.filter((tool) => !own.includes(tool))] };
};

export async function session({ start: serve, workspace, home, record, transcript }) {
  const { requests } = model;
  let daemon = await serve();
  const { begin, story, asked, answer, play } = runs({
    daemon: () => daemon,
    record,
    admission: (id, text) => ({ workflowId: id, ...(text !== undefined && { vars: { say: text } }) }),
  });
  /** What the model was sent since the last time. */
  const told = (what) => record(`the model at ${what}`, requests.splice(0).map(sent));

  for (const route of Object.keys(ROUTES)) {
    const turn = `${route}-turn`;
    await daemon.call("agents.ping", { agentId: route });
    const question = {
      questions: [
        {
          question: "Which database?",
          header: "Database",
          multiSelect: false,
          options: [
            { label: "Postgres", description: "Relational" },
            { label: "SQLite", description: "Embedded" },
          ],
        },
      ],
    };
    for (const [what, text] of Object.entries({
      "a turn": "Say hello.",
      "an allowed command": bash("echo yes"),
      "a denied command": bash("echo no"),
      "a read": call("Read", { file_path: join(workspace, "notes.txt") }),
      "a read outside": call("Read", { file_path: join(home, "outside", "secret.txt") }),
      "a write": call("Write", { file_path: join(workspace, `${route}.txt`), content: "written\n" }),
      "an MCP call": call("mcp__notes__look_up", { about: "owls" }),
    })) {
      await play(turn, text);
      told(`${route}: ${what}`);
    }
    const refused = await begin(turn, bash("touch refused.txt"));
    const input = await asked(refused);
    const no = input.options.find(({ destructive }) => destructive) ?? input.options.at(-1);
    await answer(input, { optionId: no.id, note: "Not in this checkout." });
    await story(refused);
    told(`${route}: a refused command`);
    for (const optionId of [
      JSON.stringify({ action: "accept", content: { question_0: "Postgres" } }),
      JSON.stringify({ action: "decline" }),
    ]) {
      const runId = await begin(turn, call("AskUserQuestion", question));
      await answer(await asked(runId), { optionId });
      await story(runId);
      told(`${route}: a question`);
    }
    await play(`${route}-deliver`);
    told(`${route}: a deliverable`);
    if (route === "sdk") await play("sdk-typed");
    told(`${route}: a typed result`);
    await play(`${route}-shared`);
    told(`${route}: a shared session`);

    // A person at a session whose model takes its time, which is then cancelled.
    const slow = async () => {
      const runId = await begin(turn, "SLOW");
      for (let left = 300; requests.length === 0 && left > 0; left--) await wait(100);
      return runId;
    };
    const runId = await slow();
    const { result } = await daemon.call("runs.get", { runId }, { quiet: true });
    const at = { runId, stepRunId: result.steps.find(({ nodeId }) => nodeId === "work").id };
    const { session: live } = await daemon.must("runs.liveSession", at);
    if (live)
      for (const control of [
        { kind: "permission-mode", mode: "plan" },
        { kind: "mcp-reconnect", server: "notes" },
        { kind: "steer", text: "Mind the gap." },
      ])
        await daemon.call("runs.controlSession", { ...at, sessionId: live.sessionId, control });
    await daemon.call("runs.cancel", { runId, reason: "Enough." });
    await story(runId);
    told(`${route}: a cancelled turn`);

    // Killed in a turn, and stopped while a person has the run.
    const killed = await slow();
    await daemon.stop("SIGKILL");
    daemon = await serve();
    await daemon.call("runs.recovery", { runId: killed });
    await daemon.call("runs.cancel", { runId: killed, reason: "Enough." });
    const between = await begin(`${route}-between`);
    const gate = await asked(between);
    await daemon.stop();
    daemon = await serve();
    await daemon.until("inputs.list", { runId: between }, ({ inputs }) => inputs.length > 0);
    await answer(gate, { optionId: "on" });
    await daemon.call("runs.resume", { runId: between });
    await story(between);
    told(`${route}: a session after a restart`);
  }
  await daemon.call("agents.list", {});
  await daemon.call("runs.list", { limit: 100 });
  await daemon.stop();
  // A daemon looks at the image of a Claude Code while it works. Whether one of these short sessions is over before
  // that, which it then warns of, is a matter of speed.
  for (const { value } of transcript) delete value?.beside;
  // Claude Code's own files hold times and counts of its own: only what kinds of them there are is compared.
  const [own, logs] = [join(home, "claude-config"), join(home, ".cache")];
  const kinds = readdirSync(own, { recursive: true }).map((name) => name.replace(/[0-9a-f-]{8,}|\d+/g, "*"));
  record("Claude Code's files", [...new Set(kinds)].sort());
  for (const dir of [own, logs]) rmSync(dir, { recursive: true });
}
