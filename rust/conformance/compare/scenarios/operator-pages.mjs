/** Every page an operator can turn, with every filter, cursor and limit, as principals who see different runs. */
import { everyFeature } from "../features.mjs";
import { rest } from "./runs-nodes.mjs";
import { prepare as gated } from "./work.mjs";

export const about = "operator.discover, page, artifact, config and preflight as different principals";
export const env = everyFeature;
export const prepare = gated;

const HELLO = { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" };
const PRINCIPALS = {
  alice: ["--preset", "client", "--runs-scope", "owned"],
  narrow: ["--preset", "client", "--workflow-scope", "compare"],
  planner: ["--preset", "client", "--plan-scope", "demo"],
  watcher: ["--preset", "viewer"],
  operator: ["--preset", "operator"],
  runs: ["--preset", "client", "--permission", "runs.read"],
  coordinator: ["--preset", "coordinator"],
};
const OF_A_RUN = ["steps", "children", "events", "inputs", "artifacts", "provenance", "choices", "graph"];
const OF_ALL = ["runs", "workflows", "requests", "items", "agents", "plans", "planItems", "schedule", "inputs"];
const COLLECTIONS = [...new Set([...OF_ALL, ...OF_A_RUN])];

export async function session({ start, cli }) {
  const tokens = {};
  for (const [name, options] of Object.entries(PRINCIPALS))
    tokens[name] = JSON.parse((await cli(["auth", "issue", name, ...options, "--json"])) || "{}").token;
  const daemon = await start();
  const { identity } = (await daemon.call("hello", HELLO)).result;
  const target = { workspaceId: identity.workspaceId, instanceId: identity.instanceId };
  const vars = { topic: { slug: "alices", title: "Alice's" } };
  const { runs } = (await daemon.call("runs.list", {})).result;
  const { workflows } = (await daemon.call("workflows.list", {})).result;
  const { plans } = (await daemon.call("plans.list", {})).result;
  const { items } = (await daemon.call("items.list", { planId: plans[0].id })).result;
  const parent = runs.find((run) => runs.some(({ parentRunId }) => parentRunId === run.id)) ?? runs[0];
  const other = runs.find(({ id }) => id !== parent.id);
  const { steps } = (await daemon.call("runs.get", { runId: parent.id })).result;

  /** Turn every page of `params`, at most `most` of them. */
  const walk = async (params, as, most = 40) => {
    let cursor;
    const cursors = [];
    for (let page = 0; page < most; page += 1) {
      const answer = await daemon.call("operator.page", { ...params, target, ...(cursor && { cursor }) }, as);
      cursor = answer.result?.nextCursor;
      if (!cursor) break;
      cursors.push(cursor);
    }
    return cursors;
  };

  // The owner reads all there is, a few rows at a time and at once.
  await daemon.call("operator.discover", {});
  await daemon.call("operator.config", { target });
  for (const collection of OF_ALL) {
    await walk({ collection });
    await walk({ collection, limit: 3 });
    await walk({ collection, planId: plans[0].id, limit: 4 });
  }
  for (const { id: runId } of runs)
    for (const collection of OF_A_RUN) {
      await walk({ collection, runId });
      await walk({ collection, runId, limit: 2 }, undefined, 6);
    }
  for (const status of ["running", "succeeded", "failed", "waiting", "cancelled", "stale"])
    await walk({ collection: "runs", status: [status], limit: 2 });
  await walk({ collection: "runs", status: ["succeeded", "failed"] });
  for (const { id: workflowId, version: workflowVersion } of workflows)
    for (const collection of ["graph", "choices", "runs", "workflows"]) {
      await walk({ collection, workflowId });
      await walk({ collection, workflowId, workflowVersion, limit: 5 });
      await walk({ collection, workflowId, workflowVersion: "none" });
    }
  for (const { id: itemId } of items.slice(0, 6)) await walk({ collection: "schedule", planId: plans[0].id, itemId });

  // Every filter on every collection: which are refused, and how.
  const filters = {
    runId: parent.id,
    workflowId: parent.workflowId,
    workflowVersion: "1",
    stepRunId: steps[0].stepRunId ?? steps[0].id,
    requestId: runs.find((run) => run.requestId)?.requestId ?? "none",
    status: ["succeeded"],
    planId: plans[0].id,
    itemId: items[0].id,
  };
  for (const collection of [...COLLECTIONS, "nothing"]) {
    for (const [name, value] of Object.entries(filters))
      await daemon.call("operator.page", { target, collection, [name]: value, limit: 5 });
    await daemon.call("operator.page", { target, collection, runId: parent.id, stepRunId: filters.stepRunId });
    await daemon.call("operator.page", { target, collection, runId: "run_none" });
    await daemon.call("operator.page", { target, collection, planId: "none" });
  }

  // A cursor belongs to what it was given for, and to who got it.
  const [cursor] = await walk({ collection: "events", runId: parent.id, limit: 2 }, undefined, 1);
  const events = { collection: "events", runId: parent.id, limit: 2, target, cursor };
  await daemon.call("operator.page", events);
  await daemon.call("operator.page", { ...events, limit: 3 });
  await daemon.call("operator.page", { ...events, collection: "steps" });
  await daemon.call("operator.page", { ...events, runId: other.id });
  await daemon.call("operator.page", { ...events, cursor: `${cursor}x` });
  await daemon.call("operator.page", { ...events, cursor: cursor.slice(1) });
  await daemon.call("operator.page", { ...events, cursor: "none" });
  await daemon.call("operator.page", events, { as: tokens.operator });
  for (const wrong of [
    { workspaceId: target.instanceId, instanceId: target.instanceId },
    { workspaceId: target.workspaceId, instanceId: target.workspaceId },
  ]) {
    await daemon.call("operator.page", { target: wrong, collection: "runs" });
    await daemon.call("operator.config", { target: wrong });
  }

  for (const { id: runId } of runs) {
    const { artifacts } = (await daemon.call("artifacts.list", { runId })).result;
    for (const { id: artifactId } of artifacts)
      for (const more of [{}, { maxBytes: 1 }, { maxBytes: 40 }])
        await daemon.call("operator.artifact", { artifactId, runId, target, ...more });
    await daemon.call("operator.artifact", { target, runId, artifactId: "none" });
    if (artifacts[0])
      await daemon.call("operator.artifact", { target, runId: runs.at(-1).id, artifactId: artifacts[0].id });
  }

  const checks = [{ purpose: "workflow" }, { purpose: "request" }, { purpose: "request", workflowId: "compare" }];
  for (const { id: workflowId } of workflows) {
    checks.push({ purpose: "workflow", workflowId }, { purpose: "workflow", workflowId, vars });
    checks.push({ purpose: "request", workflowId, request: { title: "A title", body: "A body", labels: ["a"] } });
  }
  const workflow = { purpose: "workflow", workflowId: "compare", vars };
  checks.push(
    { ...workflow, workflowVersion: "9" },
    { ...workflow, expectedWorkflowRevision: "stale" },
    { ...workflow, expectedConfigGeneration: "stale" },
    { ...workflow, overrides: { agents: { write: "scripted" } } },
    { ...workflow, overrides: { agents: { write: "nobody" } } },
    { ...workflow, overrides: { agents: { none: "scripted" } } },
  );
  for (const check of checks) await daemon.call("operator.preflight", { target, ...check });

  // The others see what is theirs to see.
  const each = Object.keys(PRINCIPALS).map((name) => ({ as: tokens[name] ?? "none" }));
  const pages = async (runId, as) => {
    for (const collection of OF_A_RUN) await walk({ collection, runId, limit: 30 }, as, 5);
    const { artifacts } = (await daemon.call("artifacts.list", { runId }, as)).result ?? {};
    for (const { id: artifactId } of artifacts ?? [])
      await daemon.call("operator.artifact", { artifactId, runId, target }, as);
  };
  for (const as of each) {
    await daemon.call("operator.discover", {}, as);
    await daemon.call("operator.config", { target }, as);
    for (const collection of OF_ALL) await walk({ collection, limit: 20 }, as);
    await walk({ collection: "planItems", planId: plans[0].id }, as);
    await walk({ collection: "schedule", planId: plans[0].id }, as);
    await walk({ collection: "graph", workflowId: "compare" }, as);
    await pages(parent.id, as);
    for (const check of [workflow, { purpose: "request", workflowId: "compare", request: { title: "T", body: "B" } }])
      await daemon.call("operator.preflight", { target, ...check }, as);
  }

  // Last, because a new run's id is random and runs are paged by id.
  const started = await daemon.call("runs.start", { workflowId: "compare", vars }, { as: tokens.alice });
  const own = started.result.runId;
  await daemon.until("inputs.list", { runId: own }, ({ inputs }) => inputs.length > 0);
  await rest(daemon, own);
  for (const as of [undefined, ...each]) await pages(own, as);
  for (const name of ["alice", "narrow"])
    for (const collection of OF_ALL) await walk({ collection }, { as: tokens[name] });
  await daemon.stop();
}
