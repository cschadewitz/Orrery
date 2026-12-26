/**
 * #1976, the data half of spec 1.1: the count over time, a plan's dependencies and a workflow's
 * nodes and edges. Each is held to the same guarantees as the sources of #1968 (the scope matrix
 * in ui-data-scope-1968.test.ts has a row for each); this file holds what is particular to them:
 * which buckets a count over time answers, that it never answers a bucket it did not count in
 * full, and that a graph is its top level by allowlist and nothing a workflow or a dependency
 * holds beside it.
 */
import { beforeAll, describe, expect, it } from "vitest";
import {
  DISPLAY_STATUSES,
  UI_DATA_SOURCES,
  UI_LIMITS,
  UI_SPEC_VERSION,
  UI_TIME_BUCKETS,
  UI_TIME_WINDOWS,
  uiDataSource,
  validateUiSpec,
  type UiBinding,
  type UiBindingResult,
  type UiRow,
} from "@orrery/protocol";
import { resolveUiBindings, type UiDataInvoke } from "../src/ui/data/index.js";
import type { Principal } from "../src/auth/index.js";
import { CANARIES, uiDataFixture, type UiDataFixture } from "./ui-data-fixture.js";

const HOUR = 3_600_000;
const DAY = 24 * HOUR;
const NOW = new Date("2026-12-10T12:20:00.000Z");
/** The end of the clock hour `NOW` stands in: where every window ends. */
const END = Date.parse("2026-12-10T13:00:00.000Z");

const rowsOf = (result: UiBindingResult | undefined) => {
  if (result?.state !== "ok" || !result.rows) throw new Error(`expected rows, got ${result?.state}`);
  return result.rows;
};
const totals = (items: UiRow[]) => items.map((bucket) => bucket["total"]);

interface Run {
  id: string;
  status: string;
  createdAt: string;
  finishedAt?: string;
  workflowId: string;
}

/** A daemon of `runs` behind `runs.list`: newest first, `createdFrom`, paging by cursor. */
function runsDaemon(runs: Run[]) {
  const ordered = [...runs].sort((a, b) => b.createdAt.localeCompare(a.createdAt));
  const calls: Record<string, unknown>[] = [];
  const invoke: UiDataInvoke = async (method, params) => {
    calls.push({ method, ...params });
    if (method !== "runs.list") throw new Error(`no ${method}`);
    const from = params["createdFrom"] as string | undefined;
    const matching = ordered.filter(
      (run) => (!from || run.createdAt >= from) && (!params["workflowId"] || run.workflowId === params["workflowId"]),
    );
    const at = params["cursor"] ? Number(params["cursor"]) : 0;
    const limit = params["limit"] as number;
    return {
      runs: matching.slice(at, at + limit),
      total: matching.length,
      ...(at + limit < matching.length ? { nextCursor: String(at + limit) } : {}),
      asOf: NOW.toISOString(),
    };
  };
  return { invoke, calls };
}

const query = (binding: Omit<UiBinding, "source">, invoke: UiDataInvoke) =>
  resolveUiBindings({
    data: { b: { source: "runs.countByTime", ...binding } },
    invoke,
    now: NOW,
    permitted: () => true,
  }).then((results) => results["b"]);

const ago = (ms: number): string => new Date(NOW.getTime() - ms).toISOString();

