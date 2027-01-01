/** Feedback triggers from the app: pause, resume, pause and cancel, stop an effect, and what a trigger has seen. */
import { readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { needsLinux } from "../systems.mjs";
import { configure, env as flagged, serve, write } from "./triggers.mjs";

export const about =
  "enrolled repositories paused, resumed, their runs cancelled and an open effect stopped, and the feedback they have seen";
export const env = flagged;

/** Waits for the person that its child asks. */
const NESTS = {
  id: "nests",
  name: "Nests",
  version: "1",
  start: "start",
  nodes: {
    start: { type: "start" },
    child: { type: "subworkflow", workflow: "waits" },
    done: { type: "end", outcome: "success" },
  },
  edges: [
    { from: "start", to: "child" },
    { from: "child", to: "done" },
  ],
};

export function prepare(workspace) {
  needsLinux("a trigger starts runs in checkouts of their own");
  configure(workspace);
  const [file, config] = [join(workspace, "nests.yaml"), join(workspace, "orrery.config.yaml")];
  writeFileSync(file, JSON.stringify(NESTS, undefined, 2));
  writeFileSync(config, readFileSync(config, "utf8").replace(/^workflows:\n/m, `workflows:\n  - ${file}\n`));
  write("states", workspace);
  write("admits", workspace);
}

/** The first sweep of a daemon has one lane whose run has ended publish, and frees it a moment later. */
const published = (triggers) => triggers.every(({ bindingId, lanes }) => bindingId !== "fb-waits" || !lanes.publishing);

const BINDINGS = ["fb-disabled", "fb-enabled", "fb-enrolling", "fb-elsewhere", "fb-none"];

/** The journal by its pages, and each observation in it with its text. */
async function seen({ call }) {
  for (const bindingId of BINDINGS) await call("intake.list", { bindingId });
  const { result } = await call("intake.list", { bindingId: "fb-disabled" });
  for (let after, page = 0; page < 9; page++) {
    const { result } = await call("intake.list", { bindingId: "fb-disabled", limit: 2, ...(after && { after }) });
    after = result.next;
    if (!after) break;
  }
  const bindingId = "fb-disabled";
  for (const params of [
    undefined,
    {},
    { bindingId, after: 0 },
    { bindingId, after: 1 },
    { bindingId, after: 2 ** 53 - 1 },
    { bindingId, after: 2 ** 53 },
    { bindingId, after: -1 },
    { bindingId, after: 1.5 },
    { bindingId, after: "1" },
    { bindingId, limit: 0 },
    { bindingId, limit: 1 },
    { bindingId, limit: 200 },
    { bindingId, limit: 201 },
    { bindingId, limit: 100_000 },
    { bindingId, eventId: "x" },
    { bindingId: "" },
    [],
    null,
  ])
    await call("intake.list", params);

  const ids = result.events.map(({ eventId }) => eventId);
  for (const eventId of new Set(ids))
    for (const payload of [undefined, false, true]) await call("intake.get", { bindingId, eventId, payload });
  for (const params of [
    undefined,
    {},
    { bindingId },
    { bindingId, eventId: "" },
    { bindingId, eventId: "iev_none" },
    { bindingId, eventId: "iev_none", payload: true },
    { bindingId, eventId: ids[0], payload: "true" },
    { bindingId, eventId: ids[0], nothing: 1 },
    { bindingId: "fb-enabled", eventId: ids[0] },
    { bindingId: "fb-elsewhere", eventId: ids[0], payload: true },
    { bindingId: "fb-none", eventId: ids[0], payload: true },
    null,
  ])
    await call("intake.get", params);
  return ids;
}

/** The text's file as a disk or somebody else may leave it. */
async function broken({ call, record }, workspace, eventId) {
  const ask = () => call("intake.get", { bindingId: "fb-disabled", eventId, payload: true });
  const journal = join(workspace, ".orrery/intake/github-7003.jsonl");
  const good = readFileSync(journal, "utf8");
  const [line, ...more] = good.split("\n");
  if (more.length === 0) throw new Error("the journal has no whole line to put another after");
  for (const [way, text] of Object.entries({
    "ends in the middle of a line": good.slice(0, -20),
    "has a line that is not JSON": [line, "not JSON", ...more].join("\n"),
    "is empty": "",
  })) {
    writeFileSync(journal, text);
    record(`the journal ${way}`, null);
    await ask();
    await call("intake.list", { bindingId: "fb-disabled", limit: 3 });
  }
  writeFileSync(journal, good);
}

/** Every binding, at the revision it has and at others, and every way to ask wrongly. */
async function switched({ call }) {
  const set = (bindingId, revision, enabled, cancel) =>
    call("triggers.setEnabled", { bindingId, revision, enabled, ...(cancel !== undefined && { cancel }) });
  const states = ["fb-enabled", "fb-enrolling", "fb-suspended", "fb-profile", "fb-stale", "fb-unnamed", "fb-elsewhere"];
  for (const bindingId of [...states, "fb-none", "fb-\u{1f600}"])
    for (const revision of [7, 1]) for (const enabled of [true, false]) await set(bindingId, revision, enabled);
  await call("triggers.list", { limit: 100 });
  const ours = { bindingId: "fb-enabled", revision: 1, enabled: false };
  for (const params of [
    undefined,
    {},
    { ...ours, revision: undefined },
    { ...ours, revision: 0 },
    { ...ours, revision: 1.5 },
    { ...ours, revision: "1" },
    { ...ours, enabled: undefined },
    { ...ours, enabled: "false" },
    { ...ours, enabled: true, cancel: true },
    { ...ours, enabled: true, cancel: false },
    { ...ours, cancel: null },
    { ...ours, reason: "tired" },
    { ...ours, bindingId: "" },
    null,
  ])
    await call("triggers.setEnabled", params);
}

/**
 * The push that is left open for a person, stopped for the reason its lane shows, and every way to ask wrongly.
 * Nothing here can be read at the provider, so it is the person who decides.
 */
async function settled({ call }) {
  const bindingId = "fb-disabled";
  const look = () => call("triggers.get", { bindingId, laneStates: ["publishing"] });
  const { result } = await look();
  const effects = (prNumber) => result.trigger.laneViews.find((lane) => lane.prNumber === prNumber).batches[0].effects;
  const ours = { bindingId, effectId: effects(19)[0].effectId, reason: "effect-uncertain" };
  for (const params of [
    undefined,
    {},
    { ...ours, bindingId: undefined },
    { ...ours, effectId: undefined },
    { ...ours, reason: undefined },
    { ...ours, effectId: "" },
    { ...ours, reason: "" },
    { ...ours, reason: 7 },
    { ...ours, nothing: 1 },
    { ...ours, reason: "head-moved" },
    { ...ours, reason: "no such reason" },
    { ...ours, effectId: "push-none" },
    { ...ours, bindingId: "fb-none" },
    { ...ours, bindingId: "fb-elsewhere" },
    { ...ours, bindingId: "fb-suspended" },
    [],
    null,
  ])
    await call("triggers.settleEffect", params);
  await look();
  // Nobody is asked about the first. Once the push is stopped its lane is free, and nothing of its batch is open.
  for (const { effectId } of [effects(12)[0], ...effects(19), effects(19)[0]])
    await call("triggers.settleEffect", { ...ours, effectId });
  await call("triggers.get", { bindingId, laneCursor: 20, laneLimit: 1 });
}

/** Who may do which of it. The binding is one that says no to any change, so none of them changes it. */
async function callers({ call }, tokens, eventId) {
  for (const as of [...Object.values(tokens), false]) {
    await call("intake.list", { bindingId: "fb-disabled", limit: 1 }, { as });
    await call("intake.get", { bindingId: "fb-disabled", eventId }, { as });
    await call("intake.get", { bindingId: "fb-disabled", eventId, payload: true }, { as });
    await call("triggers.setEnabled", { bindingId: "fb-suspended", revision: 1, enabled: false }, { as });
    const none = { bindingId: "fb-suspended", effectId: "push-none", reason: "effect-uncertain" };
    await call("triggers.settleEffect", none, { as });
  }
}

export async function session(session) {
  const { cli, workspace } = session;
  const tokens = JSON.parse(readFileSync(join(workspace, "..", "tokens.json"), "utf8"));
  // Each token holds the id that the audit names its caller by.
  session.record("the callers", tokens);

  // The first sweep leaves a lane for the next one, which another daemon makes at once and not in half a minute.
  await (await serve(session)).stop();
  const reads = await serve(session);
  const ids = await seen(reads);
  await callers(reads, tokens, ids[1]);
  await broken(reads, workspace, ids[1]);
  const watching = await reads.socket("a socket", { headers: { authorization: `Bearer ${reads.token}` } });
  await watching.request(1, "subscribe", { methods: ["triggers.changed"] });
  watching.drain("it subscribes");
  await switched(reads);
  await settled(reads);
  await watching.request(2, "triggers.list", { limit: 1 });
  watching.drain("what was changed");
  watching.close(1000);
  await reads.stop();

  // Runs that a trigger's principal started and that wait for a person, one that has ended, and one of the owner's.
  // This daemon stops before its next sweep: that finds the lanes of these runs, and is to be the next daemon's.
  const first = await serve(session);
  const waiting = async (workflowId, as) => {
    const { runId } = await first.must("runs.start", { workflowId, vars: {} }, { as });
    const { result } = await first.until("inputs.list", { runId }, ({ inputs }) => inputs.length > 0, 5_000);
    return { runId, requestId: result.inputs[0]?.id };
  };
  const [own, other] = [await waiting("waits", tokens["fb-waits"]), await waiting("waits", tokens["fb-waits"])];
  const [ended, later] = [await waiting("waits", tokens["fb-waits"]), await waiting("waits", tokens["fb-waits"])];
  await first.must("inputs.answer", { requestId: ended.requestId, optionId: "yes" });
  await first.until("runs.get", { runId: ended.runId }, ({ run }) => run.status === "succeeded");
  const owners = await waiting("waits");
  const revoked = await waiting("waits", tokens["fb-revoked"]);
  const { runId: tree } = await first.must("runs.start", { workflowId: "nests", vars: {} }, { as: tokens["fb-nests"] });
  await first.until("runs.get", { runId: tree }, ({ run }) => run.status === "waiting");
  const runs = [own, other, ended, later, owners, revoked].map(({ runId }) => runId).concat(tree);
  write(
    "held",
    workspace,
    JSON.stringify([
      ["fb-waits", 7101, 1, own.runId, 1],
      ["fb-waits", 7101, 2, other.runId, 1],
      ["fb-waits", 7101, 3, ended.runId, 1],
      // Sealed under a revision that the caller has not read.
      ["fb-waits", 7101, 4, later.runId, 5],
      ["fb-waits", 7101, 5, owners.runId, 1],
      ["fb-waits", 7101, 6, "run_none", 1],
      ["fb-revoked", 7103, 1, revoked.runId, 1],
      ["fb-nests", 7102, 1, tree, 1],
    ]),
  );
  const cancel = (daemon, bindingId, revision) =>
    daemon.call("triggers.setEnabled", { bindingId, revision, enabled: false, cancel: true });
  const now = async (daemon) => {
    for (const runId of runs) await daemon.call("runs.get", { runId });
    await daemon.call("runs.list", { limit: 20 });
  };
  await cancel(first, "fb-waits", 2);
  await cancel(first, "fb-waits", 1);
  await now(first);
  await cancel(first, "fb-waits", 1);
  // One that another daemon finds waiting, whose trigger may no longer do anything, and one with a child.
  await first.stop();
  const { credentials } = JSON.parse(readFileSync(join(workspace, "auth/credentials.json"), "utf8"));
  await cli(["auth", "revoke", credentials.find(({ principal }) => principal === "feedback-trigger.fb-revoked").id]);
  const second = await serve(session, published);
  await cancel(second, "fb-revoked", 1);
  await cancel(second, "fb-nests", 1);
  await now(second);
  await second.call("triggers.setEnabled", { bindingId: "fb-waits", revision: 1, enabled: true });
  await second.call("triggers.setEnabled", { bindingId: "fb-waits", revision: 2, enabled: false });
  await second.stop();

  // The first sweep of the next one finds the runs cancelled, and says so on their lanes.
  const third = await serve(session, published);
  for (const bindingId of ["fb-waits", "fb-nests", "fb-revoked"]) await third.call("triggers.get", { bindingId });
  await third.stop();
  const audit = readFileSync(join(workspace, "auth/audit.jsonl"), "utf8").trim().split("\n");
  const events = audit.map((line) => ({ ...JSON.parse(line), at: undefined }));
  session.record(
    "the audit",
    events.filter(({ event }) => event !== "secret.use"),
  );
}
