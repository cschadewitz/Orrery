/**
 * The delegation bridge over the wire (#376, protocol 2.102): a parent's bridge pumping a real
 * daemon's `peers.bridge.*` methods for the delegated run. Listed only with the flag on, a peer
 * source and control; `runs.control` on the delegated run; the caller acts only as one of the
 * mirrors it registered itself, even beside another principal that holds control too; a peer refusal comes back as a refusal; a restarted parent still threads a
 * reply to the message it answers. Synthetic credentials and ids only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  OrreryError,
  derivedPeerIdempotencyKey,
  peerRunScopeId,
  type Clock,
  type PeerCaller,
  type PeerMessageFilter,
  type PeerMessageRecord,
  type PeerPage,
  type PeerParticipant,
  type PeerRegistration,
} from "@orrery/core";
import { JournalPeerService } from "@orrery/engine";
import { InMemoryMailboxJournal } from "@orrery/store";
import { PEERS_BRIDGE_METHODS, PEERS_BRIDGE_SEND_METHOD, PROTOCOL_VERSION } from "@orrery/protocol";
import { ControlModel, ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import {
  createPeerBridge,
  localPeerBridgeEnd,
  type PeerBridge,
  type PeerBridgeEnd,
  type PeerBridgePass,
} from "../src/delegation/peer-bridge.js";
import { remotePeerBridgeEnd } from "../src/delegation/peer-bridge-remote.js";
import { emptyFixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message: string } };

const GROUP = "build";
const HOME_ROOT = "run-home";
const DELEGATED = "run-delegated";
const limits = { maxBatchMessages: 16, maxBatchBytes: 65_536 };

type Pairs = readonly (readonly [string, string])[];
/** The copies as a remote before 0.12 lists them: without who has each. */
const unnamed = (pairs: Pairs): Pairs => pairs.map(([copyId, copied]) => [copyId, copied.split(":")[0]!]);
/** Without the copies that a release before 0.12 sent, whose entry is the message's id alone. */
const withoutOld = (pairs: Pairs): Pairs => {
  const old = new Set(pairs.filter(([, copied]) => !copied.includes(":")).map(([copyId]) => copyId));
  return pairs.filter(([copyId]) => !old.has(copyId));
};

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => {
  now = START;
  vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
});
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

const START = Date.parse("2026-12-11T09:00:00.000Z");
let now = START;
const clock: Clock = { now: () => now, isoNow: () => new Date(now).toISOString() };
const serviceOptions = () => ({ journal: new InMemoryMailboxJournal(clock), clock: () => now });
const peerService = () => new JournalPeerService(serviceOptions());

/** A scope with many more forwarded copies, by the same mirror, than a test sends: some older, some newer. */
class LongPeerService extends JournalPeerService {
  more = { older: 0, newer: 0 };
  override async messages(scopeId: string, filter: PeerMessageFilter = {}): Promise<PeerPage<PeerMessageRecord>> {
    const { items } = await super.messages(scopeId, { limit: 200 });
    // As a release before 0.12 wrote them: the key says what was copied, not for whom.
    const old = items.find(({ envelope }) => /^bridge:[^:]+$/.test(envelope.idempotencyKey));
    const copies = (count: number, from: string): PeerMessageRecord[] =>
      Array.from({ length: old ? count : 0 }, (_, i) => {
        const id = (kind: string) => `msg_${from}${kind}${String(i).padStart(24, "0")}`;
        return { ...old!, envelope: { ...old!.envelope, messageId: id("A"), idempotencyKey: `bridge:${id("B")}` } };
      });
    const all = [...copies(this.more.older, "0"), ...items, ...copies(this.more.newer, "7")];
    const start = Number(filter.cursor ?? 0);
    const end = start + (filter.limit ?? 50);
    return { items: all.slice(start, end), ...(end < all.length ? { nextCursor: String(end) } : {}) };
  }
}

/**
 * A peer service that holds every bridged registration at a gate, by its owner, until the test lets
 * it through: two bridges' `mirror` calls both get past their ownership check before either
 * registers, and the test decides which registers first.
 */
class GatedPeerService extends JournalPeerService {
  private readonly waiting = new Map<string, () => void>();
  private arrived: () => void = () => {};
  /** Resolves once `count` bridged registrations wait at the gate. */
  arrivals(count: number): Promise<void> {
    return new Promise((resolve) => {
      this.arrived = () => {
        if (this.waiting.size >= count) resolve();
      };
    });
  }
  /** Let the waiting registration of `ownerPrincipalId` through. */
  open(ownerPrincipalId: string): void {
    this.waiting.get(ownerPrincipalId)!();
  }
  override async register(input: PeerRegistration): Promise<PeerParticipant> {
    if (input.bridged) {
      await new Promise<void>((resolve) => {
        this.waiting.set(input.ownerPrincipalId, resolve);
        this.arrived();
      });
    }
    return super.register(input);
  }
}

