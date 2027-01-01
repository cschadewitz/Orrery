/** Workflows the coordinator writes: what one approval of a draft covers, and what publishing it asks and does. */
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { everyFeature } from "../features.mjs";
import { auditOf, credentialsOf } from "./wire-auth.mjs";
import { agentOf, answerOf, prepare as withAgent } from "./wire-coordinator.mjs";
import { heardOf } from "./wire-coordinator-watches.mjs";

export const about =
  "the coordinator's workflow drafts: covered edits, reviews, dry runs, and publishing what was shown";
export const env = everyFeature;

const FLOW = `id: flow
name: Flow
version: "1"
start: start
nodes:
  start: { type: start }
  ask: { type: gate, question: "Go on?", options: ["yes", "no"] }
  done: { type: end }
edges:
  - { from: start, to: ask }
  - { from: ask, to: done }
`;

export function prepare(workspace, home) {
  withAgent(workspace, home);
  mkdirSync(join(workspace, "flows"));
  writeFileSync(join(workspace, "flows", "flow.yaml"), FLOW);
  const config = join(workspace, "orrery.config.yaml");
  const text = readFileSync(config, "utf8")
    .replace(/^workflows:\n/m, `workflows:\n  - flows/*.yaml\n`)
    .replace(/^templates:\n/m, `templates:\n  - texts/**/*.md\n`);
  writeFileSync(config, text);
}

