/**
 * Mandates end to end (#1894, protocol 2.88): a scripted coordinator asks for a mandate through the
 * real daemon, transport, gateway and guard; the owner approves it (narrowed) over the wire; a later
 * call it covers is made at once, as the approver, journaled and audited with the mandate's id; an
 * uncovered, excluded, expired, used-up or revoked call is an ordinary card; and a mandate whose
 * approving credential was revoked covers nothing. Synthetic credentials.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { AgentSpecSchema, FakeClock } from "@orrery/core";
import { SessionSlots } from "@orrery/engine";
import {
  COORDINATOR_MANDATES_LIST_METHOD,
  COORDINATOR_MANDATES_REVOKE_METHOD,
  CoordinatorActionsListResultSchema,
  CoordinatorMandatesListResultSchema,
  CoordinatorMandatesRevokeResultSchema,
  CoordinatorThreadResultSchema,
  HelloResultSchema,
  OPERATOR_TOOLS,
  PROTOCOL_VERSION,
} from "@orrery/protocol";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import {
  scriptedCoordinatorFactory,
  type ScriptedCoordinatorRecord,
  type ScriptedCoordinatorStep,
} from "@orrery/testing";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { fixture } from "./fixture.js";

type Answer = {
  ok: boolean;
  result?: Record<string, unknown>;
  error?: { code: string; message?: string; details?: { reason?: string } };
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
const REQUEST = {
  summary: "Cancel run-gate if it is still stuck, and tell its agent why.",
  tools: ["cancel_run"],
  runs: ["run-gate"],
  maxActions: 3,
  expiresInMinutes: 120,
};

async function setup(opts: { mandates?: { maxActions: number; maxHours: number } } = {}) {
  const f = await fixture();
  const reads = new ReadModel({ orchestrator: f.orchestrator });
  const credentials = new CredentialStore();
  const owner = await credentials.issue({ principal: "laptop", preset: "owner" });
  // The same person on a second device: a credential of their own, with the same grants.
  const phone = await credentials.issue({ principal: "laptop", preset: "owner" });
  const workspaceId = randomUUID();
  const identity = { workspaceId, instanceId: randomUUID() };
  const scratchRoot = await mkdtemp(join(tmpdir(), "orrery-coordinator-"));
  closers.push(() => rm(scratchRoot, { recursive: true, force: true }));
  const records: ScriptedCoordinatorRecord[] = [];
  const turns: ScriptedCoordinatorStep[][] = [[{ say: "Ready." }]];
  const factory = scriptedCoordinatorFactory({ turns, onOpen: (record) => records.push(record) });
  const registry = new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT);
  const clock = new FakeClock(Date.now());
  const journal = new InMemoryCoordinatorJournal({ clock });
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
        clock,
        config: () => ({
          agent: AGENT.id,
          maxLiveSessions: 1,
          idleCloseMinutes: 10,
          approvals: { read: "allow", message: "ask", mutate: "ask", run: "ask" },
          mandates: opts.mandates ?? { maxActions: 20, maxHours: 24 },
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
  const call = async (method: string, params: unknown = {}, token = owner.token): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const threadId = ((await call("coordinator.threads.open", {})).result as { thread: { id: string } }).thread.id;
  const thread = async () =>
    CoordinatorThreadResultSchema.parse((await call("coordinator.threads.get", { threadId })).result).thread;
  /** One turn of the scripted agent, sent with `token`; answers what the agent's calls were told. */
  const turn = async (steps: ScriptedCoordinatorStep[], token = owner.token) => {
    // A scripted session plays its turns by its own prompt count; one entry plays for every prompt.
    turns.splice(0, turns.length, [...steps, { say: "Done." }]);
    const before = records.flatMap((r) => r.calls).length;
    const sent = await call("coordinator.send", { threadId, text: "go" }, token);
    expect(sent.ok, JSON.stringify(sent)).toBe(true);
    await vi.waitFor(async () => expect((await thread()).runningTurn).toBeUndefined(), { timeout: 5000 });
    return records
      .flatMap((r) => r.calls)
      .slice(before)
      .map((c) => {
        const text = c.result.content[0]!.text;
        try {
          return JSON.parse(text) as Record<string, unknown>;
        } catch {
          return { text };
        }
      });
  };
  const actions = async () =>
    CoordinatorActionsListResultSchema.parse((await call("coordinator.actions.list", { threadId })).result).actions;
  const mandates = async () =>
    CoordinatorMandatesListResultSchema.parse((await call(COORDINATOR_MANDATES_LIST_METHOD, { threadId })).result)
      .mandates;
  const decide = (actionId: string, argsDigest: string, extra: Record<string, unknown> = {}, token = owner.token) =>
    call("coordinator.actions.decide", { threadId, actionId, decision: "approve", argsDigest, ...extra }, token);
  /** Ask for `request`, approve it (narrowed by `narrow`) with `token`; answers the granted mandate. */
  const grant = async (
    request: Record<string, unknown> = REQUEST,
    narrow?: Record<string, unknown>,
    token = owner.token,
  ) => {
    const [answer] = await turn([{ call: "request_mandate", arguments: request }], token);
    expect(answer).toMatchObject({ waiting: true });
    const action = (await actions()).find((a) => a.id === answer!.actionId)!;
    const decided = await decide(action.id, action.argsDigest, narrow ? { narrow } : {}, token);
    expect(decided.ok, JSON.stringify(decided)).toBe(true);
    const [mandate] = (await mandates()).filter((m) => m.actionId === action.id);
    expect(mandate).toBeDefined();
    return { mandate: mandate!, action };
  };
  const cancelled = async () => (await f.stores.events.read("run-gate")).filter((e) => e.type === "run.cancelled");
  return {
    call,
    thread,
    threadId,
    turn,
    actions,
    mandates,
    decide,
    grant,
    cancelled,
    clock,
    credentials,
    tokens: { owner, phone },
    audit,
    journal,
  };
}

