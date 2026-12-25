/**
 * Daemons the coordinator is linked with: whose link it is, the first use a person approves, reads of one
 * and of all, and what is refused. The other daemons are the TypeScript
 * ones both times.
 */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf, withWorkflows } from "./wire-auth.mjs";
import { agentOf } from "./wire-coordinator.mjs";
import { prepareHeard } from "./wire-coordinator-watches.mjs";
import { configured, endOf, enrollAt, neighbours } from "./wire-remotes.mjs";

export const about = "linked daemons: listing, first use, reads of one and of all, refusals";
export const env = everyFeature;
/** All but the links. */
export const withoutLinks = Object.fromEntries(
  Object.entries(everyFeature).map(([name, features]) => [
    name,
    features
      .split(",")
      .filter((feature) => feature !== "coordinator-remote")
      .join(","),
  ]),
);

export function prepare(workspace, home) {
  withWorkflows(workspace);
  prepareHeard(workspace, home);
}

/** The links go into the coordinator's part of the configuration. */
export function link(workspace, ids) {
  const file = join(workspace, "orrery.config.yaml");
  const text = readFileSync(file, "utf8").replace(/\n {2}linkedDaemons: .*$/m, "");
  writeFileSync(file, text.replace(/^coordinator:\n/m, `coordinator:\n  linkedDaemons: ${JSON.stringify(ids)}\n`));
}

/** Daemons to be linked with, a run that waits at the first two, the people here and their threads. */
export async function linked(context, play, names = ["builder", "spare", "older"]) {
  const { workspace, home, start } = context;
  const near = await neighbours(workspace, names);
  try {
    configured(workspace, { remotes: near.remotes });
    link(workspace, names);
    const waiting = async (daemon) => {
      const { runId } = (await daemon.call("runs.admit", { workflowId: "wire-gate", vars: {} })).result;
      for (;;) {
        const { result } = await daemon.call("runs.get", { runId });
        if (result.run.status === "waiting") return runId;
        await new Promise((next) => setTimeout(next, 100));
      }
    };
    const there = await waiting(near.daemons.builder);
    if (near.daemons.spare) await waiting(near.daemons.spare);
    const daemon = await start();
    const { record } = daemon;
    const { issue, revoke } = credentialsOf(daemon, env);
    const audit = auditOf(daemon);
    const people = {
      carol: await issue("carol", { preset: "owner" }),
      robin: await issue("robin", { preset: "owner" }),
    };
    const as = (name, method, params = {}, more = {}) =>
      daemon.call(method, params, { as: people[name].token, ...more });
    const listed = async (step, who = ["carol"]) => {
      for (const name of who) {
        const { result, error } = await as(name, "coordinator.daemons.list", {}, { quiet: true });
        record(`${step}: the daemons of ${name}`, result ?? error);
      }
    };
    const thread = async (name, title) => {
      const { id } = (await daemon.must("coordinator.threads.open", { title }, { as: people[name].token })).thread;
      return { id, ...agentOf(daemon, home, { threadId: id, as: people[name].token }) };
    };
    const { hostKeys } = near;
    const enroll = async (id, name = "carol", more = {}) => {
      const { ok } = await enrollAt(daemon, { id, purpose: "coordinator", hostKeys, ...more }, people[name].token);
      if (!ok) throw new Error(`${id} should have been enrolled`);
    };
    await play({ ...context, near, daemon, there, people, revoke, audit, as, listed, thread, enroll });
    endOf(workspace, daemon.record);
  } finally {
    await near.close();
  }
}

export const session = (context) => linked(context, reading);

