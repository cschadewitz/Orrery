/** Runs that outlive their daemon: one waits at a gate, one at an agent's question, and one agent is at work. */
import { readdirSync, readFileSync, rmSync } from "node:fs";
import { join } from "node:path";
import { hello, hire, launch, line, play, rest, seen, stage, story } from "./runs-nodes.mjs";

export const about = "unfinished runs of a daemon that was told to stop, and what the next one does with them";

const step = (agent, ...kinds) => ({
  type: "agent",
  agent,
  prompt: `Write ${kinds.join(" and ")}.`,
  produces: kinds.map((kind) => ({ kind, path: `.orrery/stopped/${kind}.md` })),
});
const asks = { askPermission: true, permissionPath: "/elsewhere/asked.md", body: "Occurrence {n}." };
const hang = { hang: true };
const WORKFLOWS = [
  line("gated", { ask: { type: "gate", question: "Go on?" }, done: { type: "end" } }),
  line("asking", {
    early: { type: "set", vars: { early: true } },
    write: step("asker", "asked", "held"),
    done: { type: "end" },
  }),
  line("working", { write: step("worker", "endless"), done: { type: "end" } }),
];

export function prepare(workspace) {
  stage(workspace, {
    workflows: WORKFLOWS,
    // Told that nobody will answer, the first agent hangs too, so that what a stop leaves of its run is one thing.
    playbook: { kinds: { asked: [asks], held: [hang], endless: [hang] } },
    edit(config) {
      for (const id of ["asker", "worker"]) hire(config, id, { cancelGraceMs: 500 });
    },
  });
}

/** Start the three runs, end their daemon by `signal`, and take them up with another one. */
export async function across({ start, workspace, record }, signal) {
  const first = await start();
  await hello(first);
  const admit = async (workflowId) => (await launch(first, "runs.admit", { workflowId, vars: {} })).result.runId;
  const gated = await admit("gated");
  await rest(first, gated);
  const asking = await admit("asking");
  const { result } = await first.until("inputs.list", { runId: asking }, ({ inputs }) => inputs.length > 0);
  const [asked] = result.inputs;
  const working = await admit("working");
  // Its turn has begun, and nothing more will be told of it.
  await seen(first, working, (events) => events.some(({ type }) => type === "agent.turn.started"));
  // That is noted before the agent is told, and it keeps a list of what it was told.
  const prompts = join(workspace, ".orrery-demo", "prompts.jsonl");
  for (let tries = 0; tries < 300 && !readFileSync(prompts, "utf8").includes("Write endless."); tries++)
    await new Promise((resolve) => setTimeout(resolve, 100));
  await first.stop(signal);
  play(workspace, { kinds: { asked: [asks], held: [{ body: "Held no more." }], endless: [hang] } });

  const daemon = await start();
  const { call } = daemon;
  await hello(daemon);
  await call("runs.list", { limit: 3 });
  await call("inputs.list", {});
  for (const runId of [gated, asking, working]) {
    await story(daemon, runId);
    await call("runs.recovery", { runId });
  }

  // The gate is as it was, and this daemon takes the answer. Going on with a run it did not start is another matter.
  const [gate] = (await call("inputs.list", { runId: gated })).result?.inputs ?? [];
  await call("inputs.answer", { requestId: gate?.id ?? "none", optionId: "approve" });
  await call("runs.resume", { runId: gated });
  await story(daemon, gated);

  // The agent that asked is gone, and so is its question. Whether it did something is for a person to say.
  await call("inputs.answer", { requestId: asked.id, optionId: "allow", live: asked.live.target });
  const { stepRunId } = asked;
  await call("runs.liveSession", { runId: asking, stepRunId });
  await call("runs.resume", { runId: asking });
  await launch(daemon, "runs.recover", { runId: asking, idempotencyKey: "asking" });
  await call("runs.restoreFiles", { runId: asking, stepRunId });
  await call("runs.reviewEffect", { runId: asking, stepRunId: "none", decision: "run-again" });
  await call("runs.reviewEffect", { runId: asking, stepRunId, decision: "run-again", note: "It did nothing." });
  await call("runs.reviewEffect", { runId: asking, stepRunId, decision: "run-again" });
  await call("runs.reviewEffect", { runId: asking, stepRunId, decision: "abandon" });
  await call("runs.recovery", { runId: asking });
  const resumed = call("runs.resume", { runId: asking }, { quiet: true });
  const { result: anew } = await daemon.until("inputs.list", { runId: asking }, ({ inputs: [input] }) => {
    return input && input.id !== asked.id;
  });
  const [again] = anew?.inputs ?? [];
  await call("inputs.answer", { requestId: again?.id ?? "none", optionId: "allow", live: again?.live?.target });
  daemon.record("the answer to runs.resume", await resumed);
  await story(daemon, asking);

  // The other one is given up.
  const { result: left } = await call("runs.recovery", { runId: working });
  const uncertain = left?.assessment.uncertain[0]?.stepRunId ?? "none";
  await call("runs.reviewEffect", { runId: working, stepRunId: uncertain, decision: "abandon", note: "Not worth it." });
  await call("runs.reviewEffect", { runId: working, stepRunId: uncertain, decision: "abandon" });
  await call("runs.resume", { runId: working });
  await call("runs.cancel", { runId: working });
  await story(daemon, working);
  await daemon.stop();

  // A killed daemon stays on the list of those that write to the store, in a file named by its process id.
  const writers = join(workspace, ".orrery", ".store-writers");
  const dead = readdirSync(writers);
  record("writers that died", dead.length);
  for (const name of dead) rmSync(join(writers, name));
}

export const session = (tools) => across(tools, "SIGTERM");
