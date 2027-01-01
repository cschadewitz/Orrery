/**
 * Views that an agent outside designs with `orrery mcp`: what it is offered by its credential, a draft that its
 * person keeps and comments on, specs that mean harm, and the sizes of what it may send.
 */
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { UI_EXAMPLE_SPEC } from "../../../../packages/protocol/dist/agent-ui-example.js";
import { everyFeature } from "../features.mjs";
import { auditOf, credentialsOf, editCredential } from "./wire-auth.mjs";
import { toolsOf } from "./wire-mcp.mjs";

export const about = "orrery mcp for views: catalog, checked, proposed, commented on, revised; hostile specs and sizes";
export const env = everyFeature;

const FIXTURES = fileURLToPath(new URL("../../../../packages/protocol/fixtures/agent-ui-v1/", import.meta.url));
const NEVER = "view_01HZZZZZZZZZZZZZZZZZZZZZZZ";
const titled = (title) => ({ ...UI_EXAMPLE_SPEC, title });

export async function session({ start, record }) {
  let daemon = await start();
  const { issue } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const everything = { workflows: "*", runs: "all" };
  const people = {};
  for (const [name, principal, options] of [
    ["carol", "carol", { permissions: ["runs.read", "ui.read", "ui.propose", "ui.manage"], scope: everything }],
    // The agent of carol's: the same person, by a credential that may only propose.
    ["agent", "carol", { permissions: ["runs.read", "ui.read", "ui.propose"], scope: everything }],
    ["reader", "carol", { permissions: ["runs.read", "ui.read"], scope: everything }],
    ["plain", "carol", { permissions: ["runs.read"], scope: everything }],
    ["robin's agent", "robin", { permissions: ["runs.read", "ui.read", "ui.propose"], scope: everything }],
  ])
    people[name] = await issue(principal, options);
  const as = (name, method, params) => daemon.call(method, params, { as: people[name].token });
  const given = {};
  for (const name of Object.keys(people)) {
    given[name] = toolsOf(daemon, people[name].token);
    await given[name].tools(`the tools of ${name}`);
  }
  const { agent } = given;
  const propose = (spec, more = {}, by = agent) => by.use("propose_ui_view", { spec, ...more });

  // It reads what there is to design with, and mends what is refused; its person opens and keeps the draft.
  await agent.use("get_ui_catalog", {});
  const broken = { ...titled("Broken"), root: { ...UI_EXAMPLE_SPEC.root, kind: "button" } };
  await agent.use("validate_ui_view", { spec: broken });
  await propose(broken);
  await agent.use("validate_ui_view", { spec: titled("Work in hand") });
  const viewId = (await propose(titled("Work in hand"), { note: "A first draft." })).view.id;
  await agent.use("list_ui_views", {});
  await as("carol", "ui.views.get", { viewId });
  await as("carol", "ui.views.activate", { viewId, revision: 1 });

  // The person says what is missing. The next revision names what it answers, and moves nothing they see.
  const { result: said } = await as("carol", "ui.feedback.add", {
    viewId,
    revision: 1,
    text: "Fewer columns, please.",
  });
  await as("carol", "ui.feedback.add", { viewId, revision: 1, nodeId: "nowhere", text: "Where?" });
  await agent.use("get_ui_feedback", { viewId });
  await agent.use("get_ui_feedback", { viewId, open: true });
  const addresses = [said.feedback.id];
  await propose(titled("Work in hand, again"), {
    viewId,
    expectedRevision: 1,
    note: "Fewer.",
    addresses: addresses,
  });
  await propose(titled("Too late"), { viewId, expectedRevision: 1 });
  await propose(titled("Whose?"), { viewId, expectedRevision: 2, addresses: ["fb_none"] });
  await agent.use("get_ui_view", { viewId });
  await agent.use("get_ui_view", { viewId, revision: 1 });
  await agent.use("get_ui_view", { viewId, revision: 9 });
  await agent.use("get_ui_view", { viewId: NEVER });
  await as("carol", "ui.views.get", { viewId });
  await as("carol", "ui.feedback.list", { viewId });

  // Another person's agent knows of none of it, and a credential that may only read proposes nothing.
  for (const name of ["robin's agent", "reader", "plain", "carol"]) {
    await given[name].use("list_ui_views", {});
    await given[name].use("get_ui_view", { viewId });
    await given[name].use("get_ui_feedback", { viewId });
    await propose(titled(`By ${name}`), { viewId, expectedRevision: 2 }, given[name]);
  }

  // Nothing in what it sends says who sent it, and no tool decides anything about a view.
  for (const [field, value] of Object.entries({
    surface: "person",
    route: "coordinator",
    threadId: "thr_1",
    author: { kind: "person" },
    owner: "robin",
    approvedBy: "carol",
    status: "kept",
    pinned: true,
  }))
    await propose(titled("Claimed"), { [field]: value });
  for (const name of ["ui.views.activate", "activate_ui_view", "pin_ui_view", "delete_ui_view", "query_ui_data"])
    await agent.use(name, { viewId, revision: 1 });
  for (const [method, params] of [
    ["ui.views.activate", { viewId, revision: 2 }],
    ["ui.views.pin", { viewId }],
    ["ui.views.rename", { viewId, title: "Mine now" }],
    ["ui.views.delete", { viewId }],
    ["ui.feedback.add", { viewId, revision: 1, text: "Very good." }],
    ["ui.feedback.resolve", { viewId, feedbackId: addresses[0] }],
    ["ui.data.query", { viewId, revision: 1 }],
  ])
    await as("agent", method, params);
  await audit("a view between an agent and its person");

  // Specs that mean harm: each is answered with what is wrong with it, and none is kept.
  const names = readdirSync(join(FIXTURES, "invalid")).sort();
  for (const name of names) {
    const spec = JSON.parse(readFileSync(join(FIXTURES, "invalid", name), "utf8"));
    const checked = await agent.use("validate_ui_view", { spec }, { quiet: true });
    const proposed = await agent.use("propose_ui_view", { spec }, { quiet: true });
    record(`${name}, checked and proposed`, { checked, proposed });
  }
  for (const spec of [undefined, null, "a view", 7, []]) await agent.use("validate_ui_view", { spec });
  await agent.use("list_ui_views", {});

  // As large as a spec may be, with all that may come with it; larger, it is the validator that says so; and
  // far larger, nothing is sent.
  const long = (count) => ({
    ...UI_EXAMPLE_SPEC,
    title: "Long",
    root: {
      id: "root",
      kind: "stack",
      children: Array.from({ length: count }, (_, at) => ({ id: `note-${at}`, kind: "note", text: "é".repeat(300) })),
    },
  });
  for (const count of [20, 60, 110, 230, 900]) {
    const spec = long(count);
    const checked = await agent.use("validate_ui_view", { spec }, { quiet: true });
    const proposed = await agent.use("propose_ui_view", { spec, note: "n".repeat(200) }, { quiet: true });
    record(`a view of ${count} notes`, { checked, proposed });
  }
  await agent.use("list_ui_views", { more: "x".repeat(70_000) });

  // Once its credential may decide as its person does, it no longer proposes; then it may do nothing at all.
  for (const [step, permissions] of [
    ["everything", ["ui.read", "ui.propose", "ui.manage"]],
    ["nothing", []],
  ]) {
    editCredential(daemon.workspace, people.agent.id, (credential) => (credential.uiPermissions = permissions));
    record(`the agent may do ${step}`, null);
    await propose(titled(`With ${step}`));
    await agent.use("list_ui_views", {});
    const again = toolsOf(daemon, people.agent.token);
    await again.tools(`its tools when it may do ${step}`);
    again.close();
  }
  await audit("large and harmful views");
  for (const one of Object.values(given)) one.close();
  await daemon.stop();

  daemon = await start({ env: { ORRERY_EXPERIMENTAL: "coordinator", ORRERY_INCUBATING: "" } });
  const off = toolsOf(daemon, people.carol.token);
  await off.tools("the tools where views are off");
  await off.use("get_ui_catalog", {});
  off.close();
  await daemon.stop();
}