describe("runs.countByTime: which buckets, and what is in each", () => {
  const runs: Run[] = [
    { id: "a", status: "running", createdAt: ago(5 * 60_000), workflowId: "w" },
    { id: "b", status: "failed", createdAt: ago(10 * 60_000), finishedAt: ago(6 * 60_000), workflowId: "w" },
    { id: "c", status: "succeeded", createdAt: ago(3 * HOUR), finishedAt: ago(30 * 60_000), workflowId: "v" },
    { id: "d", status: "succeeded", createdAt: ago(2 * DAY), finishedAt: ago(2 * DAY - HOUR), workflowId: "w" },
    // Created before any window here, finished inside the last day.
    { id: "e", status: "cancelled", createdAt: ago(40 * DAY), finishedAt: ago(2 * HOUR), workflowId: "w" },
  ];

  it.each(UI_TIME_WINDOWS)("%s is cut into its fixed buckets, ending at the end of the clock hour", async (window) => {
    const { bucketMs, buckets } = UI_TIME_BUCKETS[window];
    const answer = rowsOf(await query({ params: { window } }, runsDaemon(runs).invoke));
    expect(answer.items).toHaveLength(buckets);
    expect(buckets).toBeLessThanOrEqual(UI_LIMITS.timeBuckets);
    expect(answer.total).toBe(buckets);
    expect(answer.truncated).toBe(false);
    // Oldest first, edge to edge, each as wide as the window says, the last one in progress.
    answer.items.forEach((bucket, index) => {
      expect(Date.parse(bucket["start"] as string)).toBe(END - (buckets - index) * bucketMs);
      expect(Date.parse(bucket["end"] as string)).toBe(END - (buckets - index - 1) * bucketMs);
      expect(bucket["total"]).toBe(DISPLAY_STATUSES.reduce((sum, status) => sum + (bucket[status] as number), 0));
    });
    expect(Date.parse(answer.items.at(-1)!["end"] as string)).toBeGreaterThan(NOW.getTime());
    expect(Object.keys(answer.fields)).toEqual(Object.keys(UI_DATA_SOURCES["runs.countByTime"].shapes.rows.fields));
  });

  it("counts a run where it was created, by the status it has now", async () => {
    const day = rowsOf(await query({ params: { window: "P1D" } }, runsDaemon(runs).invoke));
    expect(totals(day.items).slice(-4)).toEqual([1, 0, 0, 2]);
    expect(day.items.at(-1)).toMatchObject({ total: 2, running: 1, failed: 1, succeeded: 0 });
    expect(day.items.at(-4)).toMatchObject({ total: 1, succeeded: 1 });
    const week = rowsOf(await query({ params: { window: "P7D" } }, runsDaemon(runs).invoke));
    expect(totals(week.items)).toEqual([0, 0, 0, 0, 1, 0, 3]);
  });

  it("counts by finish only runs that finished, where they finished, whenever they were created", async () => {
    const daemon = runsDaemon(runs);
    const day = rowsOf(await query({ params: { window: "P1D", by: "finished" } }, daemon.invoke));
    // The run created forty days ago finished two hours ago: it is counted, so the read is not narrowed.
    expect(daemon.calls.every((call) => !("createdFrom" in call))).toBe(true);
    expect(totals(day.items).slice(-3)).toEqual([1, 1, 1]);
    expect(day.items.at(-3)).toMatchObject({ total: 1, cancelled: 1 });
    expect(day.items.at(-1)).toMatchObject({ total: 1, failed: 1, running: 0 });
    expect(totals(day.items).reduce<number>((sum, n) => sum + (n as number), 0)).toBe(3);
  });

  it("sends the window as an instant and the closed filters, and nothing else", async () => {
    const daemon = runsDaemon(runs);
    const answer = rowsOf(
      await query({ params: { window: "P7D", workflowId: "w", roots: true, outcome: ["success"] } }, daemon.invoke),
    );
    expect(daemon.calls).toEqual([
      {
        method: "runs.list",
        createdFrom: new Date(END - 7 * DAY).toISOString(),
        workflowId: "w",
        roots: true,
        outcome: ["success"],
        limit: 500,
      },
    ]);
    expect(totals(answer.items)).toEqual([0, 0, 0, 0, 1, 0, 2]);
    // A status filter, a bucket width, an instant or a window outside the fixed set never reaches a read.
    for (const params of [
      { window: "P7D", status: ["failed"] },
      { window: "P7D", bucket: "PT1M" },
      { window: "PT1H" },
      { window: "P7D", createdFrom: "2020-01-01T00:00:00Z" },
      { window: "P7D", by: "updated" },
      {},
    ]) {
      const refused = runsDaemon(runs);
      expect(await query({ params }, refused.invoke)).toEqual({ state: "unavailable" });
      expect(refused.calls).toEqual([]);
    }
  });

  it("keeps the newest buckets under a smaller limit, and says buckets were left out", async () => {
    const answer = rowsOf(await query({ params: { window: "P1D" }, limit: 3 }, runsDaemon(runs).invoke));
    expect(totals(answer.items)).toEqual([0, 0, 2]);
    expect(answer.total).toBe(24);
    expect(answer.truncated).toBe(true);
    expect(Date.parse(answer.items.at(-1)!["end"] as string)).toBe(END);
  });
});

