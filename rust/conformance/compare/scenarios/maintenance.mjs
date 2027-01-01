/** What the app's updater asks before it replaces a daemon: closed admission, idle proof and drain. */
import { rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { prepare as gated } from "./work.mjs";

export const about = "closing admission for an update, proving idleness and draining a run";
export const prepare = (workspace) => gated(workspace);

const greet = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };

export async function session({ start, home }) {
  const daemon = await start();
  await updater(daemon);
  await daemon.stop();

  // Closed from the start, by the token of an update that is under way.
  const held = await start({ env: { ORRERY_MAINTENANCE_TOKEN: "one" } });
  await held.call("hello", greet);
  await held.call("runs.list", { limit: 1 });
  await held.call("maintenance", { action: "resume", token: "two" });
  await held.call("maintenance", { action: "resume", token: "one" });
  await held.call("runs.list", { limit: 1 });
  await held.stop();

  // Closed for as long as a file is there.
  const file = join(home, "closed");
  writeFileSync(file, "");
  const fenced = await start({ env: { ORRERY_ADMISSION_FILE: file } });
  const { identity, processId } = await fenced.must("hello", greet);
  const target = { ...identity, processId };
  for (const action of ["prepare", "resume", "drain", "defer"])
    await fenced.call("maintenance.runtime", { action, token: "one", target });
  await fenced.call("runs.list", { limit: 1 });
  rmSync(file);
  await fenced.call("runs.list", { limit: 1 });
  await fenced.stop();
}

async function updater(daemon) {
  const { call, must, until } = daemon;
  const hello = await must("hello", greet);
  const target = { ...hello.identity, processId: hello.processId };
  const plain = (action, token) => call("maintenance", { action, token });
  const proven = (action, token, more = {}) => call("maintenance.runtime", { action, token, target, ...more });
  const socket = await daemon.socket("a socket", {});
  /** What each kind of request gets now, over HTTP and over a socket that was open before. */
  let id = 0;
  const probe = async () => {
    await call("hello", greet);
    await call("runs.list", { limit: 1 });
    await call("runs.admit", { workflowId: "none", vars: {}, idempotencyKey: `probe-${++id}` });
    await socket.request(++id, "runs.list", { limit: 1 });
    await daemon.http("GET /health", "/health");
  };

  // Admission alone, as older apps ask for it.
  await plain("prepare", "one");
  await plain("prepare", "one");
  await probe();
  await plain("prepare", "two");
  await plain("resume", "two");
  await proven("prepare", "one");
  await proven("drain", "one");
  await plain("resume", "one");
  await plain("resume", "one");
  await plain("wait", "one");
  await probe();

  // With proof that nothing runs, for this very process.
  await proven("prepare", "one", { target: { ...target, processId: target.processId + 1 } });
  await proven("prepare", "one", { target: { ...target, instanceId: target.workspaceId } });
  await proven("resume", "one");
  await proven("defer", "one");
  await proven("prepare", "one");
  await probe();
  await proven("prepare", "two");
  await plain("resume", "one");
  await proven("drain", "one");
  await proven("resume", "one");

  // Draining a run that waits for a person: it may finish, and nothing new begins.
  const { runId } = await must("runs.admit", {
    workflowId: "compare",
    vars: { topic: { slug: "drained", title: "drained" } },
    idempotencyKey: "drained",
  });
  const { result } = await until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
  await until(
    "maintenance.runtime",
    { action: "drain", token: "one", target },
    ({ unfinished }) => unfinished.length > 0,
  );
  await proven("prepare", "one");
  await proven("resume", "one");
  await proven("drain", "two");
  await probe();
  await proven("defer", "one");
  await probe();
  await until(
    "maintenance.runtime",
    { action: "drain", token: "one", target },
    ({ unfinished }) => unfinished.length > 0,
  );
  await must("inputs.answer", { requestId: result.inputs[0].id, optionId: "approve" });
  await until("maintenance.runtime", { action: "drain", token: "one", target }, ({ outcome }) => outcome === "held");
  await probe();
  await proven("drain", "one");
  await proven("prepare", "one");
  await proven("resume", "one");
  await call("runs.get", { runId });
  socket.drain("what the socket was answered");
  socket.close();
}
