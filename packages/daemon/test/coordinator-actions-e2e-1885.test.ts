/**
 * The action gate end to end (#1885): the scripted coordinator agent asks for `cancel_run` through
 * the real daemon, transport, gateway and guard; the owner decides over the wire; the run is
 * cancelled as the approver, with `via` on its event and on the audit record. Synthetic credentials.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { AgentSpecSchema } from "@orrery/core";
import { SessionSlots } from "@orrery/engine";
import { CoordinatorActionsListResultSchema, CoordinatorThreadResultSchema } from "@orrery/protocol";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { scriptedCoordinatorFactory, type ScriptedCoordinatorRecord } from "@orrery/testing";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { fixture } from "./fixture.js";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; details?: { reason?: string } };
};

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const AGENT = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });

async function setup() {
  const f = await fixture();
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  const owner = (await credentials.issue({ principal: "laptop", preset: "owner" })).token;
  // The same person, through a credential that may look and use the coordinator but not control runs.
  const looker = (
    await credentials.issue({
      principal: "laptop",
      permissions: ["runs.read", "workflows.read", "coordinator.use"],
      scope: { workflows: "*", runs: "all" },
    })
  ).token;
  const workspaceId = randomUUID();
  const identity = { workspaceId, instanceId: randomUUID() };
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-coordinator-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const records: ScriptedCoordinatorRecord[] = [];
  const factory = scriptedCoordinatorFactory({
    turns: [
      [{ call: "cancel_run", arguments: { runId: "run-gate", reason: "stale" } }, { say: "Asked to cancel." }],
      [{ say: "Noted." }],
    ],
    onOpen: (record) => records.push(record),
  });
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const journal = new InMemoryCoordinatorJournal();
  const audit = new MemoryAuditSink();
  const daemon = await startDaemon({
    orreryVersion: "test",
    capabilities: ["runs.read", "runs.control"],
    workspaceId,
    identity,
    reads,
    source: f.orchestrator,
    control: new ControlModel({ orchestrator: f.orchestrator, reads }),
    operatorSources: { events: f.stores.events },
    coordinatorSource: {
      service: {
        journal,
        config: () => ({
          agent: AGENT.id,
          maxLiveSessions: 1,
          idleCloseMinutes: 10,
          approvals: { read: "allow", message: "ask", mutate: "ask", run: "ask" },
        }),
        host: { sessionFactory: factory, agents: () => registry, slots: new SessionSlots(), scratchRoot },
        updateIntervalMs: 5,
        cancelGraceMs: 200,
      },
    },
    auth: {
      mode: "token",
      credentials,
      ownership: new OwnershipStore(),
      resolver: orchestratorResolver(f.orchestrator),
      audit,
    },
  });
  closers.push(() => daemon.close());
  const call = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const thread = async (threadId: string) =>
    CoordinatorThreadResultSchema.parse((await call(owner, "coordinator.threads.get", { threadId })).result).thread;
  const threadId = ((await call(owner, "coordinator.threads.open", {})).result as { thread: { id: string } }).thread.id;
  const turn = async (text: string) => {
    const sent = await call(owner, "coordinator.send", { threadId, text });
    expect(sent.ok).toBe(true);
    await vi.waitFor(async () => expect((await thread(threadId)).runningTurn).toBeUndefined(), { timeout: 5000 });
  };
  const actions = async (token = owner) =>
    CoordinatorActionsListResultSchema.parse((await call(token, "coordinator.actions.list", { threadId })).result)
      .actions;
  const cancelled = async () => (await f.stores.events.read("run-gate")).filter((e) => e.type === "run.cancelled");
  return { call, thread, threadId, turn, actions, cancelled, tokens: { owner, looker }, records, journal, audit };
}

describe("the action gate over the daemon (#1885)", () => {
  it("a changing tool answers waiting; approval makes the call once, as the approver, with via", async () => {
    const s = await setup();
    const tools = (await s.call(s.tokens.owner, "coordinator.tools.list", { threadId: s.threadId })).result as {
      tools: { name: string; effect: string; inputSchema: { properties?: Record<string, unknown> } }[];
    };
    const cancel = tools.tools.find((t) => t.name === "cancel_run");
    expect(cancel).toMatchObject({ effect: "mutate" });
    // The daemon fills in the target; the model never types it.
    expect(Object.keys(cancel!.inputSchema.properties ?? {})).not.toContain("target");

    await s.turn("cancel run-gate");
    const answered = JSON.parse(s.records[0]!.calls[0]!.result.content[0]!.text) as {
      waiting: boolean;
      actionId: string;
    };
    expect(answered).toMatchObject({ waiting: true, actionId: expect.stringMatching(/^act_/) });
    expect(await s.cancelled()).toEqual([]);

    const [action] = await s.actions();
    expect(action).toMatchObject({
      id: answered.actionId,
      status: "proposed",
      tool: "cancel_run",
      effect: "mutate",
      args: { runId: "run-gate", reason: "stale" },
    });
    // The thread page carries the action without its arguments.
    expect((await s.thread(s.threadId)).actions[0]).not.toHaveProperty("args");
    expect(s.journal.flushed).toContain(`${action!.id}/action.proposed`);

    // Not the owner's method permission: refused, and nothing recorded.
    const refused = await s.call(s.tokens.looker, "coordinator.actions.decide", {
      threadId: s.threadId,
      actionId: action!.id,
      decision: "approve",
      argsDigest: action!.argsDigest,
    });
    expect(refused.error?.code).toBe("AUTH_FORBIDDEN");
    expect((await s.actions())[0]!.status).toBe("proposed");
    // A digest of other arguments cannot ride this approval.
    const changed = await s.call(s.tokens.owner, "coordinator.actions.decide", {
      threadId: s.threadId,
      actionId: action!.id,
      decision: "approve",
      argsDigest: `sha256:${"0".repeat(64)}`,
    });
    expect(changed.error).toMatchObject({ code: "COORDINATOR_INVALID", details: { reason: "args-changed" } });

    const approved = await s.call(s.tokens.owner, "coordinator.actions.decide", {
      threadId: s.threadId,
      actionId: action!.id,
      decision: "approve",
      argsDigest: action!.argsDigest,
    });
    expect(approved.ok).toBe(true);
    expect(approved.result!.action).toMatchObject({
      status: "executed",
      outcome: "ok",
      decidedBy: "laptop",
      idempotencyKey: `coordinator:${action!.id}`,
    });
    const via = { coordinator: s.threadId, action: action!.id };
    const events = await s.cancelled();
    expect(events).toHaveLength(1);
    expect(events[0]!.payload).toMatchObject({ actor: { principalId: "laptop", via } });
    // Audited as the approver, with the route.
    expect(s.audit.records).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          event: "operation",
          operation: "operator.cancel",
          transport: "coordinator",
          actor: expect.objectContaining({ principal: "laptop" }),
          outcome: "succeeded",
          via,
        }),
        expect.objectContaining({
          operation: "coordinator.actions.decide",
          outcome: "succeeded",
          target: expect.objectContaining({ threadId: s.threadId, actionId: action!.id }),
        }),
      ]),
    );
    // The looker's refusal was audited too, and named no via (it made no call).
    expect(s.audit.records).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ operation: "coordinator.actions.decide", outcome: "failed", code: "AUTH_FORBIDDEN" }),
      ]),
    );

    // Never again: a second approval is refused and the run is cancelled once.
    const again = await s.call(s.tokens.owner, "coordinator.actions.decide", {
      threadId: s.threadId,
      actionId: action!.id,
      decision: "approve",
      argsDigest: action!.argsDigest,
    });
    expect(again.error?.details?.reason).toBe("not-pending");
    expect(await s.cancelled()).toHaveLength(1);

    // The agent hears how it came out at the start of its next turn.
    await s.turn("anything else?");
    expect(s.records[0]!.prompts[1]).toContain(`Action ${action!.id} (cancel_run`);
    expect(s.records[0]!.prompts[1]).toContain("approved and made as the person: ok");
    const call = (await s.journal.state(s.threadId)).thread!.toolCalls[action!.callId]!;
    expect(call.result).toMatchObject({ outcome: "ok" });
    expect(call.delivery).toMatchObject({ outcome: "delivered" });
  });

  it("a denial is the call's result, with the person's note, and nothing happens", async () => {
    const s = await setup();
    await s.turn("cancel run-gate");
    const [action] = await s.actions();
    const denied = await s.call(s.tokens.owner, "coordinator.actions.decide", {
      threadId: s.threadId,
      actionId: action!.id,
      decision: "deny",
      note: "not tonight",
    });
    expect(denied.result!.action).toMatchObject({ status: "denied", note: "not tonight" });
    expect(await s.cancelled()).toEqual([]);
    await s.turn("ok?");
    expect(s.records[0]!.prompts[1]).toContain("denied by the person");
    expect(s.records[0]!.prompts[1]).toContain('Their note: "not tonight"');
  });
});
