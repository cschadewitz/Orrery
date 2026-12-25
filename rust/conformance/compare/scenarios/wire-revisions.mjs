/**
 * Corrections a person writes at a gate, as each caller may see, make and replace them: over HTTP and a socket, with
 * keys kept and said again, while a run is held by another process, after a restart, and once a right is gone.
 */
import { readFileSync, rmSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { fileStores } from "../../../../packages/store/dist/index.js";
import { prepare as revisable } from "./operator.mjs";
import { HELLO, auditOf, credentialsOf, editCredential } from "./wire-auth.mjs";

export const about = "input revisions by principal and transport: discovery, receipts, replays, replacements, restarts";
export const env = everyFeature;

/** A run whose child has such a gate, beside the plain one. */
const PARENT = {
  id: "revisable-parent",
  name: "Revisable parent",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    child: { type: "subworkflow", workflow: "revisable", vars: { who: "child" } },
    done: { type: "end", outcome: "success" },
  },
  edges: [
    { from: "start", to: "child" },
    { from: "child", to: "done" },
  ],
};

export function prepare(workspace) {
  revisable(workspace);
  writeFileSync(join(workspace, "revisable-parent.yaml"), JSON.stringify(PARENT));
  editConfig(workspace);
}
const editConfig = (workspace) => {
  const file = join(workspace, "orrery.config.yaml");
  writeFileSync(
    file,
    readFileSync(file, "utf8").replace(
      /^workflows:\n/m,
      `workflows:\n  - ${join(workspace, "revisable-parent.yaml")}\n`,
    ),
  );
};

const METHODS = ["inputs.revise", "inputs.revisionPending", "inputs.replaceRevision"];

/** A run of alice's that waits at its gate, and how to say a correction there. */
export async function correctable(daemon, as) {
  const { runId } = await daemon.must("runs.start", { workflowId: "revisable", vars: { who: "alice" } }, as);
  const { result } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.some((one) => one.revision));
  const { target } = result.inputs[0].revision;
  const command = { target, actionId: "changes", payload: { kind: "text", text: "Blue, please." } };
  return { runId, target, command, stepRunId: result.inputs[0].stepRunId };
}
/** Where a correction is found that has been written down. */
export const pendingOf = ({ target: { runId, destinationId }, revisionId, attemptId }) => ({
  runId,
  revisionId,
  destinationId,
  attemptId,
});

