/** Agents that end their turn while their daemon stops (#2597). */
import assert from "node:assert/strict";
import { tellAgents, toldAgent } from "../told.mjs";
import { family } from "./runs-loops.mjs";
import { graph, hello, launch, line, stage } from "./runs-nodes.mjs";

export const about = "agents that end their turn once their daemon was told to stop, and what the next daemon finds";

/** Each has an agent and a workflow of its name. */
const DEAF = ["turn", "round", "below", "branch"];
const NAMES = [...DEAF, "obeys"];
const write = (name) => ({
  type: "agent",
  agent: name,
  prompt: `Write ${name}.`,
  produces: [{ kind: "note", name, path: `.orrery/late/${name}.md` }],
});
const end = { type: "end" };
const after = { type: "set", vars: { after: true } };
const WORKFLOWS = [
  line("turn", { write: write("turn"), after, end }),
  line("round", {
    rounds: {
      type: "loop",
      mode: "while",
      condition: "iteration < 2",
      body: { graph: graph({ write: write("round"), end }) },
    },
    end,
  }),
  line("inner", { write: write("below"), end }),
  line("below", { whole: { type: "subworkflow", workflow: "inner" }, after, end }),
  // The branch that waits for a person has begun, and waits, before the other begins.
  line("branch", {
    both: {
      type: "parallel",
      concurrency: 1,
      branches: {
        ask: { graph: graph({ ask: { type: "gate", question: "Go on?" }, end }) },
        work: { graph: graph({ write: write("branch"), end }) },
      },
    },
    end,
  }),
  line("obeys", { write: write("obeys"), after, end }),
];

export const prepare = (workspace) =>
  stage(workspace, {
    workflows: WORKFLOWS,
    edit(config) {
      for (const name of NAMES) config.agents.push(toldAgent(name, workspace, { deaf: DEAF.includes(name) }));
    },
  });

/**
 * What the next daemon must find, with or without a late word: the run and all below it halted, each work step still
 * open, and nothing begun behind it. That both daemons agree would not show that they are right.
 */
async function halted({ call }, runId) {
  const { run, steps, artifacts } = (await call("runs.get", { runId }, { quiet: true })).result;
  const found = JSON.stringify({ run: run.status, steps: steps.map(({ nodeId, status }) => [nodeId, status]) });
  assert(["stale", "waiting"].includes(run.status), `the run is not halted: ${found}`);
  assert.equal(steps.length, 2, `a step was begun behind the one at work: ${found}`);
  assert.deepEqual([steps[0].nodeId, steps[0].status], ["start", "succeeded"], found);
  assert(["running", "waiting"].includes(steps[1].status), `the step at work has an end: ${found}`);
  assert.equal(artifacts.length, 0, `it wrote something: ${found}`);
  for (const { id } of (await call("runs.list", { parentRunId: runId }, { quiet: true })).result.runs)
    await halted({ call }, id);
}

export async function session({ start, workspace }) {
  const agents = await tellAgents(workspace);
  /** Wait until `name` has started and has its prompt. Returns the file that this asks for. */
  const atWork = async (name) => {
    await agents.here([name]);
    agents.begin(name);
    const { prompt } = await agents.prompt(name);
    return new RegExp(`(?:/|[A-Z]:\\\\)\\S+[/\\\\]${name}\\.md`).exec(prompt.join("\n"))[0];
  };
  const finish = async (name, path, text) => {
    await agents.tell(name, { does: "say", text });
    await agents.tell(name, { does: "write", path, text });
    await agents.tell(name, { does: "end" });
  };
  try {
    const runs = [];
    for (const name of NAMES) {
      const daemon = await start();
      await hello(daemon);
      runs.push((await launch(daemon, "runs.admit", { workflowId: name, vars: {} })).result.runId);
      const path = await atWork(name);
      const stopped = daemon.stop();
      // Two seconds are left to an agent that does not end when it is told to. Windows leaves none: there it is ended.
      await new Promise((resolve) => setTimeout(resolve, 300));
      if (DEAF.includes(name) && process.platform !== "win32") await finish(name, path, "Too late.");
      await stopped;
      await agents.gone(name);
    }

    const daemon = await start();
    const { call } = daemon;
    await hello(daemon);
    await call("runs.list", { limit: 20 });
    for (const [at, name] of NAMES.entries()) {
      const runId = runs[at];
      await halted(daemon, runId);
      await family(daemon, runId);
      const { result } = await call("runs.recovery", { runId });
      const { runsAgain = [] } = result?.assessment.options.find(({ kind }) => kind === "resume") ?? {};
      for (const { runId: of, stepRunId, effect } of runsAgain)
        if (effect === "uncertain") await call("runs.reviewEffect", { runId: of, stepRunId, decision: "run-again" });
      const resumed = call("runs.resume", { runId }, { quiet: true });
      for (let turns = name === "round" ? 2 : 1; turns > 0; turns--) await finish(name, await atWork(name), "In time.");
      daemon.record("the answer to runs.resume", await resumed);
      await family(daemon, runId);
    }
    await daemon.stop();
  } finally {
    agents.close();
  }
}
