/**
 * The delegation bridge for peer collaboration (#376): two daemons, each with its own scope, as
 * two `FakePeerService`s. Mirrors both ways, a question and its answer across, a repeat after a
 * lost confirmation and after a restarted parent (replayed, never doubled), a refusal at the far
 * end reported to the sender, artifact references dropped with a note, and a closed participant's
 * mirror closed.
 */
import { describe, expect, it } from "vitest";
import {
  OrreryError,
  derivedPeerIdempotencyKey,
  peerRunScopeId,
  type PeerCaller,
  type PeerScope,
  type PeerService,
} from "@orrery/core";
import { FakePeerService } from "@orrery/testing";
import { admitFields, bridgesCollaboration } from "../src/methods.js";
import {
  PeerCollaborationAdmitSchema,
  boundedPeerBridgeEnd,
  createPeerBridge,
  localPeerBridgeEnd,
  takesCollaboration,
  collaborationToRecord,
  type PeerBridgeEnd,
} from "../src/delegation/peer-bridge.js";

const GROUP = "build";
const limits = { maxBatchMessages: 16, maxBatchBytes: 65_536 };

function side(name: "home" | "remote") {
  const service = new FakePeerService();
  const rootRunId = `run_${name.toUpperCase()}`;
  const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId(rootRunId), rootRunId };
  const join = async (node: string): Promise<PeerCaller> => {
    const p = await service.register({
      scope,
      binding: { kind: "step", runId: rootRunId, delegationId: `step_${node}`, nodeId: node },
      groups: [GROUP],
      label: node,
      ownerPrincipalId: `${name}-owner`,
      attempt: { stepRunId: `step_${node}` },
      can: ["discover", "send", "receive"],
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
    });
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  const end = (svc: PeerService = service, delegationId = "step_delegated"): PeerBridgeEnd =>
    localPeerBridgeEnd({
      service: svc,
      scope,
      workspaceId: `ws-${name}`,
      group: GROUP,
      binding: { kind: "step", runId: rootRunId, delegationId, nodeId: "delegated" },
      attempt: { stepRunId: "step_delegated" },
      ownerPrincipalId: `${name}-owner`,
    });
  let n = 0;
  const send = (from: PeerCaller, to: string, body: string, extra: Record<string, unknown> = {}) =>
    service.send(from, {
      to: [to],
      body,
      idempotencyKey: derivedPeerIdempotencyKey(from.participantId, 1, `${name}-${++n}`),
      ...extra,
    });
  const mirrorOf = async (remoteParticipantId: string) =>
    (await service.participants(scope.scopeId))
      .map((s) => s.participant)
      .find((p) => p.bridged?.remoteParticipantId === remoteParticipantId);
  const inbox = async (as: PeerCaller) => {
    const batch = await service.claim(as, { via: "tools" });
    if (batch.claimId) await service.confirm(as, batch.claimId);
    return batch.messages;
  };
  return { service, scope, join, end, send, mirrorOf, inbox };
}

async function twoDaemons() {
  const home = side("home");
  const remote = side("remote");
  const lead = await home.join("lead");
  const worker = await remote.join("worker");
  const bridge = createPeerBridge({ home: home.end(), remote: remote.end(), limits });
  return { home, remote, lead, worker, bridge };
}

