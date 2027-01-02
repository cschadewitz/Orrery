/**
 * The operator reads a coordinator needs (#1882, protocol 2.84): the runs status filter, inputs
 * across runs, and the agents, plans, planItems and schedule collections. Bounded, cursor-signed
 * and scope-filtered like the collections before them, and refused while the flag is off.
 */
import { describe, expect, it } from "vitest";
import { InMemoryEventStore } from "@orrery/store";
import type { AgentsListResult, OperatorPageParams } from "@orrery/protocol";
import { OperatorReadModel, operatorEventCollections, type OperatorReadOptions } from "../src/operator-read-model.js";
import { operatorAgentCollections, operatorPlanCollections } from "../src/operator-workspace-collections.js";
import type { Principal } from "../src/auth/principal.js";
import { planFixture } from "./plan-fixture.js";

const target = {
  workspaceId: "a05d4634-3cb0-451c-b0ba-6255ac03bf89",
  instanceId: "030ed95f-f03c-49c0-a3ae-8c932c508311",
};
const owner: Principal = {
  id: "owner",
  kind: "credential",
  credentialId: "owner-credential",
  scope: { runs: "all", workflows: "*" },
  permissions: new Set(["runs.read", "artifacts.read", "workflows.read", "plan.read", "agents.read"]),
};
/** The client preset's shape: its own runs only, and no workspace grant. */
const client: Principal = {
  id: "client",
  kind: "credential",
  credentialId: "client-credential",
  scope: { runs: "owned", workflows: "*" },
  permissions: new Set(["runs.read", "artifacts.read", "workflows.read", "runs.start", "inputs.answer"]),
};
const page = (collection: OperatorPageParams["collection"], extra: Partial<OperatorPageParams> = {}) => ({
  target,
  collection,
  limit: 50,
  ...extra,
});

/** Which run each principal started; a client sees only its own. */
const startedBy: Record<string, string> = { "run-a": "owner", "run-b": "client", "run-c": "client" };
const allowsRun = async (principal: Principal, runId: string) =>
  principal.scope.runs === "all" || startedBy[runId] === principal.id;

function model(
  principal: Principal,
  collections: OperatorReadOptions["collections"],
  coordinatorReads = true,
): OperatorReadModel {
  return new OperatorReadModel({
    target,
    orreryVersion: "test",
    protocol: { major: 2, minor: 85 },
    current: async () => principal,
    allowsRun,
    collections,
    operations: () => ["operator.discover", "operator.page"],
    coordinatorReads,
  });
}

async function runsWithInputs(): Promise<InMemoryEventStore> {
  const events = new InMemoryEventStore();
  for (const runId of ["run-a", "run-b", "run-c"]) {
    await events.append({
      type: "run.created",
      runId,
      payload: { workflowId: "wf", workflowVersion: "1", vars: {}, workspace: { hostId: "local", cwd: "/w" } },
    });
    await events.append({ type: "run.started", runId, payload: {} });
    await events.append({
      type: "human.requested",
      runId,
      payload: {
        requestId: `gate-${runId}`,
        stepRunId: `step-${runId}`,
        kind: "decision",
        question: `Continue ${runId}?`,
        options: [{ id: "yes", label: "Yes" }],
        context: {},
      },
    });
  }
  await events.append({ type: "run.completed", runId: "run-c", payload: { outcome: "success" } });
  return events;
}

