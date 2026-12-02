/**
 * Plan access scoped per plan (#366). A credential whose resource scope names its plans may
 * read and decide on those plans, through the plan methods only. Any other plan answers as a
 * plan that does not exist, in lists and lookups alike; a run id the principal's run scope
 * hides never leaves an item, claim or journal view; `plan.changed` reaches only principals
 * that can see the plan; and nothing workspace-wide opens to a plan-scoped principal.
 *
 * The plan is `plan-fixture.ts`'s, driven through the real method table and the guard, so
 * what is asserted is what a socket or HTTP caller would receive.
 */
import { describe, expect, it, vi } from "vitest";
import { PLAN_CHANGED, type HelloResult, type ItemsListResult, type JournalListResult } from "@orca/protocol";
import { methodsFor, type MethodContext } from "../src/index.js";
import {
  Authorizer,
  CredentialError,
  CredentialStore,
  MemoryAuditSink,
  OwnershipStore,
  PRESETS,
  bindPrincipal,
  orchestratorResolver,
  type Principal,
  type ResourceScope,
} from "../src/auth/index.js";
import { planFixture } from "./plan-fixture.js";

const meta = { transport: "socket" as const };

function principal(id: string, permissions: readonly string[], scope: ResourceScope): Principal {
  return { id, kind: "credential", credentialId: `cred-${id}`, permissions: new Set(permissions) as never, scope };
}

const PLAN_GRANTS = ["plan.read", "plan.write"] as const;

async function setup() {
  const f = await planFixture();
  // A second plan the scoped principal must not be able to tell from a plan that is not there.
  const other = await f.plan.ensurePlan({ key: "billing", requestId: "req-2" }, { kind: "human", actor: "t" });

  // A run the bot started, holding a claim on an item of the visible plan.
  await f.stores.events.append({
    type: "run.created",
    runId: "run-mine",
    payload: {
      workflowId: "sdlc-item",
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: "/work/orca", repo: "orca", branch: "main" },
      vars: {},
    },
  });
  await f.stores.claims.claim({
    workItemId: f.ids["auth-api"]!,
    runId: "run-mine",
    branch: "auth-api",
    at: f.clock.isoNow(),
  });

  const ownership = new OwnershipStore();
  ownership.record("run-mine", "bot");
  const audit = new MemoryAuditSink();
  const authorizer = new Authorizer({ resolver: orchestratorResolver(f.orchestrator), ownership, audit });
  const ctx: MethodContext = {
    orcaVersion: "0.9.0",
    capabilities: ["runs.read", "runs.control", "plan.read", "plan.write"],
    reads: f.reads,
    control: f.runControl,
    planControl: f.control,
  };
  const table = authorizer.guard(methodsFor(ctx));
  const call = (who: Principal, method: string, params: Record<string, unknown> = {}) => {
    const m = table[method]!;
    return m.handle(m.params.parse(params), bindPrincipal(ctx, who, meta));
  };

  // The bounded client the issue is about: its own runs, and one plan to coordinate.
  const bot = principal("bot", [...PRESETS.client.permissions, ...PLAN_GRANTS], {
    workflows: "*",
    runs: "owned",
    plans: ["sso"],
  });
  const owner = principal("owner", PRESETS.owner.permissions, PRESETS.owner.scope);
  return { f, other, authorizer, audit, call, bot, owner };
}

type Refusal = { code: string; message: string; details?: unknown };
const refusal = (p: unknown): Promise<Refusal> =>
  Promise.resolve(p).then(
    () => {
      throw new Error("expected a refusal");
    },
    (e: unknown) => e as Refusal,
  );

