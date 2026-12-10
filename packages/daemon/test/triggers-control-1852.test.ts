/**
 * `triggers.setEnabled` and the run summary's `trigger` (#1852, protocol 2.81) through the real
 * transport and guard: pause and resume on the binding store's rules, `cancel` only where the
 * daemon can cancel and only after the binding is paused, `triggers.manage` and nothing less, an
 * audit record naming the binding, and provenance only from a dispatch intent. Synthetic ids only.
 */
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  PROTOCOL_VERSION,
  RunsGetResultSchema,
  RunsListResultSchema,
  TriggersSetEnabledResultSchema,
} from "@orrery/protocol";
import { InMemoryFeedbackBindingStore } from "@orrery/store";
import { ControlModel, ReadModel, startDaemon, type TriggerCancelOutcome } from "@orrery/daemon";
import type { FeedbackBinding } from "@orrery/core";
import { CredentialStore, MemoryAuditSink, OwnershipStore, orchestratorResolver } from "../src/auth/index.js";
import { fixture } from "./fixture.js";
import { batch, binding, dispatch, fakeTriggersSource } from "./triggers-fixture.js";

type Answer = { ok: boolean; result?: Record<string, unknown>; error?: { code: string; details?: unknown } };

const closers: (() => Promise<void> | void)[] = [];
beforeEach(() => vi.stubEnv("ORRERY_INCUBATING", "feedback-triggers"));
afterEach(async () => {
  for (const close of closers.splice(0).reverse()) await close();
  vi.unstubAllEnvs();
});

