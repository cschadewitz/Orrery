/** A person at the command line, in a workspace that a daemon serves: both write to the one store. */
import { patient, quietCli, steady } from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "runs that the command line starts and a daemon ends, and the other way round";
export const prepare = gated;

export async function session({ workspace, home, transcript, record, start, cli }) {
  steady(transcript);
  const daemon = patient(await start());
  const { call, must, until } = daemon;
  const topic = (slug) => ["--var-json", `topic=${JSON.stringify({ slug, title: `the ${slug} one` })}`];
  const ended = ({ run }) => ["succeeded", "failed", "cancelled"].includes(run.status);
  const gate = async (runId) => (await must("inputs.list", { runId })).inputs[0].id;

  // Started here, ended there.
  await cli(["run", "compare", ...topic("typed"), "--quiet"]);
  const typed = (await must("runs.list", { limit: 1 })).runs[0].id;
  await call("runs.get", { runId: typed });
  await call("runs.events", { runId: typed });
  await call("inputs.answer", { requestId: await gate(typed), optionId: "approve", note: "Said to the daemon." });
  await until("runs.get", { runId: typed }, ended);
  await cli(["status", typed]);
  // One event to a line, each with times of its own: compared as events, not as text.
  const { stdout } = await quietCli(workspace, home)(["events", typed, "--json"]);
  record(
    "orrery events --json",
    stdout
      .trim()
      .split("\n")
      .map((line) => JSON.parse(line)),
  );

  // Started there, ended here.
  const request = { title: "Asked of the daemon", body: "For the terminal.", workflowId: "compare" };
  const vars = { topic: { slug: "asked", title: "the asked one" } };
  const { runId: asked } = await must("requests.submit", { ...request, vars, idempotencyKey: "asked" });
  await until("inputs.list", { runId: asked }, ({ inputs }) => inputs.length > 0);
  await cli(["answer"]);
  const question = await gate(asked);
  await cli(["answer", question, "never"]);
  await cli(["answer", question, "approve", "--note", "Typed.", "--no-resume"]);
  await call("runs.get", { runId: asked });
  await cli(["resume", asked, "--quiet"]);
  await call("runs.get", { runId: asked });
  await call("runs.events", { runId: asked });
  await daemon.stop();
}
