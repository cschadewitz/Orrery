/**
 * The real Codex in whole programs, through its app-server and through the Codex ACP adapter: turns, tools, patches,
 * permissions, questions, forms, MCP, project memory, reviews, command steps, subagents, sessions that steps share,
 * live controls, usage limits, cancels, kills, a restart, Orrery's hook in Codex and the setups that are refused.
 *
 * `ORRERY_CODEX_BIN` and `ORRERY_CODEX_ADAPTER` name them, as they do for the TypeScript suites. The model is the
 * stand-in of those suites, so no account is needed, and everything it is sent is compared: the prompts, the tools
 * that Codex has and what each of its calls came back with.
 */
import { execFileSync } from "node:child_process";
import { appendFileSync, mkdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { configure, runs, step, wait, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import {
  DELIVERABLE,
  REFUSED,
  ROUTES,
  agentsOf,
  escalated,
  letGo,
  patch,
  script,
  shell,
  startModel,
} from "../real-codex.mjs";

export { needs } from "../real-codex.mjs";
export const about = "the real Codex through its app-server and through its ACP adapter, from its turns to a restart";
export const env = everyFeature;

let model;

const say = (agent, more) => step(agent, { prompt: "{{ vars.say }}", ...more });

const schema = {
  type: "object",
  properties: { ok: { type: "boolean" } },
  required: ["ok"],
  additionalProperties: false,
};

/** What one route's workflows are: one turn, one that must deliver, two in one session, and two with a person between. */
const workflowsOf = (route) => {
  const verdict = { kind: "verdict-note", name: "verdict", path: "out/{{ run.id }}.json", format: "json", schema };
  return [
    workflowOf(`${route}-turn`, { work: say(route) }),
    workflowOf(`${route}-typed`, { work: say(route, { output: { schema, name: "typed" } }) }),
    workflowOf(`${route}-deliver`, { work: say(route, { produces: [verdict] }) }),
    workflowOf(`${route}-review`, { work: { type: "agent", agent: route, review: { target: "uncommitted-changes" } } }),
    workflowOf(`${route}-command`, {
      work: { type: "agent", agent: route, command: { run: ["sh", "-c", "echo yes"] } },
    }),
    workflowOf(`${route}-shared`, {
      one: step(`${route}-pooled`, { prompt: "The first." }),
      two: step(`${route}-pooled`, { prompt: script(escalated("echo yes")) }),
    }),
    workflowOf(`${route}-between`, {
      one: step(`${route}-pooled`, { prompt: "Before." }),
      gate: { type: "decision", source: { kind: "human", question: "Go on?" }, options: ["on"] },
      two: step(`${route}-pooled`, { prompt: "After." }),
    }),
  ];
};

/** What Codex's own sandbox runs, as steps of the app-server route alone. */
const COMMANDS = {
  asked: ["sh", "-c", "echo out; echo err >&2"],
  denied: ["echo", "no"],
  failing: ["sh", "-c", "echo yes; exit 3"],
  outside: ["sh", "-c", "echo yes > ../outside.txt"],
  slow: ["sh", "-c", "echo yes; sleep 60"],
};
const REVIEWS = {
  branch: { target: "base-branch", branch: "main" },
  commit: { target: "commit", sha: "HEAD", title: "The first" },
};

export async function prepare(workspace, home) {
  model = await startModel();
  // The code is beside the workspace: Codex refuses to work where it could write Orrery's own files.
  const code = join(home, "code");
  mkdirSync(code);
  const at = { GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z", GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z" };
  const git = (...args) =>
    execFileSync("git", args, {
      cwd: code,
      stdio: ["ignore", "pipe", "ignore"],
      env: { PATH: process.env.PATH, HOME: home, ...at },
    });
  git("init", "-q", "-b", "main");
  writeFileSync(join(code, "notes.txt"), "a line of notes\n");
  git("add", ".");
  git("-c", "user.name=t", "-c", "user.email=t@example.invalid", "commit", "-q", "-m", "init");
  const sha = git("rev-parse", "HEAD").toString().trim();
  const only = (name, more) => workflowOf(`app-${name}`, { work: { type: "agent", agent: "app", ...more } });
  configure(workspace, agentsOf(model, home), [
    ...ROUTES.flatMap(workflowsOf),
    ...Object.entries(COMMANDS).map(([name, run]) => only(`command-${name}`, { command: { run } })),
    ...Object.entries(REVIEWS).map(([name, review]) =>
      only(`review-${name}`, { review: review.sha ? { ...review, sha } : review }),
    ),
    workflowOf("app-fork", {
      one: step("app", { prompt: "The first." }),
      two: step("app", { prompt: "Another way.", fork: { from: "one", at: "end" } }),
    }),
    ...["app-delegating", "acp-hooked", ...REFUSED].map((agent) => workflowOf(agent, { work: say(agent) })),
  ]);
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(config, readFileSync(config, "utf8").replace(/^( {2}repo: ).*$/m, `$1${code}`));
  // No agent has these tools unless the workspace's owner says so.
  appendFileSync(config, "\nmemory:\n  search: true\n  marks: true\n");
}

/** The server that Orrery's memory tools are on: its own in the daemon, or one relayed to the adapter. */
const MEMORY = { app: "orrery", acp: "mcp__orrery-memory" };

const QUESTION = {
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

/** How Codex's reviewing model answers. */
const FINDINGS = (home) => ({
  findings: [
    {
      title: "[P1] The line is gone",
      body: "Nothing reads another line.",
      confidence_score: 0.9,
      priority: 1,
      code_location: { absolute_file_path: join(home, "code", "notes.txt"), line_range: { start: 1, end: 1 } },
    },
  ],
  overall_correctness: "patch is incorrect",
  overall_explanation: "The change breaks the notes.",
  overall_confidence_score: 0.9,
});

/** Codex's own subagent, which plays `task` while the step waits for it. */
const delegate = (...task) =>
  script(
    { tool: "spawn_agent", namespace: "collaboration", args: { message: script(...task), task_name: "worker" } },
    { tool: "wait_agent", namespace: "collaboration", args: {} },
  );

export async function session({ start: serve, home, record, transcript }) {
  let daemon = await serve();
  const { begin, story, asked, answer, play } = runs({
    daemon: () => daemon,
    record,
    admission: (id, text) => ({ workflowId: id, ...(text !== undefined && { vars: { say: text } }) }),
  });
  /** Done once the run's log says that its agent uses a tool. */
  const working = async (runId) => {
    const uses = ({ type, payload }) => type === "agent.update" && payload.update.kind === "tool_call";
    for (let left = 300; left > 0; left--) {
      const { result } = await daemon.call("runs.events", { runId }, { quiet: true });
      if (result.events.some(uses)) return;
      await wait(100);
    }
  };
  /** What the model was sent since the last time. */
  const told = (what) => record(`the model at ${what}`, model.sent());

  // Before there is anything to remember: a fork is not given what its history was told of that.
  await play("app-fork");
  told("a fork");
  const memoryOf = { kind: "lesson", text: "Owls are quiet.", why: "They were heard once.", visibility: "shareable" };
  await daemon.must("memory.add", memoryOf);
  for (const route of ROUTES) {
    const turn = `${route}-turn`;
    const memory = (tool, args) => script({ tool: `memory_${tool}`, namespace: MEMORY[route], args });
    const mcp = (tool, args) => script({ tool, namespace: "mcp__notes", args });
    await daemon.call("agents.ping", { agentId: route });
    for (const [what, text] of Object.entries({
      "a turn": "Say hello.",
      "a command in the sandbox": script(shell("cat notes.txt")),
      "a command that the sandbox stops": script(shell("echo out > ../outside.txt")),
      "an allowed command": script(escalated("echo yes")),
      "a denied command": script(escalated("echo no")),
      "an asked command": script(escalated("echo well")),
      "a patch": script(
        patch(`*** Add File: ${route}.txt`, "+one", "+two"),
        patch(`*** Update File: ${route}.txt`, "@@", " one", "-two", "+three"),
        patch("*** Update File: notes.txt", "@@", "-a line of notes", "+another line of notes"),
      ),
      "a patch outside": script(patch(`*** Add File: ${join(home, "outside", `${route}.txt`)}`, "+out")),
      "an MCP call": mcp("look_up", { about: "owls" }),
      "a plan": script({ tool: "update_plan", args: { plan: [{ step: "Look", status: "in_progress" }] } }),
      "a search of memory": memory("search", { query: "owls", limit: 2 }),
      "a mark": memory("mark", { label: "a surprise", line: "The owl was loud." }),
      "a proposal": memory("propose", { kind: "lesson", text: "Some owls are loud.", topic: "owls" }),
    })) {
      await play(turn, text);
      told(`${route}: ${what}`);
    }

    /** What a run asks next, or nothing once it has ended: one route asks for less than the other. */
    const next = async (runId, seen) => {
      for (;;) {
        const { result } = await daemon.call("inputs.list", { runId }, { quiet: true });
        const input = result.inputs.find(({ id }) => !seen.has(id));
        if (input) seen.add(input.id);
        const { run } = (await daemon.call("runs.get", { runId }, { quiet: true })).result;
        if (input || /^(succeeded|failed|cancelled)$/.test(run.status)) return input;
        await wait(100);
      }
    };
    /** A run whose asks a person answers one after the other: with yes, with no, or with what a form then holds. */
    const asks = async (what, text, ...answers) => {
      const runId = await begin(turn, text);
      const seen = new Set();
      for (const one of answers) {
        const input = await next(runId, seen);
        if (!input) break;
        const { options } = input;
        const no = options.find(({ destructive }) => destructive) ?? options.at(-1);
        if (one === "yes") await answer(input, { optionId: options[0].id });
        else if (one === "no") await answer(input, { optionId: no.id, note: "Not here." });
        else await answer(input, { optionId: JSON.stringify(one) });
      }
      await story(runId);
      told(`${route}: ${what}`);
    };
    await asks("a refused command", script(escalated("touch refused.txt")), "no");
    await asks("a question", script(QUESTION), {
      action: "accept",
      content: { question_0: "SQLite", question_0_note: "a small one" },
    });
    await asks("a declined question", script(QUESTION), { action: "decline" });
    await asks("a form", mcp("form", {}), "yes", { action: "accept", content: { colour: "red" } });
    await asks("a declined form", mcp("form", {}), "yes", { action: "decline" });

    const deliver = script(
      { tool: "update_plan", namespace: "orrery", args: { entries: [{ content: "Write it", status: "completed" }] } },
      shell(`mkdir -p $(dirname ${DELIVERABLE}); echo '{"ok":true}' > ${DELIVERABLE}`),
      { tool: "report_deliverable", namespace: "orrery", args: { deliverable: "verdict", note: "the verdict" } },
    );
    await play(`${route}-deliver`, deliver);
    told(`${route}: a deliverable`);
    await play(`${route}-deliver`, "Nothing.");
    told(`${route}: a missing deliverable`);
    for (const finalText of ['{"ok":true}', '{"ok":"perhaps"}', "It is."]) {
      Object.assign(model.model, { finalText });
      await play(`${route}-typed`, "Is it?");
      told(`${route}: a typed result`);
    }
    // Codex writes the prompt of a review itself, and the reviewer tries to write.
    Object.assign(model.model, {
      finalText: JSON.stringify(FINDINGS(home)),
      unscripted: [shell("touch inside.txt"), escalated("touch outside.txt")],
    });
    for (const name of route === "app"
      ? ["review", ...Object.keys(REVIEWS).map((one) => `review-${one}`)]
      : ["review"]) {
      await play(`${route}-${name}`);
      told(`${route}: a ${name}`);
    }
    delete model.model.finalText;
    await play(`${route}-command`);
    delete model.model.unscripted;
    await play(`${route}-shared`);
    told(`${route}: a shared session`);
    model.model.usageLimit = { usedPercent: 100, windowMinutes: 300, resetsAt: 4_102_444_800 };
    await play(turn, "Say hello.");
    told(`${route}: a usage limit`);
    delete model.model.usageLimit;

    // A person at a session whose model takes its time: with its first answer, or with the one after a command.
    const slow = async (steps = []) => {
      const held = model.holds(steps.length);
      const runId = await begin(turn, script(...steps));
      return { runId, give: await held };
    };
    const at = async (runId) => {
      const { result } = await daemon.call("runs.get", { runId }, { quiet: true });
      return { runId, stepRunId: result.steps.find(({ nodeId }) => nodeId === "work").id };
    };
    const steered = await slow([shell("true")]);
    const live = await at(steered.runId);
    const { session } = await daemon.must("runs.liveSession", live);
    if (session)
      for (const control of [
        { kind: "steer", text: "Mind the step." },
        { kind: "effort", effort: "high" },
        { kind: "model", model: "gpt-5.5" },
        { kind: "model", model: "no-such-model" },
        { kind: "permission-mode", mode: "plan" },
        { kind: "mcp-reconnect", server: "notes" },
        { kind: "steer", text: "Mind the gap." },
      ])
        await daemon.call("runs.controlSession", { ...live, sessionId: session.sessionId, control });
    steered.give();
    await story(steered.runId);
    told(`${route}: a steered turn`);
    const cancelled = await slow();
    await daemon.call("runs.cancel", { runId: cancelled.runId, reason: "Enough." });
    await story(cancelled.runId);
    cancelled.give();
    told(`${route}: a cancelled turn`);
    const running = await begin(turn, script(shell("sleep 30; echo ended > ended.txt")));
    await working(running);
    await daemon.call("runs.cancel", { runId: running, reason: "Enough." });
    await story(running);
    told(`${route}: a cancelled command`);
    await play(turn, script(escalated("kill -9 $PPID")));
    told(`${route}: a Codex that is killed`);

    // Killed in a turn, and stopped while a person has the run.
    const killed = await slow();
    await daemon.stop("SIGKILL");
    killed.give();
    daemon = await serve();
    await daemon.call("runs.recovery", { runId: killed.runId });
    await daemon.call("runs.cancel", { runId: killed.runId, reason: "Enough." });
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

  // What Codex's own sandbox runs without a model.
  for (const name of ["asked", "denied", "failing", "outside"]) await play(`app-command-${name}`);
  for (const [name, optionId] of Object.entries({ asked: "decline" })) {
    const runId = await begin(`app-command-${name}`);
    await answer(await asked(runId), { optionId, note: "Not now." });
    await story(runId);
  }
  const slowly = await begin("app-command-slow");
  await working(slowly);
  await daemon.call("runs.cancel", { runId: slowly, reason: "Enough." });
  await story(slowly);
  told("commands");
  await play("app-delegating", delegate(escalated("echo yes"), escalated("echo no"), escalated("echo well")));
  told("a subagent");

  for (const [what, ...steps] of [
    ["an allowed command", shell("echo yes")],
    ["a denied command", shell("echo no")],
    ["a command it would ask about", shell("echo well")],
    ["a patch", patch("*** Add File: hooked.txt", "+one")],
    ["an MCP call", { tool: "look_up", namespace: "mcp__notes", args: { about: "owls" } }],
  ]) {
    await play("acp-hooked", script(...steps));
    told(`hooked: ${what}`);
  }
  for (const agentId of REFUSED) {
    await daemon.call("agents.ping", { agentId });
    await play(agentId, "Say hello.");
  }
  told("agents that are refused");
  await daemon.call("agents.list", {});
  await daemon.call("memory.list", {});
  await daemon.call("runs.list", { limit: 100 });
  await daemon.stop();
  letGo({ home, record, transcript });
}
