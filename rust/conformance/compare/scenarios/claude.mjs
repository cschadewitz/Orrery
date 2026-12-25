/**
 * Claude on the Agent SDK route, in whole programs: turns, permissions, questions, limits, live controls,
 * forks, roles, file checkpoints and a restart.
 *
 * `claude` is the stand-in the TypeScript suites use. Everything it is started with and everything it is told
 * goes into a log of its own, so what the daemons say to Claude Code is compared as well as what they answer.
 */
import { execFileSync } from "node:child_process";
import { mkdirSync, readdirSync, readFileSync, rmSync, statSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { everyFeature } from "../features.mjs";
import { inOrder } from "../workspace.mjs";

export const about = "agents of the Claude Agent SDK driver, from their turns to a restart";
export const env = everyFeature;

const STAND_IN = fileURLToPath(
  new URL("../../../../packages/agents/test/fixtures/claude-sdk-stand-in.mjs", import.meta.url),
);

const LATE_MS = 120;

const start = { type: "start" };
const end = { type: "end", outcome: "success" };
const line = (nodes) => {
  const ids = ["start", ...Object.keys(nodes), "end"];
  return {
    start: "start",
    nodes: { start, ...nodes, end },
    edges: ids.slice(1).map((to, i) => ({ from: ids[i], to })),
  };
};
const step = (agent, more = {}) => ({
  type: "agent",
  agent,
  prompt: "Go on.",
  completion: { maxFollowUps: 0, maxAttempts: 1 },
  ...more,
});
const workflow = (id, nodes) => ({
  id: `claude-${id}`,
  name: `Claude ${id}`,
  version: "1",
  ...line(nodes),
});

/** One workflow for each agent below, and those whose steps ask for something of their own. */
const WORKFLOWS = [
  ...[
    "plain",
    "capped",
    "offers",
    "checkpoints",
    "reader",
    "warm",
    "worded",
    "own",
    "sources",
    "missing",
    "signed-out",
  ].map((id) => workflow(id, { work: step(id) })),
  workflow("limited", { work: step("plain", { limits: { maxTurns: 2, maxBudgetUsd: 0.5 } }) }),
  workflow("roles", {
    work: step("plain", {
      subagents: [
        { role: "helper", description: "Reviews a change", prompt: "You review changes.", tools: ["Read", "WebFetch"] },
      ],
    }),
  }),
  workflow("shared", {
    one: step("pooled", { prompt: "hello one" }),
    two: step("pooled", { prompt: "hello two" }),
    three: step("pooled", { prompt: "history" }),
  }),
  workflow("forks", {
    plan: step("pooled", { prompt: "hello plan" }),
    build: step("pooled", { prompt: "hello build" }),
    before: step("pooled", { prompt: "history", fork: { from: "build" } }),
    after: step("pooled", { prompt: "history", fork: { from: "build", at: "end" } }),
  }),
  workflow("typed", {
    work: step("plain", {
      produces: [
        {
          kind: "verdict-note",
          name: "verdict",
          path: ".orrery/claude/{{ run.id }}.json",
          format: "json",
          schema: { type: "object", properties: { ok: { type: "boolean" } }, required: ["ok"] },
        },
      ],
    }),
  }),
];

const RULES = {
  default: "ask",
  rules: [
    { match: { kind: "execute", titlePattern: "^echo no" }, decision: "deny" },
    { match: { kind: "execute", titlePattern: "^(echo (yes|hi)|true)$" }, decision: "allow" },
    { match: { kind: "fetch" }, decision: "allow" },
  ],
};

export function prepare(workspace, home) {
  const [transcripts, logs] = [join(home, "transcripts"), join(home, "claude-logs")];
  mkdirSync(transcripts);
  mkdirSync(logs);
  // Programs of their own, not shell scripts: what a process runs must not change while a daemon reads its image.
  const program = (name, ...script) => {
    const file = join(home, name);
    writeFileSync(file, [`#!${process.execPath}`, ...script, ""].join("\n"), { mode: 0o755 });
    return file;
  };
  const version = 'if (process.argv[2] === "--version") { console.log("2.1.357 (Claude Code)"); process.exit(0); }';
  const signedIn = { loggedIn: true, authMethod: "oauth_token", apiProvider: "firstParty" };
  const claude = program(
    "claude",
    version,
    `if (process.argv[2] === "auth") { console.log(${JSON.stringify(JSON.stringify(signedIn))}); process.exit(0); }`,
    `const { Transform } = require("node:stream");`,
    `const { readFileSync } = require("node:fs");`,
    `const { randomUUID } = require("node:crypto");`,
    `const script = ${JSON.stringify(join(home, "script"))};`,
    `if (readFileSync(script, "utf8")) process.env.STAND_IN_SCRIPT_FILE = script;`,
    `process.env.STAND_IN_INIT_SDK = "1";`,
    `process.env.STAND_IN_TRANSCRIPTS = ${JSON.stringify(transcripts)};`,
    `process.env.STAND_IN_LOG = ${JSON.stringify(`${logs}/`)} + randomUUID() + ".jsonl";`,
    // It hears everything a little late, as a model takes its time: a daemon writes down what it decided
    // while Claude goes on, and a turn that ends at once can end before that.
    `const late = new Transform({ transform: (chunk, _, done) => setTimeout(done, ${LATE_MS}, undefined, chunk) });`,
    `Object.defineProperty(process, "stdin", { value: process.stdin.pipe(late) });`,
    `import(${JSON.stringify(STAND_IN)});`,
  );
  const signedOut = program("claude-signed-out", version, `console.log('{"loggedIn":false}');`, "process.exit(1);");
  const agent = (id, more = {}) => ({
    id,
    name: `Claude ${id}`,
    type: "acp",
    driver: "claude-agent-sdk",
    command: claude,
    permissions: RULES,
    cancelGraceMs: 500,
    ...more,
  });
  const agents = [
    agent("plain", {
      mcpServers: [{ name: "files", command: process.execPath, args: ["-e", ""], env: { TOKEN: "in-the-open" } }],
    }),
    agent("pooled", { sessionMode: "per-run", models: [{ id: "sonnet", name: "Sonnet" }], defaultModel: "sonnet" }),
    agent("capped", { claudeCode: { maxTurns: 3, maxBudgetUsd: 0.02 } }),
    agent("offers", { claudeCode: { modelFallbackOffer: "on" } }),
    agent("checkpoints", { claudeCode: { fileCheckpoints: "on" }, permissions: { default: "allow", rules: [] } }),
    agent("reader", { claudeCode: { read: "orrery" }, diagnostics: { toolOutputs: "keep" } }),
    agent("warm", { claudeCode: { prewarm: 1 } }),
    agent("worded", { permissions: { rules: [{ match: { command: "git push *" }, decision: "deny" }] } }),
    agent("own", { ownMemory: "on" }),
    agent("sources", { claudeCode: { settingSources: ["project", "user"] }, env: { GREETING: "hello" } }),
    agent("missing", { command: join(home, "no-such-claude") }),
    agent("signed-out", { command: signedOut }),
    agent("helper", {
      roles: ["helper"],
      permissions: { rules: [{ match: { kind: "fetch" }, decision: "deny" }] },
    }),
  ];
  const files = WORKFLOWS.map((definition) => {
    const file = join(workspace, `${definition.id}.yaml`);
    writeFileSync(file, JSON.stringify(definition, undefined, 2));
    return `  - ${file}\n`;
  });
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(
    config,
    readFileSync(config, "utf8")
      .replace(/^version: 1$/m, "version: 2")
      .replace(/^agents:\n/m, `agents:\n${agents.map((one) => `  - ${JSON.stringify(one)}\n`).join("")}`)
      .replace(/^workflows:\n/m, `workflows:\n${files.join("")}`)
      .replace(/^humanInput:\n {2}mode: auto\n {2}option: approve\n/m, "humanInput:\n  mode: pause\n")
      .replace(/^ {2}provider: local\n {2}root: /m, "  provider: git-worktree\n  repo: "),
  );
  // A fork gets a checkout of its own.
  const git = (...args) =>
    execFileSync("git", args, {
      cwd: workspace,
      stdio: "ignore",
      env: {
        PATH: process.env.PATH,
        HOME: home,
        GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z",
        GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z",
      },
    });
  writeFileSync(join(workspace, ".gitignore"), "*\n");
  git("init", "-q", "-b", "main");
  git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "--allow-empty", "-m", "init");
}