async function reading({
  start,
  workspace,
  home,
  near,
  daemon: first,
  there,
  people,
  audit,
  as,
  listed,
  thread,
  enroll,
}) {
  let daemon = first;
  const { record } = daemon;
  const way = near.ways.builder;
  const mine = await thread("carol", "Links");
  const { use, decide } = mine;

  // Nobody enrolled them, so none is asked anything.
  await listed("not enrolled", ["carol", "robin"]);
  await use("list_runs", { daemon: "builder" });
  await use("list_runs", { daemon: "all" });
  for (const [name, one] of Object.entries(near.ways)) record(`what the ${name} was sent`, one.sent());

  // A link is whose enrolled it. Its first use in a thread is asked for, and names the store that is there.
  for (const id of ["builder", "spare", "older"]) await enroll(id);
  await listed("enrolled", ["carol", "robin"]);
  record("what the builder was sent for the list", way.sent());
  await use("list_runs", { daemon: "all" });
  await use("list_runs", { daemon: "builder" });
  await use("list_runs", { daemon: "builder" });
  const cards = (await as("carol", "coordinator.actions.list", { threadId: mine.id, status: ["proposed"] })).result;
  for (const { id: actionId } of cards.actions.slice(1))
    await as("carol", "coordinator.actions.decide", { threadId: mine.id, actionId, decision: "deny" });
  await decide("approve");
  record("what the builder was sent once it was approved", way.sent());
  await use("list_runs", { daemon: "builder" });
  await use("list_steps", { daemon: "builder", runId: there });
  await use("list_steps", { daemon: "builder", runId: "run_none" });
  await use("list_steps", { daemon: "builder", runId: there });
  await use("list_workflows", { daemon: "builder" });
  await use("list_runs", { daemon: "here", limit: 1 });
  await use("list_runs", { daemon: "all", limit: 1 });
  record("what the builder was sent to read", way.sent());

  // No change goes there, no answer, and nothing to a daemon that is not linked.
  await use("cancel_run", { daemon: "builder", runId: there, reason: "Not needed." });
  await use("respond_to_approval", { daemon: "builder", runId: there, requestId: "hi_none", optionId: "ship" });
  await use("start_workflow", { daemon: "builder", command: { workflowId: "wire-gate", vars: {} } });
  await use("open_workflow_draft", { daemon: "builder", workflowId: "wire-gate" });
  await use("memory_propose", { daemon: "builder", text: "The builder is slow." });
  for (const params of [
    { daemon: "elsewhere" },
    { daemon: 7 },
    { daemon: "" },
    { daemon: "all", cursor: "c1" },
    { daemon: "builder", target: { workspaceId: "x", instanceId: "y" } },
  ])
    await use("list_runs", params);
  await use("list_steps", { daemon: "all", runId: there });
  await use("cancel_run", { daemon: "all", runId: there, reason: "Not needed." });
  await use("list_daemons");
  record("what the builder was sent of all that", way.sent());
  await audit("reads of a linked daemon");

  // Another person's thread has none of it, until they enroll it themselves: then it is no longer carol's.
  const his = await thread("robin", "Robin's");
  await his.use("list_runs", { daemon: "builder" });
  await his.use("list_runs", { daemon: "all" });
  await his.use("cancel_run", { daemon: "builder", runId: there, reason: "Not needed." });
  await his.use("watch_run", { daemon: "builder", runId: there, until: ["finished"] });
  await his.use("list_daemons");
  record("what the builder was sent for robin", way.sent());
  const second = await thread("carol", "Another");
  await second.use("list_runs", { daemon: "spare" });
  await enroll("spare", "robin");
  await second.decide("approve");
  await second.use("list_runs", { daemon: "spare" });
  await enroll("spare");
  await audit("robin and the links");
  await daemon.stop();

  // Linked no more, or with links turned off.
  link(workspace, ["spare"]);
  daemon = await start();
  await daemon.call("coordinator.daemons.list", {}, { as: people.carol.token });
  const last = agentOf(daemon, home, { threadId: second.id, as: people.carol.token });
  await last.use("list_runs", { daemon: "builder" });
  await daemon.stop();
  daemon = await start({ env: withoutLinks });
  await daemon.call("coordinator.daemons.list", {}, { as: people.carol.token });
  const { result } = await daemon.call("hello", HELLO, { as: people.carol.token, quiet: true });
  daemon.record(
    "what is offered without links",
    result.methods.filter((method) => method.startsWith("coordinator.")),
  );
  const off = agentOf(daemon, home, { threadId: second.id, as: people.carol.token });
  await off.use("list_runs", { daemon: "spare" });
  await daemon.stop();
}
