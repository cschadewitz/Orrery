/**
 * The coordinator's live sessions (#1881) without a daemon around them: idle close, the
 * `maxLiveSessions` bound with eviction of the least recently used idle session, and restart
 * recovery of a call left unanswered. Fake timers; the scripted coordinator agent.
 */
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { AgentRegistry, LocalHost } from "@orrery/agents";
import { AgentSpecSchema, type MutationActor } from "@orrery/core";
import { SessionSlots } from "@orrery/engine";
import { InMemoryCoordinatorJournal } from "@orrery/store";
import { scriptedCoordinatorFactory, type ScriptedCoordinatorRecord } from "@orrery/testing";
import {
  CoordinatorGateway,
  CoordinatorHost,
  CoordinatorService,
  inProcessToolTransport,
} from "../src/coordinator/index.js";

const AGENT = AgentSpecSchema.parse({ id: "coord", command: "scripted-coordinator" });
const me: MutationActor = { principalId: "laptop", credentialId: "cred_1" };
let dir: string;

beforeEach(async () => {
  vi.stubEnv("ORRERY_EXPERIMENTAL", "coordinator");
  vi.stubEnv("ORRERY_INCUBATING", "");
  dir = await mkdtemp(join(tmpdir(), "orrery-coordinator-idle-"));
});
afterEach(async () => {
  vi.useRealTimers();
  vi.unstubAllEnvs();
  await rm(dir, { recursive: true, force: true });
});

function service(journal = new InMemoryCoordinatorJournal(), maxLiveSessions = 1, model?: string) {
  const configured: { agent: string | undefined } = { agent: AGENT.id };
  const records: ScriptedCoordinatorRecord[] = [];
  const slots = new SessionSlots();
  const svc = new CoordinatorService({
    journal,
    // No operator reads here: the gateway offers nothing, which is enough for these turns.
    gateway: new CoordinatorGateway({
      invoke: async () => {
        throw Object.assign(new Error("no"), { code: "PROTOCOL_METHOD" });
      },
    }),
    host: new CoordinatorHost({
      sessionFactory: scriptedCoordinatorFactory({
        turns: [[{ say: "ok" }]],
        onOpen: (r) => records.push(r),
        ...(model ? { model } : {}),
      }),
      agents: () => new AgentRegistry().addHost(new LocalHost({ id: "local", type: "local" })).addAgent(AGENT),
      slots,
      scratchRoot: dir,
      transport: inProcessToolTransport(),
    }),
    config: () => ({ ...(configured.agent ? { agent: configured.agent } : {}), maxLiveSessions, idleCloseMinutes: 10 }),
    updateIntervalMs: 1,
  });
  const turn = async (threadId: string) => {
    await svc.send({ threadId, text: "hi" }, me);
    // The turn's file I/O (its scratch directory) needs real turns of the loop; only timers are fake.
    for (let i = 0; i < 1000 && (await journal.state(threadId)).thread!.runningTurn !== undefined; i++) {
      await new Promise<void>((resolve) => setImmediate(resolve));
      await vi.advanceTimersByTimeAsync(5);
    }
    expect((await journal.state(threadId)).thread!.runningTurn).toBeUndefined();
  };
  const open = async () => (await svc.open({}, me)).thread.id;
  return { svc, configured, records, slots, turn, open, journal };
}

it("closes a session idle for idleCloseMinutes and keeps its thread", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const s = service();
  const threadId = await s.open();
  await s.turn(threadId);
  expect(s.records[0]!.closed).toBe(false);
  expect(s.slots.reservedInUse()).toEqual({ coordinator: 1 });
  await vi.advanceTimersByTimeAsync(9 * 60_000);
  expect(s.records[0]!.closed).toBe(false);
  await vi.advanceTimersByTimeAsync(60_000);
  expect(s.records[0]!.closed).toBe(true);
  expect(s.slots.reservedInUse()).toEqual({});
  // The next turn opens a new session for the same thread.
  await s.turn(threadId);
  expect(s.records).toHaveLength(2);
  expect((await s.journal.state(threadId)).thread!.status).toBe("open");
  await s.svc.shutdown();
});

it("reports the configured agent and the model its session named, kept after the session closes (#2255)", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const s = service(undefined, 1, "model-a");
  const threadId = await s.open();
  const host = async () => (await s.svc.get({ threadId, limit: 1 }, me)).thread.host;
  // Nothing has opened yet: the agent is known, its model is not.
  expect(await host()).toEqual({ agentId: "coord" });
  expect((await s.svc.list({ limit: 10 }, me)).host).toEqual({ agentId: "coord" });
  await s.turn(threadId);
  expect(await host()).toEqual({ agentId: "coord", model: "model-a" });
  await vi.advanceTimersByTimeAsync(10 * 60_000);
  expect(s.records[0]!.closed).toBe(true);
  expect(await host()).toEqual({ agentId: "coord", model: "model-a" });
  // Another agent configured: the last one's model is not its.
  s.configured.agent = "other";
  expect(await host()).toEqual({ agentId: "other" });
  s.configured.agent = undefined;
  expect(await host()).toEqual({});
  // A closed thread has nothing that answers.
  expect((await s.svc.close({ threadId }, me)).thread.host).toBeUndefined();
  expect(await host()).toBeUndefined();
  await s.svc.shutdown();
});

it("holds maxLiveSessions, closing the least recently used idle session for another thread", async () => {
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const s = service();
  const a = await s.open();
  const b = await s.open();
  await s.turn(a);
  await s.turn(b);
  expect(s.records.map((r) => r.closed)).toEqual([true, false]);
  expect(s.slots.reservedInUse()).toEqual({ coordinator: 1 });
  await s.svc.shutdown();
  expect(s.records[1]!.closed).toBe(true);
});

it("recovery answers a call left unanswered as interrupted, then the turn", async () => {
  const journal = new InMemoryCoordinatorJournal();
  const threadId = "thr_01J0000000000000000000000A";
  await journal.append(threadId, {
    type: "thread.opened",
    origin: { kind: "person", principal: "laptop" },
    payload: { threadId, owner: "laptop" },
  });
  await journal.append(threadId, {
    type: "message.user",
    origin: { kind: "person", principal: "laptop" },
    payload: { text: "x" },
  });
  await journal.append(threadId, {
    type: "turn.started",
    origin: { kind: "daemon" },
    payload: { turnId: "turn_1", cause: "message", sessionId: "sess_1" },
  });
  await journal.append(threadId, {
    type: "tool.called",
    origin: { kind: "agent", sessionId: "sess_1" },
    payload: { turnId: "turn_1", callId: "call_1", tool: "list_runs", argsDigest: `sha256:${"0".repeat(64)}` },
  });
  const s = service(journal);
  await s.svc.ready;
  const thread = (await journal.state(threadId)).thread!;
  expect(thread.toolCalls.call_1!.result).toMatchObject({ outcome: "error", code: "interrupted" });
  expect(thread.turns.turn_1).toMatchObject({ status: "interrupted", code: "daemon-restart" });
  // Read back once more, nothing is written twice.
  const written = (await journal.read(threadId)).length;
  const again = service(journal);
  await again.svc.ready;
  expect((await journal.read(threadId)).length).toBe(written);
  expect(Object.keys((await journal.state(threadId)).thread!.turns)).toEqual(["turn_1"]);
});
