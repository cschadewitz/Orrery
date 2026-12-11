/**
 * A call's write fence (#1855): the peer service checks it under the journal's lock before every
 * event the call causes, beside the run's lease fence; what a write sets off for others runs
 * outside it. Synthetic participants only.
 */
import { describe, expect, it } from "vitest";
import { OrreryError, peerRunScopeId, type PeerCaller, type PeerRegistration, type PeerScope } from "@orrery/core";
import { InMemoryMailboxJournal } from "@orrery/store";
import { JournalPeerService, peerWriteFence, withPeerWriteFence } from "../src/index.js";

const scope: PeerScope = { kind: "run", scopeId: peerRunScopeId("run_ROOT"), rootRunId: "run_ROOT" };

function registration(name: string): PeerRegistration {
  return {
    scope,
    binding: { kind: "step", runId: "run_ROOT", delegationId: `step_${name}`, nodeId: name },
    groups: ["build-team"],
    label: name,
    ownerPrincipalId: "owner",
    attempt: { stepRunId: `step_${name}` },
    can: ["discover", "send", "receive"],
    deliveryMode: "tools",
    steer: false,
    inboxTurns: 1,
  };
}

async function setup(guard?: (runId: string) => void) {
  const journal = new InMemoryMailboxJournal();
  const service = new JournalPeerService({ journal, ...(guard ? { guard } : {}) });
  const join = async (name: string): Promise<PeerCaller> => {
    const p = await service.register(registration(name));
    return { scopeId: scope.scopeId, participantId: p.participantId, generation: p.generation };
  };
  const a = await join("api");
  const b = await join("web");
  let n = 0;
  const send = (from: PeerCaller, to: PeerCaller) =>
    service.send(from, { to: [to.participantId], body: "hi", idempotencyKey: `k${++n}` });
  const messages = async () => Object.keys((await journal.state(scope.scopeId)).messages).length;
  return { service, a, b, send, messages };
}

const refused = () => {
  throw new OrreryError("PEER_TOKEN_INVALID", "the call's authority ended");
};

describe("the peer write fence", () => {
  it("refuses every write a fenced call makes once its fence throws, and writes nothing", async () => {
    const t = await setup();
    let live = true;
    const fence = () => (live ? undefined : refused());
    await withPeerWriteFence(fence, () => t.send(t.a, t.b));
    expect(await t.messages()).toBe(1);
    live = false;
    await expect(withPeerWriteFence(fence, () => t.send(t.a, t.b))).rejects.toMatchObject({
      code: "PEER_TOKEN_INVALID",
    });
    expect(await t.messages()).toBe(1);
    // Outside any fence, the same send lands.
    await t.send(t.a, t.b);
    expect(await t.messages()).toBe(2);
  });

  it("holds beside the run's lease fence, and nested fences all hold", async () => {
    const leases: string[] = [];
    const t = await setup((runId) => void leases.push(runId));
    leases.length = 0;
    let inner = true;
    await expect(
      withPeerWriteFence(
        () => undefined,
        () =>
          withPeerWriteFence(
            () => (inner ? refused() : undefined),
            () => t.send(t.a, t.b),
          ),
      ),
    ).rejects.toMatchObject({ code: "PEER_TOKEN_INVALID" });
    expect(leases).toEqual(["run_ROOT"]);
    inner = false;
    await expect(
      withPeerWriteFence(refused, () =>
        withPeerWriteFence(
          () => undefined,
          () => t.send(t.a, t.b),
        ),
      ),
    ).rejects.toMatchObject({ code: "PEER_TOKEN_INVALID" });
    expect(await t.messages()).toBe(0);
  });

  it("runs what a write sets off for others outside the writing call's fence", async () => {
    const t = await setup();
    let live = true;
    let end!: () => void;
    const ended = new Promise<void>((resolve) => (end = resolve));
    const seen: Array<(() => void) | undefined> = [];
    const answered: Promise<unknown>[] = [];
    const off = t.service.onChange(() => {
      seen.push(peerWriteFence());
      // Another participant's reply, set off by the change: not the fenced call's own.
      // It lands only after the call's authority ended.
      if (answered.length === 0) answered.push(ended.then(() => t.send(t.b, t.a)));
    });
    await withPeerWriteFence(
      () => (live ? undefined : refused()),
      async () => {
        await t.send(t.a, t.b);
        // The call's authority ends right after its own write.
        live = false;
        end();
      },
    );
    await Promise.all(answered);
    off();
    expect(seen.every((fence) => fence === undefined)).toBe(true);
    expect(await t.messages()).toBe(2);
  });
});