/** What each Claude Code was started with and told, in the order they started. */
const logsOf = (home) => {
  const dir = join(home, "claude-logs");
  const files = readdirSync(dir).map((name) => join(dir, name));
  files.sort((a, b) => statSync(a).birthtimeMs - statSync(b).birthtimeMs);
  return files.map((file) => readFileSync(file, "utf8").split("\n").filter(Boolean));
};
/**
 * The same without the ids that the SDK draws for its requests: they are numbered. What the stand-in notes about
 * a server's tools goes last, because it may get the answer together with its prompt. `rust-daemon` and the
 * variables that chose a daemon are known to differ.
 */
const told = (lines) => {
  const ids = new Map();
  const entries = lines.map((line) => {
    const entry = JSON.parse(line);
    if (entry.env) {
      for (const name of ["ORRERY_DAEMON_IMPL", "ORRERY_DAEMON_BIN", "ORRERY_PANIC_LOG"]) delete entry.env[name];
      entry.env.ORRERY_INCUBATING = entry.env.ORRERY_INCUBATING?.replace(/,?rust-daemon/, "");
    }
    const id = entry.in?.type === "control_request" && entry.in.request_id;
    if (id) ids.set(id, `request ${ids.size + 1}`);
    if (id) entry.in.request_id = ids.get(id);
    return entry;
  });
  return [...entries.filter(({ sdkTools }) => !sdkTools), ...entries.filter(({ sdkTools }) => sdkTools)];
};
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
const settled = ({ run }) => ["completed", "succeeded", "failed", "cancelled"].includes(run.status);