async function remoteDaemon(options: { control?: boolean; service?: JournalPeerService } = {}) {
  const { orchestrator: orc, stores } = emptyFixture();
  await stores.events.append({
    type: "run.created",
    runId: DELEGATED,
    payload: {
      workflowId: "team",
      workflowVersion: "1",
      workspace: { hostId: "local", cwd: "/w" },
      vars: {},
      // Admitted with the `collaboration` admit field: the bridge serves this run for this group,
      // and mirrors from this parent workspace only.
      collaboration: { group: GROUP, workspaceId: "ws-home", scopeId: peerRunScopeId(HOME_ROOT) },
    },
  });
  await stores.events.append({
    type: "run.created",
    runId: "run-other",
    payload: { workflowId: "team", workflowVersion: "1", workspace: { hostId: "local", cwd: "/w" }, vars: {} },
  });
  const ownership = new OwnershipStore();
  ownership.record(DELEGATED, "parent");
  ownership.record("run-other", "eve");
  const credentials = new CredentialStore();
  const tokens = {
    parent: (await credentials.issue({ principal: "parent", preset: "client" })).token,
    // A second bridge's principal: it holds runs.control on the delegated run too, as the parent
    // does, but it did not register the parent's mirrors.
    other: (
      await credentials.issue({
        principal: "other-bridge",
        permissions: ["runs.read", "runs.control"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
    reader: (
      await credentials.issue({
        principal: "reader",
        permissions: ["runs.read"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
  };
  const service = options.service ?? peerService();
  const audit = new MemoryAuditSink();
  const reads = new ReadModel({ orchestrator: orc });
  const control = options.control !== false;
  const daemon = await startDaemon({
    capabilities: control ? ["runs.read", "runs.control"] : ["runs.read"],
    orreryVersion: "test",
    workspaceId: "ws-remote",
    reads,
    source: orc,
    ...(control ? { control: new ControlModel({ orchestrator: orc, reads }) } : {}),
    peersSource: { service },
    auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(orc), audit },
  });
  closers.push(() => daemon.close());
  const raw = async (token: string, method: string, params: unknown = {}): Promise<Answer> => {
    const response = await fetch(`${daemon.url}/rpc`, {
      method: "POST",
      headers: { "content-type": "application/json", authorization: `Bearer ${token}` },
      body: JSON.stringify({ kind: "request", id: 1, method, params }),
    });
    return (await response.json()) as Answer;
  };
  /** What a parent's delegation connection does: the result, or the remote's error with its code. */
  const callAs = (token: string) => async (method: string, params: unknown) => {
    const answer = await raw(token, method, params);
    if (!answer.ok) throw Object.assign(new Error(answer.error!.message), { code: answer.error!.code });
    return answer.result;
  };
  const call = callAs(tokens.parent);
  const scope = { kind: "run" as const, scopeId: peerRunScopeId(DELEGATED), rootRunId: DELEGATED };
  const worker = await service.register({
    scope,
    binding: { kind: "step", runId: DELEGATED, delegationId: "step_worker", nodeId: "worker" },
    groups: [GROUP],
    label: "worker",
    ownerPrincipalId: "parent",
    attempt: { stepRunId: "step_worker" },
    can: ["discover", "send", "receive"],
    deliveryMode: "tools",
    steer: false,
    inboxTurns: 1,
  });
  const workerCaller: PeerCaller = {
    scopeId: scope.scopeId,
    participantId: worker.participantId,
    generation: worker.generation,
  };
  return { raw, call, callAs, tokens, service, scope, worker: workerCaller, audit };
}

async function homeSide(options: { root?: string; workspaceId?: string } = {}) {
  const root = options.root ?? HOME_ROOT;
  const service = peerService();
  const scope = { kind: "run" as const, scopeId: peerRunScopeId(root), rootRunId: root };
  const lead = await service.register({
    scope,
    binding: { kind: "step", runId: root, delegationId: "step_lead", nodeId: "lead" },
    groups: [GROUP],
    label: "lead",
    ownerPrincipalId: "operator",
    attempt: { stepRunId: "step_lead" },
    can: ["discover", "send", "receive"],
    deliveryMode: "tools",
    steer: false,
    inboxTurns: 1,
  });
  const leadCaller: PeerCaller = { scopeId: scope.scopeId, participantId: lead.participantId, generation: 1 };
  const end = () =>
    localPeerBridgeEnd({
      service,
      scope,
      workspaceId: options.workspaceId ?? "ws-home",
      group: GROUP,
      binding: { kind: "step", runId: root, delegationId: "step_delegate", nodeId: "delegate" },
      attempt: { stepRunId: "step_delegate" },
      ownerPrincipalId: "operator",
    });
  return { service, scope, lead: leadCaller, end };
}

let n = 0;
const send = (service: JournalPeerService, from: PeerCaller, to: string, body: string, extra = {}) =>
  service.send(from, {
    to: [to],
    body,
    idempotencyKey: derivedPeerIdempotencyKey(from.participantId, 1, `t-${++n}`),
    ...extra,
  });
const inbox = async (service: JournalPeerService, as: PeerCaller) => {
  const batch = await service.claim(as, { via: "tools" });
  if (batch.claimId) await service.confirm(as, batch.claimId);
  return batch.messages;
};
const mirrorOf = async (service: JournalPeerService, scopeId: string, remoteId: string) =>
  (await service.participants(scopeId))
    .map((s) => s.participant)
    .find((p) => p.bridged?.remoteParticipantId === remoteId)!;

describe("peers.bridge.* (2.102)", () => {
  it("is listed with the flag, a peer source and control, and not read-only or with the flag off", async () => {
    const remote = await remoteDaemon();
    const hello = await remote.raw(remote.tokens.parent, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).toEqual(expect.arrayContaining([...PEERS_BRIDGE_METHODS]));
    const readOnly = await remoteDaemon({ control: false });
    const listed = await readOnly.raw(readOnly.tokens.parent, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(listed.result!.methods).not.toContain(PEERS_BRIDGE_SEND_METHOD);
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const off = await remoteDaemon();
    const offHello = await off.raw(off.tokens.parent, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(offHello.result!.methods).not.toContain(PEERS_BRIDGE_SEND_METHOD);
  });

  it("carries a question and its threaded answer across two daemons, and again after a parent restart", async () => {
    const remote = await remoteDaemon();
    const home = await homeSide();
    const remoteEnd = () =>
      remotePeerBridgeEnd({ call: remote.call, runId: DELEGATED, group: GROUP, workspaceId: "ws-remote" });
    let bridge = createPeerBridge({ home: home.end(), remote: remoteEnd(), limits });
    await expect(bridge.pump()).resolves.toMatchObject({ mirrored: 2 });

    const workerHere = await mirrorOf(home.service, home.scope.scopeId, remote.worker.participantId);
    expect(workerHere.bridged).toMatchObject({ workspaceId: "ws-remote" });
    const question = await send(home.service, home.lead, workerHere.participantId, "which test fails?");
    await expect(bridge.pump()).resolves.toMatchObject({ forwarded: 1 });
    const [copy] = await inbox(remote.service, remote.worker);
    expect(copy).toMatchObject({ body: "which test fails?" });

    const leadThere = await mirrorOf(remote.service, remote.scope.scopeId, home.lead.participantId);
    await send(remote.service, remote.worker, leadThere.participantId, "the parser one", {
      inReplyTo: copy!.messageId,
    });
    await bridge.pump();
    const [answer] = await inbox(home.service, home.lead);
    expect(answer).toMatchObject({ body: "the parser one", inReplyTo: question.messageId });

    // A restarted parent: a fresh bridge with no memory still threads the next answer, from the
    // copies the remote records (`peers.bridge.counterparts`) and its own.
    bridge = createPeerBridge({ home: home.end(), remote: remoteEnd(), limits });
    await send(remote.service, remote.worker, leadThere.participantId, "fixed", { inReplyTo: copy!.messageId });
    await expect(bridge.pump()).resolves.toMatchObject({ mirrored: 0, forwarded: 1 });
    const [again] = await inbox(home.service, home.lead);
    expect(again).toMatchObject({ body: "fixed", inReplyTo: question.messageId });

    // Each write that changes the mailbox was a control of the delegated run, audited.
    const ops = [...new Set(remote.audit.records.map((r) => r.operation))];
    expect(ops).toEqual(expect.arrayContaining(["peers.bridge.mirror", "peers.bridge.send", "peers.bridge.confirm"]));
    // A claim is the bridge's poll: not audited on every pass, its confirm is.
    expect(ops).not.toContain("peers.bridge.claim");
  });

  /** One more agent of `side`'s own. */
  const join = async (
    side: Pick<Awaited<ReturnType<typeof homeSide>>, "service" | "scope">,
    label: string,
  ): Promise<PeerCaller> => {
    const p = await side.service.register({
      scope: side.scope,
      binding: { kind: "step", runId: side.scope.rootRunId, delegationId: `step_${label}`, nodeId: label },
      groups: [GROUP],
      label,
      ownerPrincipalId: "operator",
      attempt: { stepRunId: `step_${label}` },
      can: ["discover", "send", "receive"],
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
    });
    return { scopeId: side.scope.scopeId, participantId: p.participantId, generation: p.generation };
  };

  /** The bridge of `home` and `remote`, with some of the remote end's operations replaced. */
  const bridgeOf = (
    home: Awaited<ReturnType<typeof homeSide>>,
    remote: Awaited<ReturnType<typeof remoteDaemon>>,
    replaced: (end: PeerBridgeEnd) => Partial<PeerBridgeEnd> = () => ({}),
  ) => {
    const end = remotePeerBridgeEnd({ call: remote.call, runId: DELEGATED, group: GROUP, workspaceId: "ws-remote" });
    return createPeerBridge({ home: home.end(), remote: { ...end, ...replaced(end) }, limits });
  };

  /** Pass after pass, ten seconds apart: longer than a batch that went back waits. */
  const passes = async (bridge: PeerBridge, count: number): Promise<PeerBridgePass[]> => {
    const done: PeerBridgePass[] = [];
    for (let i = 0; i < count; i++) {
      done.push(await bridge.pump());
      now += 10_000;
    }
    return done;
  };

  it("reads forwarded copies from its own mirrors only, so a key a participant chose stops no other's messages", async () => {
    const remote = await remoteDaemon();
    const home = await homeSide();
    const scribe = await join(home, "scribe");
    const bridge = bridgeOf(home, remote);
    await bridge.pump();
    const workerHere = await mirrorOf(home.service, home.scope.scopeId, remote.worker.participantId);
    // `scribe` marks a message of its own as a forwarded copy of nothing, then refers to it.
    const marked = await home.service.send(scribe, {
      to: [home.lead.participantId],
      body: "marked",
      idempotencyKey: "bridge:not-a-message",
    });
    await send(home.service, scribe, workerHere.participantId, "refers to it", { inReplyTo: marked.messageId });
    await send(home.service, home.lead, workerHere.participantId, "from the lead");
    expect((await passes(bridge, 8)).filter((p) => p.interrupted)).toEqual([]);
    expect((await inbox(remote.service, remote.worker)).map((m) => m.body)).toEqual(["refers to it", "from the lead"]);
  });

  it("delivers another participant's message that refers to one a chosen key claims to have copied", async () => {
    const remote = await remoteDaemon();
    const home = await homeSide();
    const scribe = await join(home, "scribe");
    const bridge = bridgeOf(home, remote);
    await bridge.pump();
    const workerHere = await mirrorOf(home.service, home.scope.scopeId, remote.worker.participantId);
    const note = await send(home.service, scribe, home.lead.participantId, "a note between us");
    await home.service.send(scribe, {
      to: [home.lead.participantId],
      body: "marked",
      idempotencyKey: `bridge:${note.messageId}`,
    });
    await send(home.service, home.lead, workerHere.participantId, "about that note", { inReplyTo: note.messageId });
    await expect(bridge.pump()).resolves.toMatchObject({ forwarded: 1, refused: 0 });
    // The remote never had the note, so the copy names no message there.
    const [copy] = await inbox(remote.service, remote.worker);
    expect(copy).toMatchObject({ body: "about that note" });
    expect(copy!.inReplyTo).toBeUndefined();
  });

  it("copies a message to two agents of the other end for each of them, and each answer names it", async () => {
    const remote = await remoteDaemon();
    const home = await homeSide();
    const tester = await join(remote, "tester");
    const bridge = bridgeOf(home, remote);
    await bridge.pump();
    const here = async (of: PeerCaller) =>
      (await mirrorOf(home.service, home.scope.scopeId, of.participantId)).participantId;
    const both = [await here(remote.worker), await here(tester)];
    const asked = await home.service.send(home.lead, { to: both, body: "both of you", idempotencyKey: "both" });
    await expect(bridge.pump()).resolves.toMatchObject({ forwarded: 2, refused: 0 });
    const copies = [];
    for (const agent of [remote.worker, tester]) {
      const got = await inbox(remote.service, agent);
      expect(got.map((m) => m.body)).toEqual(["both of you"]);
      copies.push(got[0]!.messageId);
      await send(remote.service, agent, got[0]!.sender.participantId, "done", { inReplyTo: got[0]!.messageId });
    }
    expect(new Set(copies).size).toBe(2);
    await expect(bridge.pump()).resolves.toMatchObject({ forwarded: 2, refused: 0 });
    // No refusal among them: the sender hears both answers, each to the message it sent.
    expect((await inbox(home.service, home.lead)).map((m) => [m.body, m.inReplyTo])).toEqual([
      ["done", asked.messageId],
      ["done", asked.messageId],
    ]);
    // A recovered session reads the copies from the journals; each agent is pointed at its own.
    for (const to of both) await send(home.service, home.lead, to, "more", { inReplyTo: asked.messageId });
    await expect(bridgeOf(home, remote).pump()).resolves.toMatchObject({ forwarded: 2, refused: 0 });
    for (const [i, agent] of [remote.worker, tester].entries())
      expect((await inbox(remote.service, agent)).map((m) => m.inReplyTo)).toEqual([copies[i]]);
  });

  it.each([
    ["<message>:<recipient>", (pairs: Pairs) => pairs, { forwarded: 0, replayed: 2 }],
    // That release could not copy it for the second agent: this one does.
    // A list that leaves them out proves nothing: each is a replay all the same.
    ["<message>:<recipient>, and the remote lists none of them", () => [], { forwarded: 0, replayed: 2 }],
    ["<message>, as a release before 0.12 wrote it", (pairs: Pairs) => pairs, { forwarded: 1, replayed: 1 }],
    ["<message>, and at a remote before 0.12", unnamed, { forwarded: 1, replayed: 1 }],
  ])("forwards a message once to each when the confirmations were lost, under the key %s", async (key, lists, then) => {
    const remote = await remoteDaemon();
    const home = await homeSide();
    const tester = await join(remote, "tester");
    await bridgeOf(home, remote).pump();
    const to = [];
    for (const agent of [remote.worker, tester])
      to.push((await mirrorOf(home.service, home.scope.scopeId, agent.participantId)).participantId);
    await home.service.send(home.lead, { to, body: "once", idempotencyKey: "once" });
    // The remote takes each copy, and the connection drops before the parent hears of it.
    const cut = bridgeOf(home, remote, (end) => ({
      send: async (as, input) => {
        const [, message] = input.idempotencyKey.split(":");
        const old = { ...input, idempotencyKey: `bridge:${message}` };
        await end.send(as, key.startsWith("<message>:") ? input : old).catch(() => undefined);
        throw new Error("the connection dropped");
      },
    }));
    for (const _ of to) {
      await expect(cut.pump()).resolves.toMatchObject({ forwarded: 0, interrupted: "the connection dropped" });
    }
    now += 10_000;
    const after = bridgeOf(home, remote, (end) => ({ counterparts: async () => lists(await end.counterparts!()) }));
    await expect(after.pump()).resolves.toMatchObject({ ...then, refused: 0 });
    for (const agent of [remote.worker, tester])
      expect((await inbox(remote.service, agent)).map((m) => m.body)).toEqual(["once"]);
    expect(await inbox(home.service, home.lead)).toEqual([]);
  });

  it.each([
    ["the remote says who has it", (pairs: Pairs) => pairs, { replayed: 1, refused: 0 }, []],
    // Which of them has it is not known then, so nobody gets it again, and the sender hears of it.
    [
      "a remote before 0.12 does not say who has it",
      unnamed,
      { replayed: 0, refused: 1 },
      [expect.stringContaining("PEER_IDEMPOTENCY_CONFLICT")],
    ],
    [
      "the remote does not list it",
      withoutOld,
      { replayed: 0, refused: 1 },
      [expect.stringContaining("PEER_IDEMPOTENCY_CONFLICT")],
    ],
  ])("sends no second copy when the first had another reference: %s", async (_, lists, then, heard) => {
    const remote = await remoteDaemon();
    const home = await homeSide();
    const bridge = bridgeOf(home, remote);
    await bridge.pump();
    const worker = (await mirrorOf(home.service, home.scope.scopeId, remote.worker.participantId)).participantId;
    const first = await send(home.service, home.lead, worker, "first");
    await bridge.pump();
    await send(home.service, home.lead, worker, "second", { inReplyTo: first.messageId });
    // A release before 0.12 had no copy to name for that reference, and was replaced before it was answered.
    const before = bridgeOf(home, remote, (end) => ({
      send: async (as, { inReplyTo: _, ...input }) => {
        await end.send(as, { ...input, idempotencyKey: input.idempotencyKey.replace(/:[^:]*$/, "") });
        throw new Error("the connection dropped");
      },
    }));
    await expect(before.pump()).resolves.toMatchObject({ forwarded: 0, interrupted: "the connection dropped" });
    now += 10_000;
    const after = bridgeOf(home, remote, (end) => ({ counterparts: async () => lists(await end.counterparts!()) }));
    await expect(after.pump()).resolves.toMatchObject({ ...then, forwarded: 0 });
    expect((await inbox(remote.service, remote.worker)).map((m) => m.body)).toEqual(["first", "second"]);
    await after.pump();
    expect((await inbox(home.service, home.lead)).map((m) => m.body)).toEqual(heard);
    expect(await inbox(remote.service, remote.worker)).toEqual([]);
  });

  it("delivers a message that came back and had never arrived, when the remote lists nothing", async () => {
    const remote = await remoteDaemon();
    const home = await homeSide();
    await bridgeOf(home, remote).pump();
    const worker = (await mirrorOf(home.service, home.scope.scopeId, remote.worker.participantId)).participantId;
    await send(home.service, home.lead, worker, "late");
    const cut = bridgeOf(home, remote, () => ({ send: () => Promise.reject(new Error("the connection dropped")) }));
    await expect(cut.pump()).resolves.toMatchObject({ forwarded: 0, interrupted: "the connection dropped" });
    now += 10_000;
    const after = bridgeOf(home, remote, () => ({ counterparts: async () => [] }));
    await expect(after.pump()).resolves.toMatchObject({ forwarded: 1, replayed: 0, refused: 0 });
    expect((await inbox(remote.service, remote.worker)).map((m) => m.body)).toEqual(["late"]);
  });

  // The remote holds "first" under the key of today, then "second" and "third" under the key of a release
  // before 0.12: five entries, two for each further copy, and 10,000 is the most of either.
  it.each([
    { older: 0, newer: 4_997, entries: 9_999, second: "named", third: "named" },
    { older: 0, newer: 4_998, entries: 10_000, second: "listed", third: "named" },
    { older: 0, newer: 9_997, entries: 10_000, second: "listed", third: "listed" },
    { older: 9_997, newer: 0, entries: 10_000, second: "listed", third: "listed" },
    { older: 9_998, newer: 0, entries: 10_000, second: "listed", third: "unlisted" },
    { older: 10_000, newer: 0, entries: 10_000, second: "unlisted", third: "unlisted" },
  ])(
    "sends nothing twice in a scope with $older older and $newer newer copies: $second, $third",
    async ({ older, newer, entries, ...listed }) => {
      const service = new LongPeerService(serviceOptions());
      const remote = await remoteDaemon({ service });
      const home = await homeSide();
      const bridge = bridgeOf(home, remote);
      await bridge.pump();
      const worker = (await mirrorOf(home.service, home.scope.scopeId, remote.worker.participantId)).participantId;
      const first = await send(home.service, home.lead, worker, "first");
      await bridge.pump();
      now += 1_000;
      const second = await send(home.service, home.lead, worker, "second", { inReplyTo: first.messageId });
      const third = await send(home.service, home.lead, worker, "third");
      const far = remotePeerBridgeEnd({ call: remote.call, runId: DELEGATED, group: GROUP, workspaceId: "ws-remote" });
      // Such a release had no copy to name for that reference, and was replaced before it confirmed them.
      const before = createPeerBridge({
        home: { ...home.end(), confirm: () => Promise.reject(new Error("the connection dropped")) },
        remote: {
          ...far,
          send: (as, { inReplyTo: _, ...input }) => {
            now += 1_000;
            return far.send(as, { ...input, idempotencyKey: input.idempotencyKey.replace(/:[^:]*$/, "") });
          },
        },
        limits,
      });
      await expect(before.pump()).resolves.toMatchObject({ forwarded: 2, interrupted: "the connection dropped" });
      now += 10_000;
      service.more = { older, newer };

      const pairs = await far.counterparts!();
      expect(pairs).toHaveLength(entries);
      // What a release before 0.12 reads: every copy among the first 10,000 messages, whoever has it.
      const messages = Math.min(10_000, older + 3 + newer);
      expect(new Set(pairs.map(([copyId]) => copyId)).size).toBe(messages);
      const how = ({ messageId }: { messageId: string }) => {
        const copied = pairs.map(([, c]) => c).filter((c) => c.startsWith(messageId));
        if (copied.length === 0) return "unlisted";
        expect(copied.at(-1)).toBe(messageId);
        return copied[0] === `${messageId}:${remote.worker.participantId}` ? "named" : "listed";
      };
      expect({ second: how(second), third: how(third) }).toEqual(listed);

      // "third" is the same as its copy. "second" is not, now that its reference can be translated: where
      // nothing says that the worker has it, its sender hears that it was not delivered.
      const told = listed.second === "named" ? 0 : 1;
      await expect(bridge.pump()).resolves.toMatchObject({ forwarded: 0, replayed: 2 - told, refused: told });
      expect((await inbox(service, remote.worker)).map((m) => m.body)).toEqual(["first", "second", "third"]);
      await bridge.pump();
      expect((await inbox(home.service, home.lead)).map((m) => m.body)).toEqual(
        Array(told).fill(expect.stringContaining("PEER_IDEMPOTENCY_CONFLICT")),
      );
      expect(await inbox(service, remote.worker)).toEqual([]);
    },
  );

  it("lets the caller act only as a registered mirror, as an unknown participant otherwise", async () => {
    const remote = await remoteDaemon();
    const target = { runId: DELEGATED, group: GROUP };
    const asWorker = { scopeId: remote.worker.scopeId, participantId: remote.worker.participantId, generation: 1 };
    const claim = await remote.raw(remote.tokens.parent, "peers.bridge.claim", {
      ...target,
      as: asWorker,
      maxMessages: 4,
      maxBytes: 4096,
    });
    expect(claim.error?.code).toBe("PEER_NOT_FOUND");
    const sent = await remote.raw(remote.tokens.parent, "peers.bridge.send", {
      ...target,
      as: asWorker,
      input: { to: [remote.worker.participantId], body: "x", idempotencyKey: "bridge:pmsg_x" },
    });
    expect(sent.error?.code).toBe("PEER_NOT_FOUND");
    // The client end turns that into a refusal the pump can tell from a lost connection.
    const end = remotePeerBridgeEnd({ call: remote.call, runId: DELEGATED, group: GROUP, workspaceId: "ws-remote" });
    const refused = await end.claim(asWorker, { maxMessages: 4, maxBytes: 4096 }).catch((e: unknown) => e);
    expect(refused).toBeInstanceOf(OrreryError);
    expect((refused as OrreryError).code).toBe("PEER_NOT_FOUND");
  });

  it("binds each mirror to the bridge that registered it, when two principals both hold control", async () => {
    const remote = await remoteDaemon();
    const target = { runId: DELEGATED, group: GROUP };
    // Bridge X is the parent's (the run's owner); bridge Y is another principal's with
    // runs.control on the same run, bridging a home of its own into the same group.
    const homeX = await homeSide();
    // The same parent workspace the run's admission recorded: only the principal differs.
    const homeY = await homeSide({ root: "run-home-y" });
    const endX = remotePeerBridgeEnd({ call: remote.call, runId: DELEGATED, group: GROUP, workspaceId: "ws-remote" });
    const endY = remotePeerBridgeEnd({
      call: remote.callAs(remote.tokens.other),
      runId: DELEGATED,
      group: GROUP,
      workspaceId: "ws-remote",
    });
    const bridgeX = createPeerBridge({ home: homeX.end(), remote: endX, limits });
    const bridgeY = createPeerBridge({ home: homeY.end(), remote: endY, limits });
    await expect(bridgeX.pump()).resolves.toMatchObject({ mirrored: 2 });
    await expect(bridgeY.pump()).resolves.toMatchObject({ mirrored: 2 });

    const leadXThere = await mirrorOf(remote.service, remote.scope.scopeId, homeX.lead.participantId);
    const leadYThere = await mirrorOf(remote.service, remote.scope.scopeId, homeY.lead.participantId);
    expect(leadXThere.ownerPrincipalId).toBe("parent");
    expect(leadYThere.ownerPrincipalId).toBe("other-bridge");

    // Each bridge's own operations still work: a question from each home reaches the worker.
    const workerAtX = await mirrorOf(homeX.service, homeX.scope.scopeId, remote.worker.participantId);
    const workerAtY = await mirrorOf(homeY.service, homeY.scope.scopeId, remote.worker.participantId);
    await send(homeX.service, homeX.lead, workerAtX.participantId, "from x");
    await send(homeY.service, homeY.lead, workerAtY.participantId, "from y");
    await expect(bridgeX.pump()).resolves.toMatchObject({ forwarded: 1 });
    await expect(bridgeY.pump()).resolves.toMatchObject({ forwarded: 1 });
    expect((await inbox(remote.service, remote.worker)).map((m) => m.body).sort()).toEqual(["from x", "from y"]);

    // An answer waits in X's mirror. Y holds runs.control on the run but is not X's bridge: as X's
    // mirror, every operation is refused exactly as for a participant that does not exist.
    await send(remote.service, remote.worker, leadXThere.participantId, "for x only");
    const asX = { scopeId: remote.scope.scopeId, participantId: leadXThere.participantId, generation: 1 };
    const asNobody = { ...asX, participantId: "ppt_0000000000000000000000000Z" };
    const attempts = (as: typeof asX): [string, object][] => [
      ["peers.bridge.claim", { as, maxMessages: 4, maxBytes: 4096 }],
      ["peers.bridge.confirm", { as, claimId: "pcl_0000000000000000000000000Z" }],
      ["peers.bridge.release", { as, claimId: "pcl_0000000000000000000000000Z", mayHaveReached: false }],
      [
        "peers.bridge.send",
        { as, input: { to: [remote.worker.participantId], body: "spoof", idempotencyKey: "bridge:pmsg_spoof" } },
      ],
      ["peers.bridge.closeMirror", { mirror: as }],
    ];
    const unknownAttempts = attempts(asNobody);
    for (const [i, [method, params]] of attempts(asX).entries()) {
      const refused = await remote.raw(remote.tokens.other, method, { ...target, ...params });
      const unknown = await remote.raw(remote.tokens.other, method, { ...target, ...unknownAttempts[i]![1] });
      expect(refused.error, method).toEqual(unknown.error);
      expect(refused.error?.code, method).toBe("PEER_NOT_FOUND");
    }
    // Nor can Y take over X's mirror by registering the same origin under its own principal.
    const squat = await remote.raw(remote.tokens.other, "peers.bridge.mirror", {
      ...target,
      of: { participantId: homeX.lead.participantId, label: "lead", can: ["discover", "send", "receive"] },
      fromWorkspaceId: "ws-home",
    });
    expect(squat.error?.code).toBe("PEER_NOT_FOUND");
    expect(JSON.stringify(squat.error)).not.toContain(leadXThere.participantId);
    // Y's reads show no mirror or forwarded copy of X's.
    const seen = await remote.raw(remote.tokens.other, "peers.bridge.participants", target);
    const ids = (seen.result!.participants as { participantId: string }[]).map((p) => p.participantId);
    expect(ids).toContain(leadYThere.participantId);
    expect(ids).not.toContain(leadXThere.participantId);
    const xPairs = (await endX.counterparts!()).map(([copy]) => copy);
    const yPairs = (await endY.counterparts!()).map(([copy]) => copy);
    expect(xPairs).toHaveLength(1);
    expect(yPairs).toHaveLength(1);
    expect(yPairs).not.toContain(xPairs[0]);

    // X's mirror is untouched: still open, still X's, and X's bridge delivers the answer to X only.
    expect(await mirrorOf(remote.service, remote.scope.scopeId, homeX.lead.participantId)).toMatchObject({
      state: "registered",
      ownerPrincipalId: "parent",
    });
    await expect(bridgeY.pump()).resolves.toMatchObject({ forwarded: 0 });
    await expect(bridgeX.pump()).resolves.toMatchObject({ forwarded: 1 });
    expect((await inbox(homeX.service, homeX.lead)).map((m) => m.body)).toEqual(["for x only"]);
    expect(await inbox(homeY.service, homeY.lead)).toEqual([]);
  });

  it("refuses the loser of two controllers racing to mirror one origin exactly as an unknown id", async () => {
    const service = new GatedPeerService({ journal: new InMemoryMailboxJournal(clock), clock: () => now });
    const remote = await remoteDaemon({ service });
    const target = { runId: DELEGATED, group: GROUP };
    const origin = {
      ...target,
      of: { participantId: "ppt_0000000000000000000000000A", label: "lead", can: ["discover", "send", "receive"] },
      fromWorkspaceId: "ws-home",
    };
    // Both principals hold runs.control on the run. Each mirror call passes its check that no other
    // bridge holds the origin, then waits at the gate before registering.
    const bothWaiting = service.arrivals(2);
    const fromParent = remote.raw(remote.tokens.parent, "peers.bridge.mirror", origin);
    const fromOther = remote.raw(remote.tokens.other, "peers.bridge.mirror", origin);
    await bothWaiting;
    // The parent registers first; the other's registration then collides with the parent's mirror.
    service.open("parent");
    const won = await fromParent;
    service.open("other-bridge");
    const lost = await fromOther;

    expect(won.ok, JSON.stringify(won.error)).toBe(true);
    const mirrorId = (won.result!.caller as PeerCaller).participantId;
    expect(lost.ok).toBe(false);
    // Byte for byte the refusal for a participant that does not exist, and it names no participant.
    const unknown = await remote.raw(remote.tokens.other, "peers.bridge.claim", {
      ...target,
      as: { scopeId: remote.scope.scopeId, participantId: "ppt_0000000000000000000000000Z", generation: 1 },
      maxMessages: 4,
      maxBytes: 4096,
    });
    expect(unknown.error?.code).toBe("PEER_NOT_FOUND");
    expect(JSON.stringify(lost.error)).toBe(JSON.stringify(unknown.error));
    expect(JSON.stringify(lost)).not.toContain(mirrorId);
    // One mirror of the origin, the winner's, registered once.
    const mirrors = (await service.participants(remote.scope.scopeId))
      .map((s) => s.participant)
      .filter((p) => p.bridged?.remoteParticipantId === origin.of.participantId);
    expect(mirrors).toHaveLength(1);
    expect(mirrors[0]).toMatchObject({ participantId: mirrorId, ownerPrincipalId: "parent", state: "registered" });
  });

  it("needs runs.control on the delegated run, and hides one the caller cannot see", async () => {
    const remote = await remoteDaemon();
    const hidden = await remote.raw(remote.tokens.parent, "peers.bridge.participants", {
      runId: "run-other",
      group: GROUP,
    });
    expect(hidden.error?.code).toBe("RUN_NOT_FOUND");
    const reader = await remote.raw(remote.tokens.reader, "peers.bridge.participants", {
      runId: DELEGATED,
      group: GROUP,
    });
    expect(reader.ok).toBe(false);
    const listed = await remote.raw(remote.tokens.parent, "peers.bridge.participants", {
      runId: DELEGATED,
      group: GROUP,
    });
    expect(listed.ok, JSON.stringify(listed.error)).toBe(true);
    expect((listed.result!.participants as { label: string }[]).map((p) => p.label)).toEqual(["worker"]);
  });

  it("serves only a run admitted into the group, and mirrors only from the workspace that admission named", async () => {
    const remote = await remoteDaemon();
    const unknownMirror = await remote.raw(remote.tokens.parent, "peers.bridge.claim", {
      runId: DELEGATED,
      group: GROUP,
      as: { scopeId: remote.scope.scopeId, participantId: "ppt_0000000000000000000000000Z", generation: 1 },
      maxMessages: 4,
      maxBytes: 4096,
    });
    expect(unknownMirror.error?.code).toBe("PEER_NOT_FOUND");
    // A run the caller controls that was admitted without the field: refused as an unknown mirror is.
    const notBridged = await remote.raw(remote.tokens.other, "peers.bridge.participants", {
      runId: "run-other",
      group: GROUP,
    });
    expect(JSON.stringify(notBridged.error)).toBe(JSON.stringify(unknownMirror.error));
    // The admitted run, but another group than its admission named.
    const otherGroup = await remote.raw(remote.tokens.parent, "peers.bridge.participants", {
      runId: DELEGATED,
      group: "review",
    });
    expect(JSON.stringify(otherGroup.error)).toBe(JSON.stringify(unknownMirror.error));
    // A mirror whose origin is another workspace than the parent's the admission recorded.
    const elsewhere = await remote.raw(remote.tokens.parent, "peers.bridge.mirror", {
      runId: DELEGATED,
      group: GROUP,
      of: { participantId: "ppt_0000000000000000000000000Y", label: "intruder", can: ["send", "receive"] },
      fromWorkspaceId: "ws-elsewhere",
    });
    expect(JSON.stringify(elsewhere.error)).toBe(JSON.stringify(unknownMirror.error));
    expect(
      (await remote.service.participants(remote.scope.scopeId)).some((s) => s.participant.label === "intruder"),
    ).toBe(false);
  });
});
