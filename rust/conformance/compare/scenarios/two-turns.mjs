/** One store served by one daemon after another: what each leaves undone the next one finds and goes on with. */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { atWork, clearDeadWriters, lockHolder, patient, steady } from "../../mixed/hands.mjs";
import { hangs, prepare as hanging } from "./two-takeover.mjs";

export const about = "runs, their secrets and their keys from daemon to daemon, each ended another way";
export const prepare = hanging;

const greet = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };

export async function session({ workspace, transcript, record, start, cli }) {
  steady(transcript);
  const ended = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);
  const secret = "kept-between-daemons-7431";
  const admission = (slug, more = {}) => ({
    workflowId: "compare",
    vars: { topic: { slug, title: `the ${slug} one` }, word: secret },
    sensitiveVars: ["word"],
    idempotencyKey: slug,
    ...more,
  });
  const gate = async ({ until }, runId) =>
    (await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0)).result.inputs[0].id;
  /** Everything there is to know of a run. */
  const show = async ({ call }, runId) => {
    for (const method of ["runs.get", "runs.events", "runs.recovery", "artifacts.list", "inputs.list"])
      await call(method, { runId });
  };

  /** Until the agent has the prompt of the run `slug`: a daemon that is told to stop before that sends none (#2597). */
  const working = async ({ until }, runId, slug) => {
    await until("runs.events", { runId }, atWork);
    while (!readFileSync(join(workspace, ".orrery-demo/prompts.jsonl"), "utf8").includes(`the ${slug} one`))
      await new Promise((resolve) => setTimeout(resolve, 20));
  };

  // The first leaves a run at its gate, and one whose agent works.
  const first = patient(await start());
  await first.call("hello", greet);
  const { runId: asked } = await first.must("runs.admit", admission("asked"));
  const askedGate = await gate(first, asked);
  hangs(workspace, true);
  const { runId: broken } = await first.must("runs.admit", admission("broken"));
  await working(first, broken, "broken");
  await first.stop();
  await cli(["leases"]);

  // The next one answers the one and takes up the other, and leaves an agent at work as well.
  hangs(workspace, false);
  const second = patient(await start());
  await second.call("hello", greet);
  await show(second, asked);
  await show(second, broken);
  await second.call("runs.admit", admission("asked"));
  await second.call("runs.admit", admission("asked", { vars: { word: "another" } }));
  await second.call("inputs.answer", { requestId: askedGate, optionId: "approve", note: "By the next one." });
  // The token it was started with ended when this daemon made a new one, so its answer alone is not enough.
  await second.call("runs.resume", { runId: asked });
  await second.until("runs.get", { runId: asked }, ended);
  await second.call("runs.resume", { runId: broken });
  const { steps } = await second.must("runs.get", { runId: broken });
  const review = { runId: broken, stepRunId: steps.at(-1).id, decision: "run-again", note: "It wrote nothing." };
  await second.call("runs.reviewEffect", review);
  await second.call("runs.resume", { runId: broken });
  const brokenGate = await gate(second, broken);
  hangs(workspace, true);
  const { runId: endless } = await second.must("runs.admit", admission("endless"));
  await working(second, endless, "endless");
  await second.stop("SIGINT");

  // The third is killed, with a run at its gate.
  hangs(workspace, false);
  const third = patient(await start());
  for (const runId of [asked, broken, endless]) await show(third, runId);
  await third.call("runs.cancel", { runId: endless, reason: "Enough of it." });
  await third.until("runs.get", { runId: endless }, ended);
  await third.call("inputs.answer", { requestId: brokenGate, optionId: "approve" });
  await third.call("runs.resume", { runId: broken });
  await third.until("runs.get", { runId: broken }, ended);
  const { runId: left } = await third.must("runs.admit", admission("left"));
  const leftGate = await gate(third, left);
  await third.stop("SIGKILL");

  const fourth = patient(await start());
  await show(fourth, left);
  await fourth.call("runs.admit", admission("left"));
  await fourth.call("inputs.answer", { requestId: leftGate, optionId: "reject" });
  await fourth.call("runs.resume", { runId: left });
  await fourth.until("runs.get", { runId: left }, ended);
  for (const runId of [asked, broken, endless, left]) await show(fourth, runId);
  await fourth.call("runs.list", { limit: 5 });
  await fourth.stop();
  record(
    "a lease's lock",
    lockHolder(join(workspace, ".orrery", "leases", `run%3A${left}.json.mutation.lock`)) ?? "none",
  );
  record("writers that died", clearDeadWriters(workspace));
}
