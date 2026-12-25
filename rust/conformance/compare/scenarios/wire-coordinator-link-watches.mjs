/**
 * Watches on a linked daemon that is away for a while, or whose log moves while it is read, and what the turns they
 * start may do. A daemon asks every half a minute, and at once when it starts: so it is started again for each.
 * `wire-coordinator-link-watch-ends` takes `watched` from here.
 */
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { linked, prepare } from "./wire-coordinator-linked.mjs";
import { heardOf } from "./wire-coordinator-watches.mjs";
import { agentOf } from "./wire-coordinator.mjs";
import { enrollAt } from "./wire-remotes.mjs";

export const about =
  "watches on a linked daemon: lost and found, called off, a log that moves, and the turns they start";
export const env = everyFeature;
export { prepare };

/** What the scenarios of such watches do again and again, on whichever daemon runs then. */
async function helpers({ start, home, near, daemon: first, people }) {
  let daemon = first;
  let starting = first;
  const { builder } = near.daemons;
  const way = near.ways.builder;
  const { hostKeys } = near;
  const as = people.carol.token;
  const enroll = (id, name = "carol", more = {}) =>
    enrollAt(daemon, { id, purpose: "coordinator", hostKeys, ...more }, people[name].token);
  /** Between two lives of the daemon something changes. What was sent before is forgotten. */
  const restarted = async (change) => {
    await daemon.stop();
    await change?.();
    way.sent();
    starting = start();
    daemon = await starting;
  };
  const until = async (done) => {
    const end = Date.now() + 90_000;
    while (!(await done()) && Date.now() < end) await new Promise((next) => setTimeout(next, 200));
  };
  const get = async (threadId) =>
    (await daemon.call("coordinator.threads.get", { threadId, limit: 500 }, { as, quiet: true })).result.thread;

  /** A run there that waits, and a thread that watches it once the person approved the daemon for it. */
  const run = async (at = builder) => {
    const { runId } = (await at.call("runs.admit", { workflowId: "wire-gate", vars: {} })).result;
    await until(async () => (await at.call("runs.get", { runId })).result.run.status === "waiting");
    return runId;
  };
  const watch = async (title, runId, { on = "builder", ...more } = {}) => {
    const { id } = (await daemon.must("coordinator.threads.open", { title }, { as })).thread;
    const { use, decide } = agentOf(daemon, home, { threadId: id, as });
    await use("list_workflows", { daemon: on });
    await decide("approve");
    await use("watch_run", { daemon: on, runId, until: ["finished"], ...more });
    return id;
  };
  /** The thread once its watch is as it should be, and the turns that it started are over. */
  const once = async (step, threadId, done, turns = 0) => {
    const woken = (thread) => thread.turns.filter(({ cause, status }) => cause === "watch" && status !== "running");
    await until(async () => {
      const thread = await get(threadId);
      return done(thread.watches[0]) && woken(thread).length >= turns && thread.runningTurn === undefined;
    });
    const thread = await get(threadId);
    daemon.record(`${step}: the watch`, thread.watches);
    daemon.record(`${step}: the turns it started`, woken(thread).length);
  };
  /** Which events the builder was asked for since the daemon began. */
  const read = (step) => {
    const pages = way.said.splice(0).filter(({ method }) => method === "operator.page");
    const asked = pages.map(({ params: { collection, runId, cursor } }) =>
      JSON.stringify({ collection, runId, cursor }),
    );
    daemon.record(
      `${step}: what the builder was asked`,
      [...new Set(asked)].map((one) => JSON.parse(one)),
    );
  };
  const act = (tool, args) =>
    writeFileSync(
      join(home, "script"),
      `mcpcall ${JSON.stringify({ server: "orrery-coordinator", name: tool, arguments: args })}`,
    );
  for (const id of ["builder", "spare"]) await enroll(id);
  /** Also in the first moment of the daemon, when it asks the other one before it says that it is there. */
  const call = async (method, params) => (await starting).call(method, params, { as });
  const record = (step, value) => daemon.record(step, value);
  const stop = () => daemon.stop();
  return { enroll, restarted, until, get, run, watch, once, read, act, call, record, stop, daemon: () => daemon };
}

export const over = ({ state }) => state !== "armed";
/** The builder is asked for a page of a run's events. */
export const events = ({ method, params }) => method === "operator.page" && params.collection === "events";

export const watched = (context, play) =>
  linked(context, async (own) => play({ ...own, ...(await helpers(own)) }), ["builder", "spare"]);

export const session = (context) => watched(context, watching);

async function watching({
  home,
  near,
  restarted,
  until,
  get,
  run,
  watch,
  once,
  read,
  act,
  call,
  record,
  stop,
  daemon,
}) {
  const { builder } = near.daemons;
  const way = near.ways.builder;
  const heard = heardOf(home);

  // The daemon there cannot be reached: the watch says so, and that is no end of the run.
  const [lost, off] = [await run(), await run()];
  const found = await watch("Lost and found", lost);
  const called = await watch("Called off", off);
  await way.offline();
  for (const [step, id] of [
    ["the builder is away", found],
    ["it is away for another", called],
  ])
    await once(step, id, (one) => one.link?.state === "unreachable");
  const [{ id: watchId }] = (await get(called)).watches;
  await call("coordinator.watches.cancel", { threadId: called, watchId });
  await builder.call("runs.cancel", { runId: lost });
  await builder.call("runs.cancel", { runId: off });

  // It is back, and what happened meanwhile is told once. That turn asks nobody for a first use of another daemon.
  await restarted(async () => {
    await way.online();
    act("list_runs", { daemon: "spare" });
  });
  await once("the builder is back", found, over, 1);
  read("it is back");
  heard(daemon(), "it is back");
  record("the thread that was woken", await get(found));
  const pages = near.ways.spare.said.filter(({ method }) => method === "operator.page");
  record("what the spare was asked of", [...new Set(pages.map(({ params }) => params.collection))]);
  await once("the builder is back for the one called off", called, over);
  await call("coordinator.actions.list", { threadId: found });

  // In such a turn a daemon that was approved is read, and not changed.
  const [second, third] = [await run(), await run()];
  const reads = await watch("Reads", second);
  const changes = await watch("Changes", third);
  for (const [tool, args, id, runId] of [
    ["list_workflows", { daemon: "builder" }, reads, second],
    ["cancel_run", { daemon: "builder", runId: third, reason: "Not needed." }, changes, third],
  ]) {
    await restarted(async () => {
      act(tool, args);
      await builder.call("runs.cancel", { runId });
    });
    await once(`a turn that asks for ${tool}`, id, over, 1);
    record(`the thread of ${tool}`, await get(id));
  }

  // The log there moves under each page: nothing is told of it, and no watch is set by it.
  const moving = await run();
  const moved = await watch("Moving", moving);
  const other = await run();
  await restarted(() => way.offline());
  await once("the builder is away again", moved, (one) => one.link?.state === "unreachable");
  await restarted(async () => {
    await builder.call("runs.cancel", { runId: moving });
    await way.online();
    way.change = (seen, body) => {
      if (events(seen)) body.result = { ...body.result, items: [], restartRequired: true };
      return body;
    };
  });
  await until(() => way.said.filter(events).length >= 4);
  read("the log moves");
  await watch("Set while it moves", other);
  await once("the log moves", moved, () => true);
  act("list_runs", { daemon: "here", limit: 1 });
  await restarted(() => (way.change = undefined));
  await once("the log is still", moved, over, 1);
  await stop();
}
