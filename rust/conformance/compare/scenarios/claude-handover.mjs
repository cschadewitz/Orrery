/**
 * Runs with sessions of the real Claude Code that go from one daemon to the other, both ways round: a session that a
 * later step forks, a step that was cut off while Claude asked for something, and files that Claude changed.
 */
import { mkdirSync, readdirSync, rmSync } from "node:fs";
import { join } from "node:path";
import { setTimeout as wait } from "node:timers/promises";
import { checkout, configure, runs, step, workflowOf } from "../agents.mjs";
import { everyFeature } from "../features.mjs";
import { ROUTES, agentsOf, bash, call, letGo, startModel } from "../real-claude.mjs";

export { needs } from "../real-claude.mjs";
export const about = "sessions of the real Claude Code that one daemon starts and the other goes on with";
export const env = everyFeature;

let model;

/** What a daemon needs to note what it has just seen. */
const NOTED_MS = 500;

const gate = { type: "decision", source: { kind: "human", question: "Go on?" }, options: ["on"] };

const workflowsOf = (route) => [
  workflowOf(`${route}-cut-off`, { work: step(route, { prompt: bash("touch {{ run.id }}.txt") }) }),
  workflowOf(`${route}-between`, {
    one: step(`${route}-pooled`, { prompt: "Before." }),
    gate,
    two: step(`${route}-pooled`, { prompt: "After." }),
  }),
];

export async function prepare(workspace, home) {
  model = await startModel();
  const agents = agentsOf(model, home);
  const sdk = agents.find(({ id }) => id === "sdk");
  const edits = { ...sdk, id: "edits", claudeCode: { fileCheckpoints: "on" }, permissions: { default: "allow" } };
  const file = (name) => call("Write", { file_path: join(workspace, "made", `${name}.txt`), content: "made\n" });
  configure(
    workspace,
    [...agents, edits],
    [
      ...ROUTES.flatMap(workflowsOf),
      workflowOf("sdk-forked", {
        one: step("sdk-pooled", { prompt: "Before." }),
        gate,
        two: step("sdk-pooled", { prompt: "After.", fork: { from: "one" } }),
      }),
      workflowOf("sdk-edits", { work: step("edits", { prompt: file("{{ run.id }}") }) }),
    ],
  );
  checkout(workspace, home);
}

export async function session({ start, workspace, home, record, transcript }) {
  let daemon;
  const { begin, story, asked, answer } = runs({
    daemon: () => daemon,
    record,
    admission: (id) => ({ workflowId: id }),
  });
  const told = (what) => record(`the model at ${what}`, model.sent());
  const stepOf = async (runId) => {
    const { result } = await daemon.call("runs.get", { runId }, { quiet: true });
    return result.steps.find(({ nodeId }) => nodeId === "work").id;
  };
  /** Nobody knows what the step did before it was cut off, so a person has to say. */
  const runAgain = async (runId, meanwhile) => {
    await daemon.call("runs.resume", { runId });
    const decision = { decision: "run-again", note: "It did nothing." };
    await daemon.call("runs.reviewEffect", { runId, stepRunId: await stepOf(runId), ...decision });
    // Answered once the run is over.
    const resumed = daemon.call("runs.resume", { runId }, { quiet: true });
    await meanwhile?.();
    record("a run that was cut off, resumed", await resumed);
    await story(runId);
  };
  mkdirSync(join(workspace, "made"));

  for (const [first, second] of [
    ["node", undefined],
    [undefined, "node"],
  ]) {
    daemon = await start({ by: first });
    // Claude has written its file, and its turn is not over.
    const held = model.holdsSecond();
    const edits = await begin("sdk-edits");
    const goOn = await held;
    await wait(NOTED_MS);
    const gates = [];
    for (const id of ["sdk-between", "acp-between", "sdk-forked"]) gates.push(await asked(await begin(id)));
    const cut = [];
    for (const route of ROUTES) cut.push(await asked(await begin(`${route}-cut-off`)));
    told("the first daemon");
    await daemon.stop("SIGKILL");
    // A Claude Code that waits for its model outlives its daemon until it has the answer.
    goOn();
    await wait(NOTED_MS);

    daemon = await start({ by: second });
    await daemon.call("inputs.list", {});
    const restore = { runId: edits, stepRunId: await stepOf(edits) };
    await daemon.call("runs.restoreFiles", restore);
    await daemon.call("runs.restoreFiles", { ...restore, exclusive: true });
    await daemon.call("runs.restoreFiles", { ...restore, exclusive: true });
    await daemon.call("runs.recovery", { runId: edits });
    record("what Claude made", readdirSync(join(workspace, "made")));
    await runAgain(edits);
    told("the restore");
    for (const input of gates) {
      await answer(input, { optionId: "on" });
      await daemon.call("runs.resume", { runId: input.runId });
      await story(input.runId);
      told("a run that waited");
    }
    for (const input of cut) {
      const { runId } = input;
      await answer(input, { optionId: input.options[0].id });
      await runAgain(runId, async () => {
        const again = await asked(runId, input);
        await answer(again, { optionId: again.options[0].id });
      });
      told("a run that was cut off");
    }
    await daemon.call("agents.list", {});
    await daemon.stop();
  }
  letGo({ home, record, transcript });
  // Git notes the second in which it made each branch.
  rmSync(join(workspace, ".git"), { recursive: true });
}
