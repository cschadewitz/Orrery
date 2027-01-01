/**
 * The real Claude Code in whole programs, on the Agent SDK route and through the Claude ACP adapter: turns, tools,
 * permissions, questions, MCP, project memory, sessions that steps share, live controls, cancels and a restart.
 *
 * `ORRERY_CLAUDE_SDK_CLAUDE` and `ORRERY_CLAUDE_ADAPTER` name them, as they do for the TypeScript suites. The model is
 * the stand-in of those suites, so no account is needed, and everything it is sent is compared: the prompts, the tools
 * that Claude has and what each of its calls came back with.
 */
import { appendFileSync, mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { configure, runs, step, wait, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { ROUTES, agentsOf, bash, call, letGo, startModel } from "../real-claude.mjs";
import { rest } from "./runs-nodes.mjs";

export { needs } from "../real-claude.mjs";
export const about = "the real Claude Code on both routes, from its turns to a restart";
export const inFiles = "its stand-in model reads a run's log with grep";
export const env = everyFeature;

let model;

const say = (agent, more) => step(agent, { prompt: "{{ vars.say }}", ...more });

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
  model = await startModel();
  mkdirSync(join(home, "outside"));
  writeFileSync(join(home, "outside", "secret.txt"), "not for Claude\n");
  writeFileSync(join(workspace, "notes.txt"), "a line of notes\n");
  configure(workspace, agentsOf(model, home), ROUTES.flatMap(workflowsOf));
  // No agent has these tools unless the workspace's owner says so.
  appendFileSync(join(workspace, "orrery.config.yaml"), "\nmemory:\n  search: true\n  marks: true\n");
}

/** The server that Orrery's memory tools are on: its own in the daemon, or one relayed to the adapter. */
const MEMORY = { sdk: "orrery", acp: "orrery-memory" };

export async function session({ start: serve, workspace, home, record, transcript }) {
  let daemon = await serve();
  const { begin, story, asked, answer, play } = runs({
    daemon: () => daemon,
    record,
    admission: (id, text) => ({ workflowId: id, ...(text !== undefined && { vars: { say: text } }) }),
  });
  /** What the model was sent since the last time. */
  const told = (what) => record(`the model at ${what}`, model.sent());

  const visibility = "shareable";
  await daemon.must("memory.add", {
    kind: "lesson",
    text: "Owls are quiet.",
    why: "They were heard once.",
    visibility,
  });
  for (const route of ROUTES) {
    const turn = `${route}-turn`;
    const memory = (tool, input) => call(`mcp__${MEMORY[route]}__memory_${tool}`, input);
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
      "a search of memory": memory("search", { query: "owls", limit: 2 }),
      "a mark": memory("mark", { label: "a surprise", line: "The owl was loud." }),
      "a proposal": memory("propose", { kind: "lesson", text: "Some owls are loud.", topic: "owls" }),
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
      for (let left = 300; model.requests.length === 0 && left > 0; left--) await wait(100);
      return runId;
    };
    await model.titlesNone(async () => {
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
    });
    told(`${route}: a cancelled turn`);

    // Killed in a turn, and stopped while a person has the run.
    const killed = await slow();
    await daemon.stop("SIGKILL");
    daemon = await serve();
    await daemon.call("runs.recovery", { runId: killed });
    await daemon.call("runs.cancel", { runId: killed, reason: "Enough." });
    const between = await begin(`${route}-between`);
    const gate = await asked(between);
    await rest(daemon, between);
    await daemon.stop();
    daemon = await serve();
    await daemon.until("inputs.list", { runId: between }, ({ inputs }) => inputs.length > 0);
    await answer(gate, { optionId: "on" });
    await daemon.call("runs.resume", { runId: between });
    await story(between);
    told(`${route}: a session after a restart`);
  }
  await daemon.call("agents.list", {});
  await daemon.call("memory.list", {});
  await daemon.call("runs.list", { limit: 100 });
  await daemon.stop();
  letGo({ home, record, transcript });
}
