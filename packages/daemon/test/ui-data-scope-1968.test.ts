/**
 * #1968: a view never widens what its viewer can read. For every data source and every kind of
 * credential, the rows and counts `ui.data.query`'s resolvers answer are held to the caller's own
 * direct call to the source's method, through the same guard: never a row or a count the direct
 * call would not give. A source whose method the caller may not call is `forbidden` for that
 * binding only, and an object outside the caller's scope is `not-found`, exactly as a missing one.
 *
 * The matrix covers the sources of spec 1.1 too (#1976): the count over time, a plan's
 * dependencies and a workflow's nodes and edges.
 */
import { beforeAll, describe, expect, it } from "vitest";
import { isOrreryError } from "@orrery/core";
import {
  DISPLAY_STATUSES,
  ITEM_CLASSIFICATIONS,
  UI_DATA_SOURCES,
  UiBindingResultSchema,
  type UiBinding,
  type UiBindingResult,
  type UiDataSourceId,
  type UiRow,
} from "@orrery/protocol";
import type { Principal } from "../src/auth/index.js";
import { uiDataFixture, type UiDataFixture } from "./ui-data-fixture.js";

type Json = Record<string, unknown>;
const at = (value: unknown, path: string): unknown =>
  path.split(".").reduce<unknown>((v, key) => (v && typeof v === "object" ? (v as Json)[key] : undefined), value);
const list = (value: unknown, key: string): Json[] => (at(value, key) as Json[] | undefined) ?? [];
const idOf = (row: UiRow, field: string): string | undefined => (row[field] as { id?: string } | undefined)?.id;
const tally = (rows: Json[], key: string): Record<string, number> => {
  const counts: Record<string, number> = {};
  for (const row of rows) counts[String(row[key])] = (counts[String(row[key])] ?? 0) + 1;
  return counts;
};
const groupCounts = (result: UiBindingResult & { state: "ok" }): Record<string, number> =>
  Object.fromEntries(
    result.groups!.items.map((group) => [group[result.groups!.key] as string, group["count"] as number]),
  );

interface Case {
  source: UiDataSourceId;
  binding: (f: UiDataFixture) => Omit<UiBinding, "source">;
  /** The caller's own call the answer is held to. */
  direct: (f: UiDataFixture) => { method: string; params?: Json };
  /** Holds an `ok` answer to what the direct call returned. */
  same: (answer: UiBindingResult & { state: "ok" }, direct: unknown, f: UiDataFixture) => void;
}

/** A rows source: the same objects in the same order as the direct call's rows, and its total. */
const rows =
  (key: string, idField: string, idPath: string, total?: string): Case["same"] =>
  (answer, direct) => {
    const models = list(direct, key);
    expect(answer.rows!.items.map((row) => idOf(row, idField))).toEqual(models.map((model) => at(model, idPath)));
    expect(answer.rows!.total).toBe(total ? at(direct, total) : models.length);
    expect(answer.rows!.truncated).toBe(false);
  };

