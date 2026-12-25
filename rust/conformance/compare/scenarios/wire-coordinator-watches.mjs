/** Runs the coordinator watches: the turns they start and what those may do, and how a watch ends. */
import { appendFileSync, existsSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { everyFeature } from "../features.mjs";
import { auditOf, credentialsOf } from "./wire-auth.mjs";
import { agentOf, prepare as withAgent } from "./wire-coordinator.mjs";

export const about = "coordinator watches: turns by themselves, what they may do, cancelled, caught up after a restart";
export const env = everyFeature;

/** Beside the home that is compared: the agent and the daemon make up ids of their own for what they say. */
const logOf = (home) => join(dirname(home), "heard");

/** The coordinator's agent, which also keeps a log of all that the daemon starts it with and tells it. */
export function prepareHeard(workspace, home) {
  rmSync(logOf(home), { force: true });
  withAgent(workspace, home);
  const claude = join(home, "claude");
  const text = readFileSync(claude, "utf8");
  writeFileSync(claude, text.replace("STAND_IN_INIT_SDK=1", `STAND_IN_LOG='${logOf(home)}' $&`));
}
export const prepare = prepareHeard;

/** Records what the agent was told since the last time: the daemon's own words around the person's. */
export function heardOf(home) {
  let at = 0;
  return (daemon, step) => {
    const file = logOf(home);
    const lines = existsSync(file) ? readFileSync(file, "utf8").split("\n").filter(Boolean) : [];
    const all = lines.slice(at).map((line) => JSON.parse(line));
    at = lines.length;
    const said = all.filter((line) => line.in?.type === "user").map((line) => line.in.message.content);
    daemon.record(`what the agent was told: ${step}`, said);
    // An agent that begins anew is given its tools: the coordinator's own, and none beside them.
    const given = all.filter((line) => line.sdkTools).map((line) => line.sdkTools);
    if (given.length) daemon.record(`what the agent was given: ${step}`, given);
  };
}

export async function session({ start, home, workspace }) {
  let daemon = await start();
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const carol = await issue("carol", { preset: "owner" });
  const phone = await issue("carol", { preset: "owner" });
  const robin = await issue("robin", { preset: "owner" });
  const as = (who, method, params = {}, more = {}) => daemon.call(method, params, { as: who.token, ...more });
  const must = (method, params = {}) => daemon.must(method, params, { as: carol.token });
  const gated = async (slug) => {
    const { runId } = await must("runs.start", { workflowId: "wire-gate", vars: { topic: { slug, title: slug } } });
    const { result } = await daemon.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0);
    return { runId, requestId: result.inputs[0].id };
  };
  const { thread } = await must("coordinator.threads.open", { title: "Watches" });
  const threadId = thread.id;
  let agent = agentOf(daemon, home, { threadId, as: carol.token });
  const heard = heardOf(home);
  const get = async () =>
    (await as(carol, "coordinator.threads.get", { threadId, limit: 500 }, { quiet: true })).result;
  const view = async (step) => {
    const { watching, watches, notifications, lastNotification } = (await get()).thread;
    daemon.record(`its watches: ${step}`, { watching, watches, notifications, lastNotification });
    return watches;
  };
  const until = async (done) => {
    for (const end = Date.now() + 60_000; Date.now() < end && !(await done());)
      await new Promise((next) => setTimeout(next, 100));
  };
  const ended = async ({ runId }) =>
    (await get()).thread.watches.every((watch) => watch.runId !== runId || watch.state !== "armed");
  /** The turns that watches started, once there are `count` of them and all have ended. */
  const woken = async (count, step) => {
    const of = async () => (await get()).thread.turns.filter(({ cause }) => cause === "watch");
    await until(async () => {
      const turns = await of();
      return turns.length >= count && turns.every(({ status }) => status !== "running");
    });
    daemon.record(
      `turns by themselves: ${step}`,
      (await of()).map(({ status }) => status),
    );
    await agent.ended();
    heard(daemon, step);
  };
  const act = (tool, args) =>
    agent.script(`mcpcall ${JSON.stringify({ server: "orrery-coordinator", name: tool, arguments: args })}`);

  const [first, second, third] = [await gated("first"), await gated("second"), await gated("third")];
  const one = { runId: first.runId, until: ["finished"] };

  // What is no watch.
  for (const wrong of [
    { until: [] },
    { until: ["whenever"] },
    { runId: "run_none" },
    { off: true, runId: "run_none" },
    { daemon: "box" },
    { until: undefined },
  ])
    await agent.use("watch_run", { ...one, ...wrong });
  const { result: done } = await as(carol, "runs.list", {}, { quiet: true });
  const finished = done.runs.find(({ status }) => status === "succeeded").id;
  await agent.use("watch_run", { ...one, runId: finished });
  await view("none yet");

  // One watch for each run. It is turned off, and set again.
  await agent.use("watch_run", { ...one, daemon: "here" });
  await agent.use("watch_run", one);
  await agent.use("watch_run", { runId: first.runId, off: true });
  await agent.use("watch_run", { runId: first.runId, off: true });
  await agent.use("watch_run", one);
  await agent.use("watch_run", { runId: second.runId, until: ["step-change", "needs-attention"] });
  await view("two");
  await as(carol, "coordinator.threads.list", {});
  heard(daemon, "watches set");

  // The end of a run starts one turn, and in it nothing is changed without a mandate.
  act("cancel_run", { runId: third.runId, reason: "It was next." });
  await must("inputs.answer", { ...first, optionId: "ship" });
  await woken(1, "the run ended");
  await view("one fired");
  // Of a cancelled run one step changes, once: more changes would come in as many turns as time makes of them.
  // The run ends a moment later. In a turn that waits both are there before the next one starts.
  const turnId = await agent.say("Work slowly.", "slow");
  await until(() => readFileSync(logOf(home), "utf8").trim().split("\n").at(-1).includes("Work slowly."));
  await must("runs.cancel", { runId: second.runId });
  await until(() => ended(second));
  act("request_mandate", {
    summary: "More.",
    tools: ["cancel_run"],
    runs: [third.runId],
    maxActions: 1,
    expiresInMinutes: 5,
  });
  await as(carol, "coordinator.cancelTurn", { threadId, turnId });
  await woken(2, "a step was cancelled");
  await agent.use("list_steps", { runId: second.runId });
  await as(carol, "coordinator.actions.list", { threadId });
  const shown = await view("both");
  await audit("turns by themselves");

  // A person ends a watch, and only the thread's own.
  await agent.use("watch_run", { runId: third.runId, until: ["step-change"] });
  const watch = (await view("a third")).find(({ runId }) => runId === third.runId);
  await as(robin, "coordinator.watches.cancel", { threadId, watchId: watch.id });
  await as(carol, "coordinator.watches.cancel", { threadId, watchId: "wch_unknown" });
  await as(carol, "coordinator.watches.cancel", { threadId, watchId: watch.id });
  await as(carol, "coordinator.watches.cancel", { threadId, watchId: watch.id });
  await as(carol, "coordinator.watches.cancel", { threadId, watchId: shown[0].id });
  await view("one cancelled");

  // Ten notices in a while, no more.
  const links = [undefined, { kind: "run", id: third.runId }, { kind: "run", id: "run_none" }, { kind: "x", id: "y" }];
  for (const link of links) await agent.use("notify_user", { title: "Look", body: "At this.", link });
  for (const title of ["", "x".repeat(500)]) await agent.use("notify_user", { title });
  for (let count = 0; count < 9; count++) await agent.use("notify_user", { title: `Notice ${count}` });
  await view("notices");

  // The credential that asked for a watch is gone when the run ends: no turn.
  const phones = agentOf(daemon, home, { threadId, as: phone.token });
  await phones.use("watch_run", { runId: third.runId, until: ["finished"] });
  await revoke(phone.id);
  await must("inputs.answer", { ...third, optionId: "ship" });
  await daemon.until("runs.get", { runId: third.runId }, ({ run }) => run.status === "succeeded");
  // No turn says that the watch has ended.
  await until(() => ended(third));
  await agent.ended();
  await agent.use("list_runs", { limit: 1 });
  await view("the phone's");

  // A run that ends while no daemon is there wakes the thread once, at the next start.
  const fourth = await gated("fourth");
  const fifth = await gated("fifth");
  await agent.use("watch_run", { runId: fourth.runId, until: ["finished"] });
  await agent.use("watch_run", { runId: fifth.runId, until: ["finished"] });
  heard(daemon, "before the stop");
  await daemon.stop();
  const log = join(workspace, ".orrery", "runs", `${fourth.runId}.jsonl`);
  const last = JSON.parse(readFileSync(log, "utf8").trim().split("\n").at(-1));
  const event = { type: "run.completed", payload: { outcome: "failure" }, runId: fourth.runId };
  const id = "evt_01HZZZZZZZZZZZZZZZZZZZZZZZ";
  appendFileSync(log, `${JSON.stringify({ ...event, id, seq: last.seq + 1, at: new Date().toISOString() })}\n`);
  act("notify_user", { title: "It failed" });
  daemon = await start();
  agent = agentOf(daemon, home, { threadId, as: carol.token });
  await woken(3, "caught up");
  await view("after the restart");

  // The end of the thread ends its watches.
  await as(carol, "coordinator.threads.close", { threadId });
  await view("closed");
  await as(carol, "coordinator.watches.cancel", { threadId, watchId: watch.id });
  await daemon.stop();
}
