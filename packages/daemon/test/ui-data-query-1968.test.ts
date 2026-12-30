/**
 * #1968: the binding query itself. Each binding answers on its own; only bindings a stored
 * revision declares can run; answers stay within the row and byte bounds and say when they were
 * cut; a credential that stopped being valid ends the call; and the registry of resolvers is held
 * to the catalog and to the daemon's operation inventory.
 */
import { describe, expect, it } from "vitest";
import { OrreryError } from "@orrery/core";
import {
  ProtocolFault,
  UI_DATA_LIMITS,
  UI_DATA_SOURCES,
  UI_LIMITS,
  UiBindingResultSchema,
  type UiBinding,
  type UiBindingResult,
} from "@orrery/protocol";
import { OPERATIONS } from "../src/auth/index.js";
import {
  resolveUiBindings,
  UI_DATA_RESOLVERS,
  uiDataResolver,
  UiDataRateLimiter,
  type UiDataInvoke,
} from "../src/ui/data/index.js";

const NOW = new Date("2026-12-10T12:00:00.000Z");
const run = (i: number, extra: Record<string, unknown> = {}) => ({
  id: `run_${String(i).padStart(4, "0")}`,
  name: `Run ${i}`,
  workflowId: `wf-${i % 30}`,
  workflowVersion: "1",
  status: i % 3 ? "running" : "failed",
  createdAt: new Date(NOW.getTime() - i * 1000).toISOString(),
  ...extra,
});

/** A daemon of `count` runs behind `runs.list`, paging by cursor and filtering by status. */
function runsDaemon(count: number, extra: Record<string, unknown> = {}) {
  const all = Array.from({ length: count }, (_, i) => run(i, extra));
  const calls: Record<string, unknown>[] = [];
  const invoke: UiDataInvoke = async (method, params) => {
    calls.push({ method, ...params });
    if (method !== "runs.list") throw new OrreryError("NOT_SUPPORTED", `no ${method}`);
    const status = params["status"] as string[] | undefined;
    const matching = status ? all.filter((r) => status.includes(r.status)) : all;
    const from = params["cursor"] ? Number(params["cursor"]) : 0;
    const limit = params["limit"] as number;
    const page = matching.slice(from, from + limit);
    return {
      runs: page,
      total: matching.length,
      ...(from + limit < matching.length ? { nextCursor: String(from + limit) } : {}),
      asOf: NOW.toISOString(),
    };
  };
  return { invoke, calls, all };
}

const query = (
  data: Record<string, UiBinding>,
  invoke: UiDataInvoke,
  options: { bindings?: string[]; permitted?: (method: string) => boolean; recheck?: () => void } = {},
) => resolveUiBindings({ data, invoke, now: NOW, permitted: options.permitted ?? (() => true), ...options });

const ok = (result: UiBindingResult | undefined) => {
  if (result?.state !== "ok") throw new Error(`expected ok, got ${result?.state}`);
  return result;
};

describe("the registry of resolvers", () => {
  it("has exactly one resolver for each catalog source", () => {
    expect(Object.keys(UI_DATA_RESOLVERS).sort()).toEqual(Object.keys(UI_DATA_SOURCES).sort());
    for (const id of Object.keys(UI_DATA_SOURCES)) expect(uiDataResolver(id)).toBe(UI_DATA_RESOLVERS[id as never]);
    for (const id of ["constructor", "__proto__", "toString", "runs.events", "artifacts.get", "config.get", ""])
      expect(uiDataResolver(id), id).toBeUndefined();
  });

  it("holds every resolver to the method its source names, a read in OPERATIONS under the declared permission", () => {
    for (const [id, definition] of Object.entries(UI_DATA_SOURCES)) {
      const resolver = UI_DATA_RESOLVERS[id as keyof typeof UI_DATA_SOURCES];
      expect(resolver.methods[0], id).toBe(definition.method);
      for (const method of resolver.methods) {
        const operation = OPERATIONS[method];
        expect(operation, `${id} calls ${method}, which is not in OPERATIONS`).toBeDefined();
        expect(operation!.permission, `${id} via ${method}`).toBe(definition.permission);
        // A view reads. A method audited as a mutation is never one a resolver may call.
        expect(operation!.audit, `${id} via ${method}`).toBeUndefined();
        expect(operation!.additionalPermissions ?? [], `${id} via ${method}`).toEqual([]);
      }
    }
  });

  it("reads no event text, agent output, artifact, configuration, secret, memory or host telemetry method", () => {
    const methods = new Set(Object.values(UI_DATA_RESOLVERS).flatMap((resolver) => [...resolver.methods]));
    expect([...methods].sort()).toEqual(
      [
        "agents.list",
        "claims.list",
        // Spec 1.1 (#1976): a plan's dependencies and one workflow's graph.
        "dependencies.list",
        "inputs.list",
        "items.list",
        "plans.list",
        "runs.get",
        "runs.list",
        "schedule.get",
        "workflows.get",
        "workflows.list",
      ].sort(),
    );
  });
});