describe("mandates over the daemon (#1894)", () => {
  it("speaks 2.88 or later, lists the mandate methods and offers request_mandate to the coordinator only", async () => {
    const s = await setup();
    const hello = HelloResultSchema.parse(
      (await s.call("hello", { client: "test", protocol: PROTOCOL_VERSION })).result,
    );
    expect(hello.protocol).toEqual(PROTOCOL_VERSION);
    expect(hello.protocol.minor).toBeGreaterThanOrEqual(88);
    expect(hello.methods).toEqual(
      expect.arrayContaining([COORDINATOR_MANDATES_LIST_METHOD, COORDINATOR_MANDATES_REVOKE_METHOD]),
    );
    const tools = (await s.call("coordinator.tools.list", { threadId: s.threadId })).result!.tools as {
      name: string;
      inputSchema: { properties?: Record<string, unknown> };
    }[];
    const request = tools.find((t) => t.name === "request_mandate");
    expect(Object.keys(request!.inputSchema.properties ?? {}).sort()).toEqual(
      ["expiresInMinutes", "maxActions", "runs", "summary", "tools", "workflows"].sort(),
    );
    // Not in the shared registry, so never published over MCP.
    expect(OPERATOR_TOOLS.map((t) => t.name)).not.toContain("request_mandate");
  });

  it("asks with a card, grants it narrowed, and covers the next call without one, as the approver, audited with its id", async () => {
    const s = await setup();
    const [asked] = await s.turn([{ call: "request_mandate", arguments: REQUEST }]);
    const [card] = await s.actions();
    expect(card).toMatchObject({ id: asked!.actionId, tool: "request_mandate", kind: "mandate", status: "proposed" });
    // Wider than asked is not a narrowing.
    expect(await s.decide(card!.id, card!.argsDigest, { narrow: { maxActions: 4 } })).toMatchObject({
      ok: false,
      error: { details: { reason: "not-narrower" } },
    });
    // Narrowing is only for a mandate request.
    const decided = await s.decide(card!.id, card!.argsDigest, { narrow: { maxActions: 1 } });
    expect(decided.result!.action).toMatchObject({ status: "executed", outcome: "ok", kind: "mandate" });
    const [mandate] = await s.mandates();
    expect(mandate).toMatchObject({
      actionId: card!.id,
      approver: "laptop",
      summary: REQUEST.summary,
      scope: { tools: ["cancel_run"], workflows: [], runs: ["run-gate"] },
      maxActions: 1,
      used: 0,
      remaining: 1,
      state: "active",
    });
    // The credential it was granted with stays in the journal, never on a view.
    expect(JSON.stringify(mandate)).not.toContain("credential");
    // The thread header shows what is left.
    expect((await s.thread()).mandates).toEqual([expect.objectContaining({ id: mandate!.id, remaining: 1 })]);

    const [made] = await s.turn([{ call: "cancel_run", arguments: { runId: "run-gate", reason: "stuck" } }]);
    expect(made).toMatchObject({ mandateId: mandate!.id, result: { runId: "run-gate" } });
    expect(String(made!.message)).toMatch(/with no card/);
    const covered = (await s.actions()).find((a) => a.id === made!.actionId)!;
    // No card waited: decided by the mandate, as its approver, and made once.
    expect(covered).toMatchObject({
      tool: "cancel_run",
      status: "executed",
      outcome: "ok",
      mandateId: mandate!.id,
      decidedBy: "laptop",
    });
    expect((await s.actions()).filter((a) => a.status === "proposed")).toEqual([]);
    const via = { coordinator: s.threadId, action: covered.id, mandate: mandate!.id };
    const events = await s.cancelled();
    expect(events).toHaveLength(1);
    expect(events[0]!.payload).toMatchObject({ actor: { principalId: "laptop", via } });
    expect(s.audit.records).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          operation: "operator.cancel",
          transport: "coordinator",
          actor: expect.objectContaining({ principal: "laptop" }),
          outcome: "succeeded",
          via,
        }),
      ]),
    );
    // Its one use is spent: recorded ended, and the next call is an ordinary card.
    expect((await s.mandates())[0]).toMatchObject({ used: 1, remaining: 0, state: "exhausted" });
    expect((await s.thread()).mandates).toBeUndefined();
    const [again] = await s.turn([{ call: "cancel_run", arguments: { runId: "run-gate", reason: "again" } }]);
    expect(again).toMatchObject({ waiting: true });
    expect((await s.actions()).find((a) => a.id === again!.actionId)).toMatchObject({ status: "proposed" });
    expect((await s.actions()).find((a) => a.id === again!.actionId)?.mandateId).toBeUndefined();
  });

  it("gives an uncovered or excluded call an ordinary card, and refuses a mandate for what it never covers", async () => {
    const s = await setup();
    const { mandate } = await s.grant();
    // A run it does not name.
    const [other] = await s.turn([{ call: "cancel_run", arguments: { runId: "run-art", reason: "x" } }]);
    expect(other).toMatchObject({ waiting: true });
    expect((await s.mandates())[0]).toMatchObject({ id: mandate.id, used: 0 });
    // An answer is never covered, nor asked for: the request is refused as it stands.
    const [answer] = await s.turn([
      { call: "request_mandate", arguments: { ...REQUEST, tools: ["respond_to_approval"] } },
    ]);
    expect(answer).toMatchObject({ error: { code: "PROTOCOL_MESSAGE" } });
    // Over the configured limits.
    const [over] = await s.turn([{ call: "request_mandate", arguments: { ...REQUEST, maxActions: 21 } }]);
    expect(over).toMatchObject({
      error: { code: "AUTH_FORBIDDEN", message: expect.stringMatching(/at most 20 actions/) },
    });
    // Narrowing an ordinary action is refused.
    const card = (await s.actions()).find((a) => a.id === other!.actionId)!;
    expect(await s.decide(card.id, card.argsDigest, { narrow: { maxActions: 1 } })).toMatchObject({
      ok: false,
      error: { details: { reason: "not-narrower" } },
    });
  });

  it("revoking takes effect at the next call", async () => {
    const s = await setup();
    const { mandate } = await s.grant();
    const revoked = CoordinatorMandatesRevokeResultSchema.parse(
      (await s.call(COORDINATOR_MANDATES_REVOKE_METHOD, { threadId: s.threadId, mandateId: mandate.id })).result,
    );
    expect(revoked).toMatchObject({ revoked: true, mandate: { state: "revoked", remaining: 0 } });
    // Idempotent: revoking again answers it as it is.
    expect(
      (await s.call(COORDINATOR_MANDATES_REVOKE_METHOD, { threadId: s.threadId, mandateId: mandate.id })).result,
    ).toMatchObject({ revoked: false, mandate: { state: "revoked" } });
    const [next] = await s.turn([{ call: "cancel_run", arguments: { runId: "run-gate", reason: "stuck" } }]);
    expect(next).toMatchObject({ waiting: true });
    expect(await s.cancelled()).toEqual([]);
    // Another principal's thread, or a mandate that does not exist, is not found.
    expect(
      await s.call(COORDINATOR_MANDATES_REVOKE_METHOD, { threadId: s.threadId, mandateId: "mnd_unknown" }),
    ).toMatchObject({ ok: false, error: { details: { reason: "not-found" } } });
  });

  it("covers nothing once it expired, and the sweep records it", async () => {
    const s = await setup();
    const { mandate } = await s.grant({ ...REQUEST, expiresInMinutes: 1 });
    s.clock.advance(61_000);
    const [late] = await s.turn([{ call: "cancel_run", arguments: { runId: "run-gate", reason: "stuck" } }]);
    expect(late).toMatchObject({ waiting: true });
    expect(await s.cancelled()).toEqual([]);
    expect((await s.mandates())[0]).toMatchObject({ id: mandate.id, state: "expired", remaining: 0, used: 0 });
  });

  it("is checked against the approving credential as it stands at each use: revoked, it covers nothing", async () => {
    const s = await setup();
    // Granted from the phone; the phone's credential is then revoked.
    const { mandate } = await s.grant(REQUEST, undefined, s.tokens.phone.token);
    expect(await s.credentials.revoke(s.tokens.phone.credential.id)).toBe(true);
    const [next] = await s.turn([{ call: "cancel_run", arguments: { runId: "run-gate", reason: "stuck" } }]);
    // Fail closed: an ordinary card, which the person decides with the credential they hold now.
    expect(next).toMatchObject({ waiting: true });
    expect(await s.cancelled()).toEqual([]);
    expect((await s.mandates())[0]).toMatchObject({ id: mandate.id, used: 0, state: "active" });
  });

  it("is ended by coordinator.stop and by closing the thread", async () => {
    const s = await setup();
    await s.grant();
    expect((await s.call("coordinator.stop")).result).toMatchObject({ mandatesEnded: 1 });
    expect((await s.mandates())[0]).toMatchObject({ state: "stopped" });
    await s.grant();
    await s.call("coordinator.threads.close", { threadId: s.threadId });
    expect((await s.mandates()).map((m) => m.state).sort()).toEqual(["stopped", "thread-closed"]);
  });

  it("is not offered with mandates off, and grants nothing the person cannot approve", async () => {
    const off = await setup({ mandates: { maxActions: 0, maxHours: 24 } });
    const tools = (await off.call("coordinator.tools.list", { threadId: off.threadId })).result!.tools as {
      name: string;
    }[];
    expect(tools.map((t) => t.name)).not.toContain("request_mandate");
    const [refused] = await off.turn([{ call: "request_mandate", arguments: REQUEST }]);
    // The session was never given the tool.
    expect(refused).toMatchObject({ text: "no tool request_mandate" });
    expect(await off.actions()).toEqual([]);
  });
});
