/** Authoring workflows and templates through the daemon. */
import { readFileSync, readdirSync } from "node:fs";
import { join } from "node:path";
import { prepare as gated } from "./work.mjs";

export const about = "workflow drafts from open to publish, rename and delete, and templates";
export const prepare = gated;

export async function run(daemon) {
  const { call, workspace } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  const files = (step) =>
    daemon.record(
      step,
      readdirSync(workspace)
        .filter((name) => name.endsWith(".yaml"))
        .sort()
        .map((name) => [name, readFileSync(join(workspace, name), "utf8").split("\n")]),
    );
  await call("workflowDrafts.get", { workflowId: "none" });
  await call("workflowDrafts.get", { workflowId: "ai-sdlc" });
  await call("workflowDrafts.get", { workflowId: "compare" });
  const workflowId = "compare";
  let expectedRevision = (await call("workflowDrafts.open", { workflowId })).result?.revision ?? 0;
  const step = async (method, params = {}) => {
    const answer = await call(method, { workflowId, expectedRevision, ...params });
    if (answer.ok && typeof answer.result.revision === "number") expectedRevision = answer.result.revision;
    return answer;
  };
  await call("workflowDrafts.apply", {
    workflowId,
    expectedRevision: 99,
    ops: [{ op: "setStart", graph: [], id: "names" }],
  });
  for (const op of [
    { op: "addNode", graph: [], id: "extra", node: { type: "gate", question: "More?", options: ["yes", "no"] } },
    { op: "addNode", graph: [], id: "extra", node: { type: "end" } },
    { op: "insertNode", graph: [], id: "between", node: { type: "set", vars: { a: 1 } }, edge: 0 },
    {
      op: "updateNode",
      graph: [],
      id: "write",
      set: { prompt: "Two\nlines of {{ vars.topic.title }}" },
      unset: ["name"],
    },
    { op: "updateNode", graph: [], id: "none", set: { name: "x" } },
    { op: "renameNode", graph: [], id: "ask", to: "question" },
    { op: "changeType", graph: [], id: "extra", type: "end" },
    { op: "addEdge", graph: [], from: "between", to: "extra", when: "vars.a == 1", label: "maybe" },
    { op: "addEdge", graph: [], from: "between", to: "none", when: "vars.a ==" },
    { op: "updateEdge", graph: [], index: 0, label: "first" },
    { op: "removeNode", graph: [], id: "refused" },
    { op: "moveNode", graph: [], id: "done", before: "names" },
    { op: "setWorkflow", name: "Renamed", description: "Says more.", vars: { b: [1, 2] } },
    { op: "setWorkflow", description: null, inputs: { b: "What b is" } },
    { op: "setWorkflow", inputSchema: { fields: { b: { type: "number", default: "seven" } } } },
    { op: "setWorkflow", inputSchema: null },
    { op: "updateEdge", graph: [], index: 0, label: null },
    { op: "removeEdge", graph: [], index: 0 },
    { op: "removeEdge", graph: [], index: 90 },
    { op: "setStart", graph: [], id: "write" },
    { op: "removeNode", graph: [], id: "between", detach: true },
    { op: "place", graph: [], id: "write", x: 10, y: -20.5 },
    { op: "place", graph: [], id: "done", x: 1e5, y: 0 },
    { op: "unpin", graph: [], id: "done" },
    { op: "tidy", graph: [] },
  ])
    await step("workflowDrafts.apply", { ops: [op] });
  await step("workflowDrafts.review");
  for (let turn = 0; turn < 5; turn++) await step("workflowDrafts.undo");
  await step("workflowDrafts.redo");
  await step("workflowDrafts.apply", { ops: [{ op: "addNode", graph: [], id: "last", node: { type: "end" } }] });
  await step("workflowDrafts.redo");
  await step("workflowDrafts.discard");

  expectedRevision = (await call("workflowDrafts.open", { workflowId })).result?.revision ?? 0;
  await step("workflowDrafts.apply", { ops: [{ op: "updateNode", graph: [], id: "ask", set: { question: "Sure?" } }] });
  const review = await step("workflowDrafts.review");
  await step("workflowDrafts.publish", { reviewToken: "none" });
  await step("workflowDrafts.publish", { reviewToken: review.result?.reviewToken ?? "none" });
  files("the workflow files after publishing");
  await call("workflows.get", { id: workflowId });

  await call("workflowDrafts.listNew", {});
  await call("workflowDrafts.create", { workflowId: "ai-sdlc", name: "Taken" });
  await call("workflowDrafts.create", { workflowId: "brand-new", name: "Brand new" });
  await call("workflowDrafts.listNew", {});
  await call("workflowDrafts.renameWorkflow", { workflowId, newId: "compared", validateOnly: true });
  await call("workflowDrafts.deleteWorkflow", { workflowId, validateOnly: true });
  await call("workflowDrafts.deleteWorkflow", { workflowId: "program", validateOnly: true });
  const rename = await call("workflowDrafts.renameWorkflow", { workflowId, newId: "compared", validateOnly: true });
  await call("workflowDrafts.renameWorkflow", { workflowId, newId: "compared" });
  await call("workflowDrafts.renameWorkflow", {
    workflowId,
    newId: "compared",
    reviewToken: rename.result?.reviewToken ?? "none",
  });
  files("the workflow files after renaming");
  for (const id of [workflowId, "compared"]) {
    const { result } = await call("workflowDrafts.deleteWorkflow", { workflowId: id, validateOnly: true });
    await call("workflowDrafts.deleteWorkflow", {
      workflowId: id,
      expectedSourceRevision: result?.sourceRevision ?? "none",
    });
  }
  files("the workflow files after deleting");
  await call("workflows.list", {});

  const catalog = (await call("templates.get", {})).result;
  const asset = catalog?.assets?.[0];
  if (asset) {
    const fence = {
      target: catalog.target,
      expectedCatalogRevision: catalog.catalogRevision,
      expectedConfigGeneration: catalog.generation,
    };
    const body = asset.source?.text ?? "";
    const candidate = { ...fence, key: asset.key, expectedSourceRevision: asset.revision, draftSequence: 1 };
    await call("templates.validate", { ...candidate, text: body });
    await call("templates.validate", { ...candidate, text: `${body}\n{{ nothing.here }}\n` });
    await call("templates.validate", { ...candidate, text: "---\nid: [\n---\n" });
    await call("templates.preview", { ...fence, id: asset.id, fixtures: { values: {}, artifacts: {} } });
    await call("templates.create", { ...fence, id: "compare/new", name: "New" });
    await call("templates.history", { target: catalog.target, key: asset.key });
  }
}