export async function session({ start, home, workspace }) {
  const daemon = await start();
  const { record } = daemon;
  const { issue } = credentialsOf(daemon, env);
  const audit = auditOf(daemon);
  const carol = await issue("carol", { preset: "owner" });
  const robin = await issue("robin", { preset: "owner" });
  const as = (who, method, params = {}, more = {}) => daemon.call(method, params, { as: who.token, ...more });
  const must = (method, params = {}) => daemon.must(method, params, { as: carol.token });
  const heard = heardOf(home);
  const files = (step) => {
    const found = {};
    for (const folder of ["flows", "flows/.layout", "texts", "texts/mine"]) {
      const at = join(workspace, folder);
      if (!existsSync(at)) continue;
      for (const { name, ...entry } of readdirSync(at, { withFileTypes: true }).filter((one) => one.isFile()))
        if (entry) found[`${folder}/${name}`] = readFileSync(join(at, name), "utf8");
    }
    record(`the files: ${step}`, found);
  };
  const { thread } = await must("coordinator.threads.open", { title: "Drafts" });
  const threadId = thread.id;
  const { use, decide } = agentOf(daemon, home, { threadId, as: carol.token });
  const asks = async (tool, args) => answerOf(await use(tool, args));
  const workflowId = "flow";
  const rename = (name) => ({ op: "setWorkflow", name });
  const place = (x, y) => ({ op: "place", graph: [], id: "done", x, y });

  // Nothing is written, looked at or published before a person allowed the draft.
  await use("get_workflow_draft", { workflowId });
  await use("publish_workflow_draft", { workflowId, expectedRevision: 0, reviewToken: "x" });
  await use("edit_workflow_draft", { workflowId, expectedRevision: 0, ops: [rename("Too soon")] });
  await decide("approve");
  await use("open_workflow_draft", { workflowId: "nothing-like-it" });
  await decide("approve");
  await use("open_workflow_draft", { workflowId });
  await decide("deny", { note: "Not now." });
  await as(carol, "workflowDrafts.get", { workflowId });

  // One approval covers its edits, reviews and dry runs.
  await use("open_workflow_draft", { workflowId });
  await decide("approve");
  heard(daemon, "a draft allowed");
  await use("edit_workflow_draft", { workflowId, expectedRevision: 0, ops: [rename("Flow, renamed")] });
  await use("edit_workflow_draft", { workflowId, expectedRevision: 0, ops: [rename("Of an old one")] });
  await use("edit_workflow_draft", { workflowId, expectedRevision: 1, ops: [{ op: "removeNode", id: "none" }] });
  await use("get_workflow_draft", { workflowId });
  let review = await asks("review_workflow_draft", { workflowId, expectedRevision: 1 });
  const dry = await asks("dry_run_workflow_draft", {
    workflowId,
    expectedRevision: 1,
    fixtures: { choices: { ask: "yes" } },
  });
  record("a dry run's answer", Object.keys(dry).sort());
  if (dry.runId) {
    await daemon.until("runs.get", { runId: dry.runId }, ({ run }) => ["succeeded", "failed"].includes(run.status));
    await use("get_dry_run_report", { runId: dry.runId });
  }
  await use("dry_run_workflow_draft", { workflowId, expectedRevision: 0 });
  await as(robin, "workflowDrafts.get", { workflowId });
  await as(carol, "coordinator.actions.list", { threadId });
  files("one draft allowed");
  await audit("a draft allowed");

  // Publishing asks each time, for what was reviewed and nothing else.
  const publish = (more = {}) =>
    use("publish_workflow_draft", { workflowId, expectedRevision: 1, reviewToken: review.reviewToken, ...more });
  await publish({ reviewToken: "x" });
  await publish({ expectedRevision: 0 });
  await publish();
  await as(carol, "workflowDrafts.apply", { workflowId, expectedRevision: 1, ops: [rename("By hand")] });
  await decide("approve");
  review = await asks("review_workflow_draft", { workflowId, expectedRevision: 2 });
  await publish({ expectedRevision: 2 });
  await decide("deny");
  await publish({ expectedRevision: 2 });
  await as(carol, "coordinator.actions.list", { threadId, status: ["proposed"] });
  await decide("approve");
  files("published");
  await as(carol, "workflows.get", { id: workflowId });
  await as(carol, "workflowDrafts.get", { workflowId });
  await audit("published");

  // What the approval covered is over with the draft it opened.
  await as(carol, "workflowDrafts.open", { workflowId });
  await use("edit_workflow_draft", { workflowId, expectedRevision: 0, ops: [rename("Not covered")] });
  await decide("deny");
  await as(carol, "workflowDrafts.discard", { workflowId, expectedRevision: 0 });

  // A layout is written as it was shown, or not at all once it changed since.
  await use("open_workflow_draft", { workflowId });
  await decide("approve");
  await use("edit_workflow_draft", { workflowId, expectedRevision: 0, ops: [place(120, 40)] });
  review = await asks("review_workflow_draft", { workflowId, expectedRevision: 1 });
  await publish();
  mkdirSync(join(workspace, "flows", ".layout"), { recursive: true });
  const theirs = { v: 1, workflowId, graphs: { "": { start: { x: 999, y: 2 } } } };
  writeFileSync(join(workspace, "flows", ".layout", "flow.json"), `${JSON.stringify(theirs, null, 2)}\n`);
  await decide("approve");
  files("the layout moved meanwhile");
  review = await asks("review_workflow_draft", { workflowId, expectedRevision: 1 });
  await publish();
  await decide("approve");
  files("the layout published");

  // New ones: of a workflow there is, and of a starter that brings a template.
  const starter = {
    kind: "starter",
    starterId: "hello-starter",
    text: FLOW.replace("id: flow", "id: hello-starter").replace(
      "  done:",
      '  work: { type: agent, template: "mine/hello" }\n  done:',
    ),
    templates: [{ id: "mine/hello", text: "---\nid: mine/hello\n---\nHello from the starter.\n" }],
  };
  for (const [id, from] of [
    ["flow", { kind: "workflow", workflowId }],
    ["copied", { kind: "workflow", workflowId }],
    ["fresh", starter],
  ]) {
    await use("create_workflow_draft", { workflowId: id, name: `From ${from.kind}`, from });
    await decide("approve");
    if (id === "flow") continue;
    const seen = await asks("review_workflow_draft", { workflowId: id, expectedRevision: 0 });
    await use("publish_workflow_draft", { workflowId: id, expectedRevision: 0, reviewToken: seen.reviewToken });
    await decide("approve");
  }
  files("two new ones");
  await use("open_workflow_draft", { workflowId: "copied" });
  await decide("approve");
  await use("discard_workflow_draft", { workflowId: "copied", expectedRevision: 0 });
  await decide("approve");
  await use("edit_workflow_draft", { workflowId: "copied", expectedRevision: 0, ops: [rename("Discarded")] });
  await as(carol, "workflowDrafts.get", { workflowId: "copied" });
  heard(daemon, "all of it");
  await audit("two new ones");
  await daemon.stop();
}