const CASES: Case[] = [
  {
    source: "runs.list",
    binding: () => ({}),
    direct: () => ({ method: "runs.list", params: { limit: 50 } }),
    same: rows("runs", "run", "id", "total"),
  },
  {
    source: "runs.list",
    binding: () => ({ params: { status: ["waiting"], roots: true, workflowId: "other" }, limit: 2 }),
    direct: () => ({
      method: "runs.list",
      params: { status: ["waiting"], roots: true, workflowId: "other", limit: 2 },
    }),
    same: (answer, direct) => {
      const models = list(direct, "runs");
      expect(answer.rows!.items.map((row) => idOf(row, "run"))).toEqual(models.map((model) => model["id"]));
      expect(answer.rows!.total).toBe(at(direct, "total"));
    },
  },
  {
    source: "runs.countByStatus",
    binding: () => ({}),
    direct: () => ({ method: "runs.list", params: { limit: 500 } }),
    same: (answer, direct) => {
      expect(groupCounts(answer)).toEqual(tally(list(direct, "runs"), "status"));
      expect(answer.groups!.items.map((group) => group["status"])).toEqual(
        DISPLAY_STATUSES.filter((status) => list(direct, "runs").some((run) => run["status"] === status)),
      );
    },
  },
  {
    source: "runs.countByWorkflow",
    binding: () => ({ params: { status: ["waiting", "failed"] } }),
    direct: () => ({ method: "runs.list", params: { status: ["waiting", "failed"], limit: 500 } }),
    same: (answer, direct) => expect(groupCounts(answer)).toEqual(tally(list(direct, "runs"), "workflowId")),
  },
  {
    source: "run.steps",
    binding: (f) => ({ params: { runId: f.runs.alice } }),
    direct: (f) => ({ method: "runs.get", params: { runId: f.runs.alice } }),
    same: rows("steps", "step", "id"),
  },
  {
    source: "run.steps",
    binding: (f) => ({ params: { runId: f.runs.legacy } }),
    direct: (f) => ({ method: "runs.get", params: { runId: f.runs.legacy } }),
    same: rows("steps", "step", "id"),
  },
  {
    source: "inputs.list",
    binding: () => ({}),
    direct: () => ({ method: "inputs.list" }),
    same: (answer, direct) => {
      rows("inputs", "gate", "id")(answer, direct, undefined as never);
      expect(answer.rows!.items.map((row) => idOf(row, "run"))).toEqual(list(direct, "inputs").map((i) => i["runId"]));
    },
  },
  {
    source: "inputs.list",
    binding: (f) => ({ params: { runId: f.runs.bob, kind: ["decision"] } }),
    direct: (f) => ({ method: "inputs.list", params: { runId: f.runs.bob, kind: ["decision"] } }),
    same: rows("inputs", "gate", "id"),
  },
  {
    source: "agents.list",
    binding: () => ({}),
    direct: () => ({ method: "agents.list" }),
    same: rows("agents", "agent", "id"),
  },
  {
    source: "agents.sessionSlots",
    binding: () => ({}),
    direct: () => ({ method: "agents.list" }),
    same: (answer, direct) => {
      const slots = at(direct, "sessionSlots");
      const expected: Json = {};
      for (const [field, path] of [
        ["inUse", "inUse.total"],
        ["queued", "queued"],
        ["max", "limits.maxAgentSessions"],
      ])
        if (at(slots, path!) !== undefined) expected[field!] = at(slots, path!);
      expect(answer.record!.values).toEqual(expected);
    },
  },
  {
    source: "claims.list",
    binding: () => ({}),
    direct: () => ({ method: "claims.list" }),
    same: (answer, direct) => {
      rows("claims", "workItem", "workItemId")(answer, direct, undefined as never);
      expect(answer.rows!.items.map((row) => idOf(row, "run"))).toEqual(
        list(direct, "claims").map((claim) => at(claim, "owner.runId")),
      );
    },
  },
  {
    source: "plans.list",
    binding: () => ({}),
    direct: () => ({ method: "plans.list" }),
    same: rows("plans", "plan", "id"),
  },
  {
    source: "plan.items",
    binding: (f) => ({ params: { planId: f.plans.sso } }),
    direct: (f) => ({ method: "items.list", params: { planId: f.plans.sso, limit: 50 } }),
    same: (answer, direct) => {
      rows("items", "item", "id", "total")(answer, direct, undefined as never);
      // A claim's run is shown only where the direct call shows it.
      expect(answer.rows!.items.map((row) => idOf(row, "claimRun"))).toEqual(
        list(direct, "items").map((item) => at(item, "claim.runId")),
      );
    },
  },
  {
    source: "plan.items",
    binding: (f) => ({ params: { planId: f.plans.billing, status: ["pending", "ready"] } }),
    direct: (f) => ({
      method: "items.list",
      params: { planId: f.plans.billing, status: ["pending", "ready"], limit: 50 },
    }),
    same: rows("items", "item", "id", "total"),
  },
  {
    source: "plan.schedule",
    binding: () => ({ params: { planId: "sso" } }),
    direct: () => ({ method: "schedule.get", params: { planId: "sso" } }),
    same: (answer, direct) => {
      const schedule = at(direct, "schedule") as Json;
      const expected = Object.fromEntries(
        ITEM_CLASSIFICATIONS.map((name) => [name, (schedule[name] as unknown[]).length] as const).filter(
          ([, n]) => n > 0,
        ),
      );
      expect(groupCounts(answer)).toEqual(expected);
      for (const name of ITEM_CLASSIFICATIONS)
        expect(answer.record!.values[name]).toBe((schedule[name] as unknown[]).length);
      expect(answer.record!.values["openRisks"]).toBe(at(schedule, "risk.open"));
      expect(answer.record!.values["openDecisions"]).toBe((schedule["openDecisions"] as unknown[]).length);
    },
  },
  {
    source: "plan.schedule",
    binding: (f) => ({ params: { planId: f.plans.billing } }),
    direct: (f) => ({ method: "schedule.get", params: { planId: f.plans.billing } }),
    same: (answer, direct) =>
      expect(answer.record!.values["ready"]).toBe((at(direct, "schedule.ready") as unknown[]).length),
  },
  {
    source: "workflows.list",
    binding: () => ({}),
    direct: () => ({ method: "workflows.list" }),
    same: rows("workflows", "workflow", "id"),
  },
  // ---- spec 1.1 (#1976)
  {
    source: "runs.countByTime",
    binding: () => ({ params: { window: "P1D" } }),
    // A day by the hour, ending at the end of the clock hour the fixture's clock stands in.
    direct: (f) => ({
      method: "runs.list",
      params: {
        createdFrom: new Date((Math.floor(f.clock.now() / 3_600_000) + 1) * 3_600_000 - 86_400_000).toISOString(),
        limit: 500,
      },
    }),
    same: (answer, direct) => {
      const runs = list(direct, "runs");
      const buckets = answer.rows!.items;
      expect(buckets).toHaveLength(24);
      expect(answer.rows!.truncated).toBe(false);
      // Every bucket is the caller's own rows in that hour, in total and status by status.
      for (const bucket of buckets) {
        const [start, end] = [bucket["start"] as string, bucket["end"] as string];
        const inside = runs.filter(
          (run) => (run["createdAt"] as string) >= start && (run["createdAt"] as string) < end,
        );
        expect(bucket["total"]).toBe(inside.length);
        for (const status of DISPLAY_STATUSES)
          expect(bucket[status], status).toBe(inside.filter((run) => run["status"] === status).length);
      }
      expect(buckets.reduce((sum, bucket) => sum + (bucket["total"] as number), 0)).toBe(at(direct, "total"));
    },
  },
  {
    source: "runs.countByTime",
    binding: () => ({ params: { window: "P7D", by: "finished", workflowId: "other" } }),
    direct: () => ({ method: "runs.list", params: { workflowId: "other", limit: 500 } }),
    same: (answer, direct) => {
      const finished = list(direct, "runs").filter((run) => run["finishedAt"] !== undefined);
      expect(answer.rows!.items).toHaveLength(7);
      expect(answer.rows!.items.reduce((sum, bucket) => sum + (bucket["total"] as number), 0)).toBe(finished.length);
      expect(answer.rows!.items.at(-1)!["succeeded"]).toBe(finished.filter((r) => r["status"] === "succeeded").length);
    },
  },
  {
    source: "plan.dependencies",
    binding: (f) => ({ params: { planId: f.plans.sso } }),
    direct: (f) => ({ method: "dependencies.list", params: { planId: f.plans.sso } }),
    same: (answer, direct) => {
      rows("dependencies", "from", "from")(answer, direct, undefined as never);
      const models = list(direct, "dependencies");
      expect(answer.rows!.items.map((row) => idOf(row, "to"))).toEqual(models.map((m) => at(m, "target.workItemId")));
      expect(answer.rows!.items.map((row) => row["state"])).toEqual(models.map((m) => at(m, "evaluation.state")));
    },
  },
  {
    source: "plan.dependencies",
    binding: () => ({ params: { planId: "billing", status: ["open"] } }),
    direct: () => ({ method: "dependencies.list", params: { planId: "billing", status: ["open"] } }),
    same: rows("dependencies", "from", "from"),
  },
  {
    source: "workflow.nodes",
    binding: () => ({ params: { workflowId: "gated" } }),
    direct: () => ({ method: "workflows.get", params: { id: "gated" } }),
    same: (answer, direct) => {
      const nodes = list(direct, "workflow.nodes");
      expect(answer.rows!.items.map((row) => row["node"])).toEqual(nodes.map((node) => node["id"]));
      expect(answer.rows!.items.map((row) => row["type"])).toEqual(nodes.map((node) => node["type"]));
      expect(answer.rows!.total).toBe(nodes.length);
    },
  },
  {
    source: "workflow.edges",
    binding: () => ({ params: { workflowId: "other" } }),
    direct: () => ({ method: "workflows.get", params: { id: "other" } }),
    same: (answer, direct) =>
      expect(answer.rows!.items).toEqual(
        list(direct, "workflow.edges").map((edge) => ({ from: edge["from"], to: edge["to"] })),
      ),
  },
];