describe("the delegation bridge (#376)", () => {
  it("mirrors each side's participants on the other, once, with their origin", async () => {
    const t = await twoDaemons();
    await expect(t.bridge.pump()).resolves.toMatchObject({ mirrored: 2, forwarded: 0 });
    await expect(t.bridge.pump()).resolves.toMatchObject({ mirrored: 0 });
    expect(await t.home.mirrorOf(t.worker.participantId)).toMatchObject({
      label: "worker",
      bridged: { workspaceId: "ws-remote", remoteParticipantId: t.worker.participantId },
    });
    expect(await t.remote.mirrorOf(t.lead.participantId)).toMatchObject({
      label: "lead",
      bridged: { workspaceId: "ws-home" },
    });
  });

  it("settles a message whose sender closed before it was ever mirrored, instead of stalling the mailbox", async () => {
    const t = await twoDaemons();
    await t.bridge.pump();
    const workerHere = (await t.home.mirrorOf(t.worker.participantId))!;
    const late = await t.home.join("late");
    const orphan = await t.home.send(late, workerHere.participantId, "sent, then gone");
    await t.home.service.close({
      scopeId: t.home.scope.scopeId,
      participantId: late.participantId,
      reason: "step-failed",
    });
    const after = await t.home.send(t.lead, workerHere.participantId, "still flows");
    const pass = await t.bridge.pump();
    expect(pass.interrupted).toBeUndefined();
    expect(pass).toMatchObject({ forwarded: 1, refused: 1 });
    expect((await t.remote.inbox(t.worker)).map((m) => m.body)).toEqual(["still flows"]);
    const state = async (id: string) =>
      (await t.home.service.message(t.home.scope.scopeId, id))?.deliveries[workerHere.participantId]?.state;
    expect(await state(orphan.messageId)).not.toBe("pending");
    expect(await state(after.messageId)).toBe("received");
  });

  it("carries a question across and its answer back, as a reply to the original", async () => {
    const t = await twoDaemons();
    await t.bridge.pump();
    const workerHere = (await t.home.mirrorOf(t.worker.participantId))!;
    const question = await t.home.send(t.lead, workerHere.participantId, "which port?", { kind: "question" });
    await expect(t.bridge.pump()).resolves.toMatchObject({ forwarded: 1 });
    const [got] = await t.remote.inbox(t.worker);
    const leadThere = (await t.remote.mirrorOf(t.lead.participantId))!;
    expect(got).toMatchObject({
      body: "which port?",
      kind: "question",
      sender: { participantId: leadThere.participantId },
    });
    // The original is settled at home: the mirror received it.
    const original = await t.home.service.message(t.home.scope.scopeId, question.messageId);
    expect(original?.deliveries[workerHere.participantId]?.state).toBe("received");

    await t.remote.send(t.worker, leadThere.participantId, "8080", { kind: "answer", inReplyTo: got!.messageId });
    await expect(t.bridge.pump()).resolves.toMatchObject({ forwarded: 1 });
    const [answer] = await t.home.inbox(t.lead);
    expect(answer).toMatchObject({
      body: "8080",
      kind: "answer",
      inReplyTo: question.messageId,
      sender: { participantId: workerHere.participantId },
    });
  });

  it("forwards a repeat as a replay, never a second message: lost confirmation, restarted parent", async () => {
    const t = await twoDaemons();
    await t.bridge.pump();
    const workerHere = (await t.home.mirrorOf(t.worker.participantId))!;
    await t.home.send(t.lead, workerHere.participantId, "once");
    // The home end loses the confirmation once, after the far end admitted the copy.
    let fail = true;
    const flaky: PeerBridgeEnd = {
      ...t.home.end(),
      confirm: async (as, claimId) => {
        if (fail) {
          fail = false;
          throw new Error("connection lost");
        }
        await t.home.service.confirm(as, claimId);
      },
    };
    const first = createPeerBridge({ home: flaky, remote: t.remote.end(), limits });
    await expect(first.pump()).resolves.toMatchObject({ forwarded: 1, interrupted: "connection lost" });
    // A restarted parent: a new bridge, nothing in memory.
    const restarted = createPeerBridge({ home: t.home.end(), remote: t.remote.end(), limits });
    await expect(restarted.pump()).resolves.toMatchObject({ forwarded: 0, replayed: 1 });
    const got = await t.remote.inbox(t.worker);
    expect(got.map((m) => m.body)).toEqual(["once"]);
  });

  it("tells the sender when the far end refuses, and does not retry", async () => {
    const t = await twoDaemons();
    await t.bridge.pump();
    const workerHere = (await t.home.mirrorOf(t.worker.participantId))!;
    const remoteEnd = t.remote.end();
    const refusing: PeerBridgeEnd = {
      ...remoteEnd,
      send: () => Promise.reject(new OrreryError("PEER_LIMIT", "too many", { limit: "sendsPerMinute" })),
    };
    const bridge = createPeerBridge({ home: t.home.end(), remote: refusing, limits });
    const sent = await t.home.send(t.lead, workerHere.participantId, "hello");
    await expect(bridge.pump()).resolves.toMatchObject({ refused: 1 });
    const [note] = await t.home.inbox(t.lead);
    expect(note).toMatchObject({ kind: "status", inReplyTo: sent.messageId });
    expect(note!.body).toContain("PEER_LIMIT");
    await expect(bridge.pump()).resolves.toMatchObject({ refused: 0, forwarded: 0 });
  });

  it("drops artifact references with a note: they do not cross daemons", async () => {
    const t = await twoDaemons();
    await t.bridge.pump();
    const leadThere = (await t.remote.mirrorOf(t.lead.participantId))!;
    await t.remote.send(t.worker, leadThere.participantId, "see the report", {
      artifactRefs: [{ artifactId: "art_1" }],
    });
    await t.bridge.pump();
    const [got] = await t.home.inbox(t.lead);
    expect(got!.artifactRefs).toEqual([]);
    expect(got!.body).toMatch(/^see the report\n\n\(1 artifact reference\(s\) not forwarded/);
  });

  it("closes a mirror when its participant closes, and messages to it are refused at home", async () => {
    const t = await twoDaemons();
    await t.bridge.pump();
    await t.remote.service.close({
      scopeId: t.worker.scopeId,
      participantId: t.worker.participantId,
      reason: "step-completed",
    });
    await expect(t.bridge.pump()).resolves.toMatchObject({ closed: 1 });
    const workerHere = (await t.home.mirrorOf(t.worker.participantId))!;
    expect(workerHere.state).toBe("closed");
    await expect(t.home.send(t.lead, workerHere.participantId, "late")).rejects.toBeInstanceOf(OrreryError);
  });

  it("carries a participant's last words before closing its mirror, in the same pass", async () => {
    const t = await twoDaemons();
    await t.bridge.pump();
    const leadThere = (await t.remote.mirrorOf(t.lead.participantId))!;
    // The remote agent answers and its step ends before the next poll.
    await t.remote.send(t.worker, leadThere.participantId, "done: the parser test");
    await t.remote.service.close({
      scopeId: t.worker.scopeId,
      participantId: t.worker.participantId,
      reason: "step-completed",
    });
    await expect(t.bridge.pump()).resolves.toMatchObject({ forwarded: 1, closed: 1 });
    expect((await t.home.inbox(t.lead)).map((m) => m.body)).toEqual(["done: the parser test"]);
    expect((await t.home.mirrorOf(t.worker.participantId))?.state).toBe("closed");
  });

  /** The remote end as this pass reads it, with the worker's grant changed or the worker gone. */
  const remoteSeeing = (t: Awaited<ReturnType<typeof twoDaemons>>, worker: "regranted" | "missing"): PeerBridgeEnd => {
    const end = t.remote.end();
    return {
      ...end,
      participants: async () =>
        (await end.participants()).flatMap((p) =>
          p.participantId !== t.worker.participantId
            ? [p]
            : worker === "missing"
              ? []
              : [{ ...p, can: p.can.filter((c) => c !== "receive") }],
        ),
    };
  };

  for (const worker of ["regranted", "missing"] as const)
    it(`retires a mirror whose origin is ${worker === "regranted" ? "granted differently" : "missing"} before anything is delivered through it`, async () => {
      const t = await twoDaemons();
      await t.bridge.pump();
      const workerHere = (await t.home.mirrorOf(t.worker.participantId))!;
      const leadThere = (await t.remote.mirrorOf(t.lead.participantId))!;
      // Waiting both ways when the worker's grant changes (or it is gone): its words to the lead,
      // and the lead's to it.
      const fromWorker = await t.remote.send(t.worker, leadThere.participantId, "sent under the old grant");
      await t.home.send(t.lead, workerHere.participantId, "to the old grant");
      const bridge = createPeerBridge({ home: t.home.end(), remote: remoteSeeing(t, worker), limits });
      const pass = await bridge.pump();
      expect(pass.interrupted).toBeUndefined();
      expect(pass).toMatchObject({ forwarded: 0, replayed: 0, closed: 1 });
      expect((await t.home.mirrorOf(t.worker.participantId))?.state).toBe("closed");
      // Nothing crossed either way: the lead got nothing, and the worker got nothing.
      expect(await t.home.inbox(t.lead)).toEqual([]);
      expect(await t.remote.inbox(t.worker)).toEqual([]);
      // The worker's message is settled at its side, not left pending to be retried.
      const record = await t.remote.service.message(t.remote.scope.scopeId, fromWorker.messageId);
      expect(record?.deliveries[leadThere.participantId]?.state).toBe("received");
      // And it stays that way on the next pass: the mirror never reopens.
      await expect(bridge.pump()).resolves.toMatchObject({ forwarded: 0, mirrored: 0 });
      expect(await t.home.inbox(t.lead)).toEqual([]);
    });

  it("retires a grant-changed mirror even when forwarding fails in the same pass", async () => {
    const t = await twoDaemons();
    const helper = await t.remote.join("helper");
    await t.bridge.pump();
    const workerHere = (await t.home.mirrorOf(t.worker.participantId))!;
    await t.home.send(t.lead, workerHere.participantId, "hello");
    // The helper's grant changed; the worker's did not. Every send to the remote fails.
    const remoteEnd = t.remote.end();
    const failing: PeerBridgeEnd = {
      ...remoteEnd,
      participants: async () =>
        (await remoteEnd.participants()).map((p) =>
          p.participantId === helper.participantId ? { ...p, can: p.can.filter((c) => c !== "receive") } : p,
        ),
      send: () => Promise.reject(new Error("connection lost")),
    };
    const bridge = createPeerBridge({ home: t.home.end(), remote: failing, limits });
    const pass = await bridge.pump();
    expect(pass).toMatchObject({ interrupted: "connection lost", forwarded: 0, closed: 1 });
    expect((await t.home.mirrorOf(helper.participantId))?.state).toBe("closed");
    expect((await t.home.mirrorOf(t.worker.participantId))?.state).not.toBe("closed");
  });

  it("drains a normally closed participant's last words after a failed pass, then closes its mirror", async () => {
    const t = await twoDaemons();
    await t.bridge.pump();
    const leadThere = (await t.remote.mirrorOf(t.lead.participantId))!;
    await t.remote.send(t.worker, leadThere.participantId, "done: the parser test");
    await t.remote.service.close({
      scopeId: t.worker.scopeId,
      participantId: t.worker.participantId,
      reason: "step-completed",
    });
    const homeEnd = t.home.end();
    const failing: PeerBridgeEnd = { ...homeEnd, send: () => Promise.reject(new Error("connection lost")) };
    await expect(createPeerBridge({ home: failing, remote: t.remote.end(), limits }).pump()).resolves.toMatchObject({
      interrupted: "connection lost",
      closed: 0,
    });
    // Not closed early: the next pass (a recovered session's, nothing in memory) still carries it.
    expect((await t.home.mirrorOf(t.worker.participantId))?.state).not.toBe("closed");
    const recovered = createPeerBridge({ home: homeEnd, remote: t.remote.end(), limits });
    await expect(recovered.pump()).resolves.toMatchObject({ forwarded: 1, closed: 1 });
    expect((await t.home.inbox(t.lead)).map((m) => m.body)).toEqual(["done: the parser test"]);
    expect((await t.home.mirrorOf(t.worker.participantId))?.state).toBe("closed");
  });

  it("reconciles from recorded mirrors after a restart: a closed participant's mirror closes", async () => {
    const t = await twoDaemons();
    await t.bridge.pump();
    await t.remote.service.close({
      scopeId: t.worker.scopeId,
      participantId: t.worker.participantId,
      reason: "step-completed",
    });
    // A restarted parent: nothing in memory, only what each end recorded.
    const restarted = createPeerBridge({ home: t.home.end(), remote: t.remote.end(), limits });
    await expect(restarted.pump()).resolves.toMatchObject({ mirrored: 0, closed: 1 });
    expect((await t.home.mirrorOf(t.worker.participantId))?.state).toBe("closed");
    // Mirrors are matched by the other end's workspace: one from elsewhere is not this bridge's.
    const stranger = createPeerBridge({
      home: t.home.end(),
      remote: { ...t.remote.end(), workspaceId: "ws-elsewhere" },
      limits,
    });
    await expect(stranger.pump()).resolves.toMatchObject({ closed: 0 });
  });

  it("settles a refused forward only once the sender's status message is written", async () => {
    const t = await twoDaemons();
    await t.bridge.pump();
    const workerHere = (await t.home.mirrorOf(t.worker.participantId))!;
    const refusing: PeerBridgeEnd = {
      ...t.remote.end(),
      send: () => Promise.reject(new OrreryError("PEER_LIMIT", "too many", { limit: "sendsPerMinute" })),
    };
    const homeEnd = t.home.end();
    let lose = true;
    const lossy: PeerBridgeEnd = {
      ...homeEnd,
      send: (as, input) => {
        if (lose) {
          lose = false;
          return Promise.reject(new Error("connection lost"));
        }
        return homeEnd.send(as, input);
      },
    };
    const sent = await t.home.send(t.lead, workerHere.participantId, "hello");
    const bridge = createPeerBridge({ home: lossy, remote: refusing, limits });
    await expect(bridge.pump()).resolves.toMatchObject({ refused: 0, interrupted: "connection lost" });
    const original = async () =>
      (await t.home.service.message(t.home.scope.scopeId, sent.messageId))?.deliveries[workerHere.participantId];
    expect((await original())?.state).toBe("pending");
    await expect(bridge.pump()).resolves.toMatchObject({ refused: 1 });
    expect((await original())?.state).toBe("received");
    const notes = await t.home.inbox(t.lead);
    expect(notes.map((n) => n.kind)).toEqual(["status"]);
  });

  it("leaves another delegated run's mirrors alone, on the same remote and in the same group", async () => {
    const t = await twoDaemons();
    // A second step delegated to the same remote daemon: another run there, so another scope.
    const second = side("remote");
    const other = await second.join("other");
    const bridge = createPeerBridge({
      home: t.home.end(t.home.service, "step_second"),
      remote: second.end(),
      limits,
    });
    for (let round = 0; round < 2; round++) {
      await expect(t.bridge.pump()).resolves.toMatchObject({ closed: 0 });
      await expect(bridge.pump()).resolves.toMatchObject({ closed: 0 });
    }
    const states = async () => [
      (await t.home.mirrorOf(t.worker.participantId))?.state,
      (await t.home.mirrorOf(other.participantId))?.state,
    ];
    expect(await states()).toEqual(["registered", "registered"]);
    await expect(bridge.close()).resolves.toEqual({ closed: 2, failed: [] });
    expect(await states()).toEqual(["registered", "closed"]);
  });

  it("closes every mirror on both ends once the delegated run ended, one end failing or not", async () => {
    const t = await twoDaemons();
    await t.bridge.pump();
    const workerHere = (await t.home.mirrorOf(t.worker.participantId))!;
    const waiting = await t.home.send(t.lead, workerHere.participantId, "too late");
    const homeDown = createPeerBridge({
      home: { ...t.home.end(), participants: () => Promise.reject(new Error("journal busy")) },
      remote: t.remote.end(),
      limits,
    });
    // The lead is still open at home: its mirror on the remote closes all the same.
    await expect(homeDown.close()).resolves.toEqual({ closed: 1, failed: ["home: journal busy"] });
    expect((await t.remote.mirrorOf(t.lead.participantId))?.state).toBe("closed");
    expect((await t.home.mirrorOf(t.worker.participantId))?.state).toBe("registered");
    await expect(t.bridge.close()).resolves.toEqual({ closed: 1, failed: [] });
    await expect(t.bridge.close()).resolves.toEqual({ closed: 0, failed: [] });
    const settled = await t.home.service.message(t.home.scope.scopeId, waiting.messageId);
    expect(settled?.deliveries[workerHere.participantId]?.state).toBe("undeliverable");
  });

  it("stops a pass and a close at their bound when an end hangs, starts nothing more, and closes the other end", async () => {
    const t = await twoDaemons();
    const started: string[] = [];
    /** The parent's end once its journal hangs: every operation starts and never answers. */
    const hung = new Proxy(t.home.end(), {
      get: (target, key): unknown => {
        const value: unknown = Reflect.get(target, key);
        if (typeof value !== "function") return value;
        return () => {
          started.push(String(key));
          return new Promise(() => undefined);
        };
      },
    });
    await t.bridge.pump();
    const leadThere = async () => (await t.remote.mirrorOf(t.lead.participantId))!.state;
    let signal = AbortSignal.timeout(50);
    const bounded = (end: PeerBridgeEnd) => boundedPeerBridgeEnd(end, () => signal);
    const bridge = createPeerBridge({ home: bounded(hung), remote: bounded(t.remote.end()), limits });
    expect(await bridge.pump()).toMatchObject({ interrupted: "out of time" });
    signal = AbortSignal.timeout(50);
    expect(await bridge.close()).toEqual({ closed: 1, failed: ["home: out of time"] });
    expect(await leadThere()).toBe("closed");
    expect(started).toEqual(["participants", "participants"]);
    // Past the bound nothing is even started.
    expect((await bridge.close()).failed).toHaveLength(2);
    expect(started).toHaveLength(2);
  });

  it("runs one pass at a time", async () => {
    const t = await twoDaemons();
    const a = t.bridge.pump();
    const b = t.bridge.pump();
    expect(a).toBe(b);
    await a;
  });
});

describe("the collaboration admit field (#376)", () => {
  it("is taken by admitFields, and parses the parent's group and workspace", () => {
    expect(takesCollaboration({ admitFields: ["origin", "collaboration"] })).toBe(true);
    expect(takesCollaboration({ admitFields: ["origin"] })).toBe(false);
    expect(takesCollaboration({})).toBe(false);
    expect(PeerCollaborationAdmitSchema.parse({ group: "build", workspaceId: "ws", scopeId: "s" })).toEqual({
      group: "build",
      workspaceId: "ws",
      scopeId: "s",
    });
    expect(() =>
      PeerCollaborationAdmitSchema.parse({ group: "Not A Group", workspaceId: "ws", scopeId: "s" }),
    ).toThrow();
  });

  it("is recorded only by a daemon that takes it, never naming this daemon or another origin", () => {
    const field = { group: "build", workspaceId: "ws-parent", scopeId: "psc_parent" };
    const takes = { takes: true, workspaceId: "ws-remote" };
    expect(collaborationToRecord(undefined, { takes: false, workspaceId: "ws-remote" })).toBeUndefined();
    expect(() => collaborationToRecord(field, { takes: false, workspaceId: "ws-remote" })).toThrow(
      expect.objectContaining({ code: "NOT_SUPPORTED" }),
    );
    expect(collaborationToRecord(field, { ...takes, origin: { workspaceId: "ws-parent" } })).toEqual(field);
    // Only the three fields are kept, whatever else the object carried.
    expect(collaborationToRecord({ ...field, extra: 1 } as typeof field, takes)).toEqual(field);
    expect(() => collaborationToRecord({ ...field, workspaceId: "ws-remote" }, takes)).toThrow(
      expect.objectContaining({ code: "AUTH_FORBIDDEN" }),
    );
    expect(() => collaborationToRecord(field, { ...takes, origin: { workspaceId: "ws-other" } })).toThrow(
      expect.objectContaining({ code: "AUTH_FORBIDDEN" }),
    );
  });

  it("is listed in hello.admitFields only by a daemon that bridges it", () => {
    expect(admitFields()).not.toContain("collaboration");
    expect(
      admitFields(bridgesCollaboration({ peers: undefined, peerBridge: undefined, control: undefined })),
    ).not.toContain("collaboration");
    const ctx = { peers: {}, peerBridge: {}, control: {} } as unknown as Parameters<typeof bridgesCollaboration>[0];
    expect(admitFields(bridgesCollaboration(ctx))).toContain("collaboration");
    expect(admitFields(bridgesCollaboration({ ...ctx, control: undefined }))).not.toContain("collaboration");
  });
});
