/**
 * A plugin that calls each method of the plan service while it registers, and writes how each call
 * ended to `calls` beside it, one JSON value on each line. For ../plan_calls.rs, which gives it to both
 * daemons.
 */
import { appendFileSync } from "node:fs";

const by = { kind: "human", actor: "a person" };
const at = "2026-01-01T00:00:00.000Z";
const artifact = (name, kind, data) => ({
  id: `artifact-${name}`,
  kind,
  name,
  mediaType: "text/markdown",
  contentHash: "0",
  size: 1,
  version: 1,
  producedBy: { runId: "run-1", stepRunId: "step-1", nodeId: "n", attempt: 1 },
  parents: [],
  data,
  createdAt: at,
});

export default {
  name: "plan-caller",
  async register({ plan }) {
    const tell = (value) => appendFileSync(new URL("calls", import.meta.url), JSON.stringify(value) + "\n");
    /** Tells how the call ended. Its value, if it has one. */
    const call = async (method, ...args) => {
      // Records of one millisecond have no order, so no call here makes two of a kind, or starts too soon.
      await new Promise((done) => setTimeout(done, 3));
      try {
        const value = await plan[method](...args);
        tell({ method, value });
        return value;
      } catch ({ name, code, message, details }) {
        tell({ method, error: { name, code, message, details } });
        return undefined;
      }
    };
    tell({ defaults: plan.defaults });

    const first = await call("ensurePlan");
    const plan2 = await call(
      "ensurePlan",
      { key: "second", name: "Second", description: "Another", policy: { concurrency: 3 }, requestId: "request-1" },
      by,
    );
    await call("ensurePlan", { key: "second", requestId: "request-2" });
    await call("getPlan", "second");
    await call("getPlan", "nothing");
    await call("requirePlan", first.id);
    await call("requirePlan", "nothing");
    const { id } = plan2;
    await call("updatePlan", id, { name: "Renamed", description: "More", status: "active", meta: { a: [1] } }, by);
    await call("linkRequest", id, "request-3", by);
    await call("linkRequest", id, "request-3");
    await call("planForRun", { requestId: "request-3" });
    await call("planForRun", { requestId: "nobody" });

    const waits = { on: "next@plan", requiredBy: "implement", rationale: "it needs the plan" };
    const risks = [{ key: "slow", title: "Too slow", likelihood: 4, impact: 5, affects: ["next"] }];
    const matrix = {
      criteria: [{ key: "cost", name: "Cost", weight: 2 }],
      options: [
        { key: "a", name: "A", scores: { cost: 3 } },
        { key: "b", name: "B", scores: { cost: 9 } },
      ],
    };
    const decisions = [{ key: "which", title: "Which one", blocks: ["base"], ...matrix }];
    const register = (item, more) =>
      call("registerWorkItems", id, { requestId: "request-1", items: [item], ...more }, by);
    await register({ slug: "base", title: "Base", estimate: "S" }, { decisions });
    await register(
      { slug: "next", title: "Next", dependsOn: ["base"], estimate: "L", priority: "high", risks: ["slow"] },
      { risks },
    );
    await register({ slug: "last", title: "Last", dependsOn: [waits] });
    await register({ slug: "Not A Slug" });
    await call("registerWorkItems", "nothing", { requestId: "request-1", items: [] }, by);
    const base = await call("findItem", id, "base");
    await call("findItem", id, "nothing");
    const next = await call("requireItem", id, "next");
    await call("requireItem", id, "nothing");
    await call("snapshot", id);
    await call("snapshot", "nothing");

    await call("updateWorkItem", base.id, { status: "in-progress", runId: "run-1" }, by);
    await call("updateWorkItem", "nothing", { status: "done" });
    await call("deferWorkItem", next.id, "not now", { blocked: true }, by);
    await call("deferWorkItem", next.id, "later");
    await call("clearDeferral", next.id);
    await call("updateWorkItem", next.id, { deferredReason: "again" });
    await call("updateWorkItem", next.id, { deferredReason: null });
    await call("recordProduced", base.id, artifact("spec", "spec", {}), by);
    const added = await call("addDependency", id, "last", { on: "base" }, by);
    await call("addDependency", id, "last", "nothing", by);
    const cycle = await call("addDependency", id, "base", "last", by);
    await call("schedule", id);
    await call("resolveDependency", cycle.id, "waived", "it is a cycle", by);
    await call("resolveDependency", added.id, "waived", undefined, by);
    await call("resolveDependency", added.id, "open", "after all");
    await call("resolveDependency", "nothing", "waived", "no");
    await call("evaluateDependenciesOf", next.id);
    await call("evaluateDependenciesOf", next.id, "start");
    await call("reconcile", id);

    await call("upsertRisk", id, { key: "lost", title: "Lost", affects: ["base"], mitigatedBy: ["next"] }, by);
    await call("upsertRisk", id, { key: "lost", title: "Lost work", impact: 2 }, by, {});
    await call("upsertRisk", id, { key: "Not A Key" }, by);
    await call("updateRisk", id, "lost", { status: "mitigated", owner: "someone", likelihood: 1 }, by);
    await call("updateRisk", id, "nothing", { status: "open" });
    await call("upsertDecision", id, { key: "how", title: "How", ...matrix }, by);
    await call("evaluateDecision", id, "how");
    await call("evaluateDecision", id, "which", { chosen: "a", decidedBy: "human", rationale: "cheap" }, by);
    await call("evaluateDecision", id, "which", { chosen: "nothing" });
    await call("reopenDecision", id, "which", by);
    await call("reopenDecision", id, "nothing");

    await call("schedule", id);
    await call("schedule", id, { policy: { concurrency: 1 }, running: [base.id], record: true, runId: "run-1" });
    await call("compactSchedule", id, { running: [base.id] });
    await call("explain", id, "last");
    await call("agentSlotWaits", "run-1");
    await call("upstreamContext", next.id);
    await call(
      "ingestArtifact",
      artifact("risks", "risk-register", { risks: [{ key: "new", title: "New", affects: ["base"] }] }),
      { planId: id, workItemId: base.id, runId: "run-1" },
    );
    const run = { id: "run-1", workItemId: base.id, requestId: "request-1", status: "completed", outcome: "success" };
    await call(
      "onArtifactRecorded",
      run,
      artifact("matrix", "decision-matrix", { key: "how", title: "How", ...matrix }),
    );
    await call("onArtifactRecorded", { id: "run-2" }, artifact("other", "note", {}));
    await call("onWorkItemsProjected", [{ workItem: next, previous: "pending", changes: { status: "done" } }], "run-1");
    await call("onRunFinished", run);
    await call("listPlans");
    await call("snapshot", id);
    await call("journalOf", id);
  },
};
