/**
 * The intake journal over the daemon (#1852, protocol 2.80): `intake.list` and `intake.get` through
 * the real transport and guard, over an in-memory journal whose records are frozen. Envelopes
 * never carry the text or where it is kept; the text needs `artifacts.read` beside
 * `triggers.read`, as the caller's credential stands at the call. Synthetic credentials only.
 */
import { randomUUID } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  INTAKE_READ_METHODS,
  IntakeGetResultSchema,
  IntakeListResultSchema,
  OperatorDiscoverySchema,
  PROTOCOL_VERSION,
} from "@orrery/protocol";
import { ReadModel, intakeModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";
import { fakeIntakeSource, observation } from "./triggers-fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; details?: unknown } };

const TEXT = "please rename this helper";
const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "feedback-triggers"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

function journal() {
  return fakeIntakeSource({
    bindings: { fb_widgets: 7001, fb_empty: 7005 },
    events: [
      observation(0, { state: "baseline", payloadRef: undefined }),
      observation(1),
      observation(2, {
        kind: "review_comment",
        reviewId: 900001,
        reviewState: undefined,
        payloadRef: "payloads/fev_2",
      }),
      observation(3, { state: "suppressed", reason: "own-effect", kind: "issue_comment", reviewState: undefined }),
      observation(4, { state: "tombstoned", reason: "event-deleted", payloadRef: "payloads/compacted" }),
      observation(0, {
        eventId: "fev_other",
        source: { provider: "github", bindingId: "fb_other", repositoryId: 7002 },
      }),
    ],
    payloads: {
      "payloads/fev_1": { body: TEXT },
      "payloads/fev_2": { body: "and here", path: "src/a.ts", line: 12 },
    },
  });
}

async function setup() {
  const { orchestrator: orc, stores } = emptyFixture();
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const fake = journal();
  const unrestricted = { workflows: "*" as const, runs: "all" as const };
  const tokens = {
    owner: (await credentials.issue({ principal: "laptop", preset: "owner" })).token,
    viewer: (await credentials.issue({ principal: "viewer", preset: "viewer" })).token,
    // Envelopes, but not the text.
    reader: (await credentials.issue({ principal: "reader", permissions: ["triggers.read"], scope: unrestricted }))
      .token,
  };
  const narrowed = await credentials.issue({
    principal: "coordinator",
    permissions: ["triggers.read", "artifacts.read"],
    scope: unrestricted,
  });
  const daemon = await startDaemon({
    capabilities: ["runs.read"],
    orreryVersion: "test",
    identity: { workspaceId: randomUUID(), instanceId: randomUUID() },
    reads,
    operatorSources: { events: stores.events },
    source: orc,
    intakeSource: fake.source,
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
  return { call, tokens, fake, credentials, coordinator: narrowed };
}

describe("discovery", () => {
  // `orrery serve` mounts no intake source, so the test of a served daemon with every flag on
  // (packages/cli/test/discovery-every-flag.test.ts) cannot see these.
  it("lists both methods for current clients, and leaves them out of the list for earlier ones", async () => {
    const { call, tokens } = await setup();
    const found = OperatorDiscoverySchema.parse((await call(tokens.owner, "operator.discover")).result);
    expect(found.allOperations).toEqual(expect.arrayContaining([...INTAKE_READ_METHODS]));
    for (const method of INTAKE_READ_METHODS) expect(found.operations).not.toContain(method);
  });
});

describe("intake.list", () => {
  it("pages one binding's observations in journal order, envelopes only", async () => {
    const { call, tokens } = await setup();
    const hello = await call(tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).toEqual(expect.arrayContaining([...INTAKE_READ_METHODS]));

    const first = IntakeListResultSchema.parse(
      (await call(tokens.reader, "intake.list", { bindingId: "fb_widgets", limit: 2 })).result,
    );
    expect(first.events.map((e) => [e.observationSeq, e.state])).toEqual([
      [0, "baseline"],
      [1, "accepted"],
    ]);
    expect(first.next).toBe(1);
    expect(first.events[0]).toMatchObject({ hasPayload: false, actor: { id: 5001, login: "reviewer-one" } });
    expect(first.events[1]).toMatchObject({ hasPayload: true, kind: "review", reviewState: "CHANGES_REQUESTED" });

    const rest = IntakeListResultSchema.parse(
      (await call(tokens.reader, "intake.list", { bindingId: "fb_widgets", after: first.next, limit: 3 })).result,
    );
    expect(rest.events.map((e) => [e.observationSeq, e.kind, e.state, e.reason])).toEqual([
      [2, "review_comment", "accepted", undefined],
      [3, "issue_comment", "suppressed", "own-effect"],
      [4, "review", "tombstoned", "event-deleted"],
    ]);
    // A page that reached the end offers no next cursor, even when it is exactly full.
    expect(rest.next).toBeUndefined();
    const text = JSON.stringify([first, rest]);
    expect(text).not.toContain("payloads/");
    expect(text).not.toContain(TEXT);
    expect(text).not.toContain("fev_other");
  });

  it("answers an empty journal, an unknown binding, and a caller without triggers.read", async () => {
    const { call, tokens } = await setup();
    expect((await call(tokens.reader, "intake.list", { bindingId: "fb_empty" })).result).toMatchObject({ events: [] });
    expect(await call(tokens.reader, "intake.list", { bindingId: "fb_nope" })).toMatchObject({
      ok: false,
      error: { code: "TRIGGER_NOT_FOUND" },
    });
    expect(await call(tokens.viewer, "intake.list", { bindingId: "fb_widgets" })).toMatchObject({
      ok: false,
      error: { code: "AUTH_FORBIDDEN" },
    });
  });
});

describe("intake.get", () => {
  it("returns one envelope, and the text only with artifacts.read too", async () => {
    const { call, tokens, fake } = await setup();
    const envelope = IntakeGetResultSchema.parse(
      (await call(tokens.reader, "intake.get", { bindingId: "fb_widgets", eventId: "fev_1" })).result,
    );
    expect(envelope.event).toMatchObject({ eventId: "fev_1", observationSeq: 1, hasPayload: true });
    expect(envelope.payload).toBeUndefined();

    fake.calls.length = 0;
    expect(
      await call(tokens.reader, "intake.get", { bindingId: "fb_widgets", eventId: "fev_1", payload: true }),
    ).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
    // Refused before the journal or protected storage was opened.
    expect(fake.calls).toEqual([]);

    const owner = IntakeGetResultSchema.parse(
      (await call(tokens.owner, "intake.get", { bindingId: "fb_widgets", eventId: "fev_2", payload: true })).result,
    );
    expect(owner.payload).toEqual({ state: "present", body: "and here", path: "src/a.ts", line: 12 });
  });

  it("says when the text is gone, and when there was none", async () => {
    const { call, tokens } = await setup();
    for (const eventId of ["fev_0", "fev_4"])
      expect(
        (await call(tokens.owner, "intake.get", { bindingId: "fb_widgets", eventId, payload: true })).result,
      ).toMatchObject({ payload: { state: "gone" } });
  });

  it("stops showing the text the moment artifacts.read is no longer held", async () => {
    const { call, credentials, coordinator } = await setup();
    const params = { bindingId: "fb_widgets", eventId: "fev_1", payload: true };
    expect((await call(coordinator.token, "intake.get", params)).result).toMatchObject({
      payload: { state: "present", body: TEXT },
    });
    await credentials.revoke(coordinator.credential.id);
    expect((await call(coordinator.token, "intake.get", params)).ok).toBe(false);
  });

  describe("with the text in flight", () => {
    const params = { bindingId: "fb_widgets", eventId: "fev_1", payload: true };
    /** Start a text read, wait until protected storage is being read, change something, then let it finish. */
    async function racing(change: (ctx: Awaited<ReturnType<typeof setup>>) => Promise<unknown> | unknown) {
      const ctx = await setup();
      const gate = ctx.fake.hold();
      const answer = ctx.call(ctx.coordinator.token, "intake.get", params);
      await gate.entered;
      await change(ctx);
      gate.release();
      const settled = await answer;
      expect(JSON.stringify(settled)).not.toContain(TEXT);
      return settled;
    }

    it("sends nothing once the credential is revoked during the read", async () => {
      expect(
        await racing(({ credentials, coordinator }) => credentials.revoke(coordinator.credential.id)),
      ).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
    });

    it("sends nothing once the binding is unenrolled, or bound to another repository, during the read", async () => {
      expect(await racing(({ fake }) => fake.unbind("fb_widgets"))).toMatchObject({
        ok: false,
        error: { code: "TRIGGER_NOT_FOUND" },
      });
      expect(await racing(({ fake }) => fake.rebind("fb_widgets", 7999))).toMatchObject({
        ok: false,
        error: { code: "TRIGGER_NOT_FOUND" },
      });
    });

    it("sends nothing once the observation changed during the read", async () => {
      expect(
        await racing(({ fake }) =>
          fake.replace(observation(1, { state: "tombstoned", reason: "event-deleted", payloadRef: undefined })),
        ),
      ).toMatchObject({ ok: false, error: { code: "REVISION_STALE" } });
    });

    /**
     * Read the text, then hold the final disclosure snapshot (the read after the payload) and
     * change something while it is pending: the change lands after every earlier check passed.
     */
    async function racingFinal(change: (ctx: Awaited<ReturnType<typeof setup>>) => Promise<unknown> | unknown) {
      const ctx = await setup();
      const payload = ctx.fake.hold("payload");
      const answer = ctx.call(ctx.coordinator.token, "intake.get", params);
      await payload.entered;
      const final = ctx.fake.hold("current");
      payload.release();
      await final.entered;
      // The text is in hand and the observation was read; only the final snapshot is pending.
      expect(ctx.fake.calls).toEqual(["current", "payload", "current"]);
      await change(ctx);
      final.release();
      const settled = await answer;
      expect(JSON.stringify(settled)).not.toContain(TEXT);
      return settled;
    }

    it("sends nothing when the binding changes while the final snapshot is pending", async () => {
      // Unenrolled, or bound to another repository.
      expect(await racingFinal(({ fake }) => fake.unbind("fb_widgets"))).toMatchObject({
        ok: false,
        error: { code: "TRIGGER_NOT_FOUND" },
      });
      expect(await racingFinal(({ fake }) => fake.rebind("fb_widgets", 7999))).toMatchObject({
        ok: false,
        error: { code: "TRIGGER_NOT_FOUND" },
      });
      // Removed and enrolled again under the same id and repository: another binding.
      expect(await racingFinal(({ fake }) => fake.rebind("fb_widgets", 7001))).toMatchObject({
        ok: false,
        error: { code: "REVISION_STALE" },
      });
      // Any other change to it, such as a pause.
      expect(await racingFinal(({ fake }) => fake.change("fb_widgets"))).toMatchObject({
        ok: false,
        error: { code: "REVISION_STALE" },
      });
    });

    it("sends nothing when the observation or the credential changes while the final snapshot is pending", async () => {
      expect(
        await racingFinal(({ fake }) =>
          fake.replace(observation(1, { state: "tombstoned", reason: "event-deleted", payloadRef: undefined })),
        ),
      ).toMatchObject({ ok: false, error: { code: "REVISION_STALE" } });
      expect(
        await racingFinal(({ credentials, coordinator }) => credentials.revoke(coordinator.credential.id)),
      ).toMatchObject({ ok: false, error: { code: "AUTH_FORBIDDEN" } });
    });

    it("sends nothing once the binding is re-enrolled under the same id during the read", async () => {
      expect(await racing(({ fake }) => fake.rebind("fb_widgets", 7001))).toMatchObject({
        ok: false,
        error: { code: "REVISION_STALE" },
      });
    });

    it("answers the text when nothing moved, and envelopes never wait on protected storage", async () => {
      const { call, fake, coordinator } = await setup();
      const gate = fake.hold();
      const answer = call(coordinator.token, "intake.get", params);
      await gate.entered;
      // An envelope read meanwhile neither opens protected storage nor waits for it.
      fake.calls.length = 0;
      expect(
        (await call(coordinator.token, "intake.get", { bindingId: "fb_widgets", eventId: "fev_1" })).result,
      ).toMatchObject({ event: { eventId: "fev_1" } });
      expect(fake.calls).not.toContain("payload");
      gate.release();
      expect((await answer).result).toMatchObject({ payload: { state: "present", body: TEXT } });
    });
  });

  it("refuses text the source verified against another digest, and an observation of another repository", async () => {
    const fake = fakeIntakeSource({
      bindings: { fb_widgets: 7001 },
      events: [
        observation(1),
        observation(2, { source: { provider: "github", bindingId: "fb_widgets", repositoryId: 7002 } }),
      ],
      payloads: { "payloads/fev_1": { body: TEXT, contentDigest: `sha256:${"0".repeat(64)}` } },
    });
    const model = intakeModel({ source: fake.source, mayReadPayload: () => true });
    await expect(
      model.get({ bindingId: "fb_widgets", eventId: "fev_1", payload: true }, {} as never),
    ).rejects.toMatchObject({ code: "STORE_FORMAT", details: { reason: "identity-mismatch" } });
    await expect(model.get({ bindingId: "fb_widgets", eventId: "fev_2" }, {} as never)).rejects.toMatchObject({
      code: "STORE_FORMAT",
    });
  });

  it("asks for the grant again after the text is read, with nothing awaited after it", async () => {
    let allowed = 0;
    const fake = journal();
    const model = intakeModel({
      source: fake.source,
      // Allowed when the call arrives, revoked by the time the text is in hand.
      mayReadPayload: () => allowed++ === 0,
    });
    await expect(
      model.get({ bindingId: "fb_widgets", eventId: "fev_1", payload: true }, {} as never),
    ).rejects.toMatchObject({ code: "AUTH_FORBIDDEN" });
    expect(fake.calls).toContain("payload");
    expect(allowed).toBe(2);
  });

  it("answers an event of another binding as not found", async () => {
    const { call, tokens } = await setup();
    expect(await call(tokens.owner, "intake.get", { bindingId: "fb_widgets", eventId: "fev_other" })).toMatchObject({
      ok: false,
      error: { code: "TRIGGER_NOT_FOUND", details: { eventId: "fev_other" } },
    });
  });
});
