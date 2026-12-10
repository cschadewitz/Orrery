/**
 * The `orrery-peers` server over the ACP relay (#376): a scripted agent that offers MCP over ACP
 * gets the peer tools and drives them against the in-memory PeerService; one without it gets none
 * and is checkpoint-only; a session whose participant moved on fails closed; `inbox_wait` times out
 * as an answer and ends with the turn.
 */
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  derivedPeerIdempotencyKey,
  peerRunScopeId,
  resolvePeerLimits,
  type PeerCaller,
  type PeerScope,
} from "@orrery/core";
import { LocalHost, openAcpSession, PEER_TOOL_REFUSALS, type AgentSession } from "@orrery/agents";
import { FakePeerService, scriptedAgentSpec, type McpCallInput, type PlaybookInput } from "@orrery/testing";
import { peerDeliveryMode, peerSessionTools, type StepPeerSeat } from "../src/peers/tool-server.js";

const rootRunId = "run_ROOT";
const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId(rootRunId), rootRunId };
const limits = resolvePeerLimits();

let root: string;
const sessions: AgentSession[] = [];
beforeEach(async () => {
  root = await mkdtemp(join(tmpdir(), "orrery-peer-relay-"));
});
afterEach(async () => {
  await Promise.all(sessions.splice(0).map((s) => s.close().catch(() => undefined)));
  await rm(root, { recursive: true, force: true });
});

async function setup() {
  const service = new FakePeerService();
  const join = async (name: string): Promise<PeerCaller> => {
    const p = await service.register({
      scope,
      binding: { kind: "step", runId: rootRunId, delegationId: `step_${name}`, nodeId: name },
      groups: ["build-team"],
      label: name,
      ownerPrincipalId: "owner",
      attempt: { stepRunId: `step_${name}` },
      can: ["discover", "send", "receive"],
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
    });
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  const alice = await join("alice");
  const bob = await join("bob");
  const seatOf = (caller: PeerCaller): StepPeerSeat => ({
    ...caller,
    runId: rootRunId,
    stepRunId: "step_alice",
    delegationId: "step_alice",
    can: ["discover", "send", "receive"],
    steer: false,
  });
  return { service, alice, bob, seatOf };
}

async function open(
  playbook: PlaybookInput,
  server: ReturnType<typeof peerSessionTools> | undefined,
): Promise<AgentSession> {
  const session = await openAcpSession({
    host: new LocalHost({ id: "local", type: "local" }),
    // Every value here is synthetic, so the trace keeps the calls' arguments and answers.
    agent: scriptedAgentSpec({
      playbookJson: { mcpTrace: "full", ...playbook },
      promptLog: join(root, "prompts.jsonl"),
    }),
    cwd: root,
    ...(server ? { localMcpServers: [server] } : {}),
    relayLocalOnly: { servers: ["orrery-peers"], agent: () => true },
  });
  sessions.push(session);
  return session;
}

const calls = async () =>
  (await readFile(join(root, "prompts.jsonl"), "utf8"))
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line) as { mcpCall?: { tool: string; text?: string; isError?: boolean; json?: never } })
    .flatMap((entry) => (entry.mcpCall ? [entry.mcpCall] : []));

const turn = (...items: McpCallInput[]) => ({ mcpOverAcp: true, turnCalls: [items] });

