/**
 * Presence-only changes reach a subscribed client (#2254, Cal on PR 2359; protocol 2.166;
 * experimental flag `peer-collaboration`). The daemon's real peer runtime (`createPeerRuntime`: the
 * journal service, the step seam and live presence over the run's lease) behind the real transport
 * and guard: a step's turn begins, a blocking `inbox_wait` begins and ends, the turn ends, and
 * with nothing written to the mailbox each one sends `peers.changed` with `reason: "presence"`, gated
 * like every `peers.changed`, after which `peers.participants.list` says idle → busy → listening →
 * busy → idle. Synthetic credentials and ids only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import type { AgentSession } from "@orrery/agents";
import { resolveNodeCollaboration, type OrreryEventInput, type PeerCaller } from "@orrery/core";
import { createPeerRuntime, runLeaseResource } from "@orrery/engine";
import { PEERS_CHANGED, PeersChangedParamsSchema, PeersParticipantsListResultSchema } from "@orrery/protocol";
import { ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

const workspace = { hostId: "local", cwd: "/work/peers", repo: "peers", branch: "main" };
const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const config = { groups: { "build-team": { maxParticipants: 4 } } };

function session(prompt: AgentSession["prompt"]): AgentSession {
  return {
    id: "sess_1",
    agentId: "local-a",
    hostId: "local",
    cwd: process.cwd(),
    acpSessionId: "acp",
    closed: new Promise<void>(() => {}),
    terminated: Promise.resolve(),
    configOptions: [],
    setConfigOption: async () => [],
    prompt,
    onUpdate: () => () => {},
    cancel: async () => {},
    close: async () => {},
    ...({ servedLocalMcpServers: ["orrery-peers"] } as object),
  };
}

async function setup() {
  const { orchestrator, stores } = emptyFixture();
  const append = (e: OrreryEventInput) => stores.events.append(e);
  for (const runId of ["run-root", "run-other"])
    await append({
      type: "run.created",
      runId,
      payload: { workflowId: "team", workflowVersion: "1", workspace, vars: {} },
    });
  const ownership = new OwnershipStore();
  ownership.record("run-root", "bot");
  ownership.record("run-other", "eve");
  const credentials = new CredentialStore();
  const tokens = {
    owner: (await credentials.issue({ principal: "laptop", preset: "owner" })).token,
    eve: (await credentials.issue({ principal: "eve", preset: "client" })).token,
  };
  const runtime = createPeerRuntime({
    stores,
    orchestrator,
    collaboration: () => config,
    allowMemory: true,
    presenceIntervalMs: 20,
  })!;
  await runtime.start();
  closers.push(() => runtime.stop());
  const daemon = await startDaemon({
    capabilities: ["runs.read"],
    orreryVersion: "test",
    reads: new ReadModel({ orchestrator }),
    source: orchestrator,
    peersSource: { service: runtime.service },
    auth: {
      mode: "token",
      credentials,
      ownership,
      resolver: orchestratorResolver(orchestrator),
      audit: new MemoryAuditSink(),
    },
  });
  closers.push(() => daemon.close());
  const call = async (method: string, params: unknown) => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${tokens.owner}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    const answer = (await response.json()) as { ok: boolean; result?: unknown; error?: unknown };
    if (!answer.ok) throw new Error(`${method}: ${JSON.stringify(answer.error)}`);
    return answer.result;
  };
  const listen = async (token: string) => {
    const socket = new WebSocket(daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    await new Promise<void>((resolve, reject) => {
      socket.once("open", resolve);
      socket.once("error", reject);
    });
    closers.push(() => socket.close());
    const frames: Record<string, unknown>[] = [];
    let subscribed: (() => void) | undefined;
    socket.on("message", (bytes: Buffer) => {
      const frame = JSON.parse(bytes.toString("utf8")) as {
        kind: string;
        id?: number;
        method?: string;
        params?: never;
      };
      if (frame.kind === "response" && frame.id === 1) subscribed?.();
      if (frame.method === PEERS_CHANGED) frames.push(frame.params!);
    });
    await new Promise<void>((resolve) => {
      subscribed = resolve;
      socket.send(JSON.stringify({ kind: "request", id: 1, method: "subscribe", params: {} }));
    });
    return frames;
  };
  return { orchestrator, stores, runtime, call, listen, tokens };
}

const until = (ready: () => boolean) => vi.waitFor(() => expect(ready()).toBe(true), { timeout: 5000 });

describe("presence-only peers.changed through the daemon (#2254, 2.166)", () => {
  it("tells idle → busy → listening → busy → idle with no message traffic, and each reads so", async () => {
    const t = await setup();
    // This daemon drives run-root: it holds the run's lease.
    await t.stores.leases.acquire({ resource: runLeaseResource("run-root"), holder: t.orchestrator.leaseHolder });
    const resolved = resolveNodeCollaboration(config, { group: "build-team", can: ["discover", "send", "receive"] });
    if (!resolved.ok) throw new Error("fixture");
    const step = t.runtime.seam.forStep({
      rootRunId: "run-root",
      ownerPrincipalId: "bot",
      runId: "run-root",
      stepRunId: "step-work",
      delegationId: "step-work",
      nodeId: "work",
      label: "work",
      collaboration: resolved.value,
    });
    step.servers();
    let endTurn!: () => void;
    const base = session(async () => {
      await new Promise<void>((resolve) => (endTurn = resolve));
      return { stopReason: "end_turn" as const, durationMs: 1 };
    });
    const participant = await step.opened(base, "local-a");
    const view = step.tracked(base);
    await new Promise((resolve) => setTimeout(resolve, 50));

    const owner = await t.listen(t.tokens.owner);
    const eve = await t.listen(t.tokens.eve);
    const presence = async () =>
      PeersParticipantsListResultSchema.parse(await t.call("peers.participants.list", { runId: "run-root" }))
        .participants[0]!.presence;
    expect(await presence()).toBe("idle");

    /** The next presence frame after `act`, then what the participant reads. */
    const step_ = async (act: () => void, word: string) => {
      const before = owner.length;
      act();
      await until(() => owner.length > before);
      await vi.waitFor(async () => expect(await presence()).toBe(word), { timeout: 5000 });
      // The interval passes, so the next change is told at once.
      await new Promise((resolve) => setTimeout(resolve, 30));
    };

    let prompted: Promise<unknown> | undefined;
    await step_(() => (prompted = view.prompt("go")), "busy");
    const caller: PeerCaller = {
      scopeId: step.scopeId,
      participantId: participant.participantId,
      generation: participant.generation,
    };
    const abort = new AbortController();
    let waited: Promise<unknown> | undefined;
    await step_(
      () => (waited = t.runtime.service.wait(caller, { timeoutMs: 60_000, signal: abort.signal })),
      "listening",
    );
    await step_(() => abort.abort(), "busy");
    expect(await waited).toEqual({ outcome: "cancelled" });
    await step_(() => endTurn(), "idle");
    await prompted;

    // Every frame was presence alone: the reason, the scope's last sequence, the root run.
    const parsed = owner.map((f) => PeersChangedParamsSchema.parse(f));
    expect(parsed.length).toBeGreaterThanOrEqual(4);
    expect(parsed.every((f) => f.reason === "presence" && f.runId === "run-root")).toBe(true);
    expect(new Set(parsed.map((f) => f.mailboxSeq)).size).toBe(1);
    // Gated like every peers.changed: a credential that cannot read run-root hears none of them.
    expect(eve).toEqual([]);
  });
});
