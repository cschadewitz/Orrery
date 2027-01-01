/** Who drives a run: one daemon at a time, by its lease, whatever the other daemon and the command line ask. */
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { atWork, holdLock, lockHolder, steady, trapLock } from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "a run's lease between two daemons and the command line: respected, contended and broken";
export const inFiles = "it stops a daemon by a lock on a run's log";
export const prepare = gated;

export async function session({ workspace, transcript, record, start, cli }) {
  steady(transcript);
  const store = join(workspace, ".orrery");
  const first = await start();
  const second = await start();
  const owner = { as: second.token };
  const lease = (runId) => join(store, "leases", `run%3A${runId}.json`);
  const submit = async (slug) => {
    const vars = { topic: { slug, title: `the ${slug} one` } };
    const request = { title: `The ${slug} run`, body: "For both.", workflowId: "compare", vars };
    return (await first.must("requests.submit", request, owner)).runId;
  };
  /** The scripted agent does its work under this lock: while it is ours, its turn does not end. */
  const holdAgent = () => holdLock(join(workspace, ".orrery-demo", "state.json.lock"));
  const waiting = ({ inputs }) => inputs.length > 0;
  const ended = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

  // The first daemon drives a run, and its agent is in the middle of a turn.
  const letAgentGo = await holdAgent();
  const runId = await submit("driven");
  await second.until("runs.events", { runId }, atWork);
  record("the lease", JSON.parse(readFileSync(lease(runId), "utf8")));
  const { steps } = await second.must("runs.get", { runId });
  const stepRunId = steps.at(-1).id;
  await second.call("runs.events", { runId });
  await second.call("runs.liveSession", { runId, stepRunId });
  await second.call("runs.recovery", { runId });
  await second.call("runs.resume", { runId });
  await second.call("runs.cancel", { runId, reason: "From the other daemon." });
  await second.call("runs.reviewEffect", { runId, stepRunId, decision: "run-again" });
  await cli(["leases"]);
  await cli(["leases", "break", runId]);
  await cli(["resume", runId, "--quiet"]);
  await letAgentGo();
  const { inputs } = (await second.until("inputs.list", { runId }, waiting)).result;
  await first.call("inputs.list", { runId }, owner);

  // Both answer it. The first is stopped in the middle, by a lock on the run's log, with the lease held.
  const logLock = trapLock(join(store, "runs", `${runId}.jsonl.lock`));
  const answer = { requestId: inputs[0].id, optionId: "approve", note: "From the first." };
  const answered = first.call("inputs.answer", answer, owner);
  await logLock.reached();
  record("who holds the lease's lock", lockHolder(`${lease(runId)}.mutation.lock`));
  await second.call("inputs.answer", { requestId: inputs[0].id, optionId: "reject" });
  await second.call("runs.cancel", { runId });
  await cli(["answer", inputs[0].id, "reject", "--no-resume"]);
  await logLock.letGo();
  await answered;
  await second.call("inputs.answer", { requestId: inputs[0].id, optionId: "reject" });
  await second.until("runs.get", { runId }, ended);
  await first.call("runs.get", { runId }, owner);
  await second.call("runs.events", { runId });
  await cli(["leases"]);

  await first.stop();
  await second.stop();
}
