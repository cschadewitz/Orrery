/**
 * Live delivery into a running turn (#1854): one module for a peer's steer request and an
 * operator's guidance. Opt-in per node, bounded, audited without text; a route with no native
 * steer, a turn that ends first and a bound reached all fall back to the checkpoint; nothing here
 * ever sends a prompt.
 */
import { describe, expect, it, vi } from "vitest";
import {
  OrreryError,
  derivedPeerIdempotencyKey,
  peerRunScopeId,
  resolvePeerLimits,
  type PeerCaller,
  type PeerScope,
  type PeerService,
} from "@orrery/core";
import type { SteerOptions, SteerResult } from "@orrery/agents";
import { FakePeerService } from "@orrery/testing";
import { claimCheckpoint, type StepPeerDelivery } from "../src/peers/checkpoint.js";
import { createLiveDelivery, type LiveAuditEntry, type LiveSession } from "../src/peers/live-delivery.js";

const rootRunId = "run_ROOT";
const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId(rootRunId), rootRunId };

async function setup(
  opts: {
    steer?: boolean;
    steersPerStep?: number;
    steersPerMinute?: number;
    wrap?: (s: PeerService) => PeerService;
  } = {},
) {
  const service = new FakePeerService();
  const join = async (name: string): Promise<PeerCaller> => {
    const p = await service.register({
      scope,
      binding: { kind: "step", runId: rootRunId, delegationId: `step_${name}`, nodeId: name },
      groups: ["g"],
      label: name,
      ownerPrincipalId: "owner",
      attempt: { stepRunId: `step_${name}` },
      can: ["discover", "send", "receive"],
      deliveryMode: "checkpoint",
      steer: opts.steer ?? true,
      inboxTurns: 1,
    });
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  const rx = await join("rx");
  const tx = await join("tx");
  let n = 0;
  const send = (body: string, intent: "inbox" | "steer" = "steer") =>
    service.send(tx, {
      to: [rx.participantId],
      body,
      intent,
      idempotencyKey: derivedPeerIdempotencyKey(tx.participantId, 1, `c${++n}`),
    });
  const peers: StepPeerDelivery = {
    service: opts.wrap ? opts.wrap(service) : service,
    caller: () => rx,
    inboxTurns: 1,
    limits: resolvePeerLimits(),
  };
  const audits: LiveAuditEntry[] = [];
  let clock = 1_000_000;
  const live = createLiveDelivery(
    { stepRunId: "step_rx", nodeId: "rx", steer: opts.steer ?? true, peers },
    {
      limits: { steersPerStep: opts.steersPerStep ?? 3, steersPerMinute: opts.steersPerMinute ?? 2 },
      now: () => clock,
      audit: (e) => audits.push(e),
    },
  );
  const deliveries = async () =>
    (await service.messages(scope.scopeId, { participantId: rx.participantId })).items.map(
      (m) => m.deliveries[rx.participantId]!,
    );
  return { service, rx, tx, send, peers, live, audits, deliveries, tick: (ms: number) => (clock += ms) };
}

/** Lets the watcher's own attempt (on a send, or at the turn's start) settle. */
const settled = () => new Promise((r) => setTimeout(r, 20));

/** A session with a native steer that answers `answer`, and a prompt nothing may call. */
function steering(answer: (text: string, options?: SteerOptions) => Promise<SteerResult> | SteerResult) {
  const steer = vi.fn((text: string, options?: SteerOptions) => Promise.resolve(answer(text, options)));
  const prompt = vi.fn();
  return { session: { steer, prompt } as LiveSession & { prompt: typeof prompt }, steer, prompt };
}

describe("live delivery: peer steer requests (#1854)", () => {
  it("steers a waiting steer request into the running turn, framed, then confirms it via steer", async () => {
    const t = await setup();
    const { session, steer, prompt } = steering(() => ({ outcome: "steered" }));
    const steered: LiveAuditEntry[] = [];
    const end = t.live.turn(session, "turn-1", (e) => steered.push(e));
    const sent = await t.send("please stop editing api.ts");
    await vi.waitFor(() => expect(steer).toHaveBeenCalledTimes(1));
    await end();
    const [text, options] = steer.mock.calls[0]!;
    expect(text).toContain("--- Messages from other agents (Orrery peer collaboration) ---");
    expect(text).toContain("| please stop editing api.ts");
    expect(options).toMatchObject({ from: "peer", holdForNext: false });
    const [d] = await t.deliveries();
    expect(d).toMatchObject({ state: "received", receivedVia: "steer" });
    expect(steered).toHaveLength(1);
    expect(steered[0]).toMatchObject({ outcome: "steered", messageIds: [sent.messageId], source: "peer" });
    // Audited by id and size, never the text.
    expect(JSON.stringify(t.audits)).not.toContain("api.ts");
    expect(t.live.steers()).toBe(1);
    expect(prompt).not.toHaveBeenCalled();
  });

  it("gives its share back when the mailbox cannot be read or claimed, and steers on the next try", async () => {
    let failing: "messages" | "claim" | undefined = "messages";
    const t = await setup({
      wrap: (s) =>
        Object.assign(Object.create(s) as PeerService, {
          messages: (...a: Parameters<PeerService["messages"]>) =>
            failing === "messages" ? Promise.reject(new Error("store unavailable")) : s.messages(...a),
          claim: (...a: Parameters<PeerService["claim"]>) =>
            failing === "claim" ? Promise.reject(new Error("store unavailable")) : s.claim(...a),
        }),
    });
    const { session, steer } = steering(() => ({ outcome: "steered" }));
    const end = t.live.turn(session, "turn-1");
    await t.send("stop");
    await settled();
    expect(steer).not.toHaveBeenCalled();
    expect(t.live.steers()).toBe(0);
    failing = "claim";
    expect(await t.live.deliver({ kind: "peer" })).toMatchObject({ outcome: "queued-for-checkpoint" });
    expect(t.live.steers()).toBe(0);
    expect(t.audits.length).toBeGreaterThan(0);
    expect(t.audits.every((a) => a.outcome === "queued-for-checkpoint" && a.bytes === 0)).toBe(true);
    failing = undefined;
    expect(await t.live.deliver({ kind: "peer" })).toMatchObject({ outcome: "steered" });
    expect(t.live.steers()).toBe(1);
    await end();
  });

  it("never copies an error's message, or a reason a session gave, into the audit", async () => {
    const canary = "CANARY-7f3e /home/someone/secret.txt";
    let failing: "messages" | "claim" | undefined = "messages";
    const t = await setup({
      steersPerStep: 10,
      steersPerMinute: 10,
      wrap: (s) =>
        Object.assign(Object.create(s) as PeerService, {
          messages: (...a: Parameters<PeerService["messages"]>) =>
            failing === "messages" ? Promise.reject(new Error(canary)) : s.messages(...a),
          claim: (...a: Parameters<PeerService["claim"]>) =>
            failing === "claim" ? Promise.reject(new OrreryError("INTERNAL", canary, { why: canary })) : s.claim(...a),
        }),
    });
    const answers: Array<() => SteerResult> = [
      () => {
        throw new Error(canary);
      },
      () => {
        throw new OrreryError("RUN_STATE", canary, { promptSent: false });
      },
      () => ({ outcome: "not-steered", reason: canary }),
      () => ({ outcome: "unknown", reason: canary }),
    ];
    const { session } = steering(() => answers.shift()!());
    let end = t.live.turn(session, "turn-0");
    await t.send("one");
    await settled();
    failing = "claim";
    await t.live.deliver({ kind: "peer" });
    failing = undefined;
    await end();
    // Each answer sends the batch back, so each gets a turn of its own to be tried in.
    for (let i = 1; i <= 4; i++) {
      end = t.live.turn(session, `turn-${i}`);
      await settled();
      await end();
    }
    expect(answers).toHaveLength(0);
    // The operator's path too (a step with nothing waiting): a thrown RUN_STATE, then a
    // session's own reasons.
    const op = await setup({ steersPerStep: 10, steersPerMinute: 10 });
    answers.push(
      () => {
        throw new OrreryError("RUN_STATE", canary);
      },
      () => ({ outcome: "unknown", reason: canary }),
      () => ({ outcome: "next-prompt", reason: canary }),
      () => ({ outcome: "not-steered", reason: canary }),
    );
    const opEnd = op.live.turn(session, "turn-op");
    await settled();
    for (let i = 0; i < 4; i++) await op.live.deliver({ kind: "operator", principalId: "p", text: "go" });
    await opEnd();
    expect(answers).toHaveLength(0);
    const audits = [...t.audits, ...op.audits];
    expect(audits.length).toBeGreaterThanOrEqual(11);
    expect(JSON.stringify(audits)).not.toContain("CANARY");
    expect(JSON.stringify(audits)).not.toContain("secret.txt");
    expect(audits.map((a) => a.reason)).toEqual(
      expect.arrayContaining([
        "the mailbox could not be read (an unexpected error); the checkpoint delivers it",
        "the mailbox could not be read (INTERNAL); the checkpoint delivers it",
        "the steer failed (an unexpected error)",
        "the steer failed (RUN_STATE)",
        "the session could not take it (RUN_STATE)",
        "the session held it for its next prompt",
      ]),
    );
  });

  it("sends a claimed batch back untouched when it holds a message that did not ask to steer", async () => {
    // A service whose steer claim hands over anything pending: the check after the claim holds.
    const t = await setup({
      wrap: (s) =>
        Object.assign(Object.create(s) as PeerService, {
          claim: (caller: PeerCaller, o: Parameters<PeerService["claim"]>[1]) =>
            s.claim(caller, { ...o, via: "checkpoint" }),
        }),
    });
    const { session, steer } = steering(() => ({ outcome: "steered" }));
    const end = t.live.turn(session, "turn-1");
    await t.send("just fyi", "inbox");
    await t.send("stop now");
    await settled();
    await end();
    expect(steer).not.toHaveBeenCalled();
    expect((await t.deliveries()).map((d) => [d.state, d.redelivery ?? false])).toEqual([
      ["pending", false],
      ["pending", false],
    ]);
    expect(t.live.steers()).toBe(0);
  });

  it("leaves inbox messages to the checkpoint: only a steer request claims", async () => {
    const t = await setup();
    const { session, steer } = steering(() => ({ outcome: "steered" }));
    const end = t.live.turn(session, "turn-1");
    await t.send("just fyi", "inbox");
    await settled();
    await expect(t.live.deliver({ kind: "peer" })).resolves.toMatchObject({
      outcome: "queued-for-checkpoint",
      reason: "no steer request is waiting",
    });
    await end();
    expect(steer).not.toHaveBeenCalled();
    expect((await t.deliveries())[0]).toMatchObject({ state: "pending", attempts: 0 });
  });

  it("queues for the checkpoint, claiming nothing, when the node did not opt in", async () => {
    const t = await setup({ steer: false });
    const { session, steer } = steering(() => ({ outcome: "steered" }));
    const end = t.live.turn(session, "turn-1");
    await t.send("urgent");
    await expect(t.live.deliver({ kind: "peer" })).resolves.toMatchObject({ outcome: "queued-for-checkpoint" });
    await end();
    expect(steer).not.toHaveBeenCalled();
    expect((await t.deliveries())[0]).toMatchObject({ state: "pending", attempts: 0 });
    // The checkpoint then delivers it as an inbox message.
    const claim = await claimCheckpoint(t.peers);
    expect(claim?.messages.map((m) => m.intent)).toEqual(["steer"]);
  });

  it("falls back to the checkpoint on a route with no native steer (ACP, the stdio shim)", async () => {
    const t = await setup();
    const end = t.live.turn({}, "turn-1");
    await t.send("urgent");
    await expect(t.live.deliver({ kind: "peer" })).resolves.toMatchObject({
      outcome: "queued-for-checkpoint",
      reason: "the agent's route has no native steer",
    });
    await end();
    expect((await t.deliveries())[0]).toMatchObject({ state: "pending", attempts: 0 });
  });

  it("releases untouched what the turn could not take, and does not try it again in that turn", async () => {
    const t = await setup();
    const { session, steer } = steering(() => ({ outcome: "not-steered", reason: "the turn ended" }));
    const end = t.live.turn(session, "turn-1");
    await t.send("urgent");
    await vi.waitFor(() => expect(steer).toHaveBeenCalledTimes(1));
    await end();
    expect((await t.deliveries())[0]).toMatchObject({ state: "pending" });
    expect((await t.deliveries())[0]!.redelivery).toBeUndefined();
    // Nothing went out, so no steer is counted against the bounds.
    expect(t.live.steers()).toBe(0);
    expect(t.audits.at(-1)).toMatchObject({ outcome: "queued-for-checkpoint", bytes: 0 });
    const claim = await claimCheckpoint(t.peers);
    expect(claim?.messages[0]?.redelivery).toBe(false);
  });

  it("marks a batch whose steer outcome is unknown as a possible repeat", async () => {
    const t = await setup();
    const { session, steer } = steering(() => ({ outcome: "unknown", reason: "no answer" }));
    const end = t.live.turn(session, "turn-1");
    await t.send("urgent");
    await vi.waitFor(() => expect(steer).toHaveBeenCalledTimes(1));
    await end();
    const claim = await claimCheckpoint(t.peers);
    expect(claim?.messages[0]?.redelivery).toBe(true);
  });

  it("releases untouched when the session refused before anything went out", async () => {
    const t = await setup();
    const { session, steer } = steering(() => {
      throw new OrreryError("RUN_STATE", "the session is closed", { promptSent: false });
    });
    const end = t.live.turn(session, "turn-1");
    await t.send("urgent");
    await vi.waitFor(() => expect(steer).toHaveBeenCalledTimes(1));
    await end();
    expect((await t.deliveries())[0]!.redelivery).toBeUndefined();
    expect((await t.deliveries())[0]).toMatchObject({ state: "pending" });
  });

  it("keeps one steer in flight, and the turn's end waits for it", async () => {
    const t = await setup();
    let answer!: (r: SteerResult) => void;
    const { session, steer } = steering(() => new Promise<SteerResult>((r) => (answer = r)));
    const end = t.live.turn(session, "turn-1");
    await t.send("first");
    await vi.waitFor(() => expect(steer).toHaveBeenCalledTimes(1));
    await t.send("second");
    await expect(t.live.deliver({ kind: "peer" })).resolves.toMatchObject({
      outcome: "queued-for-checkpoint",
      reason: expect.stringContaining("already in flight"),
    });
    expect(steer).toHaveBeenCalledTimes(1);
    let ended = false;
    const ending = end().then(() => (ended = true));
    await new Promise((r) => setTimeout(r, 20));
    expect(ended).toBe(false);
    answer({ outcome: "not-steered", reason: "the turn ended" });
    await ending;
    // Ended: the second request is not tried in a turn that is over.
    expect(steer).toHaveBeenCalledTimes(1);
  });

  it("holds to steersPerStep and steersPerMinute; a peer steer over them waits as an inbox message", async () => {
    const t = await setup({ steersPerStep: 3, steersPerMinute: 1 });
    const { session, steer } = steering(() => ({ outcome: "steered" }));
    const end = t.live.turn(session, "turn-1");
    await t.send("one");
    await vi.waitFor(() => expect(steer).toHaveBeenCalledTimes(1));
    await vi.waitFor(async () => expect((await t.deliveries())[0]!.state).toBe("received"));
    await t.send("two");
    await settled();
    await expect(t.live.deliver({ kind: "peer" })).resolves.toMatchObject({
      outcome: "queued-for-checkpoint",
      reason: expect.stringContaining("steersPerMinute"),
    });
    expect(steer).toHaveBeenCalledTimes(1);
    t.tick(61_000);
    await expect(t.live.deliver({ kind: "peer" })).resolves.toMatchObject({ outcome: "steered" });
    await end();
    expect(t.live.steers()).toBe(2);
  });

  it("reserves the slot and the bound before any await: overlapping attempts steer once", async () => {
    const t = await setup({ steersPerStep: 1 });
    const { session, steer } = steering(() => ({ outcome: "steered" }));
    await t.send("urgent");
    // The turn's start makes an attempt; two more overlap it, with no await between them.
    const end = t.live.turn(session, "turn-1");
    const [a, b] = await Promise.all([t.live.deliver({ kind: "peer" }), t.live.deliver({ kind: "peer" })]);
    expect([a.outcome, b.outcome]).toEqual(["queued-for-checkpoint", "queued-for-checkpoint"]);
    await vi.waitFor(() => expect(steer).toHaveBeenCalledTimes(1));
    await end();
    expect(steer).toHaveBeenCalledTimes(1);
    expect(t.live.steers()).toBe(1);
    expect((await t.deliveries())[0]).toMatchObject({ state: "received", receivedVia: "steer" });
  });

  it("checks the turn again before handing text off: a turn that ended takes nothing", async () => {
    let letPeek!: () => void;
    const peekHeld = new Promise<void>((r) => (letPeek = r));
    const t = await setup({
      wrap: (service) =>
        Object.assign(Object.create(service) as PeerService, {
          messages: async (...args: Parameters<PeerService["messages"]>) => {
            await peekHeld;
            return service.messages(...args);
          },
        }),
    });
    const { session, steer } = steering(() => ({ outcome: "steered" }));
    const end = t.live.turn(session, "turn-1");
    await t.send("urgent");
    let ended = false;
    const ending = end().then(() => (ended = true));
    await new Promise((r) => setTimeout(r, 10));
    // The turn's end waits for the attempt under way.
    expect(ended).toBe(false);
    letPeek();
    await ending;
    expect(steer).not.toHaveBeenCalled();
    expect((await t.deliveries())[0]).toMatchObject({ state: "pending", attempts: 0 });
    expect(t.live.steers()).toBe(0);
  });

  it("releases as a possible repeat when the transport fails after the words may have gone", async () => {
    const t = await setup();
    const { session, steer } = steering(() => {
      throw new Error("connection reset");
    });
    const end = t.live.turn(session, "turn-1");
    await t.send("urgent");
    await vi.waitFor(() => expect(steer).toHaveBeenCalledTimes(1));
    await end();
    // Counted: it may have reached the turn.
    expect(t.live.steers()).toBe(1);
    expect(t.audits.at(-1)).toMatchObject({
      outcome: "queued-for-checkpoint",
      reason: "the steer failed (an unexpected error)",
    });
    const claim = await claimCheckpoint(t.peers);
    expect(claim?.messages[0]?.redelivery).toBe(true);
  });

  it("shares the bounds with an operator by identity: a peer steer given back frees its own share", async () => {
    const t = await setup({ steersPerStep: 5, steersPerMinute: 2 });
    let answerPeer!: (r: SteerResult) => void;
    const { session, steer } = steering((_text, options) =>
      options?.from === "peer" ? new Promise<SteerResult>((r) => (answerPeer = r)) : { outcome: "steered" },
    );
    const end = t.live.turn(session, "turn-1");
    await t.send("urgent"); // the peer's share, taken at t0
    await vi.waitFor(() => expect(steer).toHaveBeenCalledTimes(1));
    t.tick(50_000);
    const operator = { kind: "operator" as const, principalId: "user_1", text: "go on" };
    await expect(t.live.deliver(operator)).resolves.toMatchObject({ outcome: "steered" }); // t0 + 50 s
    answerPeer({ outcome: "not-steered", reason: "the turn ended" });
    await vi.waitFor(() => expect(t.live.steers()).toBe(1));
    t.tick(20_000);
    // The operator's share (t0 + 50 s) is still within the minute; the peer's was given back.
    await expect(t.live.deliver(operator)).resolves.toMatchObject({ outcome: "steered" });
    await expect(t.live.deliver(operator)).resolves.toMatchObject({
      outcome: "refused",
      reason: expect.stringContaining("steersPerMinute"),
    });
    await end();
  });

  it("refuses a peer source on a step that is not in a collaboration group", async () => {
    const live = createLiveDelivery(
      { stepRunId: "s", nodeId: "n", steer: true },
      { limits: { steersPerStep: 3, steersPerMinute: 2 } },
    );
    await expect(live.deliver({ kind: "peer" })).resolves.toMatchObject({
      outcome: "refused",
      code: "PEER_UNSUPPORTED",
    });
  });
});

describe("live delivery: an operator's guidance (#1854)", () => {
  const operator = (text: string) => ({ kind: "operator" as const, principalId: "user_1", text });

  it("steers a step outside any collaboration group, framed as a person's guidance by the session", async () => {
    const live = createLiveDelivery(
      { stepRunId: "s", nodeId: "n", steer: true },
      { limits: { steersPerStep: 3, steersPerMinute: 2 } },
    );
    const { session, steer, prompt } = steering(() => ({ outcome: "steered" }));
    const end = live.turn(session, "turn-1");
    await expect(live.deliver(operator("  use the small fixture "))).resolves.toEqual({
      outcome: "steered",
      messageIds: [],
    });
    await end();
    expect(steer).toHaveBeenCalledWith("use the small fixture", { from: "person" });
    expect(prompt).not.toHaveBeenCalled();
  });

  it("refuses without the node's opt-in, and over the bounds", async () => {
    const off = createLiveDelivery(
      { stepRunId: "s", nodeId: "n", steer: false },
      { limits: { steersPerStep: 3, steersPerMinute: 2 } },
    );
    await expect(off.deliver(operator("hi"))).resolves.toMatchObject({ outcome: "refused", code: "NOT_SUPPORTED" });
    const audits: LiveAuditEntry[] = [];
    const live = createLiveDelivery(
      { stepRunId: "s", nodeId: "n", steer: true },
      { limits: { steersPerStep: 1, steersPerMinute: 2 }, audit: (e) => audits.push(e) },
    );
    const { session } = steering(() => ({ outcome: "steered" }));
    live.turn(session, "turn-1");
    await expect(live.deliver(operator("one"))).resolves.toMatchObject({ outcome: "steered" });
    await expect(live.deliver(operator("two"))).resolves.toMatchObject({
      outcome: "refused",
      code: "PEER_LIMIT",
      reason: expect.stringContaining("steersPerStep"),
    });
    expect(audits.map((a) => [a.source, a.principalId, a.outcome])).toEqual([
      ["operator", "user_1", "steered"],
      ["operator", "user_1", "refused"],
    ]);
    expect(JSON.stringify(audits)).not.toContain("one");
  });

  it("queues for the next prompt on a route with no native steer, or with no turn running", async () => {
    const live = createLiveDelivery(
      { stepRunId: "s", nodeId: "n", steer: true },
      { limits: { steersPerStep: 3, steersPerMinute: 2 } },
    );
    await expect(live.deliver(operator("before any turn"))).resolves.toMatchObject({
      outcome: "queued-for-checkpoint",
      reason: "no turn is running",
    });
    const end = live.turn({}, "turn-1");
    await expect(live.deliver(operator("on ACP"))).resolves.toMatchObject({ outcome: "queued-for-checkpoint" });
    await end();
    expect(live.takeQueued().map((g) => g.text)).toEqual([
      "A person sent you this guidance while you work: before any turn",
      "A person sent you this guidance while you work: on ACP",
    ]);
    expect(live.takeQueued()).toEqual([]);
    expect(live.steers()).toBe(0);
  });

  it("reports a session that held the words itself as queued, and an unknown answer as uncertain", async () => {
    const live = createLiveDelivery(
      { stepRunId: "s", nodeId: "n", steer: true },
      { limits: { steersPerStep: 3, steersPerMinute: 5 } },
    );
    const held = steering(() => ({ outcome: "next-prompt", reason: "the turn ended" }));
    let end = live.turn(held.session, "turn-1");
    await expect(live.deliver(operator("a"))).resolves.toMatchObject({ outcome: "queued-for-checkpoint" });
    await end();
    expect(live.takeQueued()).toEqual([]);
    const unknown = steering(() => ({ outcome: "unknown", reason: "no answer" }));
    end = live.turn(unknown.session, "turn-2");
    await expect(live.deliver(operator("b"))).resolves.toMatchObject({ outcome: "steered", uncertain: "no answer" });
    await end();
    expect(live.steers()).toBe(1);
  });

  it("counts steered, session-held and queued guidance against one per-visit budget; the next is refused", async () => {
    const audits: LiveAuditEntry[] = [];
    const live = createLiveDelivery(
      { stepRunId: "s", nodeId: "n", steer: true },
      { limits: { steersPerStep: 3, steersPerMinute: 10 }, audit: (e) => audits.push(e) },
    );
    const answers: SteerResult[] = [
      { outcome: "steered" },
      { outcome: "next-prompt", reason: "the turn is wrapping up" },
      { outcome: "not-steered", reason: "between tool calls" },
    ];
    const { session, steer } = steering(() => answers.shift() ?? { outcome: "steered" });
    const end = live.turn(session, "turn-1");
    await expect(live.deliver(operator("one"))).resolves.toMatchObject({ outcome: "steered" });
    await expect(live.deliver(operator("two"))).resolves.toMatchObject({ outcome: "queued-for-checkpoint" });
    await expect(live.deliver(operator("three"))).resolves.toMatchObject({ outcome: "queued-for-checkpoint" });
    // Three admitted (one steered, one the session holds, one queued here): the fourth goes nowhere.
    await expect(live.deliver(operator("four"))).resolves.toMatchObject({
      outcome: "refused",
      code: "PEER_LIMIT",
      reason: expect.stringContaining("steersPerStep"),
    });
    await end();
    expect(steer).toHaveBeenCalledTimes(3);
    expect(live.takeQueued().map((g) => g.text)).toEqual(["A person sent you this guidance while you work: three"]);
    // Held guidance is admitted, not a steer; taking it into a prompt does not give its share back.
    expect(live.steers()).toBe(1);
    const next = live.turn(steering(() => ({ outcome: "steered" })).session, "turn-2");
    await expect(live.deliver(operator("five"))).resolves.toMatchObject({ outcome: "refused", code: "PEER_LIMIT" });
    await next();
    expect(audits.map((a) => a.outcome)).toEqual([
      "steered",
      "queued-for-checkpoint",
      "queued-for-checkpoint",
      "refused",
      "refused",
    ]);
  });

  it("bounds a route with no native steer: queued guidance stops at steersPerStep", async () => {
    const live = createLiveDelivery(
      { stepRunId: "s", nodeId: "n", steer: true },
      { limits: { steersPerStep: 2, steersPerMinute: 10 } },
    );
    live.turn({}, "turn-1");
    await expect(live.deliver(operator("a"))).resolves.toMatchObject({ outcome: "queued-for-checkpoint" });
    await expect(live.deliver(operator("b"))).resolves.toMatchObject({ outcome: "queued-for-checkpoint" });
    await expect(live.deliver(operator("c"))).resolves.toMatchObject({
      outcome: "refused",
      code: "PEER_LIMIT",
      reason: expect.stringContaining("steersPerStep"),
    });
    expect(live.takeQueued()).toHaveLength(2);
    await expect(live.deliver(operator("d"))).resolves.toMatchObject({ outcome: "refused", code: "PEER_LIMIT" });
    expect(live.takeQueued()).toEqual([]);
  });

  it("bounds queued and native guidance together per minute, on the step's clock", async () => {
    let clock = 5_000_000;
    const live = createLiveDelivery(
      { stepRunId: "s", nodeId: "n", steer: true },
      { limits: { steersPerStep: 10, steersPerMinute: 2 }, now: () => clock },
    );
    // Queued before any turn runs, then steered into one: two in the minute.
    await expect(live.deliver(operator("queued"))).resolves.toMatchObject({ outcome: "queued-for-checkpoint" });
    const end = live.turn(steering(() => ({ outcome: "steered" })).session, "turn-1");
    clock += 30_000;
    await expect(live.deliver(operator("steered"))).resolves.toMatchObject({ outcome: "steered" });
    await expect(live.deliver(operator("over"))).resolves.toMatchObject({
      outcome: "refused",
      reason: expect.stringContaining("steersPerMinute"),
    });
    // The queued one's share leaves the minute; the steered one's is still in it.
    clock += 30_001;
    await expect(live.deliver(operator("again"))).resolves.toMatchObject({ outcome: "steered" });
    await expect(live.deliver(operator("over again"))).resolves.toMatchObject({ outcome: "refused" });
    await end();
    expect(live.takeQueued().map((g) => g.text)).toEqual(["A person sent you this guidance while you work: queued"]);
  });

  it("gives the share back for guidance that surely went nowhere", async () => {
    const live = createLiveDelivery(
      { stepRunId: "s", nodeId: "n", steer: true },
      { limits: { steersPerStep: 1, steersPerMinute: 10 } },
    );
    const answers: Array<() => SteerResult> = [
      () => {
        throw new OrreryError("RUN_STATE", "closed", { promptSent: false });
      },
      () => {
        throw new OrreryError("AGENT_PROTOCOL", "no answer", { promptSent: false });
      },
      () => ({ outcome: "not-steered" }),
    ];
    const { session } = steering(() => answers.shift()!());
    const end = live.turn(session, "turn-1");
    await expect(live.deliver(operator("   "))).resolves.toMatchObject({ outcome: "refused", code: "NOT_SUPPORTED" });
    await expect(live.deliver(operator("closed"))).resolves.toMatchObject({ outcome: "refused", code: "RUN_STATE" });
    await expect(live.deliver(operator("lost"))).rejects.toMatchObject({ code: "AGENT_PROTOCOL" });
    // None of those were admitted: the one share is still free, and this one takes it.
    await expect(live.deliver(operator("held"))).resolves.toMatchObject({ outcome: "queued-for-checkpoint" });
    await expect(live.deliver(operator("over"))).resolves.toMatchObject({ outcome: "refused", code: "PEER_LIMIT" });
    await end();
  });

  it("shares the budget with peer steer requests: held guidance leaves a peer steer for the checkpoint", async () => {
    const t = await setup({ steersPerStep: 1, steersPerMinute: 10 });
    // Held before the turn: it takes the visit's one share.
    await expect(t.live.deliver(operator("wait for review"))).resolves.toMatchObject({
      outcome: "queued-for-checkpoint",
    });
    const { session, steer } = steering(() => ({ outcome: "steered" }));
    const end = t.live.turn(session, "turn-1");
    await t.send("urgent");
    await settled();
    await end();
    // The peer's steer request was never claimed: it waits, pending, for the checkpoint.
    expect(steer).not.toHaveBeenCalled();
    expect((await t.deliveries()).map((d) => d.state)).toEqual(["pending"]);
    expect(t.audits.filter((a) => a.source === "peer").map((a) => [a.outcome, a.reason])).toEqual([
      ["queued-for-checkpoint", expect.stringContaining("steersPerStep")],
    ]);
  });
});
