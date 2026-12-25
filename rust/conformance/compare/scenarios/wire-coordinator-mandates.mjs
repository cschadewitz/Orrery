/** What a person lets the coordinator do ahead of time: asked for, narrowed, used up, revoked, ended, and never offered. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { coordinatorWith } from "../coordinating.mjs";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf } from "./wire-auth.mjs";
import { agentOf, prepare } from "./wire-coordinator.mjs";

export const about = "coordinator mandates: narrowed, used, exhausted, revoked, stopped, and what they never cover";
export const env = everyFeature;
export { prepare };

export async function session({ start, home, workspace }) {
  let daemon = await start();
  const { record, call } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const carol = await issue("carol", { preset: "owner" });
  const phone = await issue("carol", { preset: "owner" });
  const robin = await issue("robin", { preset: "owner" });
  const as = (who, method, params = {}, more = {}) => call(method, params, { as: who.token, ...more });
  const must = (method, params = {}) => daemon.must(method, params, { as: carol.token });
  const gated = async (slug) => {
    const { runId } = await must("runs.start", { workflowId: "wire-gate", vars: { topic: { slug, title: slug } } });
    await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return runId;
  };
  const open = async (title) => {
    const { thread } = await must("coordinator.threads.open", { title });
    return { threadId: thread.id, ...agentOf(daemon, home, { threadId: thread.id, as: carol.token }) };
  };
  const cards = (of, by = carol) => as(by, "coordinator.actions.list", { threadId: of.threadId, status: ["proposed"] });
  const mandates = (of, params = {}) => as(carol, "coordinator.mandates.list", { threadId: of.threadId, ...params });
  const cancels = async (runId) => {
    const { result } = await call("runs.events", { runId, limit: 500 }, { quiet: true });
    record(
      "who cancelled it",
      result.events.filter(({ type }) => type === "run.cancelled").map(({ payload }) => payload),
    );
  };

  const [first, second, third] = [await gated("first"), await gated("second"), await gated("third")];
  const thread = await open("Mandates");
  const { use, decide } = thread;
  const request = { summary: "End it.", tools: ["cancel_run"], runs: [first], maxActions: 3, expiresInMinutes: 30 };

  // What may be asked for at all.
  for (const wrong of [
    { tools: ["respond_to_approval"] },
    { tools: ["request_mandate"] },
    { tools: ["list_runs"] },
    { tools: ["nothing_like_it"] },
    { tools: [] },
    { runs: [] },
    { runs: [], workflows: [] },
    { maxActions: 0 },
    { maxActions: 21 },
    { expiresInMinutes: 0 },
    { expiresInMinutes: 100_000 },
    { summary: "" },
    { runs: ["run_none"] },
    { workflows: ["no-such-workflow"], tools: ["start_workflow"] },
    { approver: "robin" },
  ])
    await use("request_mandate", { ...request, ...wrong });
  for (const { id } of (await cards(thread)).result.actions)
    await as(carol, "coordinator.actions.decide", { threadId: thread.threadId, actionId: id, decision: "deny" });

  // Granted for less than was asked, then used up by one call.
  await use("request_mandate", request);
  const [card] = (await cards(thread)).result.actions;
  const answer = { threadId: thread.threadId, actionId: card.id, decision: "approve", argsDigest: card.argsDigest };
  for (const narrow of [{ maxActions: 4 }, { maxActions: 0 }, { expiresInMinutes: 31 }, { tools: ["cancel_run"] }])
    await as(carol, "coordinator.actions.decide", { ...answer, narrow });
  await as(robin, "coordinator.actions.decide", answer);
  await decide("approve", { narrow: { maxActions: 1, expiresInMinutes: 10 } });
  await mandates(thread);
  await as(carol, "coordinator.threads.get", { threadId: thread.threadId, limit: 1 });
  await use("cancel_run", { runId: second, reason: "Not this one." });
  const [other] = (await cards(thread)).result.actions;
  await as(carol, "coordinator.actions.decide", {
    threadId: thread.threadId,
    actionId: other.id,
    decision: "approve",
    argsDigest: other.argsDigest,
    narrow: { maxActions: 1 },
  });
  await decide("deny", { note: "Leave that one alone." });
  await use("cancel_run", { runId: first, reason: "It is stuck." });
  await cancels(first);
  await mandates(thread);
  await use("cancel_run", { runId: first, reason: "Again." });
  await cards(thread);
  await decide("approve");
  await audit("a mandate used");

  // One that is revoked covers nothing from the next call on.
  const grant = async (of, asked, { by = carol, more } = {}) => {
    await of.use("request_mandate", asked);
    const [{ id: actionId, argsDigest }] = (await cards(of, by)).result.actions;
    await as(by, "coordinator.actions.decide", {
      threadId: of.threadId,
      actionId,
      decision: "approve",
      argsDigest,
      ...more,
    });
    const { result } = await mandates(of, { state: ["active"] });
    return result.mandates[0].id;
  };
  const revocable = await grant(thread, { ...request, runs: [second] });
  const which = { threadId: thread.threadId, mandateId: revocable };
  await as(robin, "coordinator.mandates.revoke", which);
  await as(carol, "coordinator.mandates.revoke", { ...which, mandateId: "mnd_unknown" });
  await as(carol, "coordinator.mandates.revoke", which);
  await as(carol, "coordinator.mandates.revoke", which);
  await use("cancel_run", { runId: second, reason: "It was allowed." });
  await decide("deny");

  // One granted by a credential that is gone since covers nothing either.
  await grant(thread, { ...request, runs: [second] }, { by: phone });
  await revoke(phone.id);
  await use("cancel_run", { runId: second, reason: "The phone allowed it." });
  await decide("deny");
  await mandates(thread);

  // A workflow named: each start needs no card, and what it started may be ended.
  const target = { workflowId: "wire-gate", vars: { topic: { slug: "started", title: "started" } } };
  const { result: hello } = await as(carol, "hello", HELLO, { quiet: true });
  const { workspaceId, instanceId } = hello.identity;
  const checked = await must("operator.preflight", {
    target: { workspaceId, instanceId },
    purpose: "workflow",
    ...target,
  });
  const { workflowVersion, expectedWorkflowRevision, expectedConfigGeneration } = checked;
  const command = { ...target, workflowVersion, expectedWorkflowRevision, expectedConfigGeneration };
  await grant(thread, {
    summary: "Start and end it.",
    tools: ["start_workflow", "cancel_run"],
    workflows: ["wire-gate"],
    maxActions: 3,
    expiresInMinutes: 30,
  });
  const before = new Set((await must("runs.list", {})).runs.map(({ id }) => id));
  await use("start_workflow", { command: { ...command, expectedWorkflowRevision: `sha256:${"0".repeat(64)}` } });
  await use("start_workflow", { command });
  const waits = ({ id, waitingOn }) => !before.has(id) && waitingOn !== undefined;
  const all = await daemon.until("runs.list", {}, ({ runs }) => runs.some(waits));
  const ours = all.result.runs.find(({ id }) => !before.has(id)).id;
  await daemon.until("inputs.list", { runId: ours }, ({ inputs }) => inputs.length > 0);
  await use("cancel_run", { runId: ours, reason: "It was a try." });
  await cancels(ours);
  await mandates(thread);
  await audit("a workflow allowed ahead");

  // What ends them all: a stop, and the end of the thread.
  await grant(thread, { ...request, runs: [second] });
  await as(robin, "coordinator.stop");
  await mandates(thread, { state: ["active"] });
  await as(carol, "coordinator.stop");
  await mandates(thread, { state: ["active"] });
  await grant(thread, { ...request, runs: [second] });
  await use("cancel_run", { runId: third, reason: "A card that nobody answers." });
  await as(carol, "coordinator.threads.close", { threadId: thread.threadId });
  await mandates(thread);
  await as(carol, "coordinator.mandates.list", {});
  await as(robin, "coordinator.mandates.list", {});
  await as(carol, "coordinator.actions.list", { threadId: thread.threadId, limit: 3 });
  for (const params of [{ state: "active" }, { state: ["gone"] }, { limit: 0 }, { limit: 1 }, { cursor: "x" }])
    await as(carol, "coordinator.mandates.list", params);

  // With none allowed the tool is not there, and what a configuration denies is not there either.
  await daemon.stop();
  const file = join(workspace, "orrery.config.yaml");
  const text = readFileSync(file, "utf8");
  for (const [name, more] of [
    ["no mandates", { mandates: { maxActions: 0 } }],
    ["nothing that ends or starts a run", { approvals: { run: "deny", mutate: "deny" } }],
    ["two actions for an hour", { mandates: { maxActions: 2, maxHours: 1 } }],
  ]) {
    writeFileSync(file, text);
    coordinatorWith(workspace, more);
    daemon = await start();
    const { thread: opened } = await daemon.must("coordinator.threads.open", {}, { as: carol.token });
    const { tools } = await daemon.must(
      "coordinator.tools.list",
      { threadId: opened.id },
      { as: carol.token, quiet: true },
    );
    daemon.record(
      `the tools with ${name}`,
      tools.map((tool) => tool.name),
    );
    const agent = agentOf(daemon, home, { threadId: opened.id, as: carol.token });
    await agent.use("request_mandate", { ...request, runs: [second] });
    await agent.use("request_mandate", { ...request, runs: [second], maxActions: 2, expiresInMinutes: 90 });
    await agent.use("cancel_run", { runId: second, reason: "May it?" });
    await daemon.stop();
  }
}