const WHO = [
  "owner",
  "operator",
  "viewer",
  "client",
  "workflowScoped",
  "ownedRuns",
  "planScoped",
  "runsOnly",
  "nothing",
] as const;
const NOT_FOUND = new Set(["RUN_NOT_FOUND", "PLAN_NOT_FOUND", "WORKFLOW_NOT_FOUND"]);

describe("every source answers what the caller's own direct call answers (#1968)", () => {
  let f: UiDataFixture;
  beforeAll(async () => {
    f = await uiDataFixture();
  });

  it("covers every source in the catalog", () => {
    expect([...new Set(CASES.map((c) => c.source))].sort()).toEqual(Object.keys(UI_DATA_SOURCES).sort());
  });

  describe.each(WHO)("as %s", (who) => {
    it.each(CASES.map((c, index) => [`${c.source} #${index}`, c] as const))("%s", async (_name, c) => {
      const principal: Principal = f.principals[who];
      const { method, params } = c.direct(f);
      let direct: unknown;
      let refused: string | undefined;
      try {
        direct = await f.call(principal, method, params);
      } catch (error) {
        refused = isOrreryError(error) ? error.code : (error as { code?: string }).code;
        expect(refused, String(error)).toBeDefined();
      }
      const audited = f.audit.records.length;
      const answer = await f.one(principal, { source: c.source, ...c.binding(f) });
      expect(UiBindingResultSchema.safeParse(answer).success).toBe(true);
      if (refused === "AUTH_FORBIDDEN") {
        expect(answer).toEqual({ state: "forbidden", permission: UI_DATA_SOURCES[c.source].permission });
        // Decided before the call: a view the viewer cannot fill writes no denial of its own.
        expect(f.audit.records.length).toBe(audited);
      } else if (refused !== undefined) {
        expect(NOT_FOUND.has(refused), refused).toBe(true);
        expect(answer).toEqual({ state: "not-found" });
      } else {
        expect(answer.state).toBe("ok");
        if (answer.state !== "ok") return;
        expect(answer.refreshOn).toEqual([...UI_DATA_SOURCES[c.source].refreshOn]);
        expect(answer.asOf).toBe(at(direct, "asOf"));
        c.same(answer, direct, f);
      }
    });
  });
});

