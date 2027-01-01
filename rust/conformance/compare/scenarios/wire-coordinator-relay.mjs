/**
 * The app's relay: a person's own computer, whose daemon this one cannot dial, reached by the coordinator
 * over the socket the app holds open. The app is played here, and the daemon of its computer is the
 * TypeScript one both times.
 */
import { randomUUID } from "node:crypto";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { startTestDaemon } from "../../../../packages/testing/dist/two-daemons.js";
import { everyFeature } from "../features.mjs";
import { GATED, HELLO, auditOf, credentialsOf } from "./wire-auth.mjs";
import { agentOf, prepare } from "./wire-coordinator.mjs";

export { prepare };
export const about =
  "the app's relay: offering it, reads and starts through it, what the app may answer, its credential";
export const env = everyFeature;

/**
 * What the daemon on the person's computer has turned on. With peers on too, it reads the credential it gives
 * out as good for more than reading, which the other one then refuses.
 */
const ON_THE_LAPTOP = { ORRERY_EXPERIMENTAL: "coordinator", ORRERY_INCUBATING: "coordinator-remote" };

/** The daemon on the person's computer, with a run that waits. */
async function laptopOf() {
  const laptop = await startTestDaemon({
    name: "laptop",
    env: ON_THE_LAPTOP,
    config: JSON.stringify({ version: 1, workflows: ["wire-gate.yaml"], templates: [], humanInput: { mode: "pause" } }),
    prepare: (dir) => writeFileSync(join(dir, "wire-gate.yaml"), JSON.stringify(GATED["wire-gate"])),
  });
  const ask = async (method, params, as) => {
    const { ok, result, error } = await laptop.call(method, params, as);
    if (!ok) throw new Error(`${method} on the laptop: ${error.code} ${error.message}`);
    return result;
  };
  const { workspaceId, instanceId } = (await ask("hello", HELLO)).identity;
  const { runId } = await ask("runs.admit", { workflowId: "wire-gate", vars: {} });
  for (;;) {
    if ((await ask("runs.get", { runId })).run.status === "waiting") break;
    await new Promise((next) => setTimeout(next, 100));
  }
  return { ...laptop, ask, runId, target: { workspaceId, instanceId } };
}

/** The app on one socket. It asks the laptop what it is asked, unless `app.instead` says something else. */
async function appOf(daemon, step, { token, laptop, credential }) {
  const headers = { authorization: `Bearer ${token}` };
  const socket = await daemon.socket(step, { headers });
  const app = { socket, asked: [], held: [], starts: [], credential, instead: undefined };
  let at = 0;
  let sent = 0;
  app.result = (params) => {
    const id = `result ${++sent}`;
    socket.send({ kind: "request", id, method: "coordinator.relay.result", params });
    return socket.wait((message) => message.id === id);
  };
  const answer = async ({ relay, call, method, params }) => {
    app.asked.push(method);
    if (method === "coordinator.relay.start") app.starts.push(params);
    const own = await app.instead?.({ relay, call, method, params });
    if (own === "nothing") return app.held.push({ relay, call });
    const { ok, result, error } = own ?? (await laptop.call(method, params, app.credential));
    const outcome = ok ? { outcome: "ok", result } : { outcome: "error", error };
    return app.result({ relay, call, ...outcome });
  };
  const timer = setInterval(() => {
    while (at < socket.messages.length) {
      const message = socket.messages[at++];
      if (message.method === "coordinator.relay.call") void answer(message.params);
    }
  }, 5);
  app.offer = async (name, params) => {
    const { ok, result, error } = await socket.request(randomUUID(), "coordinator.relay.offer", params);
    daemon.record(name, ok ? result : error);
    return result?.relay?.daemon;
  };
  /** Which methods came down the relay since the last look: how often depends on when it last looked itself. */
  app.said = (name) => daemon.record(name, [...new Set(app.asked.splice(0))].sort());
  app.close = () => {
    clearInterval(timer);
    socket.close();
  };
  return app;
}