describe("resolveUiBindings", () => {
  it("answers only bindings the stored revision declares, and refuses any other before reading", async () => {
    const { invoke, calls } = runsDaemon(3);
    const data = { runs: { source: "runs.list" }, counts: { source: "runs.countByStatus" } };
    expect(Object.keys(await query(data, invoke))).toEqual(["runs", "counts"]);
    expect(Object.keys(await query(data, invoke, { bindings: ["counts", "counts"] }))).toEqual(["counts"]);
    calls.length = 0;
    for (const bindings of [["nope"], ["runs", "nope"], ["__proto__"], ["constructor"]])
      await expect(query(data, invoke, { bindings })).rejects.toMatchObject({
        code: "UI_VIEW_INVALID",
        details: { reason: "binding-missing" },
      });
    expect(calls).toEqual([]);
  });

  it("answers each binding on its own: one failing does not fail the others", async () => {
    const invoke: UiDataInvoke = async (method) => {
      if (method === "runs.list") return { runs: [run(1)], total: 1, asOf: NOW.toISOString() };
      if (method === "runs.get") throw new OrreryError("RUN_NOT_FOUND", "run x not found");
      if (method === "items.list") throw new OrreryError("PLAN_NOT_FOUND", "plan 'x' not found");
      if (method === "agents.list") throw new ProtocolFault("AUTH_FORBIDDEN", "not permitted");
      if (method === "workflows.list") throw new Error("the disk went away");
      if (method === "plans.list") throw new OrreryError("RUN_STATE", "The daemon is closing");
      return {};
    };
    const reported: string[] = [];
    const results = await resolveUiBindings({
      now: NOW,
      invoke,
      permitted: (method) => method !== "claims.list",
      report: (source) => reported.push(source),
      data: {
        runs: { source: "runs.list" },
        steps: { source: "run.steps", params: { runId: "x" } },
        items: { source: "plan.items", params: { planId: "x" } },
        agents: { source: "agents.list" },
        claims: { source: "claims.list" },
        workflows: { source: "workflows.list" },
        plans: { source: "plans.list" },
        newer: { source: "runs.countByTime" },
        badParams: { source: "runs.list", params: { text: "free text" } },
        idParams: { source: "run.steps", params: { runId: "../../etc/passwd" } },
        missingParams: { source: "run.steps" },
      },
    });
    expect(Object.fromEntries(Object.entries(results).map(([id, result]) => [id, result.state]))).toEqual({
      runs: "ok",
      steps: "not-found",
      items: "not-found",
      agents: "forbidden",
      claims: "forbidden",
      workflows: "unavailable",
      plans: "unavailable",
      newer: "unavailable",
      badParams: "unavailable",
      idParams: "unavailable",
      missingParams: "unavailable",
    });
    expect(results["agents"]).toEqual({ state: "forbidden", permission: "agents.read" });
    expect(results["claims"]).toEqual({ state: "forbidden", permission: "runs.read" });
    // What failed for a reason the viewer is not shown is reported, and only that.
    expect(reported.sort()).toEqual(["plans.list", "workflows.list"]);
    for (const result of Object.values(results)) expect(UiBindingResultSchema.safeParse(result).success).toBe(true);
    // No refusal says anything about why: not the message, not the id.
    expect(JSON.stringify(results)).not.toMatch(/disk|closing|not found|passwd/);
  });

  it("ends the whole call when the credential stopped being valid, during a read or at the recheck", async () => {
    for (const code of ["AUTH_INVALID", "AUTH_REQUIRED"] as const) {
      const invoke: UiDataInvoke = async (method) => {
        if (method === "agents.list") throw new ProtocolFault(code, "invalid credentials");
        return { runs: [run(1)], total: 1, asOf: NOW.toISOString() };
      };
      await expect(
        query({ runs: { source: "runs.list" }, agents: { source: "agents.list" } }, invoke),
      ).rejects.toMatchObject({ code });
    }
    const { invoke, calls } = runsDaemon(3);
    let checks = 0;
    await expect(
      query({ a: { source: "runs.list" }, b: { source: "runs.list", params: { roots: true } } }, invoke, {
        recheck: () => {
          if (++checks === 1) throw new ProtocolFault("AUTH_FORBIDDEN", "not permitted");
        },
      }),
    ).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    // Refused after the first binding's read: the second was never made.
    expect(calls).toHaveLength(1);
  });

  it("reads once what two bindings share, and resolves every window against one instant", async () => {
    const { invoke, calls } = runsDaemon(10);
    await query(
      {
        byStatus: { source: "runs.countByStatus", params: { createdWithin: "P1D" } },
        byWorkflow: { source: "runs.countByWorkflow", params: { createdWithin: "P1D" } },
        again: { source: "runs.countByStatus", params: { createdWithin: "P1D" } },
        week: { source: "runs.countByStatus", params: { createdWithin: "P7D" } },
      },
      invoke,
    );
    expect(calls).toHaveLength(2);
    expect(calls.map((call) => call["createdFrom"])).toEqual([
      new Date(NOW.getTime() - 86_400_000).toISOString(),
      new Date(NOW.getTime() - 7 * 86_400_000).toISOString(),
    ]);
  });

  it("answers at most the rows a binding asked for, never more than the catalog's maximum", async () => {
    const { invoke, calls } = runsDaemon(300);
    const results = await query(
      {
        some: { source: "runs.list", limit: 7 },
        plenty: { source: "runs.list", limit: 100 },
        byDefault: { source: "runs.list", params: { roots: true } },
        tooMany: { source: "runs.list", limit: 5000 },
      },
      invoke,
    );
    expect(ok(results["some"]).rows).toMatchObject({ total: 300, truncated: true });
    expect(ok(results["some"]).rows!.items).toHaveLength(7);
    expect(ok(results["plenty"]).rows!.items).toHaveLength(UI_LIMITS.rows);
    expect(ok(results["byDefault"]).rows!.items).toHaveLength(UI_LIMITS.rowsDefault);
    expect(ok(results["tooMany"]).rows!.items).toHaveLength(UI_LIMITS.rows);
    // The over-asked binding is clamped to the same read as `plenty`, so the two share one call.
    expect(calls.map((call) => call["limit"])).toEqual([7, 100, 50]);
    // A source whose method has no limit is cut here, and says how many there were.
    const steps = Array.from({ length: 180 }, (_, i) => ({
      id: `step_${i}`,
      nodeId: `n${i}`,
      status: "succeeded",
      attempt: 1,
    }));
    const cut = await query({ steps: { source: "run.steps", params: { runId: "run_1" }, limit: 20 } }, async () => ({
      steps,
      asOf: NOW.toISOString(),
    }));
    expect(ok(cut["steps"]).rows).toMatchObject({ total: 180, truncated: true });
    expect(ok(cut["steps"]).rows!.items).toHaveLength(20);
    // The run the rows belong to is the one the result names (#2253), never the one the spec asked for.
    expect(ok(cut["steps"]).rows).not.toHaveProperty("subject");
    const named = await query({ steps: { source: "run.steps", params: { runId: "run_1" } } }, async () => ({
      run: { id: "run_as_read", workflowId: "as-read", name: "not sent" },
      steps,
      asOf: NOW.toISOString(),
    }));
    expect(ok(named["steps"]).rows!.subject).toEqual({
      idKind: "run",
      id: "run_as_read",
      workflowId: "as-read",
    });
  });

  it("counts every run the caller's list answers: exact past a page, by the list's own totals", async () => {
    const small = runsDaemon(120);
    const few = ok((await query({ s: { source: "runs.countByStatus" } }, small.invoke))["s"]);
    expect(few.groups!.items).toEqual([
      { status: "running", count: 80 },
      { status: "failed", count: 40 },
    ]);
    expect(small.calls).toHaveLength(1);

    const large = runsDaemon(1800);
    const many = ok((await query({ s: { source: "runs.countByStatus" } }, large.invoke))["s"]);
    expect(many.groups).toMatchObject({ key: "status", truncated: false });
    expect(many.groups!.items).toEqual([
      { status: "running", count: 1200 },
      { status: "failed", count: 600 },
    ]);
    // One page, then one count per status: never a walk of the whole list.
    expect(large.calls).toHaveLength(9);
    expect(large.calls.slice(1).every((call) => call["limit"] === 1)).toBe(true);
  });

  it("counts by workflow over the caller's rows, the top twenty, and says when it stopped early", async () => {
    const some = runsDaemon(1800);
    const top = ok((await query({ w: { source: "runs.countByWorkflow" } }, some.invoke))["w"]).groups!;
    expect(top.items).toHaveLength(UI_LIMITS.groups);
    expect(top.items[0]).toEqual({ workflowId: "wf-0", count: 60 });
    // Thirty workflows, twenty shown: the answer says groups were left out.
    expect(top.truncated).toBe(true);
    expect(some.calls).toHaveLength(4);

    const whole = runsDaemon(40);
    const all = ok(
      (await query({ w: { source: "runs.countByWorkflow", params: { status: ["failed"] } } }, whole.invoke))["w"],
    ).groups!;
    expect(all.truncated).toBe(false);
    expect(all.items.reduce((sum, group) => sum + (group["count"] as number), 0)).toBe(14);

    const huge = runsDaemon(6000);
    const capped = ok(
      (await query({ w: { source: "runs.countByWorkflow", params: { workflowId: "wf-1" } } }, huge.invoke))["w"],
    ).groups!;
    // The scan stops at its bound and the count says it is partial; it is never passed off as whole.
    expect(huge.calls).toHaveLength(10);
    expect(capped.truncated).toBe(true);
  });

  it("keeps a binding within 64 KiB by leaving rows out, and says so", async () => {
    const wide = {
      workflowId: "w".repeat(300),
      agentId: "a".repeat(300),
      outcome: "o".repeat(300),
      waitingOn: "x".repeat(300),
      workflowVersion: "v".repeat(300),
      error: { code: "E".repeat(300) },
    };
    const { invoke } = runsDaemon(100, wide);
    const result = ok((await query({ runs: { source: "runs.list", limit: 100 } }, invoke))["runs"]);
    expect(Buffer.byteLength(JSON.stringify(result))).toBeLessThanOrEqual(UI_DATA_LIMITS.bindingBytes);
    expect(result.rows!.truncated).toBe(true);
    expect(result.rows!.items.length).toBeGreaterThan(0);
    expect(result.rows!.items.length).toBeLessThan(100);
    expect(result.rows!.total).toBe(100);
    // Each cell was cut to the cell bound before the byte bound was reached for.
    expect((result.rows!.items[0]!["workflowId"] as string).length).toBe(UI_DATA_LIMITS.cellChars);
  });

  it("keeps the whole result within 256 KiB, cutting later bindings harder", async () => {
    const wide = {
      workflowId: "w".repeat(300),
      agentId: "a".repeat(300),
      outcome: "o".repeat(300),
      waitingOn: "x".repeat(300),
      workflowVersion: "v".repeat(300),
      error: { code: "E".repeat(300) },
    };
    const { invoke } = runsDaemon(100, wide);
    const data = Object.fromEntries(
      Array.from({ length: UI_LIMITS.bindings }, (_, i) => [
        `b${i}`,
        { source: "runs.list", limit: 100, params: { workflowId: `wf-${i}` } },
      ]),
    );
    const results = await query(data, invoke);
    expect(Object.keys(results)).toHaveLength(UI_LIMITS.bindings);
    const envelope = {
      viewId: "view_01JEXAMP1E0000000000000000",
      revision: 1,
      bindings: results,
      asOf: NOW.toISOString(),
    };
    expect(Buffer.byteLength(JSON.stringify(envelope))).toBeLessThanOrEqual(UI_DATA_LIMITS.resultBytes);
    const states = Object.values(results).map((result) => result.state);
    expect(states.filter((state) => state === "ok").length).toBeGreaterThanOrEqual(4);
    // Whatever did not fit is marked: cut rows say truncated, and nothing is silently missing.
    for (const result of Object.values(results))
      if (result.state === "ok") expect(result.rows!.truncated).toBe(true);
      else expect(result.state).toBe("unavailable");
  });

  it("never invents: a result with nothing in it answers empty shapes, not guesses", async () => {
    const results = await query(
      {
        runs: { source: "runs.list" },
        counts: { source: "runs.countByStatus" },
        slots: { source: "agents.sessionSlots" },
        schedule: { source: "plan.schedule", params: { planId: "sso" } },
      },
      async () => ({ asOf: "not a time" }),
    );
    expect(ok(results["runs"]).rows).toMatchObject({ items: [], total: 0, truncated: false });
    expect(ok(results["counts"]).groups!.items).toEqual([]);
    expect(ok(results["slots"]).record!.values).toEqual({});
    expect(ok(results["schedule"]).record!.values).toEqual({});
    expect(ok(results["schedule"]).groups!.items).toEqual([]);
    // A method that gave no usable time is stamped with the daemon's own.
    expect(ok(results["runs"]).asOf).toBe(NOW.toISOString());
  });
});

