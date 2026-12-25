/**
 * Peer collaboration's operator reads over the daemon (#377, protocol 2.100): the three methods and
 * `peers.changed` through the real transport and guard, against the in-memory `FakePeerService`;
 * and the operator's `peers.messages.cancel` (2.101), audited, with its typed refusals.
 * Hidden equals missing for ids, counts, lists and notifications; inert with the flag off.
 * Synthetic credentials and ids only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import {
  type PeerChange,
  type PeerService,
  derivedPeerIdempotencyKey,
  peerRunScopeId,
  type OrreryEventInput,
  type PeerCaller,
  type PeerRegistration,
} from "@orrery/core";
import {
  PEERS_CHANGED,
  PEERS_MESSAGES_CANCEL_METHOD,
  PEER_READ_METHODS,
  PeersMessagesCancelResultSchema,
  isPeerWireError,
  PROTOCOL_VERSION,
  PeersMessagesGetResultSchema,
  PeersMessagesListResultSchema,
  PeersParticipantsListResultSchema,
} from "@orrery/protocol";
import { FakePeerService } from "@orrery/testing";
import { ControlModel, ReadModel, peersModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; message: string } };

const workspace = { hostId: "local", cwd: "/work/peers", repo: "peers", branch: "main" };
const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

async function setup(options: { peers?: boolean; control?: boolean } = {}) {
  const { orchestrator: orc, stores } = emptyFixture();
  const append = (e: OrreryEventInput) => stores.events.append(e);
  const created = (runId: string, parentRunId?: string) =>
    append({
      type: "run.created",
      runId,
      payload: {
        workflowId: "team",
        workflowVersion: "1",
        workspace,
        vars: {},
        ...(parentRunId ? { parentRunId } : {}),
      },
    });
  await created("run-root");
  await created("run-child", "run-root");
  await created("run-other");
  /** An artifact the store places in `runId`, for references that leave their run out. */
  const place = (id: string, runId: string) =>
    stores.artifacts.put(
      {
        id,
        kind: "notes",
        name: "notes",
        path: `/work/peers/.orrery/artifacts/${id}.md`,
        mediaType: "text/markdown",
        contentHash: `sha256:${id}`,
        size: 4,
        version: 1,
        producedBy: { runId, stepRunId: `step-${id}`, agentId: "claude" },
        parents: [],
        data: {},
        createdAt: "2026-12-10T09:00:00.000Z",
      },
      "note",
    );

  const ownership = new OwnershipStore();
  ownership.record("run-root", "bot");
  ownership.record("run-other", "eve");
  const credentials = new CredentialStore();
  const tokens = {
    owner: (await credentials.issue({ principal: "laptop", preset: "owner" })).token,
    bot: (await credentials.issue({ principal: "bot", preset: "client" })).token,
    eve: (await credentials.issue({ principal: "eve", preset: "client" })).token,
    // runs.read only, every run, no artifacts.read: references are withheld.
    reader: (
      await credentials.issue({
        principal: "reader",
        permissions: ["runs.read"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
  };

  let now = Date.parse("2026-12-10T09:00:00.000Z");
  const service = new FakePeerService({ clock: () => now });
  const join = async (rootRunId: string, runId: string, name: string, extra: Partial<PeerRegistration> = {}) => {
    const scope = { kind: "run" as const, scopeId: peerRunScopeId(rootRunId), rootRunId };
    const participant = await service.register({
      scope,
      binding: { kind: "step", runId, delegationId: `step-${name}`, nodeId: name },
      groups: ["build-team"],
      label: name,
      ownerPrincipalId: "bot",
      attempt: { stepRunId: `step-${name}` },
      can: ["discover", "send", "receive"],
      deliveryMode: "tools",
      steer: false,
      inboxTurns: 1,
      ...extra,
    });
    return {
      scopeId: scope.scopeId,
      participantId: participant.participantId,
      generation: participant.generation,
    } satisfies PeerCaller;
  };
  let callId = 0;
  const send = (from: PeerCaller, to: PeerCaller[], body: string, extra: object = {}) =>
    service.send(from, {
      to: to.map((peer) => peer.participantId),
      body,
      idempotencyKey: derivedPeerIdempotencyKey(from.participantId, from.generation, `c${++callId}`),
      ...extra,
    });

  const audit = new MemoryAuditSink();
  const reads = new ReadModel({ orchestrator: orc });
  const daemon = await startDaemon({
    capabilities: options.control ? ["runs.read", "runs.control"] : ["runs.read"],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.control ? { control: new ControlModel({ orchestrator: orc, reads }) } : {}),
    ...(options.peers === false ? {} : { peersSource: { service } }),
    auth: { mode: "token", credentials, ownership, resolver: orchestratorResolver(orc), audit },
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
  /** A socket subscription for `token`; its `peers.changed` frames as they arrive. */
  const listen = async (token: string, params: Record<string, unknown> = {}) => {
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
      socket.send(JSON.stringify({ kind: "request", id: 1, method: "subscribe", params }));
    });
    return frames;
  };
  return { call, tokens, service, join, send, listen, place, audit, advance: (ms: number) => (now += ms) };
}

/** Until `ready` holds: a positive wait, never a fixed sleep. */
const until = (ready: () => boolean) => vi.waitFor(() => expect(ready()).toBe(true), { timeout: 5000 });

describe("peer reads (#377)", () => {
  it("are listed in hello and answer participants, summaries and one message with its body", async () => {
    const { call, tokens, join, send } = await setup();
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).toEqual(expect.arrayContaining([...PEER_READ_METHODS]));
    expect(hello.result!.protocol).toEqual({ major: 2, minor: 178 });

    const api = await join("run-root", "run-root", "api");
    const web = await join("run-root", "run-child", "web", { deliveryMode: "checkpoint", role: "frontend" });
    const sent = await send(api, [web], "what port?", { kind: "question", artifactRefs: [{ artifactId: "art-1" }] });

    // A child run names the same scope as its root.
    const listed = await call(tokens.owner, "peers.participants.list", { runId: "run-child" });
    expect(listed.ok, JSON.stringify(listed.error)).toBe(true);
    const participants = PeersParticipantsListResultSchema.parse(listed.result).participants;
    expect(participants.map((p) => [p.label, p.runId, p.deliveryMode, p.queueDepth])).toEqual([
      ["api", "run-root", "tools", 0],
      ["web", "run-child", "checkpoint", 1],
    ]);
    expect(participants[1]).toMatchObject({ role: "frontend", stepRunId: "step-web", generation: 1, presence: "idle" });

    const messages = PeersMessagesListResultSchema.parse(
      (await call(tokens.owner, "peers.messages.list", { runId: "run-root" })).result,
    ).messages;
    expect(messages).toHaveLength(1);
    expect(messages[0]).toMatchObject({
      messageId: sent.messageId,
      kind: "question",
      bodyBytes: 10,
      artifactRefCount: 1,
      deliveries: [{ recipient: web.participantId, state: "pending" }],
    });
    expect(messages[0]).not.toHaveProperty("body");

    const got = await call(tokens.owner, "peers.messages.get", { runId: "run-root", messageId: sent.messageId });
    const message = PeersMessagesGetResultSchema.parse(got.result).message;
    expect(message.body).toBe("what port?");
    expect(message.artifactRefs).toEqual([{ artifactId: "art-1" }]);
  });

  it("filter by participant and state, and page with a cursor", async () => {
    const { call, tokens, join, send } = await setup();
    const a = await join("run-root", "run-root", "a");
    const b = await join("run-root", "run-root", "b");
    const c = await join("run-root", "run-root", "c");
    for (let i = 0; i < 5; i++) await send(a, [b], `m${i}`);
    await send(b, [c], "to c");
    const first = await call(tokens.owner, "peers.messages.list", { runId: "run-root", limit: 2 });
    expect((first.result!.messages as unknown[]).length).toBe(2);
    const second = await call(tokens.owner, "peers.messages.list", {
      runId: "run-root",
      limit: 10,
      cursor: first.result!.nextCursor,
    });
    expect((second.result!.messages as unknown[]).length).toBe(4);
    expect(second.result!.nextCursor).toBeUndefined();
    const forC = await call(tokens.owner, "peers.messages.list", { runId: "run-root", participantId: c.participantId });
    expect((forC.result!.messages as unknown[]).length).toBe(1);
    const acked = await call(tokens.owner, "peers.messages.list", { runId: "run-root", state: "acknowledged" });
    expect(acked.result!.messages).toEqual([]);
  });

  it("answer a hidden run, a guessed id and a cross-scope id exactly as missing ones", async () => {
    const { call, tokens, join, send } = await setup();
    const a = await join("run-root", "run-root", "a");
    const b = await join("run-root", "run-root", "b");
    const x = await join("run-other", "run-other", "x");
    const y = await join("run-other", "run-other", "y");
    const mine = await send(a, [b], "visible to bot");
    const theirs = await send(x, [y], "eve's");

    // bot owns run-root and sees it; eve's run answers as a run that does not exist.
    expect((await call(tokens.bot, "peers.participants.list", { runId: "run-root" })).ok).toBe(true);
    const hidden = await call(tokens.bot, "peers.participants.list", { runId: "run-other" });
    const absent = await call(tokens.owner, "peers.participants.list", { runId: "run-nope" });
    expect(hidden.error).toEqual({
      ...absent.error,
      message: "run run-other not found",
      details: { runId: "run-other" },
    });
    expect(hidden.error!.code).toBe("RUN_NOT_FOUND");
    for (const method of PEER_READ_METHODS) {
      const params =
        method === "peers.messages.get" ? { runId: "run-root", messageId: mine.messageId } : { runId: "run-root" };
      const answer = await call(tokens.eve, method, params);
      expect(answer.error?.code, method).toBe("RUN_NOT_FOUND");
    }

    // A message of another scope, named through a run the caller can see, is a message never issued.
    const cross = await call(tokens.owner, "peers.messages.get", { runId: "run-root", messageId: theirs.messageId });
    const guessed = await call(tokens.owner, "peers.messages.get", {
      runId: "run-root",
      messageId: "msg_" + "Z".repeat(26),
    });
    expect(cross.error).toEqual(guessed.error);
    expect(cross.error!.code).toBe("PEER_NOT_FOUND");
    // A participant filter naming someone in another scope: an empty page, as for no messages.
    const filtered = await call(tokens.bot, "peers.messages.list", {
      runId: "run-root",
      participantId: x.participantId,
    });
    expect(filtered.result).toEqual({ messages: [] });
  });

  it("withhold artifact references from a caller without artifacts.read", async () => {
    const { call, tokens, join, send } = await setup();
    const a = await join("run-root", "run-root", "a");
    const b = await join("run-root", "run-root", "b");
    const sent = await send(a, [b], "see this", { artifactRefs: [{ artifactId: "art-1", runId: "run-root" }] });
    const got = await call(tokens.reader, "peers.messages.get", { runId: "run-root", messageId: sent.messageId });
    // The count is the list's: withheld, and said to be.
    expect(got.result!.message).toMatchObject({ body: "see this", artifactRefs: [], artifactRefCount: 1 });
    const listed = await call(tokens.reader, "peers.messages.list", { runId: "run-root" });
    expect(listed.result!.messages).toEqual([expect.objectContaining({ artifactRefCount: 1 })]);
  });

  it("judge each reference by the run that holds the artifact, not the run it claims", async () => {
    const { call, tokens, join, send, place } = await setup();
    await place("art-mine", "run-child");
    await place("art-eve", "run-other");
    const a = await join("run-root", "run-root", "a");
    const b = await join("run-root", "run-child", "b");
    const refs = [
      { artifactId: "art-mine" },
      // No run named, but the artifact is in a run bot cannot read.
      { artifactId: "art-eve" },
      // A run bot can read is claimed; the artifact is not in it.
      { artifactId: "art-eve", runId: "run-root" },
      // The store places no such artifact.
      { artifactId: "art-ghost" },
    ];
    const sent = await send(a, [b], "see these", { artifactRefs: refs });
    const bot = await call(tokens.bot, "peers.messages.get", { runId: "run-root", messageId: sent.messageId });
    expect(bot.result!.message).toMatchObject({ artifactRefs: [{ artifactId: "art-mine" }], artifactRefCount: 4 });
    // The owner's credential is not restricted: every reference, as sent.
    const owner = await call(tokens.owner, "peers.messages.get", { runId: "run-root", messageId: sent.messageId });
    expect(owner.result!.message).toMatchObject({ artifactRefs: refs, artifactRefCount: 4 });
  });

  it("count a withheld reference but never name it, for a caller who may read only part of the tree", async () => {
    // bot reads run-root's tree; the message also points into eve's run-other, which bot cannot.
    const { call, tokens, join, send, place } = await setup();
    await place("art-mine", "run-child");
    await place("art-eve", "run-other");
    const a = await join("run-root", "run-root", "a");
    const b = await join("run-root", "run-child", "b");
    const sent = await send(a, [b], "two references", {
      artifactRefs: [{ artifactId: "art-mine" }, { artifactId: "art-eve", runId: "run-other" }],
    });
    const got = await call(tokens.bot, "peers.messages.get", { runId: "run-root", messageId: sent.messageId });
    const listed = await call(tokens.bot, "peers.messages.list", { runId: "run-root" });
    // The count is the message's own, in the list and in the detail alike: a reader learns that
    // one reference was withheld, never which artifact or run it named.
    expect(got.result!.message).toMatchObject({ artifactRefs: [{ artifactId: "art-mine" }], artifactRefCount: 2 });
    const row = (listed.result!.messages as { messageId: string; artifactRefCount: number }[]).find(
      (m) => m.messageId === sent.messageId,
    );
    expect(row?.artifactRefCount).toBe(2);
    for (const answer of [got, listed]) {
      expect(JSON.stringify(answer)).not.toContain("art-eve");
      expect(JSON.stringify(answer)).not.toContain("run-other");
    }
  });

  it("push peers.changed to a run stream on a child run, naming that run", async () => {
    const { tokens, join, send, listen } = await setup();
    const childStream = await listen(tokens.bot, { runId: "run-child" });
    const rootStream = await listen(tokens.bot, { runId: "run-root" });
    const a = await join("run-root", "run-root", "a");
    const b = await join("run-root", "run-child", "b");
    await send(a, [b], "hello");
    // Three changes: two registrations and one admission.
    await until(() => childStream.length === 3 && rootStream.length === 3);
    expect(childStream.map((f) => f.mailboxSeq)).toEqual(rootStream.map((f) => f.mailboxSeq));
    expect(childStream.every((f) => f.runId === "run-child")).toBe(true);
    expect(rootStream.every((f) => f.runId === "run-root")).toBe(true);
  });

  it("push peers.changed only to subscribers that can read the run, and to a run stream of that root", async () => {
    const { tokens, join, send, ...rest } = await setup();
    const ownerFrames = await rest.listen(tokens.owner);
    const botFrames = await rest.listen(tokens.bot);
    const eveFrames = await rest.listen(tokens.eve);
    const rootStream = await rest.listen(tokens.owner, { runId: "run-root" });
    const otherStream = await rest.listen(tokens.owner, { runId: "run-other" });
    const a = await join("run-root", "run-root", "a");
    const b = await join("run-root", "run-child", "b");
    await send(a, [b], "hello");
    await until(() => ownerFrames.length === 3 && botFrames.length === 3 && rootStream.length === 3);
    expect(ownerFrames.every((f) => f.runId === "run-root" && typeof f.mailboxSeq === "number")).toBe(true);
    // A sentinel every stream that can read run-other hears, after run-root's changes: frames
    // arrive in order on a socket, so once it is here anything about run-root would be too.
    await join("run-other", "run-other", "x");
    await until(() => ownerFrames.length === 4 && eveFrames.length === 1 && otherStream.length === 1);
    expect(eveFrames.map((f) => f.runId)).toEqual(["run-other"]);
    expect(otherStream.map((f) => f.runId)).toEqual(["run-other"]);
    expect(botFrames).toHaveLength(3);
    expect(rootStream).toHaveLength(3);
    // Names no participant or message, and carries no run cursor.
    expect(Object.keys(ownerFrames[0]!).sort()).toEqual(["mailboxSeq", "runId", "subscriptionId"]);
  });

  it("are not served with the flag off, or without a peer service", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const off = await setup();
    const hello = await off.call(off.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).not.toEqual(expect.arrayContaining([PEER_READ_METHODS[0]]));
    const answer = await off.call(off.tokens.owner, "peers.participants.list", { runId: "run-root" });
    expect(answer.ok).toBe(false);
    vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration");
    const none = await setup({ peers: false });
    const unknown = await none.call(none.tokens.owner, "peers.participants.list", { runId: "run-root" });
    expect(unknown).toMatchObject({ ok: false, error: { code: answer.error!.code } });
  });
});

