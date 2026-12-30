/**
 * An experiment that one daemon begins, another goes on with, and so by turns: each ends in the middle of a trial, two of
 * them killed. Meanwhile the workflow and the suite have changed, which is nothing to the trials that are left.
 */
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { publish } from "./runs-nodes.mjs";
import { credentialsOf } from "./wire-auth.mjs";
import { at, evalsOf, held, judge, noted, withSuites } from "./wire-evals.mjs";

export const about = "an experiment that the TypeScript daemon begins, the other goes on with, and again";
export const env = everyFeature;

const long = {
  ...{ id: "long", target: { workflow: "evals-note" }, workspace: "shared", repeats: 4 },
  cases: [at("waits"), at("poor")],
  graders: [
    { id: "ended", type: "outcome" },
    { id: "judged", ...judge },
  ],
};

export const prepare = (workspace) => withSuites(workspace, { long });
export const session = (tools) => play(tools, ["node", undefined, "node", undefined]);

/** `by` says whose each daemon is: "node" is always the TypeScript one, `undefined` the one under comparison. */
export async function play({ workspace, start }, by) {
  const next = (turn) => start({ by: by[turn] });
  let daemon = await next(0);
  const { token } = await credentialsOf(daemon, env).issue("ada", { preset: "owner" });
  let ada = evalsOf(daemon, token);
  const { id } = await ada.begin("long");
  await held(daemon, () => daemon.stop("SIGKILL"));

  // From now on there is another version, which nobody asked for.
  publish(workspace, { ...noted("evals-note"), version: "2", description: "Another one." });
  writeFileSync(join(workspace, "evals", "long.yaml"), JSON.stringify({ ...long, repeats: 1, graders: [] }));

  for (const [turn, signal] of [
    [1, "SIGTERM"],
    [2, "SIGKILL"],
  ]) {
    daemon = await next(turn);
    ada = evalsOf(daemon, token);
    await held(daemon, async () => {
      await ada.story(id);
      await daemon.stop(signal);
    });
  }
  daemon = await next(3);
  ada = evalsOf(daemon, token);
  await ada.over(id);
  const trials = await ada.story(id);
  const { trialId, round } = trials.find(({ status }) => status === "finished");
  await ada.call("regrade", { experimentId: id, trials: [{ trialId, round }] });
  await ada.until(id, ({ experiment }) => !experiment.regrading);
  await ada.story(id);
  await ada.call("suites.list");
  await ada.call("plan", { suiteId: "long" });
  for (const { runId } of trials.filter((trial) => trial.runId)) await daemon.call("runs.get", { runId });
  await daemon.stop();
}