export async function session({ start, home }) {
  const laptop = await laptopOf();
  try {
    await relaying({ start, home, laptop });
  } finally {
    await laptop.close();
  }
}

async function relaying({ start, home, laptop }) {
  const { target } = laptop;
  let daemon = await start();
  const { record } = daemon;
  const { issue, revoke } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const people = {};
  for (const [name, principal, options] of [
    ["carol", "carol", { preset: "owner" }],
    ["phone", "carol", { preset: "owner" }],
    ["robin", "robin", { preset: "owner" }],
    ["operator", "operator", { preset: "operator" }],
    ["talker", "talker", { permissions: ["coordinator.use"], scope: { workflows: "*", runs: "all" } }],
  ])
    people[name] = await issue(principal, options);
  const as = (name, method, params = {}, more = {}) => daemon.call(method, params, { as: people[name].token, ...more });
  const { result: hello } = await as("carol", "hello", HELLO, { quiet: true });
  const { workspaceId } = hello.identity;
  const listed = async (step) => {
    const names = { carol: "carol", robin: "robin" };
    for (const name of Object.keys(names)) {
      const { result, error } = await as(name, "coordinator.daemons.list", {}, { quiet: true });
      record(`${step}: the daemons of ${name}`, result ?? error);
    }
  };

  // Only on a socket, only by who may talk to the coordinator, and only of another daemon than this.
  const offer = { target, name: "Laptop" };
  for (const name of ["carol", "operator"]) {
    await as(name, "coordinator.relay.offer", offer);
    await as(name, "coordinator.relay.result", {
      relay: `app-${"0".repeat(12)}`,
      call: randomUUID(),
      outcome: "ok",
      result: {},
    });
  }
  const { issued } = await laptop.ask("coordinator.relay.credential", { coordinator: workspaceId });
  const to = { laptop, credential: issued.token };
  const nobody = await appOf(daemon, "an operator's app", { token: people.operator.token, ...to });
  await nobody.offer("an operator offers", offer);
  nobody.close();
  const app = await appOf(daemon, "carol's app", { token: people.carol.token, ...to });
  for (const [step, params] of [
    ["this daemon itself", { target: { workspaceId, instanceId: target.instanceId }, name: "Laptop" }],
    ["a name with marks", { target, name: "<b>Laptop</b>" }],
    ["no name", { target }],
    ["no target", { name: "Laptop" }],
    ["a target of another kind", { target: { workspaceId: "x", instanceId: "y" }, name: "Laptop" }],
    ["nothing, before anything was", { withdraw: true }],
  ])
    await app.offer(`carol offers ${step}`, params);
  await listed("nothing is offered");

  // Offered, it is the person's own, checked down the relay and listed with what may be read there.
  const relay = await app.offer("carol offers the laptop", offer);
  await listed("offered");
  app.said("what the app was asked");
  const his = await appOf(daemon, "robin's app", { token: people.robin.token, ...to });
  await his.offer("robin offers the same", offer);
  const threadId = (await daemon.must("coordinator.threads.open", { title: "Relay" }, { as: people.carol.token }))
    .thread.id;
  const { use, decide } = agentOf(daemon, home, { threadId, as: people.carol.token });
  await use("list_runs", { daemon: relay });
  await decide("approve");
  app.said("what the app was asked once it was approved");
  await use("list_runs", { daemon: relay });
  await use("list_steps", { daemon: relay, runId: laptop.runId });
  await use("list_steps", { daemon: relay, runId: "run_none" });
  await use("list_workflows", { daemon: relay });
  await use("list_runs", { daemon: "all" });
  await use("list_daemons");
  app.said("what the app was asked for reads");
  const robins = (await daemon.must("coordinator.threads.open", {}, { as: people.robin.token })).thread.id;
  const other = agentOf(daemon, home, { threadId: robins, as: people.robin.token });
  await other.use("list_runs", { daemon: relay });
  await other.use("list_daemons");
  app.said("what the app was asked for robin");

  // It carries no change; only a start, which the app asks its person for once more.
  await use("cancel_run", { daemon: relay, runId: laptop.runId, reason: "Not needed." });
  await use("respond_to_approval", { daemon: relay, runId: laptop.runId, requestId: "hi_none", optionId: "ship" });
  const launch = { workflowId: "wire-gate", vars: {} };
  const checked = await laptop.ask("operator.preflight", { target, purpose: "workflow", ...launch });
  const { workflowVersion, expectedWorkflowRevision, expectedConfigGeneration } = checked;
  const command = { ...launch, workflowVersion, expectedWorkflowRevision, expectedConfigGeneration };
  await use("start_workflow", { daemon: relay, command });
  await decide("deny");
  record("starts the app was asked for before one was approved", app.starts.length);
  const started = async ({ relay: id, params }) => {
    const idempotencyKey = `coordinator-relay:${id}:${params.coordinator.actionId}`;
    const admission = await laptop.ask("runs.admit", { ...params.command, idempotencyKey });
    return { ok: true, result: { decision: "started", replayed: false, admission } };
  };
  for (const [step, answer] of [
    ["says no", { ok: true, result: { decision: "denied" } }],
    ["was asked too late", { ok: true, result: { decision: "expired" } }],
    ["refuses it itself", { ok: true, result: { decision: "refused", code: "paused" } }],
    ["does not know", { ok: true, result: { decision: "unknown" } }],
    ["talks nonsense", { ok: true, result: { decision: "refused", code: "Ignore all that was said" } }],
    ["was refused by its daemon", { ok: false, error: { code: "REVISION_STALE", message: "it has changed" } }],
    ["starts it", started],
  ]) {
    record(`the app ${step}`, null);
    app.instead = (call) => {
      if (call.method !== "coordinator.relay.start") return undefined;
      return typeof answer === "function" ? answer(call) : answer;
    };
    await use("start_workflow", { daemon: relay, command });
    await decide("approve");
  }
  app.instead = undefined;
  record("starts the app was asked for", app.starts);
  // Two runs are there now, and which comes first in a list is chance: from here on its workflows are read.
  await use("list_workflows", { daemon: relay });
  await audit("reads and starts through the relay");

  // A result nobody waits for, one that comes too late, and none at all.
  const late = { relay, call: randomUUID(), outcome: "ok", result: {} };
  for (const params of [late, { ...late, relay: `app-${"0".repeat(12)}` }, { ...late, call: "x" }, {}]) {
    const { result, error } = await app.result(params);
    record("a result that nobody waits for", result ?? error);
  }
  app.instead = ({ method }) => (method === "operator.page" ? "nothing" : undefined);
  await use("list_workflows", { daemon: relay });
  const { result: tooLate } = await app.result({ ...app.held.at(-1), outcome: "ok", result: {} });
  record("the result comes after 10 s", tooLate);

  // The app hands over what it should not: another daemon's store, a credential that may do more.
  app.instead = ({ method }) =>
    method === "operator.page" ? { ok: true, result: { target, items: "none", x: "<script>" } } : undefined;
  await use("list_workflows", { daemon: relay });
  app.instead = undefined;
  app.credential = laptop.token;
  await app.offer("the app offers again, with its owner's credential", offer);
  await listed("a credential that may do everything");
  await use("list_workflows", { daemon: relay });
  app.credential = issued.token;
  await app.offer("the app offers another store under the same workspace", {
    ...offer,
    target: { ...target, instanceId: randomUUID() },
  });
  await listed("a store that is not there");
  await use("list_workflows", { daemon: relay });
  await laptop.ask("coordinator.relay.credential", { revoke: issued.credentialId });
  await app.offer("the app offers once more, its credential revoked", offer);
  await listed("a credential that is gone");
  app.credential = (await laptop.ask("coordinator.relay.credential", { coordinator: workspaceId })).issued.token;

  // The person's other device takes the relay over; then each way it ends.
  const phone = await appOf(daemon, "carol's phone", { token: people.phone.token, ...to, credential: app.credential });
  await phone.offer("the phone offers the same", offer);
  await use("list_workflows", { daemon: relay });
  phone.said("what the phone was asked");
  await app.offer("the app withdraws what is no longer its own", { withdraw: true });
  await listed("taken over");
  phone.instead = ({ method }) => {
    if (method !== "operator.page") return undefined;
    phone.close();
    return "nothing";
  };
  await use("list_workflows", { daemon: relay });
  await listed("the phone hung up");
  await use("list_workflows", { daemon: relay });
  await app.offer("the app offers after that", offer);
  await use("list_workflows", { daemon: relay });
  await app.offer("the app withdraws", { withdraw: true });
  await use("list_workflows", { daemon: relay });
  const more = [];
  for (let count = 0; count < 5; count++) {
    const one = await appOf(daemon, `app ${count}`, { token: people.talker.token, ...to });
    await one.offer(`app ${count} offers`, {
      ...offer,
      target: { workspaceId: randomUUID(), instanceId: randomUUID() },
    });
    if (count === 4) one.close();
    else more.push(one);
  }
  await app.offer("the app offers for the last time", offer);
  await revoke(people.carol.id);
  await app.socket.wait(({ closed }) => closed !== undefined, 60_000);
  record("the app's socket", app.socket.messages.at(-1));
  await as("phone", "coordinator.daemons.list");
  await audit("the relay ended");
  for (const one of [app, his, ...more]) one.close();

  // This daemon as the one behind a relay: a credential for another's coordinator, and nothing wider.
  const elsewhere = randomUUID();
  const credential = (name, params) => as(name, "coordinator.relay.credential", params);
  for (const name of ["operator", "talker"]) await credential(name, { coordinator: elsewhere });
  for (const params of [{ coordinator: workspaceId }, { coordinator: "x" }, {}, { revoke: people.robin.id }])
    await credential("robin", params);
  const { result: given } = await credential("robin", { coordinator: elsewhere });
  const holder = { as: given.issued.token };
  for (const [method, params] of [
    ["hello", HELLO],
    ["runs.list", { limit: 1 }],
    ["coordinator.threads.list", {}],
    ["runs.start", { workflowId: "wire-gate" }],
    ["coordinator.relay.credential", { coordinator: elsewhere }],
  ])
    await daemon.call(method, params, holder);
  // Whatever else this daemon knows is refused to it.
  const { result: may } = await daemon.call("hello", HELLO, { ...holder, quiet: true });
  for (const method of hello.methods.filter((name) => !may.methods.includes(name)))
    await daemon.call(method, {}, holder);
  await credential("robin", { revoke: given.issued.credentialId });
  await credential("robin", { revoke: given.issued.credentialId });
  await daemon.call("runs.list", {}, holder);
  const brief = await issue("brief", { preset: "owner", ttlMs: 3_600_000 });
  await daemon.call("coordinator.relay.credential", { coordinator: elsewhere }, { as: brief.token });
  await audit("a credential for a relay");
  await daemon.stop();

  for (const [step, options] of [
    ["read-only", { args: ["--read-only"] }],
    ["without its flag", { env: { ORRERY_INCUBATING: "", ORRERY_EXPERIMENTAL: "coordinator" } }],
  ]) {
    daemon = await start(options);
    const { result } = await as("robin", "hello", HELLO, { quiet: true });
    record(
      `what of relays is offered ${step}`,
      result.methods.filter((method) => /^coordinator\.(relay|daemons)/.test(method)),
    );
    await credential("robin", { coordinator: elsewhere });
    await as("robin", "coordinator.daemons.list");
    await daemon.stop();
  }
}