export async function session({ start: serve, workspace, home, record }) {
  let daemon = await serve();
  let count = 0;
  /** Start a run whose agent plays `script`; without one, each step's own prompt says what to play. */
  const begin = async (id, script = "") => {
    writeFileSync(join(home, "script"), script);
    const params = { workflowId: `claude-${id}`, idempotencyKey: `claude-${++count}` };
    return (await daemon.call("runs.admit", params)).result?.runId;
  };
  const story = async (runId) => {
    await daemon.until("runs.get", { runId }, settled);
    const answer = await daemon.call("runs.events", { runId }, { quiet: true });
    record("runs.events", inOrder(answer.result.events));
  };
  const asked = async (runId) => {
    const { result } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return result.inputs[0];
  };
  const answer = async ({ id: requestId, live }, option) =>
    daemon.call("inputs.answer", { requestId, ...(live && { live: live.target }), ...option });
  /** A run to its end; whatever it asks on the way is allowed. */
  const play = async (id, script) => {
    const runId = await begin(id, script);
    const answered = new Set();
    for (let ended = false; !ended; await wait(100)) {
      const { result } = await daemon.call("inputs.list", { runId }, { quiet: true });
      const input = result.inputs.find(({ id }) => !answered.has(id));
      if (input) await answer(input, { optionId: input.options[0].id });
      if (input) answered.add(input.id);
      ended = settled((await daemon.call("runs.get", { runId }, { quiet: true })).result);
    }
    await story(runId);
  };
  /** A run whose agent has its prompt and works on it, and its step. Asking the daemon would ask the agent too. */
  const works = async (script) => {
    const prompts = () => logsOf(home).filter((lines) => lines.some((line) => line.startsWith('{"in":{"type":"user"')));
    const before = prompts().length;
    const runId = await begin("plain", script);
    for (let left = 300; prompts().length === before && left > 0; left--) await wait(100);
    await wait(500);
    const { result } = await daemon.call("runs.get", { runId }, { quiet: true });
    return { runId, stepRunId: result.steps.find(({ nodeId }) => nodeId === "work").id };
  };
  const called = (input) => `call ${JSON.stringify(input)}`;

  await daemon.call("agents.list", {});
  for (const agentId of ["plain", "missing", "signed-out"]) await daemon.call("agents.ping", { agentId });

  // Turns, and every way in which one ends.
  await play("plain", "hello there");
  await play("plain", `tools ${join(workspace, "orrery.config.yaml")}`);
  await play("plain", "audit a-secret-word");
  await play("plain", "usage 0.91");
  await play("plain", 'usagejson {"model":null,"modelUsage":{}}');
  for (const script of ["limit", "limit none", "throttle", "flip allowed", "fail", "maxturns", "die", "eof"])
    await play("plain", script);
  await play("capped", "loop 5");
  await play("capped", "loop 2 0.2");
  await play("limited", "loop 3");
  await play("own", "hello");
  await play("sources", "hello");
  await play("missing", "hello");
  await play("signed-out", "hello");
  await play("warm", "hello");
  await play("warm", "hello again");
  await play("typed", 'typed {"ok":true}');
  await play("typed", "typed-give-up");

  // What the policy decides, and what it asks a person.
  await play("plain", called({ name: "Bash", input: { command: "echo yes" }, asks: true }));
  await play("plain", called({ name: "Bash", input: { command: "echo no" }, asks: true }));
  await play("worded", called({ name: "Bash", input: { command: "cd . && git -C repo push origin" }, asks: true }));
  const command = called({ name: "Bash", input: { command: "make install" }, asks: true });
  for (const choose of [
    ({ options }) => ({ optionId: options.find(({ destructive }) => !destructive).id }),
    ({ options }) => ({ optionId: options.find(({ destructive }) => destructive).id, note: "Use make -n." }),
    () => ({ optionId: "no-such-option" }),
  ]) {
    const runId = await begin("plain", command);
    const input = await asked(runId);
    const { ok } = await answer(input, choose(input));
    if (ok) await story(runId);
    else await daemon.call("runs.cancel", { runId, reason: "Enough." });
  }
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
  for (const optionId of [
    JSON.stringify({ action: "accept", content: { question_0: "Postgres", question_0_custom: "with pgvector" } }),
    JSON.stringify({ action: "decline" }),
  ]) {
    const runId = await begin("plain", called({ name: "AskUserQuestion", input: question, asks: true }));
    await answer(await asked(runId), { optionId });
    await story(runId);
  }
  const plan = await begin(
    "plain",
    called({ name: "ExitPlanMode", input: { plan: "# Plan\n\n1. Do it." }, asks: true }),
  );
  const review = await asked(plan);
  await answer(review, { optionId: review.options.at(-1).id });
  await story(plan);
  // Its offer of another model: taken, not taken, and the first one, which asks whether to offer at all.
  for (const [id, at] of [
    ["offers", 0],
    ["offers", -1],
    ["plain", -1],
    ["plain", 0],
  ]) {
    const runId = await begin(id, "refuse");
    const { result } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0, 5_000);
    for (const input of result.inputs) {
      const fields = input.context.elicitation.fields.filter(({ options }) => options);
      const content = Object.fromEntries(fields.map(({ key, options }) => [key, options.at(at).value]));
      await answer(input, { optionId: JSON.stringify({ action: "accept", content }) });
    }
    await story(runId);
  }
  await play("reader", "hello");

  // Roles, a session the steps share, and forks of it.
  const fetches = { name: "WebFetch", input: { url: "https://example.com/a", prompt: "p" }, asks: true };
  await play("roles", `subagent ${JSON.stringify({ role: "helper", call: fetches })}`);
  await play("shared");
  await play("forks");

  // A person at a session that works.
  const go = join(workspace, "go");
  const at = await works(`steerable ${go}`);
  const seen = await daemon.must("runs.liveSession", at);
  for (const control of [
    { kind: "model", model: "sonnet" },
    { kind: "model", model: "no-such-model" },
    { kind: "permission-mode", mode: "plan" },
    { kind: "stop-task", taskId: "task-1" },
    { kind: "mcp-reconnect", server: "files" },
    { kind: "mcp-enabled", server: "files", enabled: false },
    { kind: "effort", effort: "low" },
    { kind: "steer", text: "Mind the gap." },
  ])
    await daemon.call("runs.controlSession", { ...at, sessionId: seen.session.sessionId, control });
  await daemon.call("runs.controlSession", { ...at, sessionId: "another", control: { kind: "steer", text: "Hm." } });
  await daemon.call("runs.liveSession", at);
  writeFileSync(go, "");
  await story(at.runId);
  await daemon.call("runs.liveSession", at);
  await daemon.call("runs.controlSession", {
    ...at,
    sessionId: seen.session.sessionId,
    control: { kind: "steer", text: "Too late." },
  });

  // Cancelled, one that ends its turn and one that does not.
  for (const script of ["slow", "wedge"]) {
    const { runId } = await works(script);
    await daemon.call("runs.cancel", { runId, reason: "Enough." });
    await story(runId);
  }

  // Killed while Claude edits: what it changed, put back, and the run taken up again.
  const edits = await begin(
    "checkpoints",
    `edit ${JSON.stringify({ path: join(workspace, "edited.txt"), content: "new" })}`,
  );
  await story(edits);
  await daemon.call("runs.recovery", { runId: edits });
  const { runId: waits } = await works("slow");
  await daemon.stop("SIGKILL");
  daemon = await serve();
  await daemon.call("runs.recovery", { runId: waits });
  await daemon.call("runs.cancel", { runId: waits, reason: "Enough." });
  await daemon.call("runs.list", { limit: 100 });
  await daemon.stop();
  logsOf(home).forEach((lines, i) => record(`Claude Code ${i + 1}`, told(lines)));
  rmSync(join(home, "claude-logs"), { recursive: true });
  // Git notes the second in which it made each branch.
  rmSync(join(workspace, ".git"), { recursive: true });
}