describe("runs and inputs (2.84)", () => {
  it("filters runs by display status", async () => {
    const events = await runsWithInputs();
    const m = model(owner, operatorEventCollections({ events, allowsRun }));
    // With no lease store a row shows the engine's status, and the filter its display fold.
    const finished = await m.page(page("runs", { status: ["succeeded", "failed"] }));
    expect(finished.items.map((r) => [r.id, r.status])).toEqual([["run-c", "completed"]]);
    const running = await m.page(page("runs", { status: ["running"] }));
    expect(running.items.map((r) => r.id)).toEqual(["run-a", "run-b"]);
  });

  it("reads open inputs across every run the caller sees: a client its own runs' only", async () => {
    const events = await runsWithInputs();
    const collections = operatorEventCollections({ events, allowsRun });
    // run-c finished, so its gate is no longer open.
    expect((await model(owner, collections).page(page("inputs"))).items.map((r) => r.id)).toEqual([
      "gate-run-a",
      "gate-run-b",
    ]);
    const mine = await model(client, collections).page(page("inputs"));
    expect(mine.items.map((r) => [r.id, r.runId])).toEqual([["gate-run-b", "run-b"]]);
    expect(JSON.stringify(mine)).not.toContain("run-a");
  });

  it("pages inputs across runs with a signed cursor that a new input invalidates", async () => {
    const events = await runsWithInputs();
    const m = model(owner, operatorEventCollections({ events, allowsRun }));
    const first = await m.page(page("inputs", { limit: 1 }));
    expect(first.items.map((r) => r.id)).toEqual(["gate-run-a"]);
    const next = await m.page(page("inputs", { limit: 1, cursor: first.nextCursor }));
    expect(next.items.map((r) => r.id)).toEqual(["gate-run-b"]);
    expect((await m.page(page("inputs", { limit: 1, cursor: `${first.nextCursor}x` }))).restartRequired).toBe(true);
    await events.append({
      type: "human.requested",
      runId: "run-a",
      payload: { requestId: "late", stepRunId: "s", kind: "decision", question: "?", options: [], context: {} },
    });
    expect((await m.page(page("inputs", { limit: 1, cursor: first.nextCursor }))).restartRequired).toBe(true);
  });

  it("finds a request that came while another page was being read (#2683)", async () => {
    const events = new InMemoryEventStore();
    const created = { workflowId: "wf", workflowVersion: "1", vars: {}, workspace: { hostId: "local", cwd: "/w" } };
    await events.append({ type: "run.created", runId: "run-a", payload: created });
    const m = model(owner, operatorEventCollections({ events, allowsRun }));
    // It comes after the page took the run's last event, and before it asks whether the run waits.
    const lastSeq = events.lastSeq.bind(events);
    let late = true;
    events.lastSeq = async (runId) => {
      const seq = await lastSeq(runId);
      if (late) {
        late = false;
        const gate = { requestId: "late", stepRunId: "s", kind: "decision" as const, question: "?" };
        await events.append({ type: "human.requested", runId, payload: { ...gate, options: [], context: {} } });
      }
      return seq;
    };
    await m.page(page("inputs"));
    expect(late).toBe(false);
    // Nothing else is written to the run: it waits for the answer.
    expect((await m.page(page("inputs"))).items.map((r) => r.id)).toEqual(["late"]);
  });

  it("refuses all of it with the flag off, as a 2.83 daemon does", async () => {
    const events = await runsWithInputs();
    const m = model(owner, operatorEventCollections({ events, allowsRun }), false);
    await expect(m.page(page("inputs"))).rejects.toMatchObject({ code: "PROTOCOL_MESSAGE" });
    await expect(m.page(page("runs", { status: ["running"] }))).rejects.toMatchObject({ code: "PROTOCOL_MESSAGE" });
    await expect(m.page(page("agents"))).rejects.toMatchObject({ code: "NOT_SUPPORTED" });
  });

  it("takes each 2.84 filter only on the collections it belongs to", async () => {
    const m = model(owner, operatorEventCollections({ events: await runsWithInputs(), allowsRun }));
    await expect(m.page(page("events", { runId: "run-a", status: ["running"] }))).rejects.toMatchObject({
      code: "PROTOCOL_MESSAGE",
    });
    await expect(m.page(page("runs", { planId: "p" }))).rejects.toMatchObject({ code: "PROTOCOL_MESSAGE" });
    await expect(m.page(page("plans", { itemId: "i" }))).rejects.toMatchObject({ code: "PROTOCOL_MESSAGE" });
    await expect(m.page(page("plans", { runId: "run-a" }))).rejects.toMatchObject({ code: "PROTOCOL_MESSAGE" });
    await expect(m.page(page("schedule"))).rejects.toMatchObject({ code: "PROTOCOL_MESSAGE" });
  });
});

