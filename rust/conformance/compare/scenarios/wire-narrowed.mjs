/**
 * A run goes on under a renewed credential, and that credential is then granted less, or revoked, before
 * the next answer (#409): what the answer says, to its own principal and to another, and which credential
 * takes the run up after.
 */
import { GATED, credentialsOf, editCredential, paused, withWorkflows } from "./wire-auth.mjs";

export const about = "a renewed credential that is granted less while its run waits for an answer";

const ask = GATED["wire-gate"].nodes.ask;
const TWICE = {
  id: "wire-twice",
  name: "Wire twice",
  version: "1",
  start: "start",
  nodes: { start: { type: "start" }, first: ask, second: ask, done: { type: "end", outcome: "success" } },
  edges: [
    { from: "start", to: "first" },
    { from: "first", to: "second" },
    { from: "second", to: "done" },
  ],
};

export const prepare = (workspace) => withWorkflows(workspace, { "wire-twice": TWICE });

const GRANTED = ["runs.read", "runs.start", "runs.control", "inputs.answer"];
const without = (dropped) => (stored) => {
  stored.permissions = stored.permissions.filter((permission) => permission !== dropped);
};
const elsewhere = (stored) => {
  stored.scope = { workflows: ["another"], runs: "owned" };
};

export async function run(daemon) {
  const { issue, revoke } = credentialsOf(daemon);
  const by = (credential) => ({ as: credential.token });
  const alices = () => issue("alice", { permissions: GRANTED, scope: { workflows: ["wire-twice"], runs: "owned" } });
  const bob = await issue("bob", { preset: "owner" });

  // Who answers: the narrowed credential itself, another of the same person, or somebody else.
  for (const [name, change, answers] of [
    ["runs.start", without("runs.start"), "itself"],
    ["runs.control", without("runs.control"), "itself"],
    ["runs.control, told to another person", without("runs.control"), "bob"],
    ["its workflow", elsewhere, "another"],
    ["everything: it is revoked", undefined, "another"],
    ["everything: it is revoked, told to another person", undefined, "bob"],
  ]) {
    const [original, renewed, full] = [await alices(), await alices(), await alices()];
    const { result } = await daemon.call("runs.start", { workflowId: "wire-twice" }, by(original));
    const { runId } = result;
    const gate = async () => {
      const { result } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
      await paused(daemon, runId);
      return result.inputs[0].id;
    };
    const first = await gate();
    // The credential that started it goes, so that only an explicit resume takes the run up.
    await revoke(original.id);
    await daemon.call("inputs.answer", { runId, requestId: first, optionId: "ship" }, by(renewed));
    await daemon.call("runs.resume", { runId }, by(renewed));
    const second = await gate();
    if (change) editCredential(daemon.workspace, renewed.id, change);
    else await revoke(renewed.id);
    daemon.record("the credential of the run has lost", name);
    const answerer = { itself: renewed, another: full, bob }[answers];
    await daemon.call("inputs.answer", { runId, requestId: second, optionId: "ship" }, by(answerer));
    await daemon.call("runs.get", { runId });
    await daemon.call("inputs.answer", { runId, requestId: second, optionId: "ship" }, by(answerer));
    await daemon.call("runs.resume", { runId }, by(renewed));
    await daemon.call("runs.resume", { runId }, by(bob));
    await daemon.call("runs.resume", { runId }, by(full));
    await daemon.until("runs.get", { runId }, ({ run }) => run.status === "succeeded");
    await daemon.call("runs.events", { runId, limit: 500 });
  }
}