describe("what each kind of credential sees through a view (#1968)", () => {
  let f: UiDataFixture;
  beforeAll(async () => {
    f = await uiDataFixture();
  });
  const runIds = (answer: UiBindingResult) =>
    answer.state === "ok" ? answer.rows!.items.map((row) => idOf(row, "run")).sort() : answer.state;
  const counts = (answer: UiBindingResult) => (answer.state === "ok" ? groupCounts(answer) : answer.state);

  it("an owned-runs credential sees its own runs, in rows and in every count", async () => {
    const { client, ownedRuns, owner } = f.principals;
    const mine = [f.runs.alice, f.runs.aliceOther, f.runs.aliceFailed].sort();
    expect(runIds(await f.one(client, { source: "runs.list" }))).toEqual(mine);
    expect(counts(await f.one(client, { source: "runs.countByStatus" }))).toEqual({ waiting: 2, failed: 1 });
    expect(counts(await f.one(client, { source: "runs.countByWorkflow" }))).toEqual({ gated: 2, other: 1 });
    expect(runIds(await f.one(ownedRuns, { source: "runs.list" }))).toEqual([f.runs.bob, f.runs.bobDone].sort());
    expect(counts(await f.one(ownedRuns, { source: "runs.countByStatus" }))).toEqual({ waiting: 1, succeeded: 1 });
    expect(counts(await f.one(owner, { source: "runs.countByStatus" }))).toEqual({
      waiting: 4,
      succeeded: 1,
      failed: 1,
    });
    // Open inputs and claims follow the runs.
    expect(runIds(await f.one(client, { source: "inputs.list" }))).toEqual([f.runs.alice, f.runs.aliceOther].sort());
    expect(runIds(await f.one(client, { source: "claims.list" }))).toEqual([f.runs.alice]);
    expect(runIds(await f.one(ownedRuns, { source: "claims.list" }))).toEqual([f.runs.bob]);
  });

  it("a workflow-scoped credential sees that workflow's runs only", async () => {
    const { workflowScoped } = f.principals;
    expect(runIds(await f.one(workflowScoped, { source: "runs.list" }))).toEqual(
      [f.runs.alice, f.runs.bob, f.runs.aliceFailed].sort(),
    );
    expect(counts(await f.one(workflowScoped, { source: "runs.countByWorkflow" }))).toEqual({ gated: 3 });
    expect(counts(await f.one(workflowScoped, { source: "runs.countByStatus" }))).toEqual({ waiting: 2, failed: 1 });
  });

  it("a run outside the caller's scope is not-found, exactly as a run that does not exist", async () => {
    const { client, workflowScoped, owner } = f.principals;
    const steps = (who: Principal, runId: string) => f.one(who, { source: "run.steps", params: { runId } });
    const missing = await steps(client, "run_01JNOTTHERE000000000000000");
    expect(missing).toEqual({ state: "not-found" });
    expect(await steps(client, f.runs.bob)).toEqual(missing);
    expect(await steps(client, f.runs.legacy)).toEqual(missing);
    expect(await steps(workflowScoped, f.runs.aliceOther)).toEqual(missing);
    expect((await steps(owner, f.runs.bob)).state).toBe("ok");
    expect((await steps(client, f.runs.alice)).state).toBe("ok");
    // A filter that names a hidden run answers nothing, never the hidden run's inputs or claims.
    for (const source of ["inputs.list", "claims.list"] as const) {
      const hidden = await f.one(client, { source, params: { runId: f.runs.bob } });
      const absent = await f.one(client, { source, params: { runId: "run_01JNOTTHERE000000000000000" } });
      expect(hidden.state === "ok" ? hidden.rows!.items : hidden).toEqual(absent.state === "ok" ? [] : absent);
    }
  });

  it("a plan outside the caller's scope is not-found, exactly as a plan that does not exist", async () => {
    const { planScoped, owner } = f.principals;
    const items = (who: Principal, planId: string) => f.one(who, { source: "plan.items", params: { planId } });
    const schedule = (who: Principal, planId: string) => f.one(who, { source: "plan.schedule", params: { planId } });
    const missing = await items(planScoped, "nope");
    expect(missing).toEqual({ state: "not-found" });
    expect(await items(planScoped, f.plans.billing)).toEqual(missing);
    expect(await items(planScoped, "billing")).toEqual(missing);
    expect(await schedule(planScoped, f.plans.billing)).toEqual(await schedule(planScoped, "nope"));
    expect((await items(planScoped, "sso")).state).toBe("ok");
    expect((await items(owner, f.plans.billing)).state).toBe("ok");
    const plans = await f.one(planScoped, { source: "plans.list" });
    expect(plans.state === "ok" && plans.rows!.items.map((row) => row["key"])).toEqual(["sso"]);
    // A claim held by somebody else's run is not shown on the plan-scoped caller's items.
    const mine = await items(planScoped, "sso");
    expect(mine.state === "ok" && mine.rows!.items.map((row) => idOf(row, "claimRun")).filter(Boolean)).toEqual([
      f.runs.alice,
    ]);
  });

  it("a missing permission is forbidden for that binding only", async () => {
    const { results } = await f.query(f.principals.runsOnly, {
      runs: { source: "runs.list" },
      agents: { source: "agents.list" },
      slots: { source: "agents.sessionSlots" },
      plans: { source: "plans.list" },
      items: { source: "plan.items", params: { planId: "sso" } },
      workflows: { source: "workflows.list" },
      waiting: { source: "inputs.list" },
    });
    expect(Object.fromEntries(Object.entries(results).map(([id, result]) => [id, result.state]))).toEqual({
      runs: "ok",
      agents: "forbidden",
      slots: "forbidden",
      plans: "forbidden",
      items: "forbidden",
      workflows: "forbidden",
      waiting: "ok",
    });
    expect(results["agents"]).toEqual({ state: "forbidden", permission: "agents.read" });
    expect(results["items"]).toEqual({ state: "forbidden", permission: "plan.read" });
    // A plan it may not read is forbidden, not not-found: it learns nothing about which plans exist.
    expect(await f.one(f.principals.runsOnly, { source: "plan.items", params: { planId: "nope" } })).toEqual(
      results["items"],
    );
    const nothing = await f.query(f.principals.nothing, {
      runs: { source: "runs.list" },
      agents: { source: "agents.list" },
    });
    expect(nothing.results).toEqual({
      runs: { state: "forbidden", permission: "runs.read" },
      agents: { state: "forbidden", permission: "agents.read" },
    });
    expect(nothing.calls).toEqual([]);
  });

  it("resolves a relative window against the daemon's clock, and only from the fixed set", async () => {
    const { owner } = f.principals;
    // The fixture's runs were created a minute apart; its clock stands at the last one.
    const within = await f.query(owner, { recent: { source: "runs.list", params: { createdWithin: "PT1H" } } });
    expect(within.calls[0]!.params["createdFrom"]).toBe(new Date(f.clock.now() - 3_600_000).toISOString());
    expect(within.calls[0]!.params).not.toHaveProperty("createdWithin");
    expect(runIds(within.results["recent"]!)).toHaveLength(6);
    f.clock.advance(3_600_000 - 2 * 60_000);
    const later = await f.one(owner, { source: "runs.list", params: { createdWithin: "PT1H" } });
    expect(runIds(later)).toEqual([f.runs.legacy, f.runs.aliceFailed, f.runs.bobDone].sort());
    const week = await f.one(owner, { source: "runs.countByStatus", params: { createdWithin: "P7D" } });
    expect(counts(week)).toEqual({ waiting: 4, succeeded: 1, failed: 1 });
    // A window or a filter the catalog does not list never reaches a method.
    for (const params of [
      { createdWithin: "PT5M" },
      { createdFrom: "2020-01-01T00:00:00Z" },
      { text: "x" },
      { limit: 500 },
    ]) {
      const refused = await f.query(owner, { b: { source: "runs.list", params } });
      expect(refused.results["b"]).toEqual({ state: "unavailable" });
      expect(refused.calls).toEqual([]);
    }
  });
});
