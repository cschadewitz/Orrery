/** A lease that a person takes from a daemon that still lives: it stops writing, and the other one goes on. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { atWork, holdLock, steady } from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "a run's lease broken under a living daemon, and the run finished by the other one";

export function prepare(workspace) {
  gated(workspace);
  // An agent that does not hear that its turn is over is soon ended.
  const config = join(workspace, "orrery.config.yaml");
  writeFileSync(config, readFileSync(config, "utf8").replace("cancelGraceMs: 10000", "cancelGraceMs: 500"));
}

export async function session({ workspace, transcript, start, cli }) {
  steady(transcript);
  const first = await start();
  const second = await start();
  const owner = { as: second.token };
  const { call, must, until } = second;
  const letAgentGo = await holdLock(join(workspace, ".orrery-demo", "state.json.lock"));
  const vars = { topic: { slug: "broken", title: "the broken one" } };
  const request = { title: "The broken run", body: "For both.", workflowId: "compare", vars };
  const { runId } = await first.must("requests.submit", request, owner);
  await until("runs.events", { runId }, atWork);
  const { steps } = await must("runs.get", { runId });
  const target = { runId, stepRunId: steps.at(-1).id };

  // Whoever has asked the first daemon to go on with it waits for the run, and so hears how the run was lost.
  const socket = await first.socket("a socket", { headers: { authorization: `Bearer ${second.token}` } });
  socket.send({ kind: "request", id: "joined", method: "runs.resume", params: { runId } });
  await socket.request("after it", "hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  await cli(["leases", "break", "none"]);
  await cli(["leases", "break", runId, "--force"]);
  await call("runs.get", { runId });
  await call("runs.recovery", { runId });
  await call("runs.resume", { runId });
  // The daemon that had it finds that out when it renews the lease, ends its agent and writes nothing more.
  await socket.wait(({ id }) => id === "joined", 60_000);
  socket.drain("what the first says of it");
  socket.close(1000);
  await letAgentGo();
  await first.call("runs.get", { runId }, owner);
  await call("runs.events", { runId });

  await call("runs.reviewEffect", { ...target, decision: "run-again" });
  await first.call("runs.reviewEffect", { ...target, decision: "abandon" }, owner);
  await call("runs.resume", { runId });
  const { inputs } = await must("inputs.list", { runId });
  await first.call("inputs.list", { runId }, owner);
  // The first daemon had the run in its hands once. It answers from the log, not from what it remembers.
  await first.call("inputs.answer", { requestId: inputs[0].id, optionId: "reject", resume: false }, owner);
  await call("inputs.answer", { requestId: inputs[0].id, optionId: "approve" });
  await call("runs.resume", { runId });
  await call("runs.get", { runId });
  await first.call("runs.get", { runId }, owner);
  await call("runs.events", { runId });
  await call("artifacts.list", { runId });
  await first.stop();
  await second.stop();
}
