/** Every read of a store the TypeScript wrote, with the filters and pages a client uses. */
export const about = "every read, on a store the TypeScript wrote";

export async function run(daemon) {
  const { call } = daemon;
  await call("hello", { protocol: { major: 2, minor: 0 }, client: "compare/1.0.0" });
  const runs = (await call("runs.list", {})).result.runs;
  for (const params of [
    { roots: true },
    { status: ["succeeded"] },
    { status: [] },
    { status: ["failed", "running"] },
    { limit: 2 },
    { limit: 2, offset: 1 },
    { parentRunId: runs[0].id },
    { requestId: runs[0].requestId ?? "none" },
  ])
    await call("runs.list", params);
  for (const { id: runId } of runs) {
    await call("runs.get", { runId });
    await call("runs.get", { runId, operations: true });
    const events = (await call("runs.events", { runId })).result.events;
    await call("runs.events", { runId, limit: 3 });
    await call("runs.events", { runId, after: 2, limit: 2 });
    await call("runs.events", { runId, before: events.length, limit: 2 });
    await call("runs.events", { runId, types: ["run.created", "nothing"] });
    await call("runs.recovery", { runId });
    await call("runs.dryRunReport", { runId });
    await call("runs.liveSession", { runId });
    await call("inputs.list", { runId });
    await call("claims.list", { runId });
    const { artifacts } = (await call("artifacts.list", { runId })).result;
    for (const artifact of artifacts) await call("artifacts.get", { artifactId: artifact.id });
    if (artifacts[0]) {
      const { name } = artifacts[0];
      await call("artifacts.get", { runId, name });
      await call("artifacts.get", { runId, name, version: 1 });
      await call("artifacts.get", { runId, name, version: 99 });
      await call("artifacts.get", { runId, name, maxBytes: 1 });
    }
  }
  await call("artifacts.list", {});
  await call("artifacts.list", { kind: "review", limit: 2 });
  await call("inputs.list", {});
  await call("claims.list", {});
  for (const query of ["demo", "token", "TOKEN", "é", "no such text", "a.*b"]) await call("search", { query });
  await call("search", { query: "demo", limit: 1 });

  const { workflows } = (await call("workflows.list", {})).result;
  for (const { id } of workflows) {
    const answer = await call("workflows.get", { id });
    await call("workflows.get", { id, version: "none" });
    for (const node of answer.result?.workflow?.nodes ?? []) await call("workflows.get", { id: `${id}::${node.id}` });
  }
  await call("config.get", {});
  await call("config.get", { flatSchema: false });
  await call("agents.list", {});
  await call("agents.detect", {});

  const { plans } = (await call("plans.list", {})).result;
  for (const { id: planId } of plans) {
    await call("plan.get", { planId });
    const { items } = (await call("items.list", { planId })).result;
    await call("items.list", { planId, status: ["done"] });
    await call("items.list", { planId, text: "a", limit: 1 });
    await call("schedule.get", { planId });
    for (const item of items) await call("schedule.explain", { planId, workItemId: item.id });
    await call("dependencies.list", { planId });
    await call("risks.list", { planId });
    await call("decisions.list", { planId });
    await call("journal.list", { planId });
    await call("journal.list", { planId, after: 2, limit: 3 });
    await call("journal.list", { planId, before: 5, limit: 3 });
  }
  await call("requests.admissions", {});
  await call("secrets.list", {});
}