describe("agents, plans and the schedule (2.84)", () => {
  const agentsList = async (): Promise<AgentsListResult> => ({
    agents: [
      {
        id: "claude",
        name: "Claude",
        command: "/usr/local/bin/claude",
        hostId: "local",
        roles: ["coder"],
        state: "ok",
        consecutiveFailures: 0,
        lastSeenAt: "2026-12-10T00:00:00.000Z",
      },
      {
        id: "codex",
        hostId: "builder",
        roles: [],
        state: "down",
        consecutiveFailures: 2,
        lastError: { code: "AGENT_TRANSPORT", message: "PRIVATE detail" },
      },
    ],
    claims: [],
    sessionSlots: {
      limits: { maxAgentSessions: 4, agents: { claude: 2 }, hosts: {} },
      inUse: { total: 1, agents: { claude: 1 }, hosts: { local: 1 } },
      queued: 3,
    },
    asOf: "2026-12-10T00:00:00.000Z",
  });

  it("lists agents with health, host and sessions, then the daemon's slots, never command or error text", async () => {
    const m = model(owner, operatorAgentCollections({ agentsList }));
    const result = await m.page(page("agents"));
    expect(result.items).toEqual([
      {
        id: "claude",
        kind: "agent",
        agentId: "claude",
        hostId: "local",
        status: "ok",
        text: "Claude",
        at: "2026-12-10T00:00:00.000Z",
        counts: { sessions: 1, maxSessions: 2 },
        omitted: ["command", "error-message"],
      },
      {
        id: "codex",
        kind: "agent",
        agentId: "codex",
        hostId: "builder",
        status: "down",
        errorCode: "AGENT_TRANSPORT",
        counts: { sessions: 0 },
        omitted: ["command", "error-message"],
      },
      { id: "session-slots", kind: "session-slots", counts: { sessions: 1, queued: 3, maxSessions: 4 } },
    ]);
    expect(JSON.stringify(result)).not.toMatch(/PRIVATE|usr\/local/);
  });

  it("offers the workspace collections only to a caller with their grant, and only with the flag on", async () => {
    const f = await planFixture();
    const collections = {
      ...operatorAgentCollections({ agentsList }),
      ...operatorPlanCollections({ plans: f.plans, allowsRun }),
    };
    expect((await model(owner, collections).discover()).collections.sort()).toEqual([
      "agents",
      "planItems",
      "plans",
      "schedule",
    ]);
    expect((await model(owner, collections, false).discover()).collections).toEqual([]);
    expect((await model(client, collections).discover()).collections).toEqual([]);
    await expect(model(client, collections).page(page("plans"))).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    await expect(model(client, collections).page(page("agents"))).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
  });

  it("lists plans with counts, one plan by id or key", async () => {
    const f = await planFixture();
    const m = model(owner, operatorPlanCollections({ plans: f.plans, allowsRun }));
    const all = await m.page(page("plans"));
    expect(all.items).toHaveLength(1);
    expect(all.items[0]).toMatchObject({
      id: f.planId,
      kind: "plan",
      planId: f.planId,
      slug: "sso",
      text: "SSO rollout",
    });
    expect(all.items[0]!.counts).toMatchObject({ ready: expect.any(Number), held: 1, done: 1, failed: 1 });
    expect((await m.page(page("plans", { planId: "sso" }))).items.map((r) => r.id)).toEqual([f.planId]);
    expect((await m.page(page("plans", { planId: "other" }))).items).toEqual([]);
  });

  it("reads one plan's items with dependencies and risk, then its open decisions and risks, in signed pages", async () => {
    const f = await planFixture();
    const m = model(owner, operatorPlanCollections({ plans: f.plans, allowsRun }));
    const rows = [];
    let cursor: string | undefined;
    do {
      const result = await m.page(page("planItems", { planId: "sso", limit: 4, ...(cursor ? { cursor } : {}) }));
      expect(result.restartRequired).toBe(false);
      rows.push(...result.items);
      cursor = result.nextCursor;
    } while (cursor);
    const items = rows.filter((r) => r.kind === "plan-item");
    expect(items).toHaveLength(Object.keys(f.ids).length);
    expect(items.find((r) => r.slug === "auth-ui")).toMatchObject({
      planId: f.planId,
      workItemId: f.ids["auth-ui"],
      classification: "waiting",
      workItemIds: [f.ids["auth-api"]],
    });
    expect(items.find((r) => r.slug === "auth-crypto")).toMatchObject({
      classification: "held",
      riskLevel: "critical",
    });
    expect(items.find((r) => r.slug === "auth-metrics")).toMatchObject({ runId: "run-metrics" });
    expect(rows.filter((r) => r.kind === "plan-decision")).toEqual([
      expect.objectContaining({ id: f.decisionId, slug: "datastore", workItemIds: [f.ids["auth-store"]] }),
    ]);
    expect(
      rows
        .filter((r) => r.kind === "plan-risk")
        .map((r) => r.slug)
        .sort(),
    ).toEqual(["key-leak", "vendor-slip"]);
    // The risk's mitigation is not read out. Match the fixture's sentence, not a bare "HSM":
    // a random Crockford id such as dec_…VYHSM1… can hold those three letters.
    expect(JSON.stringify(rows)).not.toContain("Rotate through the HSM");
  });

  it("says what the scheduler holds and why, and for one item its whole account", async () => {
    const f = await planFixture();
    const m = model(owner, operatorPlanCollections({ plans: f.plans, allowsRun }));
    const schedule = await m.page(page("schedule", { planId: f.planId }));
    const of = (slug: string) => schedule.items.find((r) => r.slug === slug);
    expect(of("auth-api")).toMatchObject({ kind: "scheduled-item", classification: "ready" });
    expect(of("auth-ui")).toMatchObject({ classification: "waiting", reasons: [expect.stringContaining("auth-api")] });
    expect(of("auth-crypto")).toMatchObject({ classification: "held", riskLevel: "critical" });
    expect(of("auth-spike")).toBeUndefined();
    const one = await m.page(page("schedule", { planId: "sso", itemId: "auth-ui" }));
    expect(one.items).toHaveLength(1);
    expect(one.items[0]).toMatchObject({ id: f.ids["auth-ui"], classification: "waiting" });
    expect(one.items[0]!.reasons!.length).toBeGreaterThan(1);
    const settled = await m.page(page("schedule", { planId: "sso", itemId: "auth-spike" }));
    expect(settled.items[0]).toMatchObject({ classification: "done" });
  });
});
