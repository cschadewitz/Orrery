/**
 * Feedback triggers' reads over the daemon (#1852, protocol 2.79): `triggers.list`, `triggers.get`
 * and `triggers.changed` through the real transport and guard, over an in-memory read source whose
 * records are frozen. The permissions `triggers.read` and `triggers.manage`: who holds them, and
 * how a credential stores them so an older release grants neither. Synthetic credentials only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { WebSocket } from "ws";
import {
  PROTOCOL_VERSION,
  TRIGGERS_CHANGED,
  TRIGGERS_READ_METHODS,
  TriggersGetResultSchema,
  TriggersListResultSchema,
  triggerAttention,
} from "@orrery/protocol";
import { ReadModel, startDaemon, triggersModel } from "@orrery/daemon";
import {
  CredentialRecordSchema,
  CredentialStore,
  OwnershipStore,
  grantedPermissions,
  orchestratorResolver,
} from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";
import { AT, NEVER_SHOWN, digest, fakeTriggersSource, workspaceRecords } from "./triggers-fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; details?: unknown } };

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

async function setup(options: { source?: boolean } = {}) {
  const { orchestrator: orc } = emptyFixture();
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const fake = fakeTriggersSource(workspaceRecords());
  const issue = async (principal: string, preset: "owner" | "operator" | "viewer" | "client") =>
    (await credentials.issue({ principal, preset })).token;
  const tokens = {
    owner: await issue("laptop", "owner"),
    operator: await issue("ops", "operator"),
    viewer: await issue("viewer", "viewer"),
    reader: (
      await credentials.issue({
        principal: "reader",
        permissions: ["triggers.read"],
        scope: { workflows: "*", runs: "all" },
      })
    ).token,
  };
  const daemon = await startDaemon({
    capabilities: ["runs.read"],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.source === false ? {} : { triggersSource: fake.source }),
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc) },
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
  const listen = async (token: string) => {
    const socket = new WebSocket(daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    await new Promise<void>((resolve, reject) => {
      socket.once("open", resolve);
      socket.once("error", reject);
    });
    closers.push(() => socket.close());
    const changed: Record<string, unknown>[] = [];
    let subscribed: (() => void) | undefined;
    socket.on("message", (bytes: Buffer) => {
      const frame = JSON.parse(bytes.toString("utf8")) as {
        kind: string;
        id?: number;
        method?: string;
        params?: Record<string, unknown>;
      };
      if (frame.kind === "response" && frame.id === 1) subscribed?.();
      if (frame.method === TRIGGERS_CHANGED) changed.push(frame.params!);
    });
    await new Promise<void>((resolve) => {
      subscribed = resolve;
      socket.send(JSON.stringify({ kind: "request", id: 1, method: "subscribe", params: {} }));
    });
    return changed;
  };
  return { call, tokens, fake, listen, credentials };
}

describe("triggers.list and triggers.get", () => {
  it("lists every binding with its source health, intake counts and lane counts", async () => {
    const { call, tokens } = await setup();
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).toEqual(expect.arrayContaining([...TRIGGERS_READ_METHODS]));

    const answer = await call(tokens.owner, "triggers.list");
    expect(answer.ok, JSON.stringify(answer.error)).toBe(true);
    const { triggers } = TriggersListResultSchema.parse(answer.result);
    // By binding id, whose place never moves; a client sorts by name to show them.
    expect(triggers.map((t) => t.bindingId)).toEqual(["fb_gadgets", "fb_widgets"]);
    expect(TriggersListResultSchema.parse(answer.result).nextCursor).toBeUndefined();
    const [gadgets, widgets] = triggers;
    expect(gadgets).toMatchObject({ state: "suspended", reason: "profile-changed", source: { state: "unknown" } });
    expect(triggerAttention(gadgets!)).toEqual({ suspended: true, held: 0, uncertain: 0 });
    expect(widgets).toMatchObject({
      bindingId: "fb_widgets",
      repositoryId: 7001,
      state: "enabled",
      reviewers: [{ id: 5001, login: "reviewer-one" }],
      omittedReviewers: 0,
      source: { state: "saturated", reason: "scan-saturated", dropped: 3, saturatedPrs: 1, lastCompleteScanAt: AT },
      events: { baseline: 10, accepted: 4, suppressed: 2, superseded: 1, tombstoned: 0 },
      lanes: { idle: 1, running: 1, held: 1, accumulating: 1, uncertain: 1 },
    });
    expect(triggerAttention(widgets!)).toEqual({ suspended: false, held: 1, uncertain: 1 });
  });

  it("shows one binding's lanes, batches, dispatch receipts and effects, the chain from batch to run to effect", async () => {
    const { call, tokens } = await setup();
    const answer = await call(tokens.owner, "triggers.get", { bindingId: "fb_widgets" });
    expect(answer.ok, JSON.stringify(answer.error)).toBe(true);
    const { trigger } = TriggersGetResultSchema.parse(answer.result);
    expect(trigger).toMatchObject({
      profileDigest: digest("d"),
      protectedBranches: ["main", "release/*"],
      limits: { runsPerPr: 1, runsPerRepository: 2, batchesPerPrPerDay: 6, rounds: 3 },
      baseline: { maxPrNumber: 40 },
      omittedProtectedBranches: 0,
      lanesTotal: 5,
    });
    expect(trigger.nextLaneCursor).toBeUndefined();
    // By pull request number, highest first: a lane's place never moves.
    expect(trigger.laneViews.map((l) => l.prNumber)).toEqual([45, 44, 43, 42, 41]);
    const [, accumulating, held, running] = trigger.laneViews;
    expect(running!.batches.map((b) => [b.sequence, b.dispatch?.runId])).toEqual([
      [2, "run-2"],
      [1, "run-1"],
    ]);
    expect(running!.olderBatches).toBe(false);
    expect(running!.batches[0]).toMatchObject({
      events: [{ eventId: "fev_1", kind: "review", nativeId: 900002 }],
      omittedEvents: 0,
      omittedEffects: 0,
      dispatch: { operationId: "op-2", admissionId: "adm-2", runId: "run-2" },
    });
    expect(held).toMatchObject({ state: "held", reason: "protected-path" });
    expect(held!.batches[0]!.dispatch).toEqual({ createdAt: AT });
    expect(held!.batches[0]!.effects).toEqual([
      expect.objectContaining({
        kind: "push",
        runId: "run-held",
        ref: "refs/heads/feature/x",
        outcome: { outcome: "held", reason: "protected-path", at: AT },
      }),
      // An intent with no outcome yet is shown as exactly that: no outcome.
      expect.not.objectContaining({ outcome: expect.anything() }),
    ]);
    expect(accumulating).toMatchObject({ pending: 2, pendingFirstAt: AT });
  });

  it("never shows a secret id, a command line or reviewer text", async () => {
    const { call, tokens } = await setup();
    const text = JSON.stringify([
      await call(tokens.owner, "triggers.list"),
      await call(tokens.owner, "triggers.get", { bindingId: "fb_widgets" }),
    ]);
    for (const word of NEVER_SHOWN) expect(text).not.toContain(word);
  });

  it("pages only the lanes asked for: held and uncertain ones, say", async () => {
    const { call, tokens } = await setup();
    const answer = await call(tokens.owner, "triggers.get", {
      bindingId: "fb_widgets",
      laneStates: ["held", "uncertain"],
      laneLimit: 1,
    });
    const first = TriggersGetResultSchema.parse(answer.result).trigger;
    expect(first.laneViews.map((l) => [l.prNumber, l.state])).toEqual([[45, "uncertain"]]);
    expect(first).toMatchObject({ lanesTotal: 2, nextLaneCursor: 45, lanes: { idle: 1, running: 1 } });
    const rest = TriggersGetResultSchema.parse(
      (
        await call(tokens.owner, "triggers.get", {
          bindingId: "fb_widgets",
          laneStates: ["held", "uncertain"],
          laneCursor: first.nextLaneCursor,
        })
      ).result,
    ).trigger;
    expect(rest.laneViews.map((l) => [l.prNumber, l.state])).toEqual([[43, "held"]]);
    expect(rest.nextLaneCursor).toBeUndefined();
  });

  it("answers an unknown binding as not found", async () => {
    const { call, tokens } = await setup();
    expect(await call(tokens.owner, "triggers.get", { bindingId: "fb_nope" })).toMatchObject({
      ok: false,
      error: { code: "TRIGGER_NOT_FOUND", details: { bindingId: "fb_nope" } },
    });
  });

  it("reads only: the source is asked nothing but reads, and its frozen records are untouched", async () => {
    const records = workspaceRecords();
    const fake = fakeTriggersSource(records);
    const model = triggersModel({ source: fake.source, now: () => new Date(AT) });
    const first = await model.get({ bindingId: "fb_widgets" });
    await model.list();
    expect(await model.get({ bindingId: "fb_widgets" })).toEqual(first);
    expect(new Set(fake.calls)).toEqual(
      new Set(["binding", "bindings", "lanes", "batches", "dispatch", "effects", "health", "eventCounts"]),
    );
    // On the day the quota was counted, it shows; a lane counted another day shows zero.
    expect(first.trigger.laneViews.find((l) => l.prNumber === 44)!.batchesToday).toBe(2);
    expect(first.trigger.laneViews.find((l) => l.prNumber === 43)!.batchesToday).toBe(0);
  });

  it("with the flag off, or without a source, the methods are unknown", async () => {
    const plain = await setup({ source: false });
    expect(await plain.call(plain.tokens.owner, "triggers.list")).toMatchObject({ ok: false });
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const off = await setup();
    const hello = await off.call(off.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).not.toContain("triggers.list");
    expect((await off.call(off.tokens.owner, "triggers.list")).error?.code).not.toBe(undefined);
  });
});

describe("triggers permissions", () => {
  it("only a holder of triggers.read may call the reads; the bounded presets do not hold it", async () => {
    const { call, tokens } = await setup();
    expect((await call(tokens.reader, "triggers.list")).ok).toBe(true);
    for (const token of [tokens.operator, tokens.viewer])
      expect(await call(token, "triggers.list")).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
  });

  it("stores the grants apart, so a reader that does not know them grants neither", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers");
    const store = new CredentialStore();
    const { credential } = await store.issue({ principal: "laptop", preset: "owner" });
    expect(credential.permissions).not.toContain("triggers.read");
    expect(credential.triggerPermissions).toEqual(["triggers.read", "triggers.manage"]);
    expect(grantedPermissions(credential)).toEqual(expect.arrayContaining(["triggers.read", "triggers.manage"]));
    // A release from before them strips the unknown key and parses the rest of the record.
    const { triggerPermissions: _dropped, ...older } = CredentialRecordSchema.parse({
      ...credential,
      secretSha256: "0".repeat(64),
    });
    expect(grantedPermissions(older)).not.toContain("triggers.read");
    // With the flag off, the owner preset does not get them at all.
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const off = await store.issue({ principal: "laptop2", preset: "owner" });
    expect(off.credential.triggerPermissions).toBeUndefined();
    expect(grantedPermissions(off.credential)).not.toContain("triggers.read");
  });

  it("refuses the grants to a restricted scope", async () => {
    const store = new CredentialStore();
    await expect(
      store.issue({ principal: "bot", permissions: ["triggers.read"], scope: { workflows: "*", runs: "owned" } }),
    ).rejects.toThrow(/whole workspace/);
  });
});

describe("triggers.changed", () => {
  it("reaches a store-wide subscriber holding triggers.read, ids only, and nobody else", async () => {
    const { tokens, fake, listen } = await setup();
    const owner = await listen(tokens.owner);
    const viewer = await listen(tokens.viewer);
    fake.change({
      bindingId: "fb_widgets",
      kind: "effect",
      prNumber: 43,
      batchId: digest("3"),
      effectId: "eff_push_1",
      at: AT,
    });
    await vi.waitFor(() => expect(owner).toHaveLength(1));
    expect(owner[0]).toEqual({
      subscriptionId: expect.any(String),
      bindingId: "fb_widgets",
      kind: "effect",
      prNumber: 43,
      batchId: digest("3"),
      effectId: "eff_push_1",
      at: AT,
    });
    // The viewer's socket got nothing; one more frame to the owner proves the order held.
    fake.change({ bindingId: "fb_widgets", kind: "binding", at: AT });
    await vi.waitFor(() => expect(owner).toHaveLength(2));
    expect(viewer).toEqual([]);
  });
});
