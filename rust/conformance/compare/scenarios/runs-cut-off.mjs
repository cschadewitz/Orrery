/**
 * Runs whose starter's login ends while the agent has a question open, or is about to ask, by every way that an agent
 * asks (#2597). The run stops where it stands. Whoever may go on with it does, and the agent asks again.
 */
import { existsSync, mkdirSync, readFileSync, unlinkSync, writeFileSync } from "node:fs";
import { delimiter, join } from "node:path";
import { fileURLToPath } from "node:url";
import { writeProgram } from "../stand-in-program.mjs";
import { NOTES } from "./judge-claude.mjs";
import { command, player, prepare as asking, settled, stopped } from "./permissions.mjs";

export const about =
  "a login that ends while its run's agent has a question open or is about to ask, by every way to ask";

const ASKING = fileURLToPath(new URL("../asking-claude.mjs", import.meta.url));
const POSIX = process.platform !== "win32";
const wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

const TWO = ["make one", "make two"].map((command) => ({ use: "Bash", input: { command, description: "Do it" } }));
/** What each agent asks for. The second question of `twice` comes once the first has its answer. */
const ASKS = {
  acp: {
    permission: [{ ask: command("make one") }],
    form: [
      {
        call: "elicitation/create",
        params: {
          ...{ sessionId: "s1", mode: "form", message: "Which?" },
          requestedSchema: { type: "object", properties: { word: { type: "string" } } },
        },
      },
    ],
    together: [{ together: [{ ask: command("make one") }, { ask: command("make two") }] }],
    twice: [{ ask: command("make one") }, { ask: command("make two") }],
  },
  claude: {
    permission: [{ use: "Bash", input: { command: "make one", description: "Do it" } }],
    question: [
      {
        ...{ use: "AskUserQuestion", asks: true },
        input: {
          questions: [
            {
              ...{ question: "Which one?", header: "Which", multiSelect: false },
              options: ["This", "That"].map((label) => ({ label, description: `${label} one` })),
            },
          ],
        },
      },
    ],
    // An MCP server that Orrery runs asks for permission, and then has a form filled in.
    form: [{ use: "mcp__notes__form", input: { message: "A word, please" } }],
    host: POSIX && [{ host: "example.com" }],
    twice: TWO,
    together: [{ together: TWO }],
  },
};
export const plays = Object.entries(ASKS).flatMap(([by, asks]) =>
  Object.entries(asks).flatMap(([name, actions]) => (actions ? [{ by, name: `${by}-${name}`, actions }] : [])),
);
/** What the agent has said before is written when it asks, or that would be left to chance once its login is gone. */
export const later = (action) => ({
  ...action,
  ...(action.use && { later: 300 }),
  ...(action.together && { together: action.together.map(later) }),
});

export function prepare(workspace, home) {
  const pause = { wait: join(home, "../claudes/waits") };
  const lists = plays.flatMap(({ name, actions }) => [
    [name, actions.map(later)],
    [`${name}-late`, [pause, ...actions.map(later)]],
  ]);
  prepareAgents(workspace, home, Object.fromEntries(lists));
}

/** Have both agents play these `lists`. */
export function prepareAgents(workspace, home, lists) {
  const dir = join(home, "../claudes");
  mkdirSync(join(dir, "bin"), { recursive: true });
  if (POSIX)
    for (const tool of ["bwrap", "socat"]) writeFileSync(join(dir, "bin", tool), "#!/bin/sh\n", { mode: 0o755 });
  const program = join(home, "claude");
  writeProgram(program, ASKING, { plays: join(workspace, "plays.json"), dir });
  const agents = {
    acp: { permissions: { default: "ask" } },
    claude: {
      ...{ driver: "claude-agent-sdk", command: program, args: [], permissions: { default: "ask" } },
      claudeCode: { settingSources: [], ...(POSIX && { sandbox: "on" }) },
      mcpServers: [{ name: "notes", command: process.execPath, args: ["-e", NOTES] }],
    },
  };
  asking(workspace, home, () => lists, agents);
}

