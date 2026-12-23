/**
 * The five-agent proof read through a real daemon (#1856, #377 C5): after the seeded faults, two
 * clients that reconnect read the same participants and messages, a second principal that may see
 * only part sees exactly that part, and one that may not read the run sees nothing at all.
 * `FakePeerService` behind the daemon; synthetic credentials and ids only. A projection check of
 * the daemon's reads over the synthetic run, not a native five-agent qualification.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import { derivedPeerIdempotencyKey } from "@orrery/core";
import { PEERS_CHANGED } from "@orrery/protocol";
import { FakePeerService, runFiveAgents } from "@orrery/testing";
import { ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message: string } };
const ROOT = "run-five-agents";
const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

async function setup(seed: number) {
  const { orchestrator: orc, stores } = emptyFixture();
  await stores.events.append({
    type: "run.created",
    runId: ROOT,
    payload: {
      workflowId: "five",
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: "/work/five", repo: "five", branch: "main" },
      vars: {},
    },
  });
  const ownership = new OwnershipStore();
  ownership.record(ROOT, "bot");
  const credentials = new CredentialStore();
  const tokens = {
    owner: (await credentials.issue({ principal: "laptop", preset: "owner" })).token,
    bot: (await credentials.issue({ principal: "bot", preset: "client" })).token,
    eve: (await credentials.issue({ principal: "eve", preset: "client" })).token,
    reader: (
      await credentials.issue({
        principal: "reader",
        permissions: ["runs.read"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
  };
  let now = Date.parse("2026-12-10T09:00:00.000Z");
  const service = new FakePeerService({ clock: () => now, limits: { mailboxDepth: 8 } });
  const daemon = await startDaemon({
    capabilities: ["runs.read"],
    orreryVersion: "test",
    reads: new ReadModel({ orchestrator: orc }),
    source: orc,
    peersSource: { service },
    auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(orc) },
  });
  closers.push(() => daemon.close());
  const evidence = await runFiveAgents({ service, seed, rootRunId: ROOT, advance: (ms) => (now += ms) });
  const call = async (token: string, method: string, params: unknown): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  const listen = async (token: string) => {
    const socket = new WebSocket(daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    await new Promise<void>((resolve, reject) => {
      socket.once("open", resolve);
      socket.once("error", reject);
    });
    closers.push(() => socket.close());
    const frames: unknown[] = [];
    await new Promise<void>((resolve) => {
      socket.on("message", (bytes: Buffer) => {
        const frame = JSON.parse(bytes.toString("utf8")) as {
          kind: string;
          id?: number;
          method?: string;
          params?: unknown;
        };
        if (frame.kind === "response" && frame.id === 1) resolve();
        if (frame.method === PEERS_CHANGED) frames.push(frame.params);
      });
      socket.send(JSON.stringify({ kind: "request", id: 1, method: "subscribe", params: {} }));
    });
    return frames;
  };
  /** Everything a client shows for the run: participants (presence aside) and every message. */
  const view = async (token: string) => {
    const participants = await call(token, "peers.participants.list", { runId: ROOT });
    const messages = await call(token, "peers.messages.list", { runId: ROOT, limit: 200 });
    return {
      participants:
        (participants.result?.participants as { participantId: string }[] | undefined) ?? participants.error,
      messages: messages.result?.messages ?? messages.error,
    };
  };
  return { call, view, listen, tokens, service, evidence };
}

describe("the five-agent proof through the daemon (#1856)", () => {
  it.each([1, 1856])("shows two reconnecting clients the same run with seed %i", async (seed) => {
    const { view, listen, tokens, service, evidence } = await setup(seed);
    // Synthetic, and without a durable restart or the bridge here: incomplete, with nothing broken.
    expect(evidence).toMatchObject({ level: "synthetic", status: "incomplete" });
    expect(evidence.missing.sort()).toEqual(["drop-tunnel", "restart-daemon"]);

    const owner = await view(tokens.owner);
    const bot = await view(tokens.bot);
    expect(bot).toEqual(owner);
    expect(owner.participants).toHaveLength(5);
    expect(owner.messages).toHaveLength(evidence.size.messages);

    // Both reconnect and hear the next change; both read it the same way.
    const heardByOwner = await listen(tokens.owner);
    const heardByBot = await listen(tokens.bot);
    const [planner] = (await service.participants(evidence.scopeId)).filter(
      (p) => p.participant.state === "registered" && p.participant.label !== "delegate",
    );
    const [other] = (await service.participants(evidence.scopeId)).filter(
      (p) => p.participant.state === "registered" && p.participant !== planner?.participant,
    );
    const caller = {
      scopeId: evidence.scopeId,
      participantId: planner!.participant.participantId,
      generation: planner!.participant.generation,
    };
    await service.send(caller, {
      to: [other!.participant.participantId],
      body: "one more, with a reference",
      artifactRefs: [{ artifactId: "art-plan", runId: ROOT }],
      idempotencyKey: derivedPeerIdempotencyKey(caller.participantId, caller.generation, "after-reconnect"),
    });
    await vi.waitFor(() => {
      expect(heardByOwner.length).toBeGreaterThan(0);
      expect(heardByBot.length).toBeGreaterThan(0);
    });
    const ownerAfter = await view(tokens.owner);
    expect(await view(tokens.bot)).toEqual(ownerAfter);
    expect(ownerAfter.messages).toHaveLength(evidence.size.messages + 1);
  });

  it("shows a second principal only its part, and a stranger nothing", async () => {
    const { call, view, tokens, service, evidence } = await setup(42);
    const [a, b] = (await service.participants(evidence.scopeId)).filter((p) => p.participant.state === "registered");
    const caller = {
      scopeId: evidence.scopeId,
      participantId: a!.participant.participantId,
      generation: a!.participant.generation,
    };
    const sent = await service.send(caller, {
      to: [b!.participant.participantId],
      body: "see the plan",
      artifactRefs: [{ artifactId: "art-plan", runId: ROOT }],
      idempotencyKey: derivedPeerIdempotencyKey(caller.participantId, caller.generation, "ref"),
    });
    // runs.read without artifacts.read: the same messages, the reference counted and withheld.
    expect((await view(tokens.reader)).messages).toEqual((await view(tokens.owner)).messages);
    const asReader = await call(tokens.reader, "peers.messages.get", { runId: ROOT, messageId: sent.messageId });
    const asOwner = await call(tokens.owner, "peers.messages.get", { runId: ROOT, messageId: sent.messageId });
    expect((asOwner.result!.message as { artifactRefs: unknown[] }).artifactRefs).toHaveLength(1);
    expect(asReader.result!.message).toMatchObject({ artifactRefCount: 1, artifactRefs: [] });
    // A principal that may not read the run sees no run at all.
    const stranger = await view(tokens.eve);
    expect(stranger).toEqual({
      participants: expect.objectContaining({ code: "RUN_NOT_FOUND" }),
      messages: expect.objectContaining({ code: "RUN_NOT_FOUND" }),
    });
  });
});