export async function session({ start, workspace }) {
  let daemon = await start();
  const { record } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const own = { workflows: "*", runs: "owned" };
  const all = { workflows: "*", runs: "all" };
  const people = {};
  const may = ["runs.read", "runs.start", "inputs.answer", "runs.control"];
  for (const [name, principal, options] of [
    ["alice", "alice", { permissions: may, scope: own }],
    ["spare", "alice", { permissions: may, scope: own }],
    ["bob", "bob", { permissions: may, scope: own }],
    ["owner", "owner", { preset: "owner" }],
    ["reader", "reader", { permissions: ["runs.read"], scope: all }],
    ["answers", "answers", { permissions: ["runs.read", "inputs.answer"], scope: all }],
    ["controls", "controls", { permissions: ["runs.read", "runs.control"], scope: all }],
    ["blind", "blind", { permissions: ["inputs.answer", "runs.control"], scope: all }],
  ])
    people[name] = await issue(principal, options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const sockets = {};
  const over = async (name, step, method, params = {}) => {
    sockets[name] ??= await daemon.socket(`${name} opens a socket`, {
      headers: { authorization: `Bearer ${people[name].token}` },
    });
    record(step, await sockets[name].request(`${step} ${method}`, method, params));
  };

  const mine = await correctable(daemon, { as: people.alice.token });
  const { runId, target, command } = mine;
  const { runId: parent } = await daemon.must(
    "runs.start",
    { workflowId: "revisable-parent" },
    { as: people.alice.token },
  );
  await daemon.until("inputs.list", { runId: parent }, ({ inputs }) => inputs.some((one) => one.revision));

  // Who is told that there is such a thing, and at which gates.
  for (const name of Object.keys(people)) {
    const { result: hello } = await as(name, "hello", HELLO, { quiet: true });
    record(`what ${name} may do with corrections`, {
      methods: hello.methods.filter((method) => METHODS.includes(method)),
      capabilities: hello.capabilities.filter((one) => METHODS.includes(one)),
    });
    const { result: found } = await as(name, "operator.discover", {}, { quiet: true });
    record(
      `what ${name} finds of them`,
      found?.operations.filter((one) => /revis/i.test(one)),
    );
    await as(name, "inputs.list", { runId });
    await over(name, `${name} lists what waits, over a socket`, "inputs.list");
    for (const method of ["inputs.revise", "inputs.replaceRevision"]) {
      await as(name, method, { deliberately: "invalid" });
      await over(name, `${name} says something else, over a socket`, method, { deliberately: "invalid" });
    }
  }
  await audit("nothing was corrected yet");

  // Refused before its key is used up, then written down once, however often and by whichever way it is said.
  const say = (name, more = {}, key = "first") =>
    as(name, "inputs.revise", { command: { ...command, ...more }, retry: { idempotencyKey: key } });
  await say("alice", { target: { ...target, expectedRevision: "not-current" } });
  await say("alice", { payload: { kind: "text", text: "x".repeat(101) } });
  await say("alice", { target: { ...target, destinationId: "elsewhere" } });
  await say("bob");
  const first = (await say("alice")).result.result;
  await say("alice");
  await over("alice", "alice says it again over a socket", "inputs.revise", {
    command,
    retry: { idempotencyKey: "first" },
  });
  await say("spare");
  await say("owner");
  await say("alice", { payload: { kind: "text", text: "Green." } });
  await say("alice", { target: { ...target, expectedRevision: "not-current" } });
  await say("alice", {}, "second");
  const pending = pendingOf(first);
  for (const name of Object.keys(people)) {
    await as(name, "inputs.revisionPending", { target: pending });
    await as(name, "inputs.list", { runId });
  }
  await over("alice", "alice reads it over a socket", "inputs.revisionPending", { target: pending });
  await as("alice", "inputs.revisionPending", { target: { ...pending, attemptId: "another" } });
  // Whether there is one is told of runs that are named, at most twenty at once, and of nobody else's.
  await as("alice", "inputs.list");
  const names = [runId, parent, "run_none"];
  for (const revisionRunIds of [
    names,
    [],
    [runId, runId],
    [""],
    Array.from({ length: 21 }, (_, index) => `run_${index}`),
  ])
    for (const name of ["alice", "bob", "blind"]) await as(name, "inputs.list", { revisionRunIds });
  await as("bob", "inputs.list", { runId, revisionRunIds: names });
  await audit("a correction");

  // Another process holds the run: it is read, and nothing is written and no key used.
  const held = await correctable(daemon, { as: people.alice.token });
  const { leases, workflows } = fileStores(join(workspace, ".orrery"));
  const lease = await leases.acquire({ resource: `run:${held.runId}`, holder: "another process" });
  const meanwhile = { command: held.command, retry: { idempotencyKey: "held" } };
  await as("alice", "inputs.list", { runId: held.runId });
  await as("alice", "inputs.revise", meanwhile);
  await over("alice", "alice is told so over a socket", "inputs.revise", meanwhile);
  await leases.release(lease);
  await as("alice", "inputs.list", { runId: held.runId });

  // The workflow it began with was kept for it. With another one in its place, though well made and of the same id
  // and version, nobody is told what its gate offers.
  const pin = join(workspace, ".orrery/private-workflows/revisable@v1.json");
  const kept = readFileSync(pin);
  const definition = await workflows.get("revisable", "1");
  rmSync(pin);
  record("another workflow is in its place", await workflows.put({ ...definition, name: "Another" }));
  await as("alice", "inputs.list", { runId: held.runId });
  writeFileSync(pin, kept);

  // Replaced, by whom it is to be, as long as it waits.
  const replacement = {
    target: pending,
    expectedRevision: first.expectedRevision,
    payload: { kind: "text", text: "Red — or {{ braces }}." },
  };
  const replace = (name, more = {}, key = "replace") =>
    as(name, "inputs.replaceRevision", { command: { ...replacement, ...more }, retry: { idempotencyKey: key } });
  for (const name of ["reader", "answers", "controls", "bob"]) await replace(name);
  // Who answers and controls may, even without reading.
  for (const name of ["blind", "alice"]) await replace(name, { expectedRevision: "not-current" });
  await over("alice", "alice replaces it over a socket", "inputs.replaceRevision", {
    command: replacement,
    retry: { idempotencyKey: "replace" },
  });
  const second = (await replace("alice")).result.result;
  await replace("alice", { payload: { kind: "text", text: "Red." } });
  await as("alice", "inputs.revisionPending", { target: pending });
  await as("alice", "inputs.revisionPending", { target: pendingOf(second) });
  await as("alice", "inputs.list", { revisionRunIds: names });
  await as("alice", "runs.events", { runId });
  await as("reader", "runs.events", { runId });

  // The operator's tools say the same.
  const { result: found } = await as("alice", "operator.discover", {}, { quiet: true });
  const operator = { target: found.target, command: held.command, retry: { idempotencyKey: "operator" } };
  await as("bob", "operator.revise", operator);
  await as("reader", "operator.revise", operator);
  await as("alice", "operator.revise", {
    ...operator,
    target: { ...found.target, instanceId: found.target.workspaceId },
  });
  await as("alice", "operator.revise", operator);
  await as("alice", "operator.revise", operator);
  await over("alice", "alice's operator says it again over a socket", "operator.revise", operator);

  // An answer that takes the run on is no way to ask for a correction, and one that is refused uses up no key. Once the
  // run is over there is nothing to go on with, whatever the key, but what was said before is still answered.
  const decided = await correctable(daemon, { as: people.alice.token });
  const { result: waits } = await as("alice", "runs.get", { runId: decided.runId });
  const { result: gate } = await as("alice", "inputs.list", { runId: decided.runId });
  const expectedBoundary = waits.continuation?.expectedBoundary ?? "none";
  const decide = (optionId) => ({
    runId: decided.runId,
    expectedBoundary,
    decision: { requestId: gate.inputs[0].id, optionId, note: "As it is." },
  });
  const ways = {
    http: (step, method, params) => as("alice", method, params),
    socket: (step, method, params) => over("alice", `alice ${step}, over a socket`, method, params),
  };
  const onward = (by, step, optionId, retry = { idempotencyKey: "onward" }) =>
    ways[by](step, "operator.continueRun", { target: found.target, command: decide(optionId), retry });
  for (const by of ["http", "socket"]) await onward(by, "takes a correction for an answer", "changes");
  const { result: onwards } = await onward("http", "goes on", "go");
  for (const by of ["http", "socket"]) await onward(by, "goes on again", "go");
  await daemon.until("continuations.get", { continuationId: onwards?.result?.continuationId ?? "none" }, ({ state }) =>
    ["settled", "blocked"].includes(state),
  );
  await daemon.until("runs.get", { runId: decided.runId }, ({ run }) => run.status === "succeeded");
  for (const by of ["http", "socket"]) {
    await onward(by, "goes on once it is over", "go", { idempotencyKey: `late by ${by}` });
    await ways[by]("goes on without a key", "runs.continue", { command: decide("go"), retry: {} });
    await onward(by, "says at last what was said before", "go");
  }
  await as("alice", "runs.events", { runId: decided.runId, types: ["continuation.recorded", "human.answered"] });

  // A right that is gone is gone for what was said before, too, and no other credential stands in for it.
  editCredential(workspace, people.alice.id, (one) => (one.permissions = ["runs.read", "inputs.answer"]));
  await say("alice");
  await as("alice", "inputs.revisionPending", { target: pendingOf(second) });
  await revoke(people.alice.id);
  record("alice's socket", await sockets.alice.wait((message) => message.closed !== undefined));
  await say("alice");
  await as("alice", "inputs.list", { runId });
  await say("spare");
  await audit("replacements");
  await daemon.stop();

  // After a restart it is still there, and only once.
  daemon = await start();
  await as("spare", "inputs.list", { runId });
  await as("spare", "inputs.list", { revisionRunIds: names });
  await as("spare", "inputs.revisionPending", { target: pendingOf(second) });
  await say("spare");
  await replace("spare");
  await daemon.call("runs.cancel", { runId: held.runId }, { as: people.spare.token });
  await as("spare", "inputs.list", { runId: held.runId });
  await as("spare", "inputs.list", { revisionRunIds: [held.runId] });
  await daemon.call("runs.resume", { runId }, { as: people.spare.token });
  await daemon.until("runs.get", { runId }, ({ run }) => run.status === "succeeded");
  await as("spare", "inputs.list", { revisionRunIds: [runId] });
  await as("spare", "inputs.revisionPending", { target: pendingOf(second) });
  await replace("spare", { target: pendingOf(second), expectedRevision: second.expectedRevision }, "too late");
  await as("spare", "runs.events", { runId });
  await daemon.stop();

  // One that only reads has none of it.
  daemon = await start({ args: ["--read-only"] });
  const { result: hello } = await as("owner", "hello", HELLO, { quiet: true });
  daemon.record(
    "what of corrections a reader offers",
    hello.methods.filter((method) => METHODS.includes(method)),
  );
  for (const method of METHODS) await as("owner", method);
  await as("owner", "inputs.list", { runId: parent });
  await daemon.stop();
  // Nobody is told of them who is nobody in particular.
  daemon = await start({ args: ["--unauthenticated-loopback"] });
  const { result: open } = await daemon.call("hello", HELLO, { quiet: true });
  daemon.record(
    "what of corrections an open daemon offers",
    open.methods.filter((method) => METHODS.includes(method)),
  );
  for (const method of METHODS) await daemon.call(method, {});
  await daemon.call("inputs.list", { runId: parent });
  await daemon.stop();
}