/** Start a daemon whose agents have what they need, and what one does with their questions. */
export async function startAsking({ start, home, record }) {
  const PATH = [join(home, "../claudes/bin"), process.env.PATH].join(delimiter);
  const daemon = await start({ env: { ORRERY_EXPERIMENTAL: "claude-agent-sdk", PATH } });
  const { call, must, workspace } = daemon;
  const seen = new Set();
  /**
   * Whether the run's log says of each question that the step waits for it. The daemon writes that after the question,
   * and what it answers to who ends the run then says for which question the run waited last.
   */
  const waits = (runId) => {
    const log = readFileSync(join(workspace, ".orrery/runs", `${runId}.jsonl`), "utf8")
      .split("\n")
      .slice(0, -1);
    const events = log.map((line) => JSON.parse(line));
    const all = (type, on) => events.filter((event) => event.type === type && event.payload.on === on).length;
    return all("step.waiting", "human-input") >= all("human.requested");
  };
  /** What the run asks that nobody has seen yet, once that is at least `count` questions. */
  const questions = async (runId, count = 0) => {
    for (let tries = 0; tries < 1_000; tries++) {
      const { inputs } = await must("inputs.list", { runId }, { quiet: true });
      const all = inputs.filter(({ id }) => !seen.has(id)).sort((a, b) => (a.question < b.question ? -1 : 1));
      if (all.length < count || (count > 1 && !waits(runId))) {
        await wait(20);
        continue;
      }
      for (const input of all) {
        seen.add(input.id);
        record("a question", input);
      }
      return all;
    }
    throw new Error(`${runId} does not ask ${count} questions`);
  };
  const answer = (input, ask = call) => {
    const fields = input.context?.elicitation?.fields ?? input.elicitation?.fields;
    const filled = (field) => [field.key, field.options ? field.options[0].value : field.kind === "boolean" || "gulls"];
    const content = fields && Object.fromEntries(fields.filter(({ format }) => !format).map(filled));
    const optionId = fields ? JSON.stringify({ action: "accept", content }) : input.options[0].id;
    return ask("inputs.answer", { requestId: input.id, runId: input.runId, live: input.live?.target, optionId });
  };
  return { daemon, questions, answer };
}

export async function session({ start, cli, home, record }) {
  const waits = join(home, "../claudes/waits");
  const { daemon, questions, answer } = await startAsking({ start, home, record });
  const { call, must, until } = daemon;
  const { begin, finish } = player(daemon, "cut-off");
  const quiet = { quiet: true };

  /** Another credential of the one who starts all these runs. */
  const issue = async () =>
    JSON.parse(await cli(["auth", "issue", "starter", "--preset", "client", "--runs-scope", "owned", "--json"]));
  const kept = await issue();
  const as = { as: kept.token };
  /**
   * Say yes until the run is over, first to `together` questions that are asked at once. What Claude does after one of
   * them is told before the next one is answered, or the two would come in either order.
   */
  const agreeing = async (runId, by, together = 0) => {
    for (const end = Date.now() + 60_000; Date.now() < end; together = 0, await wait(20)) {
      for (const [n, input] of (await questions(runId, together)).entries()) {
        const { lastSeq } = await must("runs.events", { runId }, quiet);
        await answer(input, must);
        const told = async () =>
          (await must("runs.events", { runId }, quiet)).events.some(
            ({ type, seq }) => type === "agent.update" && seq > lastSeq,
          );
        while (by === "claude" && n + 1 < together && Date.now() < end && !(await told())) await wait(20);
      }
      if (settled(await must("runs.get", { runId }, quiet))) return;
    }
  };

  for (const { by, name, actions } of plays)
    for (const late of [false, true]) {
      const play = late ? `${name}-late` : name;
      record("a login ends", { play });
      const lost = await issue();
      const runId = await begin(by, play, lost.token);
      const revoke = () => cli(["auth", "revoke", lost.credential.id]);
      let open = [];
      if (late) {
        while (!existsSync(waits)) await wait(20);
        await revoke();
        unlinkSync(waits);
      } else {
        if (name === "claude-form") for (const input of await questions(runId, 1)) await answer(input, must);
        open = await questions(runId, actions[0].together?.length ?? 1);
        await revoke();
      }
      await finish(runId, play, stopped);
      // Too late, for each of them.
      for (const input of open) await answer(input);

      const { result } = await call("runs.recovery", { runId }, as);
      const { runsAgain = [] } = result?.assessment.options.find(({ kind }) => kind === "resume") ?? {};
      for (const { stepRunId, effect } of runsAgain)
        if (effect === "uncertain") await call("runs.reviewEffect", { runId, stepRunId, decision: "run-again" }, as);
      const resumed = call("runs.resume", { runId }, { ...as, ...quiet });
      if (late) {
        while (!existsSync(waits)) await wait(20);
        unlinkSync(waits);
      }
      await agreeing(runId, by, actions[0].together?.length);
      record("the answer to runs.resume", await resumed);
      await until("runs.get", { runId }, settled);
      await finish(runId, play);
    }
  await daemon.stop();
}