describe("runs.countByTime: a bucket is counted in full or not answered", () => {
  /** 5,400 runs, one every ten seconds back from now: fifteen hours' worth, past the scan bound of 5,000. */
  const many: Run[] = Array.from({ length: 5400 }, (_, i) => ({
    id: `r${i}`,
    status: i % 2 ? "succeeded" : "failed",
    createdAt: ago(i * 10_000),
    finishedAt: ago(i * 10_000 - 1000),
    workflowId: "w",
  }));

  it("by creation: answers the buckets newer than where the scan stopped, each exactly, and no other", async () => {
    const daemon = runsDaemon(many);
    const answer = rowsOf(await query({ params: { window: "P1D" } }, daemon.invoke));
    expect(daemon.calls).toHaveLength(10);
    expect(answer.truncated).toBe(true);
    // The scan read 5,000 rows, back to 13h53m20s ago: the hour that falls in is left out with all before it.
    const oldestRead = Date.parse(many[4999]!.createdAt);
    expect(answer.items.length).toBeGreaterThan(0);
    expect(answer.items.length).toBeLessThan(24);
    expect(answer.total).toBe(answer.items.length);
    for (const bucket of answer.items) {
      const [start, end] = [bucket["start"] as string, bucket["end"] as string];
      expect(Date.parse(start)).toBeGreaterThan(oldestRead);
      // Exactly what the whole store holds for that hour: never a partial count.
      const inside = many.filter((run) => run.createdAt >= start && run.createdAt < end);
      expect(bucket["total"]).toBe(inside.length);
      expect(bucket["failed"]).toBe(inside.filter((run) => run.status === "failed").length);
    }
    // The first bucket answered is the one right after the bucket the scan stopped in.
    expect(Date.parse(answer.items[0]!["start"] as string) - oldestRead).toBeLessThanOrEqual(HOUR);
  });

  it("by finish: a scan that stopped early answers no bucket at all", async () => {
    const answer = rowsOf(await query({ params: { window: "P1D", by: "finished" } }, runsDaemon(many).invoke));
    expect(answer.items).toEqual([]);
    expect(answer.total).toBe(0);
    expect(answer.truncated).toBe(true);
  });

  it("a store within the scan bound is whole in every bucket", async () => {
    const answer = rowsOf(await query({ params: { window: "P1D" } }, runsDaemon(many.slice(0, 4999)).invoke));
    expect(answer.truncated).toBe(false);
    expect(answer.items).toHaveLength(24);
    expect(totals(answer.items).reduce<number>((sum, n) => sum + (n as number), 0)).toBe(4999);
  });

  it("ignores a row with no instant that parses, and a status that is not one of the eight", async () => {
    const odd = [
      { id: "x", status: "exploded", createdAt: ago(60_000), workflowId: "w" },
      { id: "y", status: "running", createdAt: "not a time", workflowId: "w" },
      { id: "z", status: "running", createdAt: ago(120_000), finishedAt: "<script>", workflowId: "w" },
    ] as Run[];
    const created = rowsOf(await query({ params: { window: "P1D" } }, async () => ({ runs: odd, total: 3 })));
    expect(created.items.at(-1)).toMatchObject({ total: 2, running: 1 });
    expect(JSON.stringify(created)).not.toMatch(/exploded|script|not a time/);
    const finished = rowsOf(
      await query({ params: { window: "P1D", by: "finished" } }, async () => ({ runs: odd, total: 3 })),
    );
    expect(totals(finished.items).every((n) => n === 0)).toBe(true);
  });
});

