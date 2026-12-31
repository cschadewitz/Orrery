/**
 * What the coordinator does about runs once its person says yes: starts and requests under the guards that were
 * shown, answers and corrections of what a run asks, and each thing that it may never answer.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { encodeElicitationAnswer } from "../../../../packages/protocol/dist/index.js";
import { everyFeature } from "../features.mjs";
import { auditOf, credentialsOf, paused } from "./wire-auth.mjs";
import { agentOf, answerOf, prepare as withAgent } from "./wire-coordinator.mjs";
import { prepare as revisable } from "./wire-revisions.mjs";

export const about =
  "the coordinator's starts, requests, answers and corrections, each allowed once and made as its person";
export const env = everyFeature;

const SCRIPTED = fileURLToPath(new URL("../../../../packages/testing/dist/scripted-agent/main.js", import.meta.url));

/** A run whose agent asks its person while it works: for leave, and for a choice. */
const asks = (kind) => ({
  type: "agent",
  agent: { id: "asker" },
  prompt: "Ask first.",
  produces: [{ kind, name: kind, path: `.orrery/asked/${kind}.md` }],
});
const ASKING = {
  id: "wire-asking",
  name: "Wire asking",
  version: "1",
  start: "start",
  nodes: { start: { type: "start" }, leave: asks("leave"), choice: asks("choice"), done: { type: "end" } },
  edges: [
    { from: "start", to: "leave" },
    { from: "leave", to: "choice" },
    { from: "choice", to: "done" },
  ],
};
const FORM = {
  message: "Which colour?",
  requestedSchema: {
    type: "object",
    properties: { colour: { type: "string", title: "Colour", enum: ["red", "blue"] } },
    required: ["colour"],
  },
};

export function prepare(workspace, home) {
  withAgent(workspace, home);
  revisable(workspace);
  writeFileSync(join(workspace, "wire-asking.yaml"), JSON.stringify(ASKING));
  const kinds = {
    leave: [{ askPermission: true, permissionPath: "/elsewhere/leave.md", body: "Allowed." }],
    choice: [{ elicit: FORM, body: "Answered: {answer}" }],
  };
  const asker = {
    id: "asker",
    command: process.execPath,
    args: [SCRIPTED],
    env: { ORRERY_PLAYBOOK_JSON: JSON.stringify({ kinds }) },
  };
  const file = join(workspace, "orrery.config.yaml");
  const text = readFileSync(file, "utf8")
    .replace(/^workflows:\n/m, `workflows:\n  - ${join(workspace, "wire-asking.yaml")}\n`)
    .replace(/^agents:\n/m, `agents:\n  - ${JSON.stringify(asker)}\n`);
  writeFileSync(file, text);
}