async function setup(
  options: { cancel?: (b: FeedbackBinding) => Promise<TriggerCancelOutcome>; readOnly?: boolean } = {},
) {
  const f = await fixture();
  const orc = f.orchestrator;
  const reads = new ReadModel({ orchestrator: orc });
  const credentials = new CredentialStore();
  const audit = new MemoryAuditSink();
  const store = new InMemoryFeedbackBindingStore();
  await store.create(binding({ revision: 1 }));
  await store.create(
    binding({ bindingId: "fb_enrolling", repositoryId: 7003, revision: 1, state: "enrolling", baseline: undefined }),
  );
  await store.create(
    binding({
      bindingId: "fb_profile",
      repositoryId: 7004,
      revision: 1,
      state: "suspended",
      reason: "profile-changed",
    }),
  );
  // The gate run was admitted for a batch; the other runs were not, whatever they look like.
  const sealed = batch(42, 1, "1");
  const reads2 = fakeTriggersSource({
    bindings: [binding()],
    batches: [sealed],
    dispatches: [dispatch(sealed, { operationId: "op-1", admissionId: "adm-1", runId: "run-gate" })],
  });
  const unrestricted = { workflows: "*" as const, runs: "all" as const };
  const tokens = {
    owner: (await credentials.issue({ principal: "laptop", preset: "owner" })).token,
    viewer: (await credentials.issue({ principal: "viewer", preset: "viewer" })).token,
    reader: (await credentials.issue({ principal: "reader", permissions: ["triggers.read"], scope: unrestricted }))
      .token,
  };
  const daemon = await startDaemon({
    capabilities: ["runs.read", ...(options.readOnly ? [] : ["runs.control" as const])],
    orreryVersion: "test",
    reads,
    source: orc,
    ...(options.readOnly ? {} : { control: new ControlModel({ orchestrator: orc, reads }) }),
    triggersSource: reads2.source,
    triggersControlSource: { bindings: store, ...(options.cancel ? { cancelRuns: options.cancel } : {}) },
    auth: { mode: "token", credentials, ownership: new OwnershipStore(), resolver: orchestratorResolver(orc), audit },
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
  return { call, tokens, store, audit, sealed };
}

describe("triggers.setEnabled", () => {
  it("pauses and resumes a binding at the next revision, and a repeat changes nothing", async () => {
    const { call, tokens, store, audit } = await setup();
    const paused = await call(tokens.owner, "triggers.setEnabled", { bindingId: "fb_widgets", enabled: false });
    expect(paused.ok, JSON.stringify(paused.error)).toBe(true);
    expect(TriggersSetEnabledResultSchema.parse(paused.result)).toEqual({
      bindingId: "fb_widgets",
      revision: 2,
      state: "disabled",
      cancelled: [],
      notCancelled: [],
    });
    expect((await store.get("fb_widgets"))!.state).toBe("disabled");
    expect(
      (await call(tokens.owner, "triggers.setEnabled", { bindingId: "fb_widgets", enabled: false })).result,
    ).toMatchObject({
      revision: 2,
    });
    expect(
      (await call(tokens.owner, "triggers.setEnabled", { bindingId: "fb_widgets", enabled: true })).result,
    ).toMatchObject({
      revision: 3,
      state: "enabled",
    });
    expect(audit.records.filter((r) => r.operation === "triggers.setEnabled")).toEqual(
      expect.arrayContaining([expect.objectContaining({ target: { bindingId: "fb_widgets" } })]),
    );
  });

  it("keeps the store's rules: an enrolling binding, a profile suspension, an unknown id", async () => {
    const { call, tokens, store } = await setup();
    expect(await call(tokens.owner, "triggers.setEnabled", { bindingId: "fb_enrolling", enabled: true })).toMatchObject(
      {
        ok: false,
        error: { code: "CONFIG_INVALID" },
      },
    );
    expect(await call(tokens.owner, "triggers.setEnabled", { bindingId: "fb_profile", enabled: true })).toMatchObject({
      ok: false,
      error: { code: "CONFIG_INVALID" },
    });
    expect((await store.get("fb_profile"))!).toMatchObject({ state: "suspended", revision: 1 });
    expect(await call(tokens.owner, "triggers.setEnabled", { bindingId: "fb_nope", enabled: false })).toMatchObject({
      ok: false,
      error: { code: "TRIGGER_NOT_FOUND" },
    });
  });

  it("refuses cancel where the daemon cannot cancel, before anything is written", async () => {
    const { call, tokens, store } = await setup();
    expect(
      await call(tokens.owner, "triggers.setEnabled", { bindingId: "fb_widgets", enabled: false, cancel: true }),
    ).toMatchObject({ ok: false, error: { code: "NOT_SUPPORTED" } });
    expect((await store.get("fb_widgets"))!).toMatchObject({ state: "enabled", revision: 1 });
    expect(
      await call(tokens.owner, "triggers.setEnabled", { bindingId: "fb_widgets", enabled: true, cancel: true }),
    ).toMatchObject({ ok: false });
  });

  it("cancels only after the binding is paused, and reports what it could not stop", async () => {
    const seen: string[] = [];
    const { call, tokens } = await setup({
      cancel: async (b) => {
        seen.push(b.state);
        return { cancelled: ["run-2"], notCancelled: [{ runId: "run-3", reason: "RUN_LEASED_ELSEWHERE" }] };
      },
    });
    const answer = await call(tokens.owner, "triggers.setEnabled", {
      bindingId: "fb_widgets",
      enabled: false,
      cancel: true,
    });
    expect(answer.result).toMatchObject({
      state: "disabled",
      cancelled: ["run-2"],
      notCancelled: [{ runId: "run-3", reason: "RUN_LEASED_ELSEWHERE" }],
    });
    expect(seen).toEqual(["disabled"]);
  });

  it("needs triggers.manage, and is absent on a read-only daemon", async () => {
    const { call, tokens } = await setup();
    for (const token of [tokens.reader, tokens.viewer])
      expect(await call(token, "triggers.setEnabled", { bindingId: "fb_widgets", enabled: false })).toMatchObject({
        ok: false,
        error: { code: "AUTH_FORBIDDEN" },
      });
    const ro = await setup({ readOnly: true });
    const hello = await ro.call(ro.tokens.owner, "hello", { client: "test", protocol: PROTOCOL_VERSION });
    expect(hello.result!.methods).not.toContain("triggers.setEnabled");
    expect(hello.result!.methods).toContain("triggers.get");
  });
});

describe("a run's trigger provenance", () => {
  it("is on the run a dispatch intent admitted, and on no other", async () => {
    const { call, tokens, sealed } = await setup();
    const expected = { bindingId: "fb_widgets", repositoryId: 7001, prNumber: 42, batchId: sealed.batchId };
    const got = RunsGetResultSchema.parse((await call(tokens.viewer, "runs.get", { runId: "run-gate" })).result);
    expect(got.run.trigger).toEqual(expected);
    const list = RunsListResultSchema.parse((await call(tokens.viewer, "runs.list", {})).result);
    expect(list.runs.filter((r) => r.trigger).map((r) => [r.id, r.trigger])).toEqual([["run-gate", expected]]);
  });

  it("is not sent with the flag off", async () => {
    vi.stubEnv("ORRERY_INCUBATING", "");
    const { call, tokens } = await setup();
    const got = RunsGetResultSchema.parse((await call(tokens.viewer, "runs.get", { runId: "run-gate" })).result);
    expect(got.run.trigger).toBeUndefined();
  });
});