describe("the sources of spec 1.1 behind the real guard (#1976)", () => {
  let f: UiDataFixture;
  beforeAll(async () => {
    f = await uiDataFixture();
  });
  const state = (result: UiBindingResult) => result.state;
  const one = (who: Principal, binding: UiBinding) => f.one(who, binding);

  it("counts over time only the runs the caller's own list answers", async () => {
    const { owner, client, ownedRuns, workflowScoped } = f.principals;
    const sum = async (who: Principal, params: Record<string, unknown> = {}) =>
      rowsOf(await one(who, { source: "runs.countByTime", params: { window: "P1D", ...params } })).items.reduce<
        Record<string, number>
      >((all, bucket) => {
        for (const status of ["total", ...DISPLAY_STATUSES])
          if (bucket[status]) all[status] = (all[status] ?? 0) + (bucket[status] as number);
        return all;
      }, {});
    expect(await sum(owner)).toEqual({ total: 6, waiting: 4, succeeded: 1, failed: 1 });
    expect(await sum(client)).toEqual({ total: 3, waiting: 2, failed: 1 });
    expect(await sum(ownedRuns)).toEqual({ total: 2, waiting: 1, succeeded: 1 });
    expect(await sum(workflowScoped)).toEqual({ total: 3, waiting: 2, failed: 1 });
    expect(await sum(owner, { by: "finished" })).toEqual({ total: 2, succeeded: 1, failed: 1 });
    expect(await sum(client, { by: "finished" })).toEqual({ total: 1, failed: 1 });
    // A filter that names somebody else's workflow or item answers zeros, never their runs.
    expect(await sum(workflowScoped, { workflowId: "other" })).toEqual({});
  });

  it("a workflow outside the caller's scope is not-found, exactly as one that does not exist", async () => {
    const { workflowScoped, owner } = f.principals;
    for (const source of ["workflow.nodes", "workflow.edges"] as const) {
      const missing = await one(workflowScoped, { source, params: { workflowId: "nope" } });
      expect(missing).toEqual({ state: "not-found" });
      expect(await one(workflowScoped, { source, params: { workflowId: "other" } })).toEqual(missing);
      expect(state(await one(workflowScoped, { source, params: { workflowId: "gated" } }))).toBe("ok");
      expect(state(await one(owner, { source, params: { workflowId: "other" } }))).toBe("ok");
      expect(await one(owner, { source, params: { workflowId: "nope" } })).toEqual(missing);
    }
  });

  it("a plan outside the caller's scope is not-found, exactly as one that does not exist", async () => {
    const { planScoped, owner } = f.principals;
    const deps = (who: Principal, planId: string) => one(who, { source: "plan.dependencies", params: { planId } });
    const missing = await deps(planScoped, "nope");
    expect(missing).toEqual({ state: "not-found" });
    expect(await deps(planScoped, "billing")).toEqual(missing);
    expect(await deps(planScoped, f.plans.billing)).toEqual(missing);
    expect(state(await deps(planScoped, "sso"))).toBe("ok");
    expect(state(await deps(owner, "billing"))).toBe("ok");
  });

  it("a missing permission is forbidden for that binding only, and nothing is read", async () => {
    const { results, calls } = await f.query(f.principals.runsOnly, {
      perDay: { source: "runs.countByTime", params: { window: "P7D" } },
      deps: { source: "plan.dependencies", params: { planId: "sso" } },
      nodes: { source: "workflow.nodes", params: { workflowId: "gated" } },
      edges: { source: "workflow.edges", params: { workflowId: "gated" } },
    });
    expect(results).toMatchObject({
      perDay: { state: "ok" },
      deps: { state: "forbidden", permission: "plan.read" },
      nodes: { state: "forbidden", permission: "workflows.read" },
      edges: { state: "forbidden", permission: "workflows.read" },
    });
    expect(calls.map((call) => call.method)).toEqual(["runs.list"]);
    // It learns nothing about which plans or workflows exist.
    expect(await one(f.principals.runsOnly, { source: "workflow.nodes", params: { workflowId: "nope" } })).toEqual(
      results["nodes"],
    );
  });

  it("reads one workflow once for its nodes and its edges, and answers the top-level graph by allowlist", async () => {
    const { results, calls } = await f.query(f.principals.owner, {
      nodes: { source: "workflow.nodes", params: { workflowId: "gated" } },
      edges: { source: "workflow.edges", params: { workflowId: "gated" } },
    });
    expect(calls).toEqual([{ method: "workflows.get", params: { id: "gated" } }]);
    // Whose nodes these are (#2253), once and from the workflow read; an edge needs no address.
    expect(rowsOf(results["nodes"]).subject).toEqual({ idKind: "workflow", id: "gated" });
    expect(rowsOf(results["edges"])).not.toHaveProperty("subject");
    expect(rowsOf(results["nodes"]).items).toEqual([
      { node: "s", type: "start" },
      { node: "gate", type: "gate", name: "Ship it" },
      { node: "shipped", type: "end" },
      { node: "held", type: "end" },
    ]);
    expect(rowsOf(results["edges"]).items).toEqual([
      { from: "s", to: "gate" },
      { from: "gate", to: "shipped" },
      { from: "gate", to: "held" },
    ]);
    // The question, the description, the condition, the label and the vars are in the direct read, and not here.
    const direct = JSON.stringify(await f.call(f.principals.owner, "workflows.get", { id: "gated" }));
    for (const hidden of [
      CANARIES.nodeDescription,
      CANARIES.edgeLabel,
      CANARIES.workflowVar,
      "choice ==",
      "Ship gated?",
    ]) {
      expect(direct).toContain(hidden);
      expect(JSON.stringify(results)).not.toContain(hidden);
    }
  });

  it("answers a plan's dependencies as edges: both ends, what kind, the live state, and no prose", async () => {
    const answer = rowsOf(
      await one(f.principals.owner, { source: "plan.dependencies", params: { planId: f.plans.sso } }),
    );
    const byKind = (kind: string) => answer.items.filter((row) => row["targetKind"] === kind);
    expect(answer.items).toHaveLength(2);
    expect(byKind("work-item")).toEqual([
      {
        from: { id: f.items["auth-ui"], name: "auth-ui" },
        to: { id: f.items["auth-api"], name: "auth-api" },
        targetKind: "work-item",
        type: "blocks",
        requiredBy: "start",
        status: "open",
        state: "waiting",
        updatedAt: expect.any(String),
      },
    ]);
    // A decision is not a work item: the edge says what kind it is and has no `to`.
    expect(byKind("decision")).toEqual([
      expect.objectContaining({ from: { id: f.items["auth-store"], name: "auth-store" }, state: "waiting" }),
    ]);
    expect(byKind("decision")[0]).not.toHaveProperty("to");
    const direct = JSON.stringify(await f.call(f.principals.owner, "dependencies.list", { planId: f.plans.sso }));
    expect(direct).toContain(CANARIES.dependencyRationale);
    expect(JSON.stringify(answer)).not.toMatch(/CANARY|waiting for|datastore/);
    // A status filter is the method's own.
    const open = rowsOf(
      await one(f.principals.owner, { source: "plan.dependencies", params: { planId: "sso", status: ["satisfied"] } }),
    );
    expect(open.items).toEqual([]);
  });
});

describe("spec 1.1 on this daemon", () => {
  it("is what the validator writes, and every 1.1 source has a resolver bound by the catalog's limits", () => {
    expect(UI_SPEC_VERSION).toEqual({ major: 1, minor: 1 });
    const added = Object.entries(UI_DATA_SOURCES).filter(([, source]) => source.since === 1);
    expect(added.map(([id]) => id).sort()).toEqual(
      ["plan.dependencies", "runs.countByTime", "workflow.edges", "workflow.nodes"].sort(),
    );
    for (const [id] of added) expect(uiDataSource(id)!.shapes.rows!.max).toBeLessThanOrEqual(UI_LIMITS.rows);
  });

  it("refuses a 1.1 source in a spec that says 1.0, so a stored minor is always true", () => {
    const spec = (minor: number) => ({
      spec: { major: 1, minor },
      title: "Runs per day",
      data: { week: { source: "runs.countByTime", params: { window: "P7D" } } },
      root: { id: "root", kind: "timeline", data: "week" },
    });
    expect(validateUiSpec(spec(1)).ok).toBe(true);
    const old = validateUiSpec(spec(0));
    expect(!old.ok && [...new Set(old.issues.map((issue) => issue.code))]).toEqual(["spec-version"]);
  });
});