describe("a principal scoped to one plan", () => {
  it("lists only that plan, and reads it by id or by key", async () => {
    const { f, call, bot, owner } = await setup();
    const all = (await call(owner, "plans.list")) as { plans: { key: string }[] };
    expect(all.plans.map((p) => p.key).sort()).toEqual(["billing", "sso"]);
    const mine = (await call(bot, "plans.list")) as { plans: { key: string }[] };
    expect(mine.plans.map((p) => p.key)).toEqual(["sso"]);

    await expect(call(bot, "plan.get", { planId: "sso" })).resolves.toMatchObject({ plan: { id: f.planId } });
    await expect(call(bot, "plan.get", { planId: f.planId })).resolves.toMatchObject({ plan: { key: "sso" } });
  });

  it("gets for another plan exactly what a plan that does not exist gets", async () => {
    const { other, call, bot, owner, audit } = await setup();
    const same = (r: Refusal, id: string) => ({ ...r, message: r.message.replace(id, "ID") });
    for (const method of ["plan.get", "items.list", "schedule.get", "journal.list", "decisions.list"]) {
      const absent = await refusal(call(bot, method, { planId: "plan_nope" }));
      // The owner's not-found for a missing plan is the model's own; the bot's must match it.
      const ownerAbsent = await refusal(call(owner, method, { planId: "plan_nope" }));
      expect(absent.code).toBe("PLAN_NOT_FOUND");
      expect(same(absent, "plan_nope")).toEqual(same(ownerAbsent, "plan_nope"));
      for (const hidden of [other.id, "billing"]) {
        const r = await refusal(call(bot, method, { planId: hidden }));
        expect({ code: r.code, message: r.message.replace(hidden, "ID"), details: r.details }).toEqual({
          code: absent.code,
          message: absent.message.replace("plan_nope", "ID"),
          details: absent.details,
        });
      }
    }
    expect(audit.records.some((r) => r.reason === "plan-not-visible")).toBe(true);
  });

  it("decides on its plan and on no other", async () => {
    const { f, call, bot } = await setup();
    await expect(
      call(bot, "decisions.decide", { planId: "sso", key: "datastore", option: "cookie" }),
    ).resolves.toMatchObject({ decision: { key: "datastore", chosen: "cookie" } });
    await expect(
      call(bot, "risks.update", { planId: "sso", key: "vendor-slip", status: "accepted" }),
    ).resolves.toBeTruthy();
    expect(
      (await refusal(call(bot, "decisions.decide", { planId: "billing", key: "datastore", option: "cookie" }))).code,
    ).toBe("PLAN_NOT_FOUND");
    expect((await refusal(call(bot, "risks.update", { planId: "billing", key: "x", status: "accepted" }))).code).toBe(
      "PLAN_NOT_FOUND",
    );
    // The refused writes wrote nothing.
    expect((await f.plan.journalOf((await f.plan.requirePlan("billing")).id)).map((e) => e.type)).toEqual([
      "plan.created",
      "request.linked",
    ]);
  });

  it("never sees a run id outside its run scope in items, claims or the journal", async () => {
    const { f, call, bot, owner } = await setup();
    const items = (await call(bot, "items.list", { planId: "sso", limit: 200, offset: 0 })) as ItemsListResult;
    const bySlug = Object.fromEntries(items.items.map((i) => [i.slug, i]));
    // run-metrics is no run the bot started: its id is withheld wherever an item would carry it.
    expect(bySlug["auth-metrics"]).not.toHaveProperty("runId");
    expect(bySlug["auth-metrics"]).not.toHaveProperty("claim");
    expect(bySlug["auth-metrics"]!.status).toBe("in-progress");
    // run-mine is the bot's own, and stays.
    expect(bySlug["auth-api"]!.claim).toEqual({ runId: "run-mine" });
    expect(JSON.stringify(items)).not.toContain("run-metrics");

    // The owner sees both, unchanged.
    const full = (await call(owner, "items.list", { planId: "sso", limit: 200, offset: 0 })) as ItemsListResult;
    const fullBySlug = Object.fromEntries(full.items.map((i) => [i.slug, i]));
    expect(fullBySlug["auth-metrics"]).toMatchObject({ runId: "run-metrics", claim: { runId: "run-metrics" } });

    const journal = (await call(bot, "journal.list", { planId: "sso", limit: 500 })) as JournalListResult;
    const ownerJournal = (await call(owner, "journal.list", { planId: "sso", limit: 500 })) as JournalListResult;
    expect(JSON.stringify(ownerJournal)).toContain("run-metrics");
    expect(JSON.stringify(journal)).not.toContain("run-metrics");
    // Redaction removes ids, never entries or cursors.
    expect(journal.entries.map((e) => e.seq)).toEqual(ownerJournal.entries.map((e) => e.seq));
    expect(journal.lastSeq).toBe(ownerJournal.lastSeq);
    const update = journal.entries.find(
      (e) => e.type === "work-item.updated" && e.payload.workItemId === f.ids["auth-metrics"],
    )!;
    expect(update.payload.changes).toEqual({ status: "in-progress" });
    expect(update.summary).toContain("(hidden run)");
  });

  it("is not told what an item's hidden run is waiting on", async () => {
    const { f, call, bot, owner } = await setup();
    const slots = vi.spyOn(f.plan, "agentSlotWaits");
    const params = { planId: f.planId, workItemId: f.ids["auth-metrics"]! };
    await expect(call(bot, "schedule.explain", params)).resolves.toMatchObject({ lines: expect.any(Array) });
    expect(slots).not.toHaveBeenCalled();
    await call(owner, "schedule.explain", params);
    expect(slots).toHaveBeenCalledWith("run-metrics");
  });

  it("sees every run id when its run scope is unrestricted", async () => {
    const { call } = await setup();
    const lead = principal("lead", [...PRESETS.operator.permissions], { workflows: "*", runs: "all", plans: ["sso"] });
    const items = (await call(lead, "items.list", { planId: "sso", limit: 200, offset: 0 })) as ItemsListResult;
    expect(items.items.find((i) => i.slug === "auth-metrics")).toMatchObject({ runId: "run-metrics" });
    expect((await refusal(call(lead, "plan.get", { planId: "billing" }))).code).toBe("PLAN_NOT_FOUND");
    // Its runs are not narrowed by the plan list.
    await expect(call(lead, "runs.get", { runId: "run-mine" })).resolves.toBeTruthy();
  });

  it("receives plan.changed only for its plan", async () => {
    const { f, other, authorizer, bot } = await setup();
    const viewer = principal("viewer", PRESETS.viewer.permissions, PRESETS.viewer.scope);
    const allows = (p: Principal, planId: string) => authorizer.allowsNotification(p, PLAN_CHANGED, { planId });
    expect(await allows(bot, f.planId)).toBe(true);
    expect(await allows(bot, other.id)).toBe(false);
    expect(await allows(bot, "plan_nope")).toBe(false);
    expect(await allows(viewer, other.id)).toBe(true);
    // A restricted principal that names no plans still gets none.
    const client = principal("client", [...PRESETS.client.permissions, "plan.read"], PRESETS.client.scope);
    expect(await allows(client, f.planId)).toBe(false);
  });

  it("opens no workspace-wide path, and is told only about the plan methods it may use", async () => {
    const { authorizer, call, bot } = await setup();
    for (const method of ["requests.submit", "operator.submitRequest", "config.get", "agents.list"])
      expect(() => authorizer.checkOperation(bot, method, true, meta)).toThrow(
        expect.objectContaining({ code: "AUTH_FORBIDDEN" }),
      );
    // A linked work item needs the workspace plan grants, which a plan list does not give.
    await expect(
      call(bot, "runs.start", { workflowId: "sdlc-item", workItemId: "wi-1", vars: {} }),
    ).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    const hello = (await call(bot, "hello", {
      protocol: { major: 2, minor: 0 },
      client: "test/0",
    })) as HelloResult;
    expect(hello.capabilities).toEqual(expect.arrayContaining(["plan.read", "plan.write"]));
    expect(hello.methods ?? []).toEqual(expect.arrayContaining(["plans.list", "plan.get", "decisions.decide"]));

    // The same client without a plan list keeps the #328 rule: no plan method at all.
    const client = principal("client", [...PRESETS.client.permissions, ...PLAN_GRANTS], PRESETS.client.scope);
    expect(() => authorizer.checkOperation(client, "plans.list", true, meta)).toThrow(
      expect.objectContaining({ code: "AUTH_FORBIDDEN" }),
    );
  });
});

describe("issuing a plan-scoped credential", () => {
  it("grants the plan permissions to a scope that names its plans, and nothing else workspace-wide", async () => {
    const store = new CredentialStore();
    const issued = await store.issue({
      principal: "bot",
      permissions: [...PRESETS.client.permissions, ...PLAN_GRANTS],
      scope: { workflows: "*", runs: "owned", plans: ["sso"] },
    });
    expect(issued.credential.scope).toEqual({ workflows: "*", runs: "owned", plans: ["sso"] });
    await expect(
      store.issue({ principal: "bot", permissions: ["plan.read"], scope: { workflows: "*", runs: "owned" } }),
    ).rejects.toThrow(CredentialError);
    await expect(
      store.issue({
        principal: "bot",
        permissions: ["plan.read", "config.read"],
        scope: { workflows: "*", runs: "all", plans: ["sso"] },
      }),
    ).rejects.toThrow(/config\.read/);
  });
});