describe("peers.messages.cancel (#377, 2.101)", () => {
  async function pending() {
    const f = await setup({ control: true });
    const api = await f.join("run-root", "run-root", "api");
    const web = await f.join("run-root", "run-child", "web");
    const db = await f.join("run-root", "run-root", "db");
    const sent = await f.send(api, [web, db], "schema v2 is ready");
    return { ...f, api, web, db, messageId: sent.messageId };
  }

  it("is served beside control only, and never by a read-only daemon", async () => {
    const live = await setup({ control: true });
    const hello = await live.call(live.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).toContain(PEERS_MESSAGES_CANCEL_METHOD);
    const readOnly = await setup();
    const plain = await readOnly.call(readOnly.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(plain.result!.methods).not.toContain(PEERS_MESSAGES_CANCEL_METHOD);
    const refused = await readOnly.call(readOnly.tokens.owner, PEERS_MESSAGES_CANCEL_METHOD, {
      runId: "run-root",
      messageId: "msg_00000000000000000000000000",
    });
    expect(refused.ok).toBe(false);
  });

  it("cancels every delivery not yet received, as an operator, and audits it", async () => {
    const { call, tokens, messageId, audit, web, service } = await pending();
    // One recipient has it already: receipt wins, and stays.
    const batch = await service.claim(web, { via: "tools" });
    await service.confirm(web, batch.claimId!);

    const answer = await call(tokens.owner, PEERS_MESSAGES_CANCEL_METHOD, { runId: "run-child", messageId });
    expect(answer.ok).toBe(true);
    const { message } = PeersMessagesCancelResultSchema.parse(answer.result);
    expect(message.messageId).toBe(messageId);
    expect(message.deliveries.map((d) => [d.state, d.cancelledBy])).toEqual(
      expect.arrayContaining([
        ["received", undefined],
        ["cancelled", "operator"],
      ]),
    );
    expect(JSON.stringify(answer.result)).not.toContain("schema v2 is ready");
    const record = audit.records.find((r) => r.operation === PEERS_MESSAGES_CANCEL_METHOD);
    expect(record).toMatchObject({ event: "operation", outcome: "succeeded", actor: { principal: "laptop" } });
  });

  it("refuses a message already past receipt with PEER_STATE and where each delivery is", async () => {
    const { call, tokens, messageId } = await pending();
    expect((await call(tokens.owner, PEERS_MESSAGES_CANCEL_METHOD, { runId: "run-root", messageId })).ok).toBe(true);
    const again = await call(tokens.owner, PEERS_MESSAGES_CANCEL_METHOD, { runId: "run-root", messageId });
    expect(again.error).toMatchObject({ code: "PEER_STATE", details: { states: ["cancelled", "cancelled"] } });
    expect(isPeerWireError(again.error!)).toBe(true);
  });

  it("answers a hidden run, a guessed id and a cross-scope id as missing ones, and needs runs.control", async () => {
    const f = await pending();
    const other = await f.join("run-other", "run-other", "solo");
    const pair = await f.join("run-other", "run-other", "pair");
    const elsewhere = await f.send(other, [pair], "not yours");
    const missing = "msg_00000000000000000000000000";
    // eve cannot read run-root: the run is missing to her, not forbidden.
    const hidden = await f.call(f.tokens.eve, PEERS_MESSAGES_CANCEL_METHOD, {
      runId: "run-root",
      messageId: f.messageId,
    });
    expect(hidden.error?.code).toBe("RUN_NOT_FOUND");
    const guessed = await f.call(f.tokens.owner, PEERS_MESSAGES_CANCEL_METHOD, {
      runId: "run-root",
      messageId: missing,
    });
    const crossed = await f.call(f.tokens.owner, PEERS_MESSAGES_CANCEL_METHOD, {
      runId: "run-root",
      messageId: elsewhere.messageId,
    });
    expect(guessed.error).toEqual({ code: "PEER_NOT_FOUND", message: "no such peer or message" });
    expect(crossed.error).toEqual(guessed.error);
    // A reader may look but not cancel.
    const reader = await f.call(f.tokens.reader, PEERS_MESSAGES_CANCEL_METHOD, {
      runId: "run-root",
      messageId: f.messageId,
    });
    expect(reader.error?.code).toBe("AUTH_FORBIDDEN");
    // Nothing above changed a delivery.
    const after = await f.call(f.tokens.owner, "peers.messages.get", { runId: "run-root", messageId: f.messageId });
    expect((after.result!.message as { deliveries: { state: string }[] }).deliveries.map((d) => d.state)).toEqual([
      "pending",
      "pending",
    ]);
  });

  it("the bot that owns the run tree may cancel in it, naming the root or a child", async () => {
    const { call, tokens, messageId } = await pending();
    const answer = await call(tokens.bot, PEERS_MESSAGES_CANCEL_METHOD, { runId: "run-child", messageId });
    expect(answer.ok).toBe(true);
  });

  it("needs control of the tree's root: a scoped credential cannot cancel through a child run", async () => {
    const f = await pending();
    // eve controls her own tree only; naming bot's child run does not reach its root's mailbox.
    const eve = await f.call(f.tokens.eve, PEERS_MESSAGES_CANCEL_METHOD, {
      runId: "run-child",
      messageId: f.messageId,
    });
    expect(eve.error?.code).toBe("RUN_NOT_FOUND");
    // runs.read on every run is not runs.control on any.
    const reader = await f.call(f.tokens.reader, PEERS_MESSAGES_CANCEL_METHOD, {
      runId: "run-child",
      messageId: f.messageId,
    });
    expect(reader.error?.code).toBe("AUTH_FORBIDDEN");
    const denied = f.audit.records.filter((r) => r.operation === PEERS_MESSAGES_CANCEL_METHOD);
    expect(denied.every((r) => r.outcome !== "succeeded")).toBe(true);
    const after = await f.call(f.tokens.owner, "peers.messages.get", { runId: "run-root", messageId: f.messageId });
    expect((after.result!.message as { deliveries: { state: string }[] }).deliveries.map((d) => d.state)).toEqual([
      "pending",
      "pending",
    ]);
  });

  it("is not served with the flag off", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const { call, tokens } = await setup({ control: true });
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).not.toContain(PEERS_MESSAGES_CANCEL_METHOD);
  });
});

