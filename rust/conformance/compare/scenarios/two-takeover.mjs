/** A daemon that dies with work in its hands, and the one beside it that takes the work over. */
import { appendFileSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { atWork, clearDeadWriters, lockHolder, steady, trapLock } from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "a daemon killed in a turn, at a gate and in the middle of an answer; the other goes on";
export const inFiles = "it stops a daemon by a lock on a run's log";

const PLAYBOOK = "demo-playbook.yaml";

/** An agent that starts to hang when it is told to, and takes nothing with it when its daemon dies. */
export function prepare(workspace) {
  gated(workspace);
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8");
  // Its count of deliveries is a file and a lock, which an agent that was killed would leave.
  writeFileSync(config, text.replace(/ {6}- --state\n {6}- .+\n/, ""));
  hangs(workspace, false);
}
/** Whether the next turn of the agent never ends. */
export const hangs = (workspace, hang) =>
  writeFileSync(join(workspace, PLAYBOOK), JSON.stringify({ kinds: { note: [{ hang, body: "Written." }] } }));

export async function session({ workspace, transcript, record, start, cli }) {
  // It says so each time it reads the log that is cut off.
  steady(transcript, /skipping a line that is not JSON/);
  const store = join(workspace, ".orrery");
  const first = await start();
  const second = await start();
  const owner = { as: second.token };
  const { call, must, until } = second;
  const log = (runId) => join(store, "runs", `${runId}.jsonl`);
  const lease = (runId) => join(store, "leases", `run%3A${runId}.json`);
  const begin = async (slug) => {
    const vars = { topic: { slug, title: `the ${slug} one` } };
    const request = { title: `The ${slug} run`, body: "For whoever is left.", workflowId: "compare", vars };
    return (await first.must("requests.submit", request, owner)).runId;
  };
  const gate = async (runId) =>
    (await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0)).result.inputs[0].id;
  const ended = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);

  // One run waits at its gate, one is half answered, and in one the agent works.
  const parked = await begin("parked");
  const parkedGate = await gate(parked);
  const torn = await begin("torn");
  const tornGate = await gate(torn);
  hangs(workspace, true);
  const working = await begin("working");
  await until("runs.events", { runId: working }, atWork);
  // The log has the turn a moment before the agent does, which writes down what it is asked.
  const prompts = join(workspace, ".orrery-demo/prompts.jsonl");
  while (!readFileSync(prompts, "utf8").includes("the working one")) await new Promise((next) => setTimeout(next, 20));
  const logLock = trapLock(`${log(torn)}.lock`);
  const answered = first.call("inputs.answer", { requestId: tornGate, optionId: "approve" }, { ...owner, quiet: true });
  await logLock.reached();
  await first.stop("SIGKILL");
  await answered;
  await logLock.undo();
  // What it was writing is cut off in the middle of a line.
  appendFileSync(log(torn), '{"type":"human.answered","runId":"');
  hangs(workspace, false);

  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  for (const runId of [parked, torn, working]) {
    await call("runs.get", { runId });
    await call("runs.recovery", { runId });
  }
  await cli(["leases"]);
  record("the locks it left", {
    lease: lockHolder(`${lease(torn)}.mutation.lock`),
    log: lockHolder(`${log(torn)}.lock`) ?? "none",
  });

  await call("inputs.answer", { requestId: parkedGate, optionId: "approve", note: "The other one is gone." });
  await until("runs.get", { runId: parked }, ended);
  await call("inputs.answer", { requestId: tornGate, optionId: "approve" });
  await until("runs.get", { runId: torn }, ended);
  await call("runs.events", { runId: torn });

  // An agent that may have acted is not started again without a person's word.
  const { steps } = await must("runs.get", { runId: working });
  const stepRunId = steps.at(-1).id;
  await call("runs.resume", { runId: working });
  await call("runs.reviewEffect", { runId: working, stepRunId, decision: "run-again", note: "It did nothing." });
  await call("runs.resume", { runId: working });
  await must("inputs.answer", { requestId: await gate(working), optionId: "approve" });
  await until("runs.get", { runId: working }, ended);
  await call("runs.events", { runId: working });
  await cli(["leases"]);
  await second.stop();
  record("writers that died", clearDeadWriters(workspace));
}
