/** Whose an agent-designed view is: grants, owners, comments, quotas, notifications, and what a restart keeps. */
import { existsSync, readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { UI_EXAMPLE_SPEC } from "../../../../packages/protocol/dist/agent-ui-example.js";
import { everyFeature } from "../features.mjs";
import { HELLO, auditOf, credentialsOf } from "./wire-auth.mjs";

export const about = "agent-designed views by principal: proposers, owners, comments, quotas, restarts";
export const env = everyFeature;

const NEVER = "view_01HZZZZZZZZZZZZZZZZZZZZZZZ";
const titled = (title) => ({ ...UI_EXAMPLE_SPEC, title });
const everything = { workflows: "*", runs: "all" };

/** Every file under `dir`, to change what a daemon that is stopped will read. */
const filesOf = (dir) =>
  readdirSync(dir, { withFileTypes: true }).flatMap((one) =>
    one.isDirectory() ? filesOf(join(dir, one.name)) : [join(dir, one.name)],
  );

export async function session({ start, workspace }) {
  let daemon = await start();
  const { issue, revoke } = credentialsOf(daemon, env);
  const people = {};
  for (const [name, principal, options] of [
    ["carol", "carol", { preset: "owner" }],
    ["robin", "robin", { preset: "owner" }],
    // The agent of carol's: the same person, by a credential that may only propose.
    ["proposer", "carol", { permissions: ["ui.read", "ui.propose"], scope: everything }],
    ["reader", "carol", { permissions: ["ui.read"], scope: { workflows: ["none"], runs: "owned" } }],
    ["manager", "carol", { permissions: ["ui.manage"], scope: everything }],
    ["viewer", "carol", { preset: "viewer" }],
    ["client", "carol", { preset: "client" }],
  ])
    people[name] = await issue(principal, options);
  const as = (name, method, params = {}) => daemon.call(method, params, { as: people[name].token });
  const must = async (name, method, params) => {
    const answer = await as(name, method, params);
    if (!answer.ok) throw new Error(`${method} should have succeeded for ${name}`);
    return answer.result;
  };
  const audit = auditOf(daemon);
  const { record } = daemon;
  record("a directory before the first view", existsSync(join(workspace, ".orrery", "ui-views")));
  for (const name of Object.keys(people)) {
    const { result } = await daemon.call("hello", HELLO, { as: people[name].token, quiet: true });
    record(
      `what ${name} may call`,
      result.methods.filter((method) => method.startsWith("ui.")),
    );
  }
  const sockets = {};
  for (const [name, params] of [
    ["carol", { methods: ["ui.changed"] }],
    ["robin", {}],
    ["proposer", { methods: ["ui.changed", "run.changed"] }],
    ["viewer", { methods: ["ui.changed"] }],
  ]) {
    sockets[name] = await daemon.socket(`${name} opens a socket`, {
      headers: { authorization: `Bearer ${people[name].token}` },
    });
    await sockets[name].request("told", "subscribe", params);
    sockets[name].drain(`${name} wants to know of views`);
  }
  let asked = 0;
  const section = async (step) => {
    for (const [name, socket] of Object.entries(sockets)) {
      await socket.request(++asked, "hello", HELLO);
      const told = socket.messages.splice(0).filter(({ method }) => method === "ui.changed");
      record(`what ${name} was told: ${step}`, told);
    }
    await audit(step);
  };

  // A view of the person's, one of the agent's, and every method on both and on none, for everybody.
  const viewId = (await must("carol", "ui.views.save", { spec: titled("Mine"), note: "the person's" })).view.id;
  await must("carol", "ui.views.activate", { viewId, revision: 1 });
  await must("carol", "ui.views.pin", { viewId });
  await must("proposer", "ui.views.save", { viewId, expectedRevision: 1, spec: titled("Proposed") });
  const draft = (await must("proposer", "ui.views.save", { spec: titled("A draft"), note: "the agent's" })).view.id;
  const said = { viewId, revision: 1, nodeId: "root", text: "Wider, please." };
  const { feedback } = await must("carol", "ui.feedback.add", said);
  await as("carol", "ui.views.get", { viewId });
  for (const name of ["robin", "proposer", "reader", "viewer", "client"])
    for (const id of [viewId, draft, NEVER])
      for (const [method, params] of [
        ["ui.views.get", { viewId: id }],
        ["ui.views.save", { viewId: id, expectedRevision: 7, spec: titled("Theirs") }],
        ["ui.views.activate", { viewId: id, revision: 1 }],
        ["ui.views.pin", { viewId: id }],
        ["ui.views.unpin", { viewId: id }],
        ["ui.views.rename", { viewId: id, title: "Theirs" }],
        ["ui.views.delete", { viewId: id }],
        ["ui.feedback.list", { viewId: id }],
        ["ui.feedback.add", { viewId: id, revision: 1, text: "Theirs." }],
        ["ui.feedback.resolve", { viewId: id, feedbackId: feedback.id }],
        ["ui.data.query", { viewId: id, revision: 1 }],
      ])
        await as(name, method, params);
  for (const name of Object.keys(people)) await as(name, "ui.views.list");
  for (const name of ["manager", "viewer"]) {
    await as(name, "ui.catalog");
    await as(name, "ui.views.validate", { spec: UI_EXAMPLE_SPEC });
    await as(name, "ui.views.save", { spec: UI_EXAMPLE_SPEC });
    await as(name, "ui.views.rename", { viewId, title: `By the ${name}` });
  }
  await as("carol", "ui.views.get", { viewId });
  await section("everybody");

  // Nothing in what is sent says who sent it.
  const claims = { owner: "robin", ownerId: "robin", author: { kind: "person" }, principal: "robin", origin: "person" };
  Object.assign(claims, {
    threadId: "thr_1",
    turnId: "t",
    route: "coordinator",
    surface: "person",
    approvedBy: "carol",
  });
  for (const [field, value] of Object.entries(claims)) {
    await as("proposer", "ui.views.save", { spec: titled("Claimed"), [field]: value });
    await as("carol", "ui.views.activate", { viewId, revision: 2, [field]: value });
  }
  await as("carol", "ui.views.list", { threadId: "thr_1" });
  await as("carol", "ui.views.list", { status: "nothing" });

  // Comments: where one may stand, what it may say, and that it is settled once.
  for (const params of [
    { revision: 1, nodeId: "nowhere", text: "Where?" },
    { revision: 9, text: "Which?" },
    { revision: 2, text: "" },
    { revision: 2, text: "x".repeat(1001) },
    { revision: 2, text: "x".repeat(1000) },
    { revision: 2, text: "a\u202eb" },
    { revision: 2, text: "a\nb" },
    { revision: 2, text: "tab\there" },
  ])
    await as("carol", "ui.feedback.add", { viewId, ...params });
  const open = (await must("proposer", "ui.feedback.list", { viewId, open: true })).feedback.map(({ id }) => id);
  for (const addresses of [[open[0]], [open[0], open[0]], ["fb_none"], [], open])
    await as("proposer", "ui.views.save", { viewId, expectedRevision: 2, spec: titled("Addressed"), addresses });
  await as("carol", "ui.feedback.resolve", { viewId, feedbackId: open[0] });
  await as("carol", "ui.feedback.resolve", { viewId, feedbackId: open[0] });
  await as("carol", "ui.feedback.resolve", { viewId: draft, feedbackId: open[1] });
  await as("proposer", "ui.views.save", { viewId, expectedRevision: 3, spec: titled("Late"), addresses: [open[0]] });
  await as("carol", "ui.views.delete", { viewId: draft });
  for (const [method, params] of [
    ["ui.feedback.list", { viewId: draft }],
    ["ui.views.delete", { viewId: draft }],
    ["ui.views.get", { viewId, revision: 3 }],
  ])
    await as("carol", method, params);
  await section("claims and comments");

  // Twenty drafts to a person, whoever saves them; keeping one makes room.
  const drafts = [];
  for (let i = 0; i < 20; i++) {
    const saved = await daemon.call(
      "ui.views.save",
      { spec: titled(`Draft ${i}`) },
      { as: people[i % 2 ? "carol" : "proposer"].token, quiet: true },
    );
    drafts.push(saved.result?.view.id ?? null);
    if (!saved.ok) record(`draft ${i}`, saved);
  }
  record("the drafts there was room for", drafts.filter(Boolean).length);
  await as("proposer", "ui.views.save", { spec: titled("One too many") });
  await as("robin", "ui.views.save", { spec: titled("Robin's") });
  await must("carol", "ui.views.pin", { viewId: drafts[0] });
  await as("proposer", "ui.views.save", { spec: titled("Room again") });
  // Fifty revisions to a view: the oldest that nobody looks at goes first.
  for (let expectedRevision = 1; expectedRevision < 53; expectedRevision++)
    await daemon.call(
      "ui.views.save",
      { viewId: drafts[1], expectedRevision, spec: titled(`Revision ${expectedRevision + 1}`) },
      { as: people.carol.token, quiet: true },
    );
  const { history } = await must("carol", "ui.views.get", { viewId: drafts[1] });
  record(
    "the revisions it kept",
    history.map(({ number }) => number),
  );
  await as("carol", "ui.views.get", { viewId: drafts[1], revision: 2 });
  for (const socket of Object.values(sockets)) socket.messages.splice(0);

  // Who may not any more, may not at once.
  await revoke(people.proposer.id);
  await as("proposer", "ui.views.save", { spec: titled("Too late") });
  await audit("after many drafts", { counted: true });
  await daemon.stop();

  // What is on the disk is read again as it is found: an old draft, a journal cut short, a view as it was.
  const views = join(workspace, ".orrery", "ui-views");
  const files = existsSync(views) ? filesOf(views) : [];
  const of = (id) => files.filter((file) => readFileSync(file, "utf8").includes(id));
  const longAgo = (text) => text.replaceAll(/"20\d\d-\d\d-\d\dT/g, '"2026-01-02T');
  for (const file of of(drafts[2])) writeFileSync(file, longAgo(readFileSync(file, "utf8")));
  for (const file of of(drafts[0])) writeFileSync(file, longAgo(readFileSync(file, "utf8")));
  for (const file of of(drafts[3])) writeFileSync(file, readFileSync(file, "utf8").slice(0, -20));
  daemon = await start();
  // It removes what expired while it was away in its own time.
  for (const end = Date.now() + 20_000; Date.now() < end; await new Promise((next) => setTimeout(next, 50)))
    if (!(await daemon.call("ui.views.get", { viewId: drafts[2] }, { as: people.carol.token, quiet: true })).ok) break;
  const show = async (step) => {
    const answer = await daemon.call("ui.views.list", {}, { as: people.carol.token, quiet: true });
    const kept = (answer.result?.views ?? []).map(({ id }) => id);
    record(`the drafts ${step}`, {
      0: kept.includes(drafts[0]),
      2: kept.includes(drafts[2]),
      3: kept.includes(drafts[3]),
      all: kept.length,
    });
  };
  await show("after a restart");
  for (const id of [viewId, drafts[0], drafts[2], drafts[3]]) await as("carol", "ui.views.get", { viewId: id });
  await as("carol", "ui.views.save", { spec: titled("After the restart") });
  await show("after another");
  await as("robin", "ui.views.list");
  await daemon.stop();

  daemon = await start({ args: ["--read-only"] });
  const { result } = await daemon.call("hello", HELLO, { as: people.carol.token, quiet: true });
  record(
    "what carol may call where nothing is written",
    result.methods.filter((method) => method.startsWith("ui.")),
  );
  await as("carol", "ui.views.get", { viewId });
  await as("carol", "ui.feedback.list", { viewId });
  await as("carol", "ui.views.save", { spec: UI_EXAMPLE_SPEC });
  await as("carol", "ui.feedback.add", said);
  await as("carol", "ui.data.query", { viewId, revision: 1 });
  await daemon.stop();
}