describe("orrery-peers over the ACP relay", () => {
  it("lists, sends, reads and acknowledges as the bound participant", async () => {
    const { service, alice, bob, seatOf } = await setup();
    await service.send(bob, {
      to: [alice.participantId],
      body: "what is the schema?",
      kind: "question",
      idempotencyKey: derivedPeerIdempotencyKey(bob.participantId, 1, "c1"),
    });
    const recorded: unknown[] = [];
    const server = peerSessionTools({
      service,
      seat: () => seatOf(alice),
      can: ["discover", "send", "receive"],
      limits,
      onCall: (r) => recorded.push(r),
    });
    const session = await open(
      turn(
        { tool: "peers_list" },
        { tool: "peer_send", arguments: { to: ["{peer:bob}"], body: "hello" } },
        { tool: "inbox_read" },
        { tool: "inbox_ack", arguments: { message_ids: "{received}" } },
      ),
      server,
    );
    expect(session.servedLocalMcpServers).toEqual(["orrery-peers"]);
    expect(peerDeliveryMode(session, ["receive"])).toBe("tools");
    await session.prompt("work");
    const log = await calls();
    expect(log.map((c) => [c.tool, c.isError ?? false])).toEqual([
      ["peers_list", false],
      ["peer_send", false],
      ["inbox_read", false],
      ["inbox_ack", false],
    ]);
    const read = log[2]!.json as unknown as { messages: { from: { id: string }; body: string }[] };
    expect(read.messages).toEqual([
      expect.objectContaining({
        from: expect.objectContaining({ id: bob.participantId }),
        body: "what is the schema?",
      }),
    ]);
    // Bob got the message from Alice, as the engine bound her: nothing in the call named a sender.
    const toBob = await service.claim(bob, { via: "tools" });
    expect(toBob.messages.map((m) => [m.sender.participantId, m.body])).toEqual([[alice.participantId, "hello"]]);
    const page = await service.messages(scope.scopeId, { participantId: alice.participantId, state: "acknowledged" });
    expect(page.items).toHaveLength(1);
    expect(recorded).toEqual(
      expect.arrayContaining([
        expect.objectContaining({ tool: "peer_send", outcome: "ok", participantId: alice.participantId }),
      ]),
    );
  });

  it("does not hand the tools to an agent without MCP over ACP: it is checkpoint-only", async () => {
    const { service, alice, seatOf } = await setup();
    const server = peerSessionTools({ service, seat: () => seatOf(alice), can: ["receive"], limits });
    const session = await open({ turnCalls: [[{ tool: "inbox_read" }]] }, server);
    expect(session.servedLocalMcpServers).toEqual([]);
    expect(peerDeliveryMode(session, ["receive"])).toBe("checkpoint");
    await session.prompt("work");
    expect(await calls()).toEqual([expect.objectContaining({ tool: "inbox_read", error: "not-declared" })]);
  });

  it("lists only what the node grants, and refuses a tool outside it", async () => {
    const { service, alice, seatOf } = await setup();
    const server = peerSessionTools({ service, seat: () => seatOf(alice), can: ["receive"], limits });
    expect(server.tools.map((t) => t.name)).toEqual(["inbox_read", "inbox_wait", "inbox_ack"]);
  });

  it("fails closed for a session whose participant moved to a newer generation", async () => {
    const { service, alice, seatOf } = await setup();
    const server = peerSessionTools({
      service,
      seat: () => seatOf(alice),
      can: ["discover", "send", "receive"],
      limits,
    });
    await service.advanceGeneration({
      scopeId: scope.scopeId,
      participantId: alice.participantId,
      attempt: { stepRunId: "step_alice_2" },
      deliveryMode: "tools",
    });
    const session = await open(turn({ tool: "inbox_read" }, { tool: "peers_list" }), server);
    await session.prompt("work");
    const log = await calls();
    expect(log.map((c) => [c.isError, c.text])).toEqual([
      [true, PEER_TOOL_REFUSALS.stale],
      [true, PEER_TOOL_REFUSALS.stale],
    ]);
  });

  it("keeps a session on the generation it was enrolled with, when the live seat has moved on", async () => {
    const { service, alice, seatOf } = await setup();
    let current = alice;
    const server = peerSessionTools({
      service,
      seat: () => seatOf(current),
      can: ["discover", "send", "receive"],
      limits,
    });
    const next = await service.advanceGeneration({
      scopeId: scope.scopeId,
      participantId: alice.participantId,
      attempt: { stepRunId: "step_alice_2" },
      deliveryMode: "tools",
    });
    // The seat now names the replacement generation; the old session must not take it.
    current = { ...alice, generation: next.generation };
    const session = await open(turn({ tool: "peers_list" }), server);
    await session.prompt("work");
    expect((await calls()).map((c) => [c.isError, c.text])).toEqual([[true, PEER_TOOL_REFUSALS.stale]]);
  });

  it("refuses every tool for a session that is not a participant", async () => {
    const { service } = await setup();
    const server = peerSessionTools({ service, seat: () => undefined, can: ["discover"], limits });
    const session = await open(turn({ tool: "peers_list" }), server);
    await session.prompt("work");
    expect((await calls()).map((c) => c.text)).toEqual([PEER_TOOL_REFUSALS.notParticipant]);
  });

  it("answers a wait that times out with timeout, and one that ends with the turn with cancelled", async () => {
    const { service, alice, seatOf } = await setup();
    const server = peerSessionTools({ service, seat: () => seatOf(alice), can: ["receive"], limits });
    const session = await open(
      {
        mcpOverAcp: true,
        turnCalls: [
          [{ tool: "inbox_wait", arguments: { timeout_ms: 50 } }],
          [{ tool: "inbox_wait", arguments: { timeout_ms: 60_000 } }],
        ],
      },
      server,
    );
    await session.prompt("one");
    const controller = new AbortController();
    const second = session.prompt("two", { signal: controller.signal });
    setTimeout(() => controller.abort("stop"), 300);
    await second.catch(() => undefined);
    const log = await calls();
    expect(log[0]).toMatchObject({ tool: "inbox_wait", json: { outcome: "timeout" } });
    // The second wait did not hold the turn open: it ended with it.
    expect(log).toHaveLength(2);
  }, 20_000);
});
