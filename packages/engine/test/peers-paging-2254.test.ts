/**
 * `peers.messages.list`'s pages are one list (#2254, Cal on PR 2359; experimental flag
 * `peer-collaboration`): the cursor names the last message a page handed out, by its place in the
 * order (`createdAt`, then `messageId`), never a row count. A message that leaves a state filter, or
 * one written between two pages, neither repeats a message across the pages nor moves one past the
 * reader. The same pages are what the app's Messages tab, `orrery peers messages --cursor`, the
 * delegation bridge and live delivery read.
 */
import { describe, expect, it } from "vitest";
import {
  OrreryError,
  derivedPeerIdempotencyKey,
  peerRunScopeId,
  type PeerCaller,
  type PeerRegistration,
  type PeerScope,
} from "@orrery/core";
import { InMemoryMailboxJournal } from "@orrery/store";
import { JournalPeerService } from "../src/index.js";

const rootRunId = "run_ROOT";
const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId(rootRunId), rootRunId };

function setup(step = 1) {
  let t = Date.parse("2026-12-10T00:00:00.000Z");
  const clock = { now: () => t, isoNow: () => new Date(t).toISOString() };
  const journal = new InMemoryMailboxJournal(clock);
  const service = new JournalPeerService({ journal, clock: () => clock.now() });
  const registration = (name: string): PeerRegistration => ({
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
  const join = async (name: string): Promise<PeerCaller> => {
    const participant = await service.register(registration(name));
    return { scopeId: scope.scopeId, participantId: participant.participantId, generation: participant.generation };
  };
  let call = 0;
  const send = async (from: PeerCaller, to: PeerCaller, body: string) => {
    const sent = await service.send(from, {
      to: [to.participantId],
      body,
      idempotencyKey: derivedPeerIdempotencyKey(from.participantId, from.generation, `call-${++call}`),
    });
    t += step;
    return sent;
  };
  return { service, join, send };
}

async function code(promise: Promise<unknown>): Promise<string> {
  try {
    await promise;
  } catch (error) {
    if (error instanceof OrreryError) return error.code;
    throw error;
  }
  return "resolved";
}

describe("messages paged by the last message handed out (#2254)", () => {
  it("skips none when a message ahead of the cursor leaves the state filter between pages", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    for (let i = 1; i <= 5; i++) await send(a, b, `m${i}`);
    const all = (await service.messages(scope.scopeId, { limit: 200 })).items.map((m) => m.envelope.messageId);
    expect(all).toHaveLength(5);

    const first = await service.messages(scope.scopeId, { state: "pending", limit: 2 });
    expect(first.items.map((m) => m.envelope.messageId)).toEqual(all.slice(0, 2));
    expect(first.nextCursor).toBeDefined();
    // The update between pages: the first message is cancelled, so it is no longer pending. Counted
    // by rows, the next page would start at the fourth and the third would never be read.
    await service.cancel(scope.scopeId, all[0]!, { kind: "operator", principalId: "op" });
    const second = await service.messages(scope.scopeId, { state: "pending", limit: 2, cursor: first.nextCursor! });
    expect(second.items.map((m) => m.envelope.messageId)).toEqual(all.slice(2, 4));
    const third = await service.messages(scope.scopeId, { state: "pending", limit: 2, cursor: second.nextCursor! });
    expect(third.items.map((m) => m.envelope.messageId)).toEqual(all.slice(4));
    expect(third.nextCursor).toBeUndefined();
  });

  it("repeats none when messages are written between pages, wherever they fall in the order", async () => {
    // Every message in the same millisecond: the order is the message id's, so a message written
    // later can fall ahead of the cursor as well as after it.
    const { service, join, send } = setup(0);
    const a = await join("api");
    const b = await join("web");
    for (let i = 0; i < 12; i++) await send(a, b, `before-${i}`);
    const before = (await service.messages(scope.scopeId, { limit: 200 })).items.map((m) => m.envelope.messageId);

    const seen: string[] = [];
    let cursor: string | undefined;
    let pages = 0;
    do {
      const page = await service.messages(scope.scopeId, { limit: 4, ...(cursor ? { cursor } : {}) });
      seen.push(...page.items.map((m) => m.envelope.messageId));
      cursor = page.nextCursor;
      // Writes between every two pages.
      for (let i = 0; i < 3; i++) await send(a, b, `between-${pages}-${i}`);
      pages++;
    } while (cursor !== undefined && pages < 50);
    expect(cursor).toBeUndefined();
    // None twice, every message that was there when the read began, and the read in order.
    expect(new Set(seen).size).toBe(seen.length);
    for (const id of before) expect(seen).toContain(id);
    expect([...seen].sort()).toEqual(seen);
  });

  it("refuses a cursor it did not give, a row count from an older daemon included", async () => {
    const { service, join, send } = setup();
    const a = await join("api");
    const b = await join("web");
    for (let i = 0; i < 3; i++) await send(a, b, `m${i}`);
    expect(await code(service.messages(scope.scopeId, { cursor: "2" }))).toBe("PEER_INVALID");
    expect(await code(service.messages(scope.scopeId, { cursor: "m1.!!!" }))).toBe("PEER_INVALID");
    expect(
      await code(service.messages(scope.scopeId, { cursor: `m1.${Buffer.from("[1,2]").toString("base64url")}` })),
    ).toBe("PEER_INVALID");
    // A cursor past the last message answers an empty page, not an error.
    const last = await service.messages(scope.scopeId, { limit: 2 });
    const rest = await service.messages(scope.scopeId, { limit: 2, cursor: last.nextCursor! });
    expect(rest.items).toHaveLength(1);
    expect(rest.nextCursor).toBeUndefined();
  });
});