describe("the per-principal rate limit", () => {
  it("allows a minute's calls at once, then one as each second passes, and says when to retry", () => {
    let now = 1_000_000;
    const limiter = new UiDataRateLimiter({ now: () => now });
    for (let i = 0; i < UI_DATA_LIMITS.callsPerMinute; i++) expect(limiter.take("casey")).toBeUndefined();
    expect(limiter.take("casey")).toEqual({ retryAfterMs: 1000 });
    now += 400;
    expect(limiter.take("casey")).toEqual({ retryAfterMs: 600 });
    now += 600;
    expect(limiter.take("casey")).toBeUndefined();
    expect(limiter.take("casey")).toEqual({ retryAfterMs: 1000 });
    // A refusal spends nothing, and a full minute refills the whole bucket and no more.
    now += 10 * 60_000;
    for (let i = 0; i < UI_DATA_LIMITS.callsPerMinute; i++) expect(limiter.take("casey")).toBeUndefined();
    expect(limiter.take("casey")).toBeDefined();
  });

  it("is per principal, and a clock that steps back takes nothing away", () => {
    let now = 1_000_000;
    const limiter = new UiDataRateLimiter({ callsPerMinute: 2, now: () => now });
    expect(limiter.take("casey")).toBeUndefined();
    expect(limiter.take("casey")).toBeUndefined();
    expect(limiter.take("casey")).toEqual({ retryAfterMs: 30_000 });
    expect(limiter.take("riley")).toBeUndefined();
    now -= 60_000;
    expect(limiter.take("casey")).toEqual({ retryAfterMs: 30_000 });
    expect(limiter.take("riley")).toBeUndefined();
    expect(limiter.take("riley")).toBeDefined();
  });

  it("forgets principals whose bucket is full again, and never one still being limited", () => {
    let now = 0;
    const limiter = new UiDataRateLimiter({ callsPerMinute: 1, now: () => now });
    expect(limiter.take("held")).toBeUndefined();
    for (let i = 0; i < 2000; i++) {
      now += 1;
      expect(limiter.take(`p${i}`)).toBeUndefined();
    }
    // Two seconds on, `held` is still inside its minute however many others came and went.
    expect(limiter.take("held")).toEqual({ retryAfterMs: 60_000 - now });
    now = 61_000;
    expect(limiter.take("held")).toBeUndefined();
  });
});