describe("the peer read model (#377 review)", () => {
  /** Two scopes' worth of runs: every run is a root. */
  const roots = async (runId: string) => (runId.startsWith("run-") ? {} : undefined);
  const scope = (rootRunId: string) => ({ kind: "run" as const, scopeId: peerRunScopeId(rootRunId), rootRunId });
  const registration = (rootRunId: string, name: string): PeerRegistration => ({
    scope: scope(rootRunId),
    binding: { kind: "step", runId: rootRunId, delegationId: `step-${name}`, nodeId: name },
    groups: ["build-team"],
    label: name,
    ownerPrincipalId: "bot",
    attempt: { stepRunId: `step-${name}` },
    can: ["discover", "send", "receive"],
    deliveryMode: "tools",
    steer: false,
    inboxTurns: 1,
  });

  it("leaves out a message gone between the page and its lookup, rather than sizing it 0", async () => {
    const service = new FakePeerService({ clock: () => Date.parse("2026-12-10T09:00:00.000Z") });
    const a = await service.register(registration("run-root", "a"));
    const b = await service.register(registration("run-root", "b"));
    const caller = { scopeId: scope("run-root").scopeId, participantId: a.participantId, generation: a.generation };
    const kept = await service.send(caller, {
      to: [b.participantId],
      body: "kept",
      idempotencyKey: derivedPeerIdempotencyKey(a.participantId, a.generation, "k1"),
    });
    const gone = await service.send(caller, {
      to: [b.participantId],
      body: "gone",
      idempotencyKey: derivedPeerIdempotencyKey(a.participantId, a.generation, "k2"),
    });
    const vanishing: PeerService = Object.assign(Object.create(service) as PeerService, {
      message: (scopeId: string, messageId: string) =>
        messageId === gone.messageId ? Promise.resolve(undefined) : service.message(scopeId, messageId),
    });
    const model = peersModel({ service: vanishing, run: roots });
    const { messages } = await model.messages({ runId: "run-root" });
    expect(messages.map((m) => [m.messageId, m.bodyBytes])).toEqual([[kept.messageId, 4]]);
  });

  it("reports a change whose root it cannot find, and finds it on the next change", async () => {
    let listener: ((change: PeerChange) => void) | undefined;
    let participants: PeerService["participants"] = async () => [];
    const service = {
      onChange: (l: (change: PeerChange) => void) => ((listener = l), () => undefined),
      participants: (scopeId: string) => participants(scopeId),
    } as unknown as PeerService;
    const warnings: string[] = [];
    const heard: { runId: string; seq: number }[] = [];
    const model = peersModel({ service, run: roots, warn: (message) => warnings.push(message) });
    model.changes.onChange((change) => heard.push(change));
    const scopeId = peerRunScopeId("run-root");

    // No step participant names the scope yet: nothing to push, and it says so.
    listener!({ scopeId, seq: 1 });
    await vi.waitFor(() => expect(warnings).toHaveLength(1));
    expect(warnings[0]).toContain(scopeId);
    expect(heard).toEqual([]);

    // A failing read is reported too, with its reason.
    participants = () => Promise.reject(new Error("journal unreadable"));
    listener!({ scopeId, seq: 2 });
    await vi.waitFor(() => expect(warnings).toHaveLength(2));
    expect(warnings[1]).toContain("journal unreadable");

    // Nothing was cached for either failure: the next change finds the root.
    const fake = new FakePeerService();
    await fake.register(registration("run-root", "a"));
    participants = (id) => fake.participants(id);
    listener!({ scopeId, seq: 3 });
    await vi.waitFor(() => expect(heard).toEqual([{ runId: "run-root", seq: 3 }]));
    expect(warnings).toHaveLength(2);
  });

  it("remembers a bounded number of scope roots", async () => {
    const service = new FakePeerService();
    const lookups: string[] = [];
    const model = peersModel({
      service,
      run: async (runId) => (lookups.push(runId), roots(runId)),
      maxCachedRoots: 2,
    });
    const heard: string[] = [];
    model.changes.onChange((change) => heard.push(change.runId));
    for (const root of ["run-a", "run-b", "run-c"]) await model.participants({ runId: root });
    // run-a's root was the oldest and is forgotten: the change looks it up again from its participant.
    lookups.length = 0;
    await service.register(registration("run-a", "a"));
    await vi.waitFor(() => expect(heard).toEqual(["run-a"]));
    expect(lookups).toEqual(["run-a"]);
    // run-c is still remembered: a change there needs no lookup.
    await service.register(registration("run-c", "c"));
    await vi.waitFor(() => expect(heard).toEqual(["run-a", "run-c"]));
    expect(lookups).toEqual(["run-a"]);
  });
});
