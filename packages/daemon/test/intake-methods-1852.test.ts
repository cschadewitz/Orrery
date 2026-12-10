/**
 * The intake journal over the daemon (#1852, protocol 2.80): `intake.list` and `intake.get` through
 * the real transport and guard, over an in-memory journal whose records are frozen. Envelopes
 * never carry the text or where it is kept; the text needs `artifacts.read` beside
 * `triggers.read`, as the caller's credential stands at the call. Synthetic credentials only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { INTAKE_READ_METHODS, IntakeGetResultSchema, IntakeListResultSchema, PROTOCOL_VERSION } from "@orrery/protocol";
import { ReadModel, startDaemon } from "@orrery/daemon";
import { CredentialStore, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { emptyFixture } from "./fixture.js";
import { fakeIntakeSource, observation } from "./triggers-fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; details?: unknown } };

const TEXT = "please rename this helper";
const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "feedback-triggers"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

function journal() {
  return fakeIntakeSource({
    bindings: ["fb_widgets", "fb_empty"],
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
  const { orchestrator: orc } = emptyFixture();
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
    reads,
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

  it("answers an event of another binding as not found", async () => {
    const { call, tokens } = await setup();
    expect(await call(tokens.owner, "intake.get", { bindingId: "fb_widgets", eventId: "fev_other" })).toMatchObject({
      ok: false,
      error: { code: "TRIGGER_NOT_FOUND", details: { eventId: "fev_other" } },
    });
  });
});
