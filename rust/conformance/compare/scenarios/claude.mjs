/**
 * Claude on the Agent SDK route, in whole programs: turns, permissions, questions, limits, live controls,
 * forks, roles, file checkpoints and a restart.
 *
 * `claude` is the stand-in the TypeScript suites use. Everything it is started with and everything it is told
 * goes into a log of its own, so what the daemons say to Claude Code is compared as well as what they answer.
 */
import { rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { checkout, configure, runs, step, wait, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { logsOf, standInClaude, told } from "../stand-in-claude.mjs";

export const about = "agents of the Claude Agent SDK driver, from their turns to a restart";
export const env = everyFeature;

const workflow = (id, nodes) => workflowOf(`claude-${id}`, nodes);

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
      output: { schema: { type: "object", properties: { ok: { type: "boolean" } }, required: ["ok"] } },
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
  const { claude, signedOut } = standInClaude(home);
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
  configure(workspace, agents, WORKFLOWS);
  // A fork gets a checkout of its own.
  checkout(workspace, home);
}

export async function session({ start: serve, workspace, home, record }) {
  let daemon = await serve();
  const { asked, answer, story, play, begin } = runs({
    daemon: () => daemon,
    record,
    // The agent plays `script`; without one, each step's own prompt says what to play.
    admission: (id, script = "") => {
      writeFileSync(join(home, "script"), script);
      return { workflowId: `claude-${id}` };
    },
  });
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
  // A daemon that is killed leaves the folder of a waiting Claude Code. On Windows the Rust one's Agent SDK, a program
  // of its own, outlives it by the moment that it takes to remove the folder.
  if (process.platform === "win32") rmSync(join(home, ".claude", "spares"), { recursive: true, force: true });
  // Git notes the second in which it made each branch.
  rmSync(join(workspace, ".git"), { recursive: true });
}
