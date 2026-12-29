/** A daemon that is asked about a run while another drives it: what it read before is not what is so now. */
import { appendFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { atWork, holdLock, steady } from "../../mixed/hands.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "reading and watching a run that another daemon drives";
export const prepare = gated;

export async function session({ workspace, transcript, start }) {
  // How often it reads a log is its own affair.
  steady(transcript, /skipping a line that is not JSON/);
  const worker = await start();
  const reader = await start();
  const owner = { as: reader.token };
  const { call, must, until } = reader;
  const read = async (runId) => {
    for (const method of ["runs.get", "runs.events", "inputs.list", "artifacts.list"]) await call(method, { runId });
    await call("search", { query: "watched", runId });
    await call("runs.list", { limit: 2 });
  };
  await call("runs.list", { limit: 2 });
  await call("claims.list", {});

  // With its agent at work.
  const letAgentGo = await holdLock(join(workspace, ".orrery-demo", "state.json.lock"));
  const vars = { topic: { slug: "watched", title: "the watched one" } };
  const request = { title: "The watched run", body: "For both.", workflowId: "compare", vars };
  const { runId } = await worker.must("requests.submit", request, owner);
  const { result } = await until("runs.events", { runId }, atWork);
  await read(runId);
  const watch = async (since) => {
    const socket = await reader.socket(`a socket that knows the run up to ${since}`);
    await socket.request(1, "subscribe", { runId, since, methods: ["event.appended"] });
    return socket;
  };
  const ending = (type) => (message) => message.params?.event?.type === type;
  const early = await watch(0);
  await early.wait(ending("agent.turn.started"));
  early.drain("what there was of the run");

  // At its gate. A socket is told what its own daemon does, and catches up on the rest when it asks again.
  await letAgentGo();
  const gate = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await until("runs.events", { runId }, ({ events }) => events.at(-1)?.type === "run.paused");
  await read(runId);
  const { artifacts } = await must("artifacts.list", { runId });
  await call("artifacts.get", { artifactId: artifacts[0].id });
  const late = await watch(result.lastSeq);
  await late.wait(ending("run.paused"));
  late.drain("what came since");
  early.drain("what the first socket was told of it");

  // The last line of its log half written, as one sees it while the other writes. In a database nobody sees that.
  const log = join(workspace, ".orrery", "runs", `${runId}.jsonl`);
  if (existsSync(log)) appendFileSync(log, '{"id":"evt_');
  await read(runId);
  await worker.call("inputs.answer", { requestId: gate.result.inputs[0].id, optionId: "approve" }, owner);
  await until("runs.get", { runId }, ({ run }) => run.status === "succeeded");
  await read(runId);

  // And what else the other changes.
  const { claims } = await must("claims.list", {});
  await worker.call("claims.release", { workItemId: claims[0].workItemId, force: true }, owner);
  await call("claims.list", {});
  for (const socket of [early, late]) socket.close(1000);
  await worker.stop();
  await call("runs.get", { runId });
  await reader.stop();
}