export async function session({ start, home, record }) {
  const daemon = await start();
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const carol = await issue("carol", { preset: "owner" });
  const everything = { workflows: "*", runs: "all" };
  const talker = await issue("robin", { permissions: ["coordinator.use", "runs.read"], scope: everything });
  const as = (who, method, params = {}, more = {}) => daemon.call(method, params, { as: who.token, ...more });
  const must = (method, params = {}) => daemon.must(method, params, { as: carol.token });
  const thread = async (who, title) => {
    const { thread: opened } = await daemon.must("coordinator.threads.open", { title }, { as: who.token });
    return { threadId: opened.id, ...agentOf(daemon, home, { threadId: opened.id, as: who.token }) };
  };
  const { threadId, use, decide } = await thread(carol, "Acts");
  const acts = async () => (await must("coordinator.actions.list", { threadId })).actions;
  const newest = async () => (await acts()).toSorted((a, b) => (a.proposedAt < b.proposedAt ? 1 : -1))[0];
  const settled = (runId) => paused(daemon, runId);
  const events = async (step, runId, types) => {
    const { result } = await as(carol, "runs.events", { runId, limit: 500 }, { quiet: true });
    record(
      step,
      result.events.filter(({ type }) => types.includes(type)).map(({ type, payload }) => ({ type, payload })),
    );
  };

  // What there is to start, as the person may see it; who may start nothing is not offered it.
  const vars = { topic: { slug: "acts", title: "Acts" } };
  const launch = { purpose: "workflow", workflowId: "wire-gate", vars };
  const checked = answerOf(await use("preflight_launch", launch));
  await use("preflight_launch", { ...launch, workflowId: "none" });
  await use("list_launch_choices", {});
  await use("get_admission", { operationId: "retry_none" });
  const robin = await thread(talker, "Robin's");
  const { result: offered } = await as(talker, "coordinator.tools.list", { threadId: robin.threadId }, { quiet: true });
  record(
    "what a coordinator has whose person may only read",
    offered.tools.map(({ name }) => name),
  );
  await robin.use("preflight_launch", launch);
  await robin.use("start_workflow", { command: { workflowId: "wire-gate", vars } });

  // Started once, under what was approved, with the thread and the action in the run's own record.
  const { target, workflowVersion, expectedWorkflowRevision, expectedConfigGeneration } = checked;
  const guards = { workflowVersion, expectedWorkflowRevision, expectedConfigGeneration };
  const command = { workflowId: "wire-gate", ...guards, vars };
  await use("start_workflow", { command });
  const card = await newest();
  await as(carol, "coordinator.actions.decide", {
    threadId,
    actionId: card.id,
    decision: "approve",
    argsDigest: `sha256:${"0".repeat(64)}`,
  });
  await decide("approve");
  await as(carol, "coordinator.actions.decide", {
    threadId,
    actionId: card.id,
    decision: "approve",
    argsDigest: card.argsDigest,
  });
  const started = async () => (await must("runs.list", { limit: 1 })).runs[0].id;
  const first = await started();
  await settled(first);
  await as(carol, "runs.get", { runId: first });
  await events("the start of the run", first, ["run.created"]);
  const retry = { idempotencyKey: `coordinator:${card.id}` };
  const { result: replayed } = await as(carol, "operator.admitRun", { target, command, retry });
  // Its person reads it, and to another who may start runs there is no such admission.
  const starts = ["runs.read", "workflows.read", "runs.start", "coordinator.use"];
  const dana = await thread(await issue("dana", { permissions: starts, scope: everything }), "Dana's");
  const { operationId } = replayed ?? {};
  for (const agent of [{ use }, dana]) await agent.use("get_admission", { operationId: operationId ?? "none" });
  await use("start_workflow", { command: { ...command, expectedWorkflowRevision: `sha256:${"0".repeat(64)}` } });
  await decide("approve");
  await use("start_workflow", { command: { ...command, expectedConfigGeneration: "stale" } });
  await decide("deny", { note: "Look again." });

  // Neither the model nor a caller says that it was the coordinator; another daemon may say whose it was.
  const { workspaceId } = target;
  const forged = { workspaceId, threadId, actionId: "act_forged" };
  const linked = { workspaceId: "00000000-0000-4000-8000-000000000001", threadId, actionId: "act_linked" };
  await use("start_workflow", { command: { ...command, coordinator: forged } });
  for (const coordinator of [forged, linked, { ...linked, attribution: "verified" }]) {
    const key = { idempotencyKey: `stated-${coordinator.actionId}` };
    await as(carol, "operator.admitRun", { target, command: { ...command, coordinator }, retry: key });
    await as(carol, "runs.admit", { ...command, coordinator, ...key });
  }
  const told = await started();
  await settled(told);
  await events("a run that another daemon's coordinator asked for", told, ["run.created"]);

  // A request is submitted the same way.
  const request = { ...command, title: "Tidy up", body: "Sweep the floor." };
  await use("submit_request", { command: request });
  await decide("approve");
  // Today's daemon makes this run and then cannot bind its first start to an actor who acts through
  // the coordinator: the request stays behind as one to reconcile, and the run never starts.
  const third = await started();
  await as(carol, "runs.get", { runId: third });
  await as(carol, "requests.admissions", {});
  await events("the start of the request's run", third, ["run.created", "run.started"]);
  await use("submit_request", { command: { ...request, title: "" } });
  await audit("starts");

  // An answer is shown with what was asked, and made as the person who allows it.
  const asked = async (runId) => {
    const { result } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return result.inputs[0];
  };
  const answer = ({ runId, stepRunId, id: requestId }, optionId, more = {}) =>
    use("respond_to_approval", {
      decision: { lifetime: "durable", runId, stepRunId, requestId, optionId, resume: false, ...more },
    });
  const one = await asked(first);
  await answer(one, "perhaps");
  await answer(one, "ship", { always: { decision: "allow", previewRef: "x" } });
  await answer({ ...one, id: "hi_none" }, "ship");
  await use("respond_to_approval", { decision: { lifetime: "durable" }, pending: { inputId: one.id } });
  await answer(one, "ship", { note: "It is ready." });
  await as(carol, "coordinator.actions.list", { threadId, status: ["proposed"] });
  await decide("approve");
  await events("the answer", first, ["human.answered", "run.resumed", "run.succeeded"]);
  await answer(one, "ship");

  // Answered by its person while the card waited: the card answers nothing.
  const two = await asked(told);
  await answer(two, "ship");
  await must("inputs.answer", { runId: told, requestId: two.id, optionId: "hold", resume: false });
  await decide("approve");
  await events("the person's own answer", told, ["human.answered"]);

  // Taken on again, which is asked for too.
  await use("resume_run", { runId: first });
  await decide("approve");
  await daemon.until("runs.get", { runId: first }, ({ run }) => run.status === "succeeded");
  await use("resume_run", { runId: "run_none" });
  await decide("approve");
  await use("resume_run", { runId: told });
  await decide("deny");
  await audit("answers");

  // A correction is bound to the state that it corrects.
  const { runId: fourth } = await must("runs.start", { workflowId: "revisable", vars: { who: "carol" } });
  const { revision, ...gate } = await asked(fourth);
  await answer(gate, "changes");
  const text = { kind: "text", text: "Blue, please." };
  const correct = (target, more = {}) =>
    use("revise_input", { command: { target, payload: text, actionId: "changes", ...more } });
  await correct({ ...revision.target, expectedRevision: "stale" });
  await correct(revision.target, { actionId: "go" });
  await correct(revision.target);
  await must("inputs.answer", { runId: fourth, requestId: gate.id, optionId: "go", resume: false });
  await decide("approve");
  const { runId: fifth } = await must("runs.start", { workflowId: "revisable", vars: { who: "robin" } });
  const next = await asked(fifth);
  await correct(next.revision.target);
  await decide("approve");
  await events("the correction", fifth, ["human.answered", "input.revised", "revision.recorded"]);
  await as(carol, "inputs.list", { runId: fifth });

  // Leave to do something is the person's alone to give; a question is answered while it is still open.
  const { runId: sixth } = await must("runs.admit", { workflowId: "wire-asking", vars: {}, idempotencyKey: "asking" });
  const leave = await asked(sixth);
  const live = (input, optionId) =>
    use("respond_to_approval", { decision: { lifetime: "live", live: input.live.target, optionId } });
  await answer(leave, leave.options[0].id);
  await live(leave, leave.options[0].id);
  await must("inputs.answer", { runId: sixth, requestId: leave.id, optionId: "allow", live: leave.live.target });
  const isOpen = ({ inputs }) => inputs.some(({ id }) => id !== leave.id);
  const { result: open } = await daemon.until("inputs.list", { runId: sixth }, isOpen);
  const question = open.inputs.find(({ id }) => id !== leave.id);
  const blue = encodeElicitationAnswer({ action: "accept", content: { colour: "blue" } });
  await live({ live: { target: { ...question.live.target, turnId: "turn_none" } } }, blue);
  await live(question, encodeElicitationAnswer({ action: "accept", content: { colour: "green" } }));
  await live(question, blue);
  await as(carol, "coordinator.actions.list", { threadId, status: ["proposed"] });
  await decide("approve");
  await daemon.until("runs.get", { runId: sixth }, ({ run }) => run.status === "succeeded");
  await events("what the agent was answered", sixth, ["human.requested", "human.answered"]);
  await live(question, blue);

  // Its person's credential goes while a card waits.
  await use("cancel_run", { runId: told, reason: "Not needed." });
  const last = await newest();
  await revoke(carol.id);
  const again = await issue("carol", { preset: "operator" });
  await as(again, "coordinator.actions.decide", {
    threadId,
    actionId: last.id,
    decision: "approve",
    argsDigest: last.argsDigest,
  });
  await daemon.call("runs.get", { runId: told });
  await audit("corrections, leave and a question");
  await daemon.stop();
}
